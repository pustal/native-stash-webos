//! **Security**, pages of the Settings stack: the Stash server's username and password, and its API
//! key (`stash::security`).
//!
//! - [`SecurityPage`]: whether Stash asks for a password; *Set a username and password* (or
//!   *Change…*, opening [`CredentialsPage`]); and, when there is a password, *Remove the
//!   password* and *Make a new API key*, each asking for a second OK.
//! - [`CredentialsPage`]: a username, a new password and the same password again, each typed in
//!   the text editor (passwords drawn as dots, never shown), and *Save*.
//!
//! Every change ends with `stash::security::adopt` on the frame, so this television goes on with
//! the credential the change left it — and still signs in after a restart.
//!
//! Nothing here blocks the frame: every read and change runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::security::{self, DraftProblem, Field, SecurityError};
use crate::ui::form::{Form, FormId, FormSection, FormTable, RowKey, RowKind};
use crate::ui::frame::Budget;
use crate::ui::route_screen::RouteLayout;
use crate::ui::screen::{DrawFrame, Enter, FocusSource, FocusTarget, HitSource, RenderStrategy, Screen, ScreenEvent};
use crate::ui::table::Row;
use crate::ui::table_screen::{Header, TableScreen};
use crate::ui::Rect;
use nj_machine::machine::{Canon, Cx, Delivery, Effects, EntryId, FocusKey, Fx, GroupId, Handled,
    InputEvent, InputKind, InstanceId, Key, LogicalState, Machine, MachineId, NavOp};
use nj_platform::i18n::msg;
use super::family::{form_activate, form_focus, form_right_target, InnerHost, SettingsPage};
use super::registry::{AppFx, LoopReq, TextEditArg, BAND};
use super::stash_edit::{poll, spawn};

/// The security page's heartbeat word.
pub(crate) const NAME: &str = "stash-security";
/// The credentials page's heartbeat word.
pub(crate) const CREDENTIALS_NAME: &str = "stash-credentials";

fn log_failure(what: &str, e: &crate::stash::graphql::GqlError) {
    nj_base::eventlog::log(&format!("stash: {what}: {}", crate::stash::tasks::describe(e)));
}

/// A credentials field's label (also the text editor's title).
pub(crate) fn field_label(field: Field) -> &'static str {
    match field {
        Field::Username => msg::settings_stash_security_username(),
        Field::Password => msg::settings_stash_security_password(),
        Field::Again => msg::settings_stash_security_again(),
    }
}

// ── The security page ──────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowId { Credentials, Remove, NewKey }

impl FormId for RowId {
    fn key(&self) -> RowKey {
        RowKey(match self { RowId::Credentials => 0, RowId::Remove => 1, RowId::NewKey => 2 })
    }
}

/// The security page's rows for Stash's username (`None` until read; `""`: no password).
fn security_form(username: Option<&str>, busy: bool) -> Form<RowId, RowId, SettingsPage> {
    let Some(username) = username else { return Form::new() };
    let has = !username.is_empty();
    let (label, detail) = if has {
        (msg::settings_stash_security_change(), msg::settings_stash_security_change_detail())
    } else {
        (msg::settings_stash_security_set(), msg::settings_stash_security_set_detail())
    };
    let sign_in = FormSection::new(msg::settings_stash_security_sign_in())
        .item(RowId::Credentials, RowKind::Nav(SettingsPage::StashCredentials), RowId::Credentials,
            Row::new(label).detail(detail).chevron(true).dim(busy));
    let more = FormSection::new("").visible(has)
        .item(RowId::NewKey, RowKind::Button, RowId::NewKey,
            Row::new(msg::settings_stash_security_new_key()).detail(msg::settings_stash_security_new_key_detail()).dim(busy))
        .item(RowId::Remove, RowKind::Button, RowId::Remove,
            Row::new(msg::settings_stash_security_remove()).detail(msg::settings_stash_security_remove_detail()).dim(busy));
    Form::new().section(sign_in).section(more)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Notice { Loading, Ready, ConfirmRemove, ConfirmKey, Removed, NewKey, Failed, ReadFailed }

struct SecurityState {
    sel: RowKey,
    notice: Notice,
    busy: bool,
    has_password: Option<bool>,
}

impl LogicalState for SecurityState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy).u8(match self.has_password { None => 0, Some(false) => 1, Some(true) => 2 });
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-security sel={} notice={:?} busy={} has_password={:?}", self.sel.0, self.notice, self.busy, self.has_password));
    }
}

/// **Security**: the server's sign-in.
pub(crate) struct SecurityPage {
    entry: EntryId,
    form: FormTable<RowId, RowId, SettingsPage>,
    state: SecurityState,
    copy: String,
    /// Stash's username as read last (`""`: no password).
    username: Option<String>,
    read: Option<Receiver<Result<String, ()>>>,
    /// A removal's or a new key's answer: the credential to go on with.
    change: Option<Receiver<Result<String, ()>>>,
}

impl SecurityPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry, form: FormTable::new(BAND),
            state: SecurityState { sel: RowId::Credentials.key(), notice: Notice::Loading, busy: false, has_password: None },
            copy: String::new(), username: None, read: None, change: None,
        };
        page.read();
        page.rebuild();
        page
    }

    fn read(&mut self) {
        self.read = spawn("stash-security", |client| security::username(client).map_err(|e| log_failure("the security settings could not be read", &e)));
        if self.read.is_none() {
            self.state.notice = Notice::ReadFailed;
        }
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(security_form(self.username.as_deref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        let status = match self.username.as_deref() {
            Some("") => msg::settings_stash_security_no_password().to_string(),
            Some(name) => msg::settings_stash_security_has_password(name),
            None => String::new(),
        };
        self.copy = match self.state.notice {
            Notice::Loading => msg::settings_stash_server_loading().into(),
            Notice::Ready => status,
            Notice::ConfirmRemove => msg::settings_stash_security_confirm_remove().into(),
            Notice::ConfirmKey => msg::settings_stash_security_confirm_key().into(),
            Notice::Removed => msg::settings_stash_security_removed().into(),
            Notice::NewKey => msg::settings_stash_security_key_made().into(),
            Notice::Failed => msg::settings_stash_server_save_failed().into(),
            Notice::ReadFailed => msg::settings_stash_server_read_failed().into(),
        };
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::settings_stash_security_title(), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy {
            return;
        }
        match row {
            RowId::Credentials => {}
            // Both ask first: the first OK explains, the second does it.
            RowId::Remove if self.state.notice != Notice::ConfirmRemove => self.state.notice = Notice::ConfirmRemove,
            RowId::NewKey if self.state.notice != Notice::ConfirmKey => self.state.notice = Notice::ConfirmKey,
            RowId::Remove => {
                self.change = spawn("stash-security", |client| security::remove_credentials(client).map_err(|e| log_failure("the password was not removed", &e)));
                self.state.busy = self.change.is_some();
            }
            RowId::NewKey => {
                self.change = spawn("stash-security", |client| security::new_key(client).map_err(|e| log_failure("no new API key was made", &e)));
                self.state.busy = self.change.is_some();
            }
        }
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for SecurityPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                let first = self.username.is_none();
                if let Some(answer) = poll(&self.read) {
                    self.read = None;
                    match answer {
                        Ok(name) => {
                            self.state.has_password = Some(!name.is_empty());
                            self.username = Some(name);
                            if matches!(self.state.notice, Notice::Loading) {
                                self.state.notice = Notice::Ready;
                            }
                        }
                        Err(()) => self.state.notice = Notice::ReadFailed,
                    }
                    changed = true;
                }
                if let Some(answer) = poll(&self.change) {
                    self.change = None;
                    self.state.busy = false;
                    match answer {
                        Ok(credential) => {
                            let removed = credential == crate::stash::NO_PASSWORD;
                            // This TV goes on with what the change left it, before anything else asks Stash.
                            security::adopt(&credential, None);
                            self.state.notice = if removed { Notice::Removed } else { Notice::NewKey };
                            self.read();
                        }
                        Err(()) => self.state.notice = Notice::Failed,
                    }
                    changed = true;
                }
                if changed {
                    self.rebuild();
                    // The rows appeared: the cursor starts on the first.
                    if first && self.username.is_some() {
                        self.state.sel = RowId::Credentials.key();
                        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                            focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                        }))));
                    }
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            // Coming back from the credentials page: read again (the username may have changed).
            ScreenEvent::Enter(Enter::Restored) => {
                if self.read.is_none() && self.change.is_none() {
                    self.read();
                }
                Handled::No
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    // Moving off a row takes its question back.
                    if key != self.state.sel && matches!(self.state.notice, Notice::ConfirmRemove | Notice::ConfirmKey) {
                        self.state.notice = Notice::Ready;
                        self.rebuild();
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, .. }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    self.activate(key, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(SecurityPage, InnerHost, view);

impl Screen<InnerHost> for SecurityPage {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── The credentials page ───────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CredRow {
    Field(Field),
    Save,
}

impl FormId for CredRow {
    fn key(&self) -> RowKey {
        RowKey(match self { CredRow::Field(Field::Username) => 0, CredRow::Field(Field::Password) => 1, CredRow::Field(Field::Again) => 2, CredRow::Save => 3 })
    }
}

/// The credentials page's rows: the three fields (a password shown only as typed or not), then
/// *Save*, dimmed until the draft can be saved.
fn credentials_form(draft: &security::Draft, busy: bool) -> Form<CredRow, CredRow, SettingsPage> {
    let mut fields = FormSection::new("");
    for field in [Field::Username, Field::Password, Field::Again] {
        let text = draft.get(field);
        let value = if text.is_empty() {
            msg::settings_stash_edit_empty().to_string()
        } else if field.secret() {
            msg::settings_stash_boxes_key_typed().to_string()
        } else {
            text.chars().take(32).collect()
        };
        fields = fields.item(CredRow::Field(field), RowKind::Button, CredRow::Field(field),
            Row::new(field_label(field)).value(value).chevron(true).dim(busy));
    }
    let save = FormSection::new("").item(CredRow::Save, RowKind::Button, CredRow::Save,
        Row::new(msg::settings_stash_security_save()).detail(msg::settings_stash_security_save_detail()).dim(busy || draft.check().is_err()));
    Form::new().section(fields).section(save)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CredNotice { Ready, Mismatch, Saving, SignedOut, Failed }

struct CredState {
    sel: RowKey,
    notice: CredNotice,
}

impl LogicalState for CredState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-credentials sel={} notice={:?}", self.sel.0, self.notice));
    }
}

/// **Set / change the username and password**.
pub(crate) struct CredentialsPage {
    entry: EntryId,
    draft: security::Draft,
    form: FormTable<CredRow, CredRow, SettingsPage>,
    state: CredState,
    /// Stash's current username, read when the page opened (filled into the draft).
    read: Option<Receiver<Result<String, ()>>>,
    save: Option<Receiver<Result<String, SecurityError>>>,
}

impl CredentialsPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        security::start_draft("");
        let read = spawn("stash-security", |client| security::username(client).map_err(|e| log_failure("the username could not be read", &e)));
        let mut page = Self {
            entry, draft: security::draft(), form: FormTable::new(BAND),
            state: CredState { sel: CredRow::Field(Field::Username).key(), notice: CredNotice::Ready },
            read, save: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(credentials_form(&self.draft, self.save.is_some()), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            CredNotice::Ready => msg::settings_stash_security_credentials_copy(),
            CredNotice::Mismatch => msg::settings_stash_security_mismatch(),
            CredNotice::Saving => msg::settings_stash_edit_saving(),
            CredNotice::SignedOut => msg::settings_stash_security_signed_out(),
            CredNotice::Failed => msg::settings_stash_server_save_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_security_title()), msg::settings_stash_security_credentials_title(), copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for CredentialsPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.read) {
                    self.read = None;
                    // Fill in the current username, unless one was typed meanwhile.
                    if let Ok(name) = answer {
                        if security::draft().username.is_empty() {
                            security::set_draft(Field::Username, name);
                        }
                    }
                }
                let draft = security::draft();
                if draft != self.draft {
                    self.draft = draft;
                    self.state.notice = match self.draft.check() {
                        Err(DraftProblem::Mismatch) => CredNotice::Mismatch,
                        _ => CredNotice::Ready,
                    };
                    changed = true;
                }
                if let Some(answer) = poll_save(&self.save) {
                    self.save = None;
                    match answer {
                        Ok(key) => {
                            security::adopt(&key, Some(self.draft.username.trim()));
                            security::clear_draft();
                            fx.push(Fx::Nav(NavOp::Pop));
                        }
                        Err(SecurityError::SavedButSignedOut) => {
                            security::clear_draft();
                            self.state.notice = CredNotice::SignedOut;
                        }
                        Err(SecurityError::Gql(e)) => { log_failure("the username and password were not saved", &e); self.state.notice = CredNotice::Failed; }
                    }
                    changed = true;
                }
                if changed {
                    self.rebuild();
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => {
                let Some(row) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.save.is_some() {
                    return Handled::Yes;
                }
                match row {
                    CredRow::Field(field) => fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg::credential(field))))),
                    CredRow::Save if self.draft.check().is_ok() => {
                        let (username, password) = (self.draft.username.trim().to_string(), self.draft.password.clone());
                        let (reply, answer) = std::sync::mpsc::channel();
                        let started = nj_base::task::spawn_small("stash-security", move || {
                            let result = match crate::catalog::client_opt() {
                                Some(client) => security::set_credentials(client, &username, &password),
                                None => Err(SecurityError::Gql(crate::stash::graphql::GqlError::Transport)),
                            };
                            let _ = reply.send(result);
                        });
                        if started {
                            self.save = Some(answer);
                            self.state.notice = CredNotice::Saving;
                        } else {
                            self.state.notice = CredNotice::Failed;
                        }
                    }
                    CredRow::Save => {}
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

/// Drain a save's answer (a dropped worker reads as a failure).
fn poll_save(rx: &Option<Receiver<Result<String, SecurityError>>>) -> Option<Result<String, SecurityError>> {
    match rx.as_ref()?.try_recv() {
        Ok(answer) => Some(answer),
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(SecurityError::Gql(crate::stash::graphql::GqlError::Transport))),
        Err(std::sync::mpsc::TryRecvError::Empty) => None,
    }
}

crate::focusable_via_view!(CredentialsPage, InnerHost, view);

impl Screen<InnerHost> for CredentialsPage {
    fn name(&self) -> &'static str { CREDENTIALS_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_security_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys<Id: FormId + PartialEq + Clone, A: Clone>(form: &FormTable<Id, A, SettingsPage>) -> Vec<u32> {
        (0..10).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    #[test]
    fn remove_and_new_key_only_with_a_password() {
        let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
        form.set(security_form(Some("admin"), false), None);
        assert_eq!(keys(&form), [0, 2, 1]);
        form.set(security_form(Some(""), false), None);
        assert_eq!(keys(&form), [0], "no password: only Set");
        form.set(security_form(None, false), None);
        assert!(keys(&form).is_empty());
    }

    #[test]
    fn passwords_are_never_shown_and_save_waits_for_a_match() {
        let draft = security::Draft { username: "admin".into(), password: "hunter2".into(), again: "hunter2".into() };
        let mut form = FormTable::<CredRow, CredRow, SettingsPage>::new(BAND);
        form.set(credentials_form(&draft, false), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows.iter().all(|r| r.value.as_deref() != Some("hunter2")));
        assert_eq!(rows[0].value.as_deref(), Some("admin"));
        assert!(!rows[3].dim);
        form.set(credentials_form(&security::Draft { again: "other".into(), ..draft }, false), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows[3].dim, "the passwords differ: nothing to save");
    }

    /// Every row of both pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        let draft = security::Draft { username: "admin".into(), password: "x".into(), again: String::new() };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            for name in ["admin", ""] {
                let mut f = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
                f.table.compact = false;
                f.set(security_form(Some(name), false), None);
                out.extend(f.table.app_fit_failures(w, &format!("{tag} security")));
            }
            let mut f = FormTable::<CredRow, CredRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(credentials_form(&draft, false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} credentials")));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
