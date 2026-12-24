//! **Edit scene**, pages of the Settings stack: a Stash scene's editor, opened by the Edit disc on
//! the scene's page (the loop presents Settings rooted at [`SettingsPage::EditScene`]).
//!
//! [`EditScenePage`] lists what can be changed (`stash::edit`): the details, each typed on the TV's
//! keyboard in the text editor (`screens::text_edit`, asked for with `LoopReq::EditText`), the
//! rating (its own page, [`EditRatingPage`]), the O-count, Organized, and the scene's studio,
//! performers and tags ([`EditLinksPage`], which finds more by name through [`PickLinkPage`]). It
//! also deletes the scene, with or without its file, after a second OK. Every change is saved to
//! Stash at once, as in Stash for webOS; there is no Save step.
//!
//! The pages never block the frame: reading the scene and saving a change run on worker threads
//! and hand back the scene as Stash now holds it, which the page shows (and keeps as
//! `stash::edit::current`, where the text editor and the rating page read it). After a save, the
//! loop asks the scene's own page to read it again (`stash::edit::take_refresh`).
use std::borrow::Cow;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::stash::edit::{self, Change, Link, Named, SceneFields, TextField};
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
use super::registry::{AppFx, LoopReq, TextEditArg, TextTarget, BAND};

/// The editor's heartbeat word.
pub(crate) const NAME: &str = "edit-scene";
/// The rating page's heartbeat word.
pub(crate) const RATING_NAME: &str = "edit-rating";

/// The longest preview of a text field's value a row shows, in characters.
const VALUE_CHARS: usize = 28;

/// A text field's value as its row shows it: the text, shortened to [`VALUE_CHARS`] on one line,
/// or *None* when it is empty.
fn preview(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return msg::settings_stash_edit_empty().into();
    }
    if line.chars().count() <= VALUE_CHARS {
        return line;
    }
    let cut: String = line.chars().take(VALUE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// A rating as its row shows it.
fn rating_text(rating100: Option<u32>) -> String {
    edit::stars(rating100).unwrap_or_else(|| msg::settings_stash_edit_no_rating().into())
}

/// The editor's rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowId { Text(TextField), Rating, AddO, RemoveO, Organized, Links(Link), Delete { with_file: bool } }

impl FormId for RowId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            RowId::Text(TextField::Title) => 0,
            RowId::Text(TextField::Date) => 1,
            RowId::Text(TextField::Code) => 2,
            RowId::Text(TextField::Director) => 3,
            RowId::Text(TextField::Details) => 4,
            RowId::Rating => 5,
            RowId::AddO => 6,
            RowId::RemoveO => 7,
            RowId::Organized => 8,
            RowId::Links(Link::Studio) => 9,
            RowId::Links(Link::Performers) => 10,
            RowId::Links(Link::Tags) => 11,
            RowId::Delete { with_file: false } => 12,
            RowId::Delete { with_file: true } => 13,
        })
    }
}

/// A text field's row label.
fn label_of(field: TextField) -> &'static str {
    match field {
        TextField::Title => msg::settings_stash_edit_title_field(),
        TextField::Date => msg::settings_stash_edit_date(),
        TextField::Code => msg::settings_stash_edit_code(),
        TextField::Director => msg::settings_stash_edit_director(),
        TextField::Details => msg::settings_stash_edit_description(),
    }
}

/// The editor's rows from plain inputs: the scene (`None` while it is read), the scene id the
/// rating page is pushed for, and whether a change is on its way (every row dims).
fn edit_form(scene: u64, fields: Option<&SceneFields>, busy: bool) -> Form<RowId, RowId, SettingsPage> {
    let dim = busy || fields.is_none();
    let empty = SceneFields::default();
    let f = fields.unwrap_or(&empty);
    let mut details = FormSection::new(msg::settings_stash_edit_details_section());
    for field in [TextField::Title, TextField::Date, TextField::Code, TextField::Director, TextField::Details] {
        let mut row = Row::new(label_of(field)).value(preview(f.text(field))).dim(dim);
        if field == TextField::Date {
            row = row.detail(msg::settings_stash_edit_date_detail());
        }
        details = details.item(RowId::Text(field), RowKind::Button, RowId::Text(field), row);
    }
    let rating = FormSection::new(msg::settings_stash_edit_rating_section())
        .item(RowId::Rating, RowKind::Nav(SettingsPage::EditRating(scene)), RowId::Rating,
            Row::new(msg::settings_stash_edit_rating()).value(rating_text(f.rating100)).chevron(true).dim(dim))
        .item(RowId::AddO, RowKind::Button, RowId::AddO,
            Row::new(msg::settings_stash_edit_o_count()).detail(msg::settings_stash_edit_o_count_detail())
                .value(f.o_counter.to_string()).dim(dim))
        .item(RowId::RemoveO, RowKind::Button, RowId::RemoveO,
            Row::new(msg::settings_stash_edit_o_remove()).dim(dim || f.o_counter == 0))
        .item(RowId::Organized, RowKind::Toggle, RowId::Organized,
            Row::new(msg::settings_stash_edit_organized()).detail(msg::settings_stash_edit_organized_detail())
                .toggle(f.organized).dim(dim));
    let studio = f.studio.as_ref().map(|s| preview(&s.name)).unwrap_or_else(|| msg::settings_stash_edit_empty().into());
    let links = FormSection::new(msg::settings_stash_edit_links_section())
        .item(RowId::Links(Link::Studio), RowKind::Nav(SettingsPage::EditLinks(scene, Link::Studio)), RowId::Links(Link::Studio),
            Row::new(msg::settings_stash_edit_studio()).value(studio).chevron(true).dim(dim))
        .item(RowId::Links(Link::Performers), RowKind::Nav(SettingsPage::EditLinks(scene, Link::Performers)), RowId::Links(Link::Performers),
            Row::new(msg::settings_stash_edit_performers()).value(f.performers.len().to_string()).chevron(true).dim(dim))
        .item(RowId::Links(Link::Tags), RowKind::Nav(SettingsPage::EditLinks(scene, Link::Tags)), RowId::Links(Link::Tags),
            Row::new(msg::settings_stash_edit_tags()).value(f.tags.len().to_string()).chevron(true).dim(dim));
    let delete = FormSection::new(msg::settings_stash_edit_delete_section())
        .item(RowId::Delete { with_file: false }, RowKind::Button, RowId::Delete { with_file: false },
            Row::new(msg::settings_stash_edit_delete()).detail(msg::settings_stash_edit_delete_detail()).destructive(true).dim(dim))
        .item(RowId::Delete { with_file: true }, RowKind::Button, RowId::Delete { with_file: true },
            Row::new(msg::settings_stash_edit_delete_files()).detail(msg::settings_stash_edit_delete_files_detail()).destructive(true).dim(dim));
    Form::new().section(details).section(rating).section(links).section(delete)
}

/// Where the scene is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Notice {
    /// Being read.
    Loading,
    Ready,
    /// It could not be read.
    ReadFailed,
    /// The last change could not be saved.
    SaveFailed,
    /// A Delete row was pressed once: the second OK deletes.
    ConfirmDelete { with_file: bool },
    /// The scene could not be deleted.
    DeleteFailed,
}

/// The page's text under its title.
fn copy_of(notice: Notice) -> &'static str {
    match notice {
        Notice::Loading => msg::settings_stash_edit_copy_loading(),
        Notice::Ready => msg::settings_stash_edit_copy(),
        Notice::ReadFailed => msg::settings_stash_edit_copy_read_failed(),
        Notice::SaveFailed => msg::settings_stash_edit_copy_save_failed(),
        Notice::ConfirmDelete { with_file: false } => msg::settings_stash_edit_delete_confirm(),
        Notice::ConfirmDelete { with_file: true } => msg::settings_stash_edit_delete_files_confirm(),
        Notice::DeleteFailed => msg::settings_stash_edit_delete_failed(),
    }
}

/// Run `work` against the current server on a worker; the answer comes back on the receiver.
/// `None` when no worker could be started.
fn spawn<T: Send + 'static>(name: &'static str, work: impl FnOnce(&crate::catalog::Client) -> Result<T, ()> + Send + 'static)
    -> Option<Receiver<Result<T, ()>>> {
    let (reply, answer) = std::sync::mpsc::channel();
    nj_base::task::spawn_small(name, move || {
        let result = crate::catalog::client_opt().ok_or(()).and_then(|client| work(client));
        let _ = reply.send(result);
    }).then_some(answer)
}

/// Drain `rx`: `Some(answer)` once it is there (a dropped worker reads as a failure).
fn poll<T>(rx: &Option<Receiver<Result<T, ()>>>) -> Option<Result<T, ()>> {
    match rx.as_ref()?.try_recv() {
        Ok(answer) => Some(answer),
        Err(TryRecvError::Disconnected) => Some(Err(())),
        Err(TryRecvError::Empty) => None,
    }
}

/// Save `change` to scene `id` on a worker.
fn send_change(id: u64, change: Change) -> Option<Receiver<Result<SceneFields, ()>>> {
    spawn("stash-edit", move |client| edit::save(client, id, &change).map_err(|e| {
        nj_base::eventlog::log(&format!("stash: a scene change was not saved: {}", edit::describe(&e)));
    }))
}

struct State {
    sel: RowKey,
    notice: Notice,
    busy: bool,
    /// The scene's fields, as the rows show them.
    fields: Option<SceneFields>,
}

impl LogicalState for State {
    fn write(&self, w: &mut Canon) {
        let notice = match self.notice {
            Notice::Loading => 0, Notice::Ready => 1, Notice::ReadFailed => 2, Notice::SaveFailed => 3,
            Notice::ConfirmDelete { with_file } => 4 + u8::from(with_file), Notice::DeleteFailed => 6,
        };
        w.u32(self.sel.0).u8(notice).bool(self.busy);
        // Lengths and counts only: a scene's text is the viewer's data, not the app's state.
        if let Some(f) = &self.fields {
            w.u64(f.id).u32(f.title.len() as u32).u32(f.rating100.unwrap_or(u32::MAX)).u32(f.o_counter).bool(f.organized);
        }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("edit-scene sel={} notice={:?} busy={} loaded={}",
            self.sel.0, self.notice, self.busy, self.fields.is_some()));
    }
}

pub(crate) struct EditScenePage {
    entry: EntryId,
    scene: u64,
    form: FormTable<RowId, RowId, SettingsPage>,
    state: State,
    read: Option<Receiver<Result<SceneFields, ()>>>,
    save: Option<Receiver<Result<SceneFields, ()>>>,
    /// A delete on its way to the server.
    delete: Option<Receiver<Result<(), ()>>>,
    /// The scene's name, the page's crumb.
    crumb: String,
}

impl EditScenePage {
    pub(crate) fn new(entry: EntryId, scene: u64) -> Self {
        // Show what is known at once (a reopened editor), and read the scene again regardless.
        let known = edit::current(scene);
        let read = spawn("stash-edit", move |client| edit::read(client, scene).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: a scene could not be read for editing: {}", crate::stash::tasks::describe(&e)));
        }));
        let notice = match (&read, &known) {
            (None, _) => Notice::ReadFailed,
            (Some(_), Some(_)) => Notice::Ready,
            (Some(_), None) => Notice::Loading,
        };
        let mut page = Self {
            entry,
            scene,
            form: FormTable::new(BAND),
            state: State { sel: RowId::Text(TextField::Title).key(), notice, busy: false, fields: known },
            read,
            save: None,
            delete: None,
            crumb: String::new(),
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(edit_form(self.scene, self.state.fields.as_ref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
        self.crumb = self.state.fields.as_ref().map(|f| f.name().to_string()).unwrap_or_default();
    }

    fn view(&self) -> TableScreen<'_> {
        let crumb = if self.crumb.is_empty() { msg::settings_stash_edit_title() } else { self.crumb.as_str() };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(crumb),
            msg::settings_stash_edit_title(), copy_of(self.state.notice)), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Take the scene as Stash now holds it.
    fn take(&mut self, fields: SceneFields) {
        edit::set_current(fields.clone());
        self.state.fields = Some(fields);
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(id) = form_activate(&self.form, key, fx) else { return };
        let Some(fields) = self.state.fields.as_ref().filter(|_| !self.state.busy) else { return };
        let change = match id {
            RowId::Text(field) => {
                fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { scene: self.scene, target: TextTarget::Field(field) }))));
                return;
            }
            // `Nav` rows: the form pushed their page itself.
            RowId::Rating | RowId::Links(_) => return,
            // Deleting asks first: the first OK explains, a second on the same row deletes.
            RowId::Delete { with_file } if self.state.notice != (Notice::ConfirmDelete { with_file }) => {
                self.state.notice = Notice::ConfirmDelete { with_file };
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                return;
            }
            RowId::Delete { with_file } => {
                let scene = self.scene;
                self.delete = spawn("stash-edit", move |client| edit::delete(client, scene, with_file).map_err(|e| {
                    nj_base::eventlog::log(&format!("stash: a scene was not deleted: {}", crate::stash::tasks::describe(&e)));
                }));
                self.state.busy = self.delete.is_some();
                self.state.notice = if self.delete.is_some() { Notice::Ready } else { Notice::DeleteFailed };
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                return;
            }
            RowId::AddO => Change::AddO,
            RowId::RemoveO if fields.o_counter == 0 => return,
            RowId::RemoveO => Change::RemoveO,
            RowId::Organized => Change::Organized(!fields.organized),
        };
        self.save = send_change(self.scene, change);
        if self.save.is_some() {
            self.state.busy = true;
            self.state.notice = Notice::Ready;
        } else {
            self.state.notice = Notice::SaveFailed;
        }
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }

    /// Drain the read and the save, and follow a save made elsewhere (the text editor, the rating
    /// page). `true` when the rows changed.
    fn tick(&mut self) -> bool {
        let mut changed = false;
        if let Some(answer) = poll(&self.read) {
            self.read = None;
            match answer {
                Ok(fields) => { self.take(fields); self.state.notice = Notice::Ready; }
                Err(()) if self.state.fields.is_none() => self.state.notice = Notice::ReadFailed,
                Err(()) => {}
            }
            changed = true;
        }
        if let Some(answer) = poll(&self.save) {
            self.save = None;
            self.state.busy = false;
            match answer {
                Ok(fields) => self.take(fields),
                Err(()) => self.state.notice = Notice::SaveFailed,
            }
            changed = true;
        }
        if let Some(latest) = edit::current(self.scene) {
            if self.state.fields.as_ref() != Some(&latest) && self.save.is_none() {
                self.state.fields = Some(latest);
                self.state.notice = Notice::Ready;
                changed = true;
            }
        }
        if changed {
            self.rebuild();
        }
        changed
    }
}

impl Machine<InnerHost> for EditScenePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                fx.push(Fx::Deliver(
                    MachineId::Instance(InstanceId(0)),
                    Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                        focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                    })),
                ));
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                if self.tick() {
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                // A delete's answer: gone, so the loop closes Settings and leaves its page.
                if let Some(answer) = poll(&self.delete) {
                    self.delete = None;
                    self.state.busy = false;
                    match answer {
                        Ok(()) => fx.push(Fx::App(AppFx::Loop(LoopReq::SceneDeleted(self.scene)))),
                        Err(()) => self.state.notice = Notice::DeleteFailed,
                    }
                    self.rebuild();
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    // Moving off a Delete row takes its question back.
                    if key != self.state.sel && matches!(self.state.notice, Notice::ConfirmDelete { .. }) {
                        self.state.notice = Notice::Ready;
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

crate::focusable_via_view!(EditScenePage, InnerHost, view);

impl Screen<InnerHost> for EditScenePage {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_edit_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

/// The rating page's rows: one per [`edit::RATINGS`] choice, the current one checked.
fn rating_form(current: Option<Option<u32>>, busy: bool) -> Form<Choice, Choice, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, rating) in edit::RATINGS.iter().enumerate() {
        let checked = current.is_some_and(|c| nearest_half_star(c) == *rating);
        section = section.item(Choice(i), RowKind::Choice, Choice(i), Row::new(rating_text(*rating)).checked(checked).dim(busy));
    }
    Form::new().section(section)
}

/// A rating as the nearest of [`edit::RATINGS`] (Stash's web interface can set any whole number).
fn nearest_half_star(rating100: Option<u32>) -> Option<u32> {
    rating100.map(|r| (r.min(100) + 5) / 10 * 10)
}

/// One of the rating page's rows: a position in [`edit::RATINGS`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Choice(usize);

impl FormId for Choice {
    fn key(&self) -> RowKey { RowKey(self.0 as u32) }
}

struct RatingState {
    sel: RowKey,
    busy: bool,
    failed: bool,
}

impl LogicalState for RatingState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.busy).bool(self.failed);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("edit-rating sel={} busy={} failed={}", self.sel.0, self.busy, self.failed));
    }
}

/// **Rating**: the scene's rating, chosen from no rating and the half stars. Choosing saves it and
/// returns to the editor.
pub(crate) struct EditRatingPage {
    entry: EntryId,
    scene: u64,
    form: FormTable<Choice, Choice, SettingsPage>,
    state: RatingState,
    save: Option<Receiver<Result<SceneFields, ()>>>,
    /// The cursor was put on the current rating. Done on the first tick: a pushed page is entered
    /// on its first row by the Settings stack after it mounts (`settings::RouteSurface`).
    seated: bool,
}

impl EditRatingPage {
    pub(crate) fn new(entry: EntryId, scene: u64) -> Self {
        let mut page = Self {
            entry,
            scene,
            form: FormTable::new(BAND),
            state: RatingState { sel: RowKey(0), busy: false, failed: false },
            save: None,
            seated: false,
        };
        // Open on the current rating: the first build keeps that row selected.
        let current = edit::current(scene).map(|f| f.rating100);
        let open_on = edit::RATINGS.iter().position(|r| current.is_some_and(|c| nearest_half_star(c) == *r)).unwrap_or(0);
        page.state.sel = RowKey(open_on as u32);
        page.rebuild_keeping(Some(Choice(open_on)));
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.rebuild_keeping(keep);
    }

    /// Rebuild the rows with `keep` selected (the first row when `None` or gone).
    fn rebuild_keeping(&mut self, keep: Option<Choice>) {
        self.form.table.compact = false;
        self.form.set(rating_form(edit::current(self.scene).map(|f| f.rating100), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed { msg::settings_stash_edit_copy_save_failed() } else { "" };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_edit_title()),
            msg::settings_stash_edit_rating(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for EditRatingPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                fx.push(Fx::Deliver(
                    MachineId::Instance(InstanceId(0)),
                    Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                        focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                    })),
                ));
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                if !self.seated {
                    self.seated = true;
                    fx.push(Fx::Deliver(
                        MachineId::Instance(InstanceId(0)),
                        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                            focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                        })),
                    ));
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        // Saved: back to the editor, which follows `edit::current`.
                        Ok(fields) => {
                            edit::set_current(fields);
                            fx.push(Fx::Nav(NavOp::Pop));
                        }
                        Err(()) => self.state.failed = true,
                    }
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
                let Some(Choice(i)) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                self.save = send_change(self.scene, Change::Rating(edit::RATINGS[i]));
                self.state.busy = self.save.is_some();
                self.state.failed = self.save.is_none();
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(EditRatingPage, InnerHost, view);

impl Screen<InnerHost> for EditRatingPage {
    fn name(&self) -> &'static str { RATING_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_edit_title())) }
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

    fn scene() -> SceneFields {
        SceneFields { id: 7, title: "Walk".into(), date: "2024-05-01".into(), rating100: Some(70), o_counter: 2, organized: true, ..Default::default() }
    }

    #[test]
    fn a_long_value_is_shortened_to_one_line_and_an_empty_one_says_so() {
        assert_eq!(preview(""), msg::settings_stash_edit_empty());
        assert_eq!(preview("  a\n b  "), "a b");
        let long = "word ".repeat(20);
        let p = preview(&long);
        assert!(p.ends_with('…') && p.chars().count() <= VALUE_CHARS, "{p:?}");
    }

    #[test]
    fn the_editor_lists_every_field_and_the_rating_row_pushes_its_page() {
        let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
        form.set(edit_form(7, Some(&scene()), false), None);
        let keys: Vec<u32> = (0..20).filter_map(|i| form.key_at(i)).map(|k| k.0).collect();
        assert_eq!(keys, (0..=13).collect::<Vec<u32>>());
        let rows = form.table.sections.iter().flat_map(|s| s.rows.iter()).map(|r| r.label.clone()).collect::<Vec<_>>();
        assert!(rows.contains(&msg::settings_stash_edit_rating().to_string()));
    }

    #[test]
    fn the_rating_page_checks_the_nearest_half_star() {
        let checked = |r: Option<u32>| -> Vec<usize> {
            let mut form = FormTable::<Choice, Choice, SettingsPage>::new(BAND);
            form.set(rating_form(Some(r), false), None);
            form.table.sections.iter().flat_map(|s| s.rows.iter()).enumerate().filter(|(_, row)| row.checked).map(|(i, _)| i).collect()
        };
        assert_eq!(checked(None), [0]);
        assert_eq!(checked(Some(70)), [7]);
        assert_eq!(checked(Some(73)), [7], "73 rounds to 3.5 stars");
    }

    /// Every row of both pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let long = SceneFields { title: "A very long scene title that goes on".into(), details: "x".repeat(400), o_counter: 1234, ..scene() };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for fields in [None, Some(&long)] {
                let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(edit_form(7, fields, false), None);
                out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} edit scene", language.tag())));
            }
            let mut form = FormTable::<Choice, Choice, SettingsPage>::new(BAND);
            form.table.compact = false;
            form.set(rating_form(None, false), None);
            out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} edit rating", language.tag())));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}

#[cfg(test)]
mod open_tests {
    use super::*;

    #[test]
    fn the_rating_page_opens_on_the_current_rating() {
        let _guard = nj_base::testlock::serial();
        edit::set_current(SceneFields { id: 77, rating100: Some(70), ..Default::default() });
        let page = EditRatingPage::new(EntryId(1), 77);
        assert_eq!(page.state.sel, RowKey(7));
        assert_eq!(page.form.table.sel, 7, "the selected row is the checked one");
    }
}

/// A row of a links page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LinkRow {
    /// *Add a performer / Add a tag / Choose a studio*: type a name to look for.
    Add,
    /// *No studio*.
    Clear,
    /// A linked performer or tag: OK unlinks it.
    Item(u64),
}

impl FormId for LinkRow {
    fn key(&self) -> RowKey {
        RowKey(match self {
            LinkRow::Add => 0,
            LinkRow::Clear => 1,
            // Stash ids are row numbers; past the two fixed rows, by identity.
            LinkRow::Item(id) => (*id as u32).saturating_add(2),
        })
    }
}

/// A link kind's page title.
fn links_title(link: Link) -> &'static str {
    match link {
        Link::Studio => msg::settings_stash_edit_studio(),
        Link::Performers => msg::settings_stash_edit_performers(),
        Link::Tags => msg::settings_stash_edit_tags(),
    }
}

/// A links page's rows: the row that looks for more, then *No studio* or the linked names.
fn links_form(link: Link, fields: Option<&SceneFields>, busy: bool) -> Form<LinkRow, LinkRow, SettingsPage> {
    let dim = busy || fields.is_none();
    let empty = SceneFields::default();
    let f = fields.unwrap_or(&empty);
    let add = match link {
        Link::Studio => msg::settings_stash_edit_choose_studio(),
        Link::Performers => msg::settings_stash_edit_add_performer(),
        Link::Tags => msg::settings_stash_edit_add_tag(),
    };
    let mut add_row = Row::new(add).dim(dim);
    if let (Link::Studio, Some(studio)) = (link, &f.studio) {
        add_row = add_row.value(preview(&studio.name));
    }
    let mut section = FormSection::new("").item(LinkRow::Add, RowKind::Button, LinkRow::Add, add_row);
    match link {
        Link::Studio => {
            section = section.item_if(f.studio.is_some(), LinkRow::Clear, RowKind::Button, LinkRow::Clear,
                Row::new(msg::settings_stash_edit_no_studio()).dim(dim));
        }
        Link::Performers | Link::Tags => {
            let items = if link == Link::Performers { &f.performers } else { &f.tags };
            for item in items {
                section = section.item(LinkRow::Item(item.id), RowKind::Button, LinkRow::Item(item.id), Row::new(&item.name).dim(dim));
            }
        }
    }
    Form::new().section(section)
}

struct LinksState {
    sel: RowKey,
    busy: bool,
    failed: bool,
}

impl LogicalState for LinksState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.busy).bool(self.failed);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("edit-links sel={} busy={} failed={}", self.sel.0, self.busy, self.failed));
    }
}

/// **Studio / Performers / Tags** of a scene: its studio (choose one, or none), or its performers
/// or tags (OK on one unlinks it). The first row asks for a name in the text editor; once one is
/// typed, the page pushes [`PickLinkPage`] with what Stash has of it.
pub(crate) struct EditLinksPage {
    entry: EntryId,
    scene: u64,
    link: Link,
    form: FormTable<LinkRow, LinkRow, SettingsPage>,
    state: LinksState,
    fields: Option<SceneFields>,
    save: Option<Receiver<Result<SceneFields, ()>>>,
}

impl EditLinksPage {
    pub(crate) fn new(entry: EntryId, scene: u64, link: Link) -> Self {
        let mut page = Self {
            entry,
            scene,
            link,
            form: FormTable::new(BAND),
            state: LinksState { sel: LinkRow::Add.key(), busy: false, failed: false },
            fields: edit::current(scene),
            save: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(links_form(self.link, self.fields.as_ref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed {
            msg::settings_stash_edit_copy_save_failed()
        } else if self.link == Link::Studio {
            msg::settings_stash_edit_links_copy_studio()
        } else {
            msg::settings_stash_edit_links_copy()
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_edit_title()),
            links_title(self.link), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy || self.fields.is_none() {
            return;
        }
        let change = match row {
            LinkRow::Add => {
                fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { scene: self.scene, target: TextTarget::Find(self.link) }))));
                return;
            }
            LinkRow::Clear => Change::SetStudio(None),
            LinkRow::Item(id) => Change::RemoveLink(self.link, id),
        };
        self.save = send_change(self.scene, change);
        self.state.busy = self.save.is_some();
        self.state.failed = self.save.is_none();
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for EditLinksPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                fx.push(Fx::Deliver(
                    MachineId::Instance(InstanceId(0)),
                    Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                        focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                    })),
                ));
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(fields) => { edit::set_current(fields); self.state.failed = false; }
                        Err(()) => self.state.failed = true,
                    }
                    changed = true;
                }
                // Follow the scene as the results page or the editor saved it.
                let latest = edit::current(self.scene);
                if latest.is_some() && latest != self.fields && self.save.is_none() {
                    self.fields = latest;
                    changed = true;
                }
                // A name was typed: show what Stash has of it.
                if let Some(query) = edit::take_query(self.scene, self.link) {
                    edit::set_pick(self.scene, self.link, query);
                    fx.push(Fx::Nav(NavOp::Push(SettingsPage::PickLink(self.scene, self.link))));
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
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(EditLinksPage, InnerHost, view);

impl Screen<InnerHost> for EditLinksPage {
    fn name(&self) -> &'static str { LINKS_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_edit_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

/// The links page's heartbeat word.
pub(crate) const LINKS_NAME: &str = "edit-links";
/// The results page's heartbeat word.
pub(crate) const PICK_NAME: &str = "pick-link";

/// A row of the results page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PickRow {
    /// *Create “name”*, when Stash has nothing of exactly that name.
    Create,
    /// A studio, performer or tag Stash found.
    Found(u64),
}

impl FormId for PickRow {
    fn key(&self) -> RowKey {
        RowKey(match self {
            PickRow::Create => 0,
            PickRow::Found(id) => (*id as u32).saturating_add(1),
        })
    }
}

/// Where the search is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PickNotice { Searching, Found, Nothing, Failed, SaveFailed }

/// The results page's rows: *Create* first when it applies, then what Stash found, the ones
/// already linked checked.
fn pick_form(query: &str, found: &[Named], linked: &[u64], busy: bool) -> Form<PickRow, PickRow, SettingsPage> {
    let mut section = FormSection::new("");
    if !query.trim().is_empty() && !edit::has_exact(found, query) {
        section = section.item(PickRow::Create, RowKind::Button, PickRow::Create,
            Row::new(msg::settings_stash_edit_create(query.trim())).dim(busy));
    }
    for n in found {
        section = section.item(PickRow::Found(n.id), RowKind::Choice, PickRow::Found(n.id),
            Row::new(&n.name).checked(linked.contains(&n.id)).dim(busy));
    }
    Form::new().section(section)
}

struct PickState {
    sel: RowKey,
    notice: PickNotice,
    busy: bool,
}

impl LogicalState for PickState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("pick-link sel={} notice={:?} busy={}", self.sel.0, self.notice, self.busy));
    }
}

/// **What Stash has of a typed name**, for a scene's studio, performers or tags. OK links the one
/// chosen (for a studio, makes it the scene's studio) and goes back; *Create “name”* first makes
/// it in Stash, name only.
pub(crate) struct PickLinkPage {
    entry: EntryId,
    scene: u64,
    link: Link,
    query: String,
    found: Vec<Named>,
    form: FormTable<PickRow, PickRow, SettingsPage>,
    state: PickState,
    search: Option<Receiver<Result<Vec<Named>, ()>>>,
    save: Option<Receiver<Result<SceneFields, ()>>>,
}

impl PickLinkPage {
    pub(crate) fn new(entry: EntryId, scene: u64, link: Link) -> Self {
        let query = edit::pick(scene, link).unwrap_or_default();
        let q = query.clone();
        let search = spawn("stash-find", move |client| edit::search(client, link, &q).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: a search for a scene's link failed: {}", crate::stash::tasks::describe(&e)));
        }));
        let notice = if search.is_some() { PickNotice::Searching } else { PickNotice::Failed };
        let mut page = Self {
            entry, scene, link, query, found: Vec::new(),
            form: FormTable::new(BAND),
            state: PickState { sel: PickRow::Create.key(), notice, busy: false },
            search,
            save: None,
        };
        page.rebuild();
        page
    }

    /// The ids of what the scene links to now, of this page's kind.
    fn linked(&self) -> Vec<u64> {
        let f = edit::current(self.scene).unwrap_or_default();
        match self.link {
            Link::Studio => f.studio.map(|s| s.id).into_iter().collect(),
            Link::Performers => f.performers.iter().map(|p| p.id).collect(),
            Link::Tags => f.tags.iter().map(|t| t.id).collect(),
        }
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        let searching = self.search.is_some();
        let rows = if searching { pick_form("", &[], &[], true) } else { pick_form(&self.query, &self.found, &self.linked(), self.state.busy) };
        self.form.set(rows, keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            PickNotice::Searching => msg::settings_stash_edit_pick_searching(),
            PickNotice::Found => msg::settings_stash_edit_pick_copy(),
            PickNotice::Nothing => msg::settings_stash_edit_pick_nothing(),
            PickNotice::Failed => msg::settings_stash_edit_pick_failed(),
            PickNotice::SaveFailed => msg::settings_stash_edit_copy_save_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(links_title(self.link)),
            &self.query, copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy || self.search.is_some() {
            return;
        }
        let (scene, link, name) = (self.scene, self.link, self.query.trim().to_string());
        let id = match row {
            PickRow::Found(id) if self.linked().contains(&id) => {
                // Already linked: nothing to change.
                fx.push(Fx::Nav(NavOp::Pop));
                return;
            }
            PickRow::Found(id) => Some(id),
            PickRow::Create => None,
        };
        self.save = spawn("stash-edit", move |client| {
            let id = match id {
                Some(id) => id,
                None => edit::create(client, link, &name).map_err(|e| {
                    nj_base::eventlog::log(&format!("stash: a new studio, performer or tag was not made: {}", crate::stash::tasks::describe(&e)));
                })?.id,
            };
            edit::save(client, scene, &Change::AddLink(link, id)).map_err(|e| {
                nj_base::eventlog::log(&format!("stash: a scene's link was not saved: {}", edit::describe(&e)));
            })
        });
        self.state.busy = self.save.is_some();
        if self.save.is_none() {
            self.state.notice = PickNotice::SaveFailed;
        }
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for PickLinkPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.search) {
                    self.search = None;
                    match answer {
                        Ok(found) => {
                            self.state.notice = if found.is_empty() { PickNotice::Nothing } else { PickNotice::Found };
                            self.found = found;
                        }
                        Err(()) => self.state.notice = PickNotice::Failed,
                    }
                    changed = true;
                    self.rebuild();
                    // Seat the cursor on the first row now that there are rows.
                    let first = self.form.key_at(0).map_or(0, |k| k.0);
                    fx.push(Fx::Deliver(
                        MachineId::Instance(InstanceId(0)),
                        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                            focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: first }),
                        })),
                    ));
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        // Linked: back to the links page, which follows `edit::current`.
                        Ok(fields) => {
                            edit::set_current(fields);
                            fx.push(Fx::Nav(NavOp::Pop));
                        }
                        Err(()) => self.state.notice = PickNotice::SaveFailed,
                    }
                    changed = true;
                    self.rebuild();
                }
                if changed {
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
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(PickLinkPage, InnerHost, view);

impl Screen<InnerHost> for PickLinkPage {
    fn name(&self) -> &'static str { PICK_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(links_title(self.link))) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    fn named(id: u64, name: &str) -> Named { Named { id, name: name.into() } }

    #[test]
    fn a_links_page_lists_the_linked_names_after_its_add_row() {
        let f = SceneFields { id: 1, tags: vec![named(9, "Night"), named(3, "City")], studio: Some(named(4, "Acme")), ..Default::default() };
        let keys = |link| -> Vec<u32> {
            let mut form = FormTable::<LinkRow, LinkRow, SettingsPage>::new(BAND);
            form.set(links_form(link, Some(&f), false), None);
            (0..10).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
        };
        assert_eq!(keys(Link::Tags), [0, 11, 5]);
        assert_eq!(keys(Link::Studio), [0, 1], "a set studio can be cleared");
        assert_eq!(keys(Link::Performers), [0]);
    }

    #[test]
    fn create_is_offered_only_when_nothing_has_exactly_that_name() {
        let count = |query: &str, found: &[Named]| {
            let mut form = FormTable::<PickRow, PickRow, SettingsPage>::new(BAND);
            form.set(pick_form(query, found, &[], false), None);
            (0..10).filter_map(|i| form.key_at(i)).map(|k| k.0).collect::<Vec<_>>()
        };
        assert_eq!(count("nig", &[named(9, "Night")]), [0, 10]);
        assert_eq!(count("night", &[named(9, "Night")]), [10], "an exact match needs no creating");
        assert_eq!(count("zebra", &[]), [0]);
    }

    /// The links and results pages' rows fit their column in every language.
    #[test]
    fn every_links_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let f = SceneFields { id: 1, studio: Some(named(4, "Acme")), ..Default::default() };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for link in [Link::Studio, Link::Performers, Link::Tags] {
                let mut form = FormTable::<LinkRow, LinkRow, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(links_form(link, Some(&f), false), None);
                out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} links", language.tag())));
            }
            let mut form = FormTable::<PickRow, PickRow, SettingsPage>::new(BAND);
            form.table.compact = false;
            form.set(pick_form("A fairly long name", &[], &[], false), None);
            out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} pick", language.tag())));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
