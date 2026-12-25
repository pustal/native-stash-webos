//! **Stash-box servers**, pages of the Settings stack (`stash::stash_box`).
//!
//! - [`BoxesPage`]: the servers (each opens [`BoxPage`]) and *Add a stash-box server* (opens
//!   [`AddBoxPage`]).
//! - [`BoxPage`]: one server's address, and *Remove server* (a second OK confirms).
//! - [`AddBoxPage`]: a name, an address and an API key, each typed in the text editor
//!   (`screens::text_edit`, which keeps what was typed in `stash::stash_box`'s draft), with
//!   StashDB's name and address filled in; *Add server* checks them with the server itself through
//!   Stash before adding.
//!
//! The API key is never shown: its row says only whether one has been typed.
//!
//! Nothing here blocks the frame: every read and save runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks. Every change answers the list as Stash now has it, kept in
//! `stash::stash_box::current`, which the list page follows on its ticks.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::stash_box::{self, AddError, Field, StashBox};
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

/// The list page's heartbeat word.
pub(crate) const NAME: &str = "stash-boxes";
/// The server page's heartbeat word.
pub(crate) const BOX_NAME: &str = "stash-box";
/// The add page's heartbeat word.
pub(crate) const ADD_NAME: &str = "stash-box-add";

fn log_failure(what: &str, e: &crate::stash::graphql::GqlError) {
    nj_base::eventlog::log(&format!("stash: {what}: {}", crate::stash::tasks::describe(e)));
}

/// A draft field's label (also the text editor's title).
pub(crate) fn field_label(field: Field) -> &'static str {
    match field {
        Field::Name => msg::settings_stash_boxes_name(),
        Field::Endpoint => msg::settings_stash_boxes_endpoint(),
        Field::ApiKey => msg::settings_stash_boxes_api_key(),
    }
}

// ── The list ───────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListRow {
    /// A server, by position.
    Box(usize),
    Add,
}

impl FormId for ListRow {
    fn key(&self) -> RowKey {
        RowKey(match self { ListRow::Add => 0, ListRow::Box(i) => 1 + *i as u32 })
    }
}

/// The list page's rows: each server (none until read), then *Add*.
fn list_form(boxes: Option<&[StashBox]>) -> Form<ListRow, ListRow, SettingsPage> {
    let Some(boxes) = boxes else { return Form::new() };
    let mut servers = FormSection::new(msg::settings_stash_boxes_servers()).visible(!boxes.is_empty());
    for (i, b) in boxes.iter().enumerate() {
        let name = if b.name.is_empty() { b.endpoint.as_str() } else { b.name.as_str() };
        servers = servers.item(ListRow::Box(i), RowKind::Nav(SettingsPage::StashBox(i as u32)), ListRow::Box(i),
            Row::new(name).detail(b.endpoint.as_str()).chevron(true));
    }
    let add = FormSection::new("").item(ListRow::Add, RowKind::Nav(SettingsPage::AddStashBox), ListRow::Add,
        Row::new(msg::settings_stash_boxes_add()).detail(msg::settings_stash_boxes_add_detail()).chevron(true));
    Form::new().section(servers).section(add)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListNotice { Loading, Ready, ReadFailed }

struct ListState {
    sel: RowKey,
    notice: ListNotice,
    count: u32,
}

impl LogicalState for ListState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).u32(self.count);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-boxes sel={} notice={:?} count={}", self.sel.0, self.notice, self.count));
    }
}

/// **Stash-box servers**: the list.
pub(crate) struct BoxesPage {
    entry: EntryId,
    form: FormTable<ListRow, ListRow, SettingsPage>,
    state: ListState,
    boxes: Option<Vec<StashBox>>,
    read: Option<Receiver<Result<Vec<StashBox>, ()>>>,
}

impl BoxesPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let read = spawn("stash-boxes", |client| stash_box::list(client).map_err(|e| log_failure("the stash-box servers could not be read", &e)));
        let notice = if read.is_some() { ListNotice::Loading } else { ListNotice::ReadFailed };
        let mut page = Self {
            entry, form: FormTable::new(BAND), state: ListState { sel: ListRow::Add.key(), notice, count: 0 }, boxes: None, read,
        };
        page.rebuild();
        page
    }

    fn take(&mut self, boxes: Vec<StashBox>) {
        self.state.count = boxes.len() as u32;
        self.state.notice = ListNotice::Ready;
        self.boxes = Some(boxes);
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(list_form(self.boxes.as_deref()), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            ListNotice::Loading => msg::settings_stash_server_loading(),
            ListNotice::Ready if self.boxes.as_ref().is_some_and(Vec::is_empty) => msg::settings_stash_boxes_none(),
            ListNotice::Ready => msg::settings_stash_boxes_copy(),
            ListNotice::ReadFailed => msg::settings_stash_server_read_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::settings_stash_boxes_title(), copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for BoxesPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                let first = self.boxes.is_none();
                if let Some(answer) = poll(&self.read) {
                    self.read = None;
                    match answer {
                        Ok(boxes) => self.take(boxes),
                        Err(()) => self.state.notice = ListNotice::ReadFailed,
                    }
                    changed = true;
                }
                // A server was added or removed on a page pushed on top: follow it.
                if let Some(latest) = stash_box::current() {
                    if self.read.is_none() && self.boxes.as_ref() != Some(&latest) {
                        self.take(latest);
                        changed = true;
                    }
                }
                if changed {
                    self.rebuild();
                    if first && self.boxes.is_some() {
                        self.state.sel = self.form.key_at(0).unwrap_or(self.state.sel);
                        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                            focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                        }))));
                    }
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
            ScreenEvent::Activate(key) => { let _ = form_activate(&self.form, *key, fx); Handled::Yes }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, .. }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    let _ = form_activate(&self.form, key, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(BoxesPage, InnerHost, view);

impl Screen<InnerHost> for BoxesPage {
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

// ── One server ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct RemoveRow;

impl FormId for RemoveRow {
    fn key(&self) -> RowKey {
        RowKey(0)
    }
}

fn box_form(busy: bool) -> Form<RemoveRow, RemoveRow, SettingsPage> {
    Form::new().section(FormSection::new("").item(RemoveRow, RowKind::Button, RemoveRow,
        Row::new(msg::settings_stash_boxes_remove()).detail(msg::settings_stash_boxes_remove_detail()).dim(busy)))
}

struct BoxState {
    confirm: bool,
    failed: bool,
    busy: bool,
}

impl LogicalState for BoxState {
    fn write(&self, w: &mut Canon) {
        w.bool(self.confirm).bool(self.failed).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-box confirm={} failed={} busy={}", self.confirm, self.failed, self.busy));
    }
}

/// **A stash-box server**: its address, and *Remove server*.
pub(crate) struct BoxPage {
    entry: EntryId,
    stash_box: Option<StashBox>,
    form: FormTable<RemoveRow, RemoveRow, SettingsPage>,
    state: BoxState,
    save: Option<Receiver<Result<Vec<StashBox>, ()>>>,
}

impl BoxPage {
    pub(crate) fn new(entry: EntryId, index: u32) -> Self {
        let stash_box = stash_box::current().and_then(|l| l.into_iter().nth(index as usize));
        let mut page = Self { entry, stash_box, form: FormTable::new(BAND), state: BoxState { confirm: false, failed: false, busy: false }, save: None };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        self.form.table.compact = false;
        self.form.set(box_form(self.state.busy), None);
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed {
            msg::settings_stash_server_save_failed()
        } else if self.state.confirm {
            msg::settings_stash_boxes_confirm_remove()
        } else {
            self.stash_box.as_ref().map_or("", |b| b.endpoint.as_str())
        };
        let title = self.stash_box.as_ref().map_or("", |b| if b.name.is_empty() { b.endpoint.as_str() } else { b.name.as_str() });
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_boxes_title()), title, copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for BoxPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.stash_box.is_none() {
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(_) => fx.push(Fx::Nav(NavOp::Pop)),
                        Err(()) => self.state.failed = true,
                    }
                    self.rebuild();
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => { form_focus(&mut self.form, to.elem); Handled::Yes }
            ScreenEvent::Activate(key) => {
                if form_activate(&self.form, *key, fx).is_none() || self.state.busy {
                    return Handled::Yes;
                }
                if !self.state.confirm {
                    // Removing asks first.
                    self.state.confirm = true;
                } else if let Some(endpoint) = self.stash_box.as_ref().map(|b| b.endpoint.clone()) {
                    self.save = spawn("stash-boxes", move |client| stash_box::remove(client, &endpoint)
                        .map_err(|e| log_failure("a stash-box server was not removed", &e)));
                    self.state.busy = self.save.is_some();
                    self.state.failed = self.save.is_none();
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(BoxPage, InnerHost, view);

impl Screen<InnerHost> for BoxPage {
    fn name(&self) -> &'static str { BOX_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_boxes_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── Adding one ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AddRow {
    Field(Field),
    Add,
}

impl FormId for AddRow {
    fn key(&self) -> RowKey {
        RowKey(match self { AddRow::Field(Field::Name) => 0, AddRow::Field(Field::Endpoint) => 1, AddRow::Field(Field::ApiKey) => 2, AddRow::Add => 3 })
    }
}

/// The add page's rows: the three fields (the key shown only as typed or not), then *Add server*,
/// dimmed until every field has something in it.
fn add_form(draft: &stash_box::Draft, busy: bool) -> Form<AddRow, AddRow, SettingsPage> {
    let value = |field: Field| -> String {
        let text = draft.get(field).trim();
        match field {
            _ if text.is_empty() => msg::settings_stash_edit_empty().into(),
            Field::ApiKey => msg::settings_stash_boxes_key_typed().into(),
            _ => text.chars().take(32).collect(),
        }
    };
    let mut fields = FormSection::new("");
    for field in [Field::Name, Field::Endpoint, Field::ApiKey] {
        let mut row = Row::new(field_label(field)).value(value(field)).chevron(true).dim(busy);
        if field == Field::ApiKey {
            row = row.detail(msg::settings_stash_boxes_api_key_detail());
        }
        fields = fields.item(AddRow::Field(field), RowKind::Button, AddRow::Field(field), row);
    }
    let add = FormSection::new("").item(AddRow::Add, RowKind::Button, AddRow::Add,
        Row::new(msg::settings_stash_boxes_add_server()).detail(msg::settings_stash_boxes_add_server_detail()).dim(busy || !draft.complete()));
    Form::new().section(fields).section(add)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AddNotice { Ready, Checking, BadKey, Refused(String), Duplicate, Failed }

struct AddState {
    sel: RowKey,
    notice: AddNotice,
}

impl LogicalState for AddState {
    fn write(&self, w: &mut Canon) {
        let n = match &self.notice {
            AddNotice::Ready => 0, AddNotice::Checking => 1, AddNotice::Refused(_) => 2, AddNotice::Duplicate => 3, AddNotice::Failed => 4, AddNotice::BadKey => 5,
        };
        w.u32(self.sel.0).u8(n);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-box-add sel={} notice={:?}", self.sel.0, self.notice));
    }
}

/// **Add a stash-box server**.
pub(crate) struct AddBoxPage {
    entry: EntryId,
    draft: stash_box::Draft,
    form: FormTable<AddRow, AddRow, SettingsPage>,
    state: AddState,
    copy: String,
    save: Option<Receiver<Result<Vec<StashBox>, AddError>>>,
}

impl AddBoxPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        stash_box::start_draft();
        let mut page = Self {
            entry, draft: stash_box::draft(), form: FormTable::new(BAND),
            state: AddState { sel: AddRow::Field(Field::Name).key(), notice: AddNotice::Ready },
            copy: String::new(), save: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(add_form(&self.draft, self.save.is_some()), keep.as_ref());
        self.form.table.list_focused = true;
        self.copy = match &self.state.notice {
            AddNotice::Ready => msg::settings_stash_boxes_add_copy().into(),
            AddNotice::Checking => msg::settings_stash_boxes_checking().into(),
            AddNotice::BadKey => msg::settings_stash_boxes_bad_key().into(),
            AddNotice::Refused(why) if why.is_empty() => msg::settings_stash_boxes_refused().into(),
            AddNotice::Refused(why) => msg::settings_stash_boxes_refused_because(why),
            AddNotice::Duplicate => msg::settings_stash_boxes_duplicate().into(),
            AddNotice::Failed => msg::settings_stash_server_save_failed().into(),
        };
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_boxes_title()), msg::settings_stash_boxes_add(), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for AddBoxPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                // The text editor typed into the draft.
                let draft = stash_box::draft();
                if draft != self.draft {
                    self.draft = draft;
                    self.state.notice = AddNotice::Ready;
                    changed = true;
                }
                if let Some(answer) = poll_add(&self.save) {
                    self.save = None;
                    match answer {
                        Ok(_) => fx.push(Fx::Nav(NavOp::Pop)),
                        Err(AddError::BadKey) => self.state.notice = AddNotice::BadKey,
                        Err(AddError::Refused(why)) => self.state.notice = AddNotice::Refused(why),
                        Err(AddError::Duplicate) => self.state.notice = AddNotice::Duplicate,
                        Err(AddError::Gql(e)) => { log_failure("a stash-box server was not added", &e); self.state.notice = AddNotice::Failed; }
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
                    AddRow::Field(field) => fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg::stash_box(field))))),
                    AddRow::Add if self.draft.complete() => {
                        let candidate = self.draft.to_box();
                        let (reply, answer) = std::sync::mpsc::channel();
                        let started = nj_base::task::spawn_small("stash-boxes", move || {
                            let result = match crate::catalog::client_opt() {
                                Some(client) => stash_box::add(client, &candidate),
                                None => Err(AddError::Gql(crate::stash::graphql::GqlError::Transport)),
                            };
                            let _ = reply.send(result);
                        });
                        if started {
                            self.save = Some(answer);
                            self.state.notice = AddNotice::Checking;
                        } else {
                            self.state.notice = AddNotice::Failed;
                        }
                    }
                    AddRow::Add => {}
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

/// Drain an add's answer (a dropped worker reads as a failure).
fn poll_add(rx: &Option<Receiver<Result<Vec<StashBox>, AddError>>>) -> Option<Result<Vec<StashBox>, AddError>> {
    match rx.as_ref()?.try_recv() {
        Ok(answer) => Some(answer),
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(AddError::Gql(crate::stash::graphql::GqlError::Transport))),
        Err(std::sync::mpsc::TryRecvError::Empty) => None,
    }
}

crate::focusable_via_view!(AddBoxPage, InnerHost, view);

impl Screen<InnerHost> for AddBoxPage {
    fn name(&self) -> &'static str { ADD_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_boxes_title())) }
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
    fn the_list_shows_servers_then_add() {
        let b = StashBox { name: "StashDB".into(), endpoint: stash_box::STASHDB_ENDPOINT.into(), api_key: "k".into(), max_requests_per_minute: None };
        let mut form = FormTable::<ListRow, ListRow, SettingsPage>::new(BAND);
        form.set(list_form(Some(&[b])), None);
        assert_eq!(keys(&form), [1, 0]);
        form.set(list_form(Some(&[])), None);
        assert_eq!(keys(&form), [0]);
    }

    #[test]
    fn the_key_is_never_shown_and_add_waits_for_every_field() {
        let draft = stash_box::Draft { name: "StashDB".into(), endpoint: "https://x/graphql".into(), api_key: "very-secret".into() };
        let mut form = FormTable::<AddRow, AddRow, SettingsPage>::new(BAND);
        form.set(add_form(&draft, false), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows.iter().all(|r| r.value.as_deref() != Some("very-secret")));
        assert_eq!(rows[2].value.as_deref(), Some(msg::settings_stash_boxes_key_typed()));
        assert!(!rows[3].dim);
        form.set(add_form(&stash_box::Draft { api_key: String::new(), ..draft }, false), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows[3].dim, "no key: nothing to add");
    }

    /// Every row of the pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        let b = StashBox { name: "StashDB".into(), endpoint: stash_box::STASHDB_ENDPOINT.into(), api_key: "k".into(), max_requests_per_minute: None };
        let draft = stash_box::Draft { name: "StashDB".into(), endpoint: stash_box::STASHDB_ENDPOINT.into(), api_key: String::new() };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let mut f = FormTable::<ListRow, ListRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(list_form(Some(std::slice::from_ref(&b))), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} boxes")));
            let mut f = FormTable::<RemoveRow, RemoveRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(box_form(false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} box")));
            let mut f = FormTable::<AddRow, AddRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(add_form(&draft, false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} add")));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
