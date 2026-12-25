//! **Edit scene**, pages of the Settings stack: a Stash scene's editor, opened by the Edit disc on
//! the scene's page (the loop presents Settings rooted at [`SettingsPage::EditScene`]).
//!
//! [`EditItemPage`] lists what can be changed (`stash::edit`): the details, each typed on the TV's
//! keyboard in the text editor (`screens::text_edit`, asked for with `LoopReq::EditText`), the
//! rating (its own page, [`EditRatingPage`]), the O-count, Organized, and the scene's studio,
//! performers and tags ([`EditLinksPage`], which finds more by name through [`PickLinkPage`]) and
//! its markers ([`EditMarkersPage`], each one or a new one on [`EditMarkerPage`]). It also deletes
//! the scene, with or without its file, after a second OK. Every change is saved to
//! Stash at once, as in Stash for webOS; there is no Save step.
//!
//! The pages never block the frame: reading the scene and saving a change run on worker threads
//! and hand back the scene as Stash now holds it, which the page shows (and keeps as
//! `stash::edit::current`, where the text editor and the rating page read it). After a save, the
//! loop asks the scene's own page to read it again (`stash::edit::take_refresh`).
use std::borrow::Cow;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::stash::edit::{self, Change, Find, Item, ItemFields, ItemKind, Link, MarkerField, Named, TextField};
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
enum RowId { Text(TextField), Rating, AddO, RemoveO, Organized, Favourite, Gender, Links(Link), Markers, Scrape, Delete { with_file: bool } }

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
            RowId::Markers => 14,
            RowId::Text(TextField::Photographer) => 15,
            RowId::Text(TextField::Aliases) => 16,
            RowId::Text(TextField::Disambiguation) => 17,
            RowId::Text(TextField::DeathDate) => 18,
            RowId::Text(TextField::Country) => 19,
            RowId::Text(TextField::Height) => 20,
            RowId::Favourite => 21,
            RowId::Gender => 22,
            RowId::Scrape => 23,
        })
    }
}

/// A text field's row label (a group's title is its name).
pub(crate) fn label_of(field: TextField, kind: ItemKind) -> &'static str {
    match field {
        TextField::Title if !matches!(kind, ItemKind::Scene | ItemKind::Gallery) => msg::settings_stash_edit_name(),
        TextField::Title => msg::settings_stash_edit_title_field(),
        TextField::Date if kind == ItemKind::Performer => msg::settings_stash_edit_birth_date(),
        TextField::Date => msg::settings_stash_edit_date(),
        TextField::DeathDate => msg::settings_stash_edit_death_date(),
        TextField::Disambiguation => msg::settings_stash_edit_disambiguation(),
        TextField::Country => msg::settings_stash_edit_country(),
        TextField::Height => msg::settings_stash_edit_height(),
        TextField::Code => msg::settings_stash_edit_code(),
        TextField::Director => msg::settings_stash_edit_director(),
        TextField::Photographer => msg::settings_stash_edit_photographer(),
        TextField::Aliases => msg::settings_stash_edit_aliases(),
        TextField::Details => msg::settings_stash_edit_description(),
    }
}

/// The editor's title for a kind of item: *Edit scene*, *Edit gallery*, *Edit group*.
fn editor_title(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Scene => msg::settings_stash_edit_title(),
        ItemKind::Gallery => msg::settings_stash_edit_title_gallery(),
        ItemKind::Group => msg::settings_stash_edit_title_group(),
        ItemKind::Performer => msg::settings_stash_edit_title_performer(),
        ItemKind::Studio => msg::settings_stash_edit_title_studio(),
        ItemKind::Tag => msg::settings_stash_edit_title_tag(),
    }
}

/// A performer's gender as a row shows it.
fn gender_text(gender: Option<&str>) -> &'static str {
    match gender {
        Some("FEMALE") => msg::settings_stash_edit_gender_female(),
        Some("MALE") => msg::settings_stash_edit_gender_male(),
        Some("TRANSGENDER_FEMALE") => msg::settings_stash_edit_gender_trans_female(),
        Some("TRANSGENDER_MALE") => msg::settings_stash_edit_gender_trans_male(),
        Some("INTERSEX") => msg::settings_stash_edit_gender_intersex(),
        Some("NON_BINARY") => msg::settings_stash_edit_gender_non_binary(),
        _ => msg::settings_stash_edit_empty(),
    }
}

/// The editor's rows from plain inputs: the item (its kind picks the rows: a gallery has no
/// O-count or markers, a group no performers, Organized or files), its fields (`None` while they
/// are read), and whether a change is on its way (every row dims).
fn edit_form(item: Item, fields: Option<&ItemFields>, busy: bool) -> Form<RowId, RowId, SettingsPage> {
    let dim = busy || fields.is_none();
    let empty = ItemFields::default();
    let f = fields.unwrap_or(&empty);
    let (scene, kind) = (item.kind == ItemKind::Scene, item.kind);
    let mut details = FormSection::new(msg::settings_stash_edit_details_section());
    for &field in TextField::of(item.kind) {
        let mut row = Row::new(label_of(field, item.kind)).value(preview(f.text(field))).dim(dim);
        if matches!(field, TextField::Date | TextField::DeathDate) {
            row = row.detail(msg::settings_stash_edit_date_detail());
        }
        details = details.item(RowId::Text(field), RowKind::Button, RowId::Text(field), row);
    }
    // A performer's gender sits with the details.
    details = details.item_if(kind == ItemKind::Performer, RowId::Gender, RowKind::Nav(SettingsPage::EditGender(item)), RowId::Gender,
        Row::new(msg::settings_stash_edit_gender()).value(gender_text(f.gender.as_deref())).chevron(true).dim(dim));
    // A tag has no rating: its Favourite row goes without the heading.
    let rating = FormSection::new(if kind.rated() { msg::settings_stash_edit_rating_section() } else { "" })
        .item_if(kind.rated(), RowId::Rating, RowKind::Nav(SettingsPage::EditRating(item)), RowId::Rating,
            Row::new(msg::settings_stash_edit_rating()).value(rating_text(f.rating100)).chevron(true).dim(dim))
        .item_if(scene, RowId::AddO, RowKind::Button, RowId::AddO,
            Row::new(msg::settings_stash_edit_o_count()).detail(msg::settings_stash_edit_o_count_detail())
                .value(f.o_counter.to_string()).dim(dim))
        .item_if(scene, RowId::RemoveO, RowKind::Button, RowId::RemoveO,
            Row::new(msg::settings_stash_edit_o_remove()).dim(dim || f.o_counter == 0))
        .item_if(kind.favourable(), RowId::Favourite, RowKind::Toggle, RowId::Favourite,
            Row::new(msg::settings_stash_edit_favourite()).toggle(f.favorite).dim(dim))
        .item_if(kind.organizable(), RowId::Organized, RowKind::Toggle, RowId::Organized,
            Row::new(msg::settings_stash_edit_organized()).detail(msg::settings_stash_edit_organized_detail())
                .toggle(f.organized).dim(dim));
    let studio = f.studio.as_ref().map(|s| preview(&s.name)).unwrap_or_else(|| msg::settings_stash_edit_empty().into());
    let studio_label = if kind == ItemKind::Studio { msg::settings_stash_edit_parent_studio() } else { msg::settings_stash_edit_studio() };
    let links = FormSection::new(msg::settings_stash_edit_links_section())
        .item_if(kind.has_studio(), RowId::Links(Link::Studio), RowKind::Nav(SettingsPage::EditLinks(item, Link::Studio)), RowId::Links(Link::Studio),
            Row::new(studio_label).value(studio).chevron(true).dim(dim))
        .item_if(kind.has_performers(), RowId::Links(Link::Performers), RowKind::Nav(SettingsPage::EditLinks(item, Link::Performers)), RowId::Links(Link::Performers),
            Row::new(msg::settings_stash_edit_performers()).value(f.performers.len().to_string()).chevron(true).dim(dim))
        .item_if(kind.has_tags(), RowId::Links(Link::Tags), RowKind::Nav(SettingsPage::EditLinks(item, Link::Tags)), RowId::Links(Link::Tags),
            Row::new(msg::settings_stash_edit_tags()).value(f.tags.len().to_string()).chevron(true).dim(dim))
        .item_if(scene, RowId::Markers, RowKind::Nav(SettingsPage::EditMarkers(item)), RowId::Markers,
            Row::new(msg::settings_stash_edit_markers()).value(f.markers.len().to_string()).chevron(true).dim(dim));
    let (delete_label, delete_detail, files_label) = match item.kind {
        ItemKind::Scene => (msg::settings_stash_edit_delete(), msg::settings_stash_edit_delete_detail(), msg::settings_stash_edit_delete_files()),
        ItemKind::Gallery => (msg::settings_stash_edit_delete_gallery(), msg::settings_stash_edit_delete_detail(), msg::settings_stash_edit_delete_gallery_files()),
        ItemKind::Group => (msg::settings_stash_edit_delete_group(), msg::settings_stash_edit_delete_group_detail(), ""),
        ItemKind::Performer => (msg::settings_stash_edit_delete_performer(), msg::settings_stash_edit_delete_group_detail(), ""),
        ItemKind::Studio => (msg::settings_stash_edit_delete_studio(), msg::settings_stash_edit_delete_group_detail(), ""),
        ItemKind::Tag => (msg::settings_stash_edit_delete_tag(), msg::settings_stash_edit_delete_group_detail(), ""),
    };
    let delete = FormSection::new(msg::settings_stash_edit_delete_section())
        .item(RowId::Delete { with_file: false }, RowKind::Button, RowId::Delete { with_file: false },
            Row::new(delete_label).detail(delete_detail).destructive(true).dim(dim))
        .item_if(kind.has_files(), RowId::Delete { with_file: true }, RowKind::Button, RowId::Delete { with_file: true },
            Row::new(files_label).detail(msg::settings_stash_edit_delete_files_detail()).destructive(true).dim(dim));
    let rating = rating.visible(kind.rated() || kind.favourable() || kind.organizable());
    let links = links.visible(kind.has_studio() || kind.has_tags());
    // Scraping first: it fills in many of the rows below at once.
    let scrape = FormSection::new("").visible(crate::stash::scrape::scrapable(kind))
        .item(RowId::Scrape, RowKind::Nav(SettingsPage::Scrape(item)), RowId::Scrape,
            Row::new(msg::settings_stash_edit_scrape()).detail(msg::settings_stash_edit_scrape_detail()).chevron(true).dim(dim));
    Form::new().section(scrape).section(details).section(rating).section(links).section(delete)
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
fn copy_of(notice: Notice, kind: ItemKind) -> &'static str {
    match (notice, kind) {
        (Notice::ConfirmDelete { with_file: false }, ItemKind::Gallery) => return msg::settings_stash_edit_delete_gallery_confirm(),
        (Notice::ConfirmDelete { with_file: true }, ItemKind::Gallery) => return msg::settings_stash_edit_delete_gallery_files_confirm(),
        (Notice::ConfirmDelete { .. }, ItemKind::Group) => return msg::settings_stash_edit_delete_group_confirm(),
        (Notice::ConfirmDelete { .. }, ItemKind::Performer | ItemKind::Studio | ItemKind::Tag) => return msg::settings_stash_edit_delete_item_confirm(),
        _ => {}
    }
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
pub(super) fn spawn<T: Send + 'static>(name: &'static str, work: impl FnOnce(&crate::catalog::Client) -> Result<T, ()> + Send + 'static)
    -> Option<Receiver<Result<T, ()>>> {
    let (reply, answer) = std::sync::mpsc::channel();
    nj_base::task::spawn_small(name, move || {
        let result = crate::catalog::client_opt().ok_or(()).and_then(|client| work(client));
        let _ = reply.send(result);
    }).then_some(answer)
}

/// Drain `rx`: `Some(answer)` once it is there (a dropped worker reads as a failure).
pub(super) fn poll<T>(rx: &Option<Receiver<Result<T, ()>>>) -> Option<Result<T, ()>> {
    match rx.as_ref()?.try_recv() {
        Ok(answer) => Some(answer),
        Err(TryRecvError::Disconnected) => Some(Err(())),
        Err(TryRecvError::Empty) => None,
    }
}

/// Save `change` to scene `id` on a worker.
fn send_change(id: Item, change: Change) -> Option<Receiver<Result<ItemFields, ()>>> {
    spawn("stash-edit", move |client| edit::save(client, id, &change).map_err(|e| {
        nj_base::eventlog::log(&format!("stash: a scene change was not saved: {}", edit::describe(&e)));
    }))
}

struct State {
    sel: RowKey,
    notice: Notice,
    busy: bool,
    /// The scene's fields, as the rows show them.
    fields: Option<ItemFields>,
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

pub(crate) struct EditItemPage {
    entry: EntryId,
    item: Item,
    form: FormTable<RowId, RowId, SettingsPage>,
    state: State,
    read: Option<Receiver<Result<ItemFields, ()>>>,
    save: Option<Receiver<Result<ItemFields, ()>>>,
    /// A delete on its way to the server.
    delete: Option<Receiver<Result<(), ()>>>,
    /// The scene's name, the page's crumb.
    crumb: String,
}

impl EditItemPage {
    pub(crate) fn new(entry: EntryId, item: Item) -> Self {
        // Show what is known at once (a reopened editor), and read the scene again regardless.
        let known = edit::current(item);
        let read = spawn("stash-edit", move |client| edit::read(client, item).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: a scene could not be read for editing: {}", crate::stash::tasks::describe(&e)));
        }));
        let notice = match (&read, &known) {
            (None, _) => Notice::ReadFailed,
            (Some(_), Some(_)) => Notice::Ready,
            (Some(_), None) => Notice::Loading,
        };
        let mut page = Self {
            entry,
            item,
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
        self.form.set(edit_form(self.item, self.state.fields.as_ref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
        self.crumb = self.state.fields.as_ref().map(|f| f.name().to_string()).unwrap_or_default();
    }

    fn view(&self) -> TableScreen<'_> {
        let crumb = if self.crumb.is_empty() { editor_title(self.item.kind) } else { self.crumb.as_str() };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(crumb),
            editor_title(self.item.kind), copy_of(self.state.notice, self.item.kind)), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Take the scene as Stash now holds it.
    fn take(&mut self, fields: ItemFields) {
        edit::set_current(fields.clone());
        self.state.fields = Some(fields);
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(id) = form_activate(&self.form, key, fx) else { return };
        let Some(fields) = self.state.fields.as_ref().filter(|_| !self.state.busy) else { return };
        let change = match id {
            RowId::Text(field) => {
                fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { item: self.item, target: TextTarget::Field(field) }))));
                return;
            }
            // `Nav` rows: the form pushed their page itself.
            RowId::Rating | RowId::Links(_) | RowId::Markers | RowId::Scrape => return,
            // Deleting asks first: the first OK explains, a second on the same row deletes.
            RowId::Delete { with_file } if self.state.notice != (Notice::ConfirmDelete { with_file }) => {
                self.state.notice = Notice::ConfirmDelete { with_file };
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                return;
            }
            RowId::Delete { with_file } => {
                let item = self.item;
                self.delete = spawn("stash-edit", move |client| edit::delete(client, item, with_file).map_err(|e| {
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
            RowId::Favourite => Change::Favourite(!fields.favorite),
            RowId::Gender => return,
        };
        self.save = send_change(self.item, change);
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
        if let Some(latest) = edit::current(self.item) {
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

impl Machine<InnerHost> for EditItemPage {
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
                        Ok(()) => fx.push(Fx::App(AppFx::Loop(LoopReq::ItemDeleted(self.item)))),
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

crate::focusable_via_view!(EditItemPage, InnerHost, view);

impl Screen<InnerHost> for EditItemPage {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(editor_title(self.item.kind))) }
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
    item: Item,
    form: FormTable<Choice, Choice, SettingsPage>,
    state: RatingState,
    save: Option<Receiver<Result<ItemFields, ()>>>,
    /// The cursor was put on the current rating. Done on the first tick: a pushed page is entered
    /// on its first row by the Settings stack after it mounts (`settings::RouteSurface`).
    seated: bool,
}

impl EditRatingPage {
    pub(crate) fn new(entry: EntryId, item: Item) -> Self {
        let mut page = Self {
            entry,
            item,
            form: FormTable::new(BAND),
            state: RatingState { sel: RowKey(0), busy: false, failed: false },
            save: None,
            seated: false,
        };
        // Open on the current rating: the first build keeps that row selected.
        let current = edit::current(item).map(|f| f.rating100);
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
        self.form.set(rating_form(edit::current(self.item).map(|f| f.rating100), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed { msg::settings_stash_edit_copy_save_failed() } else { "" };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(editor_title(self.item.kind)),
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
                self.save = send_change(self.item, Change::Rating(edit::RATINGS[i]));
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
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(editor_title(self.item.kind))) }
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

    fn item() -> ItemFields {
        ItemFields { id: 7, title: "Walk".into(), date: "2024-05-01".into(), rating100: Some(70), o_counter: 2, organized: true, ..Default::default() }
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
        form.set(edit_form(Item::scene(7), Some(&item()), false), None);
        let keys: Vec<u32> = (0..20).filter_map(|i| form.key_at(i)).map(|k| k.0).collect();
        // Scrape (23) comes first: it fills in many rows at once.
        assert_eq!(keys, [23, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 14, 12, 13]);
        let rows = form.table.sections.iter().flat_map(|s| s.rows.iter()).map(|r| r.label.clone()).collect::<Vec<_>>();
        assert!(rows.contains(&msg::settings_stash_edit_rating().to_string()));
    }

    #[test]
    fn each_kind_gets_its_own_rows() {
        let keys = |item: Item| -> Vec<u32> {
            let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
            form.set(edit_form(item, Some(&super::tests::item()), false), None);
            (0..30).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
        };
        // A gallery: a photographer, no O-count, no markers, and both deletes.
        assert_eq!(keys(Item::gallery(1)), [23, 0, 1, 2, 15, 4, 5, 8, 9, 10, 11, 12, 13]);
        // A group: no Scrape, a name and aliases, no Organized, no performers, one delete (no files).
        assert_eq!(keys(Item::group(1)), [0, 16, 1, 3, 4, 5, 9, 11, 12]);
        assert_eq!(label_of(TextField::Title, ItemKind::Group), msg::settings_stash_edit_name());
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
        let long = ItemFields { title: "A very long scene title that goes on".into(), details: "x".repeat(400), o_counter: 1234, ..item() };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for (item, fields) in [(Item::scene(7), None), (Item::scene(7), Some(&long)), (Item::gallery(7), Some(&long)), (Item::group(7), Some(&long))] {
                let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(edit_form(item, fields, false), None);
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
        edit::set_current(ItemFields { id: 77, rating100: Some(70), ..Default::default() });
        let page = EditRatingPage::new(EntryId(1), Item::scene(77));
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

/// What a results page is for, as its crumb names it.
fn find_title(find: Find) -> &'static str {
    match find {
        Find::Link(link) => links_title(link),
        Find::MarkerTag(_) => msg::settings_stash_edit_marker_tag(),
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
fn links_form(link: Link, fields: Option<&ItemFields>, busy: bool) -> Form<LinkRow, LinkRow, SettingsPage> {
    let dim = busy || fields.is_none();
    let empty = ItemFields::default();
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
    item: Item,
    link: Link,
    form: FormTable<LinkRow, LinkRow, SettingsPage>,
    state: LinksState,
    fields: Option<ItemFields>,
    save: Option<Receiver<Result<ItemFields, ()>>>,
}

impl EditLinksPage {
    pub(crate) fn new(entry: EntryId, item: Item, link: Link) -> Self {
        let mut page = Self {
            entry,
            item,
            link,
            form: FormTable::new(BAND),
            state: LinksState { sel: LinkRow::Add.key(), busy: false, failed: false },
            fields: edit::current(item),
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
        TableScreen::new(Header::new(RouteLayout::screen(), Some(editor_title(self.item.kind)),
            links_title(self.link), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy || self.fields.is_none() {
            return;
        }
        let change = match row {
            LinkRow::Add => {
                fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { item: self.item, target: TextTarget::Find(Find::Link(self.link)) }))));
                return;
            }
            LinkRow::Clear => Change::SetStudio(None),
            LinkRow::Item(id) => Change::RemoveLink(self.link, id),
        };
        self.save = send_change(self.item, change);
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
                let latest = edit::current(self.item);
                if latest.is_some() && latest != self.fields && self.save.is_none() {
                    self.fields = latest;
                    changed = true;
                }
                // A name was typed: show what Stash has of it.
                if let Some(query) = edit::take_query(self.item, Find::Link(self.link)) {
                    edit::set_pick(self.item, Find::Link(self.link), query);
                    fx.push(Fx::Nav(NavOp::Push(SettingsPage::PickLink(self.item, Find::Link(self.link)))));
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
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(editor_title(self.item.kind))) }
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

/// **What Stash has of a typed name**, for a scene's studio, performers or tags, or a marker's tag.
/// OK links the one chosen (for a studio, makes it the scene's studio; for a marker, its tag) and
/// goes back; *Create “name”* first makes it in Stash, name only.
pub(crate) struct PickLinkPage {
    entry: EntryId,
    item: Item,
    find: Find,
    query: String,
    found: Vec<Named>,
    form: FormTable<PickRow, PickRow, SettingsPage>,
    state: PickState,
    search: Option<Receiver<Result<Vec<Named>, ()>>>,
    save: Option<Receiver<Result<ItemFields, ()>>>,
}

impl PickLinkPage {
    pub(crate) fn new(entry: EntryId, item: Item, find: Find) -> Self {
        let query = edit::pick(item, find).unwrap_or_default();
        let q = query.clone();
        let search = spawn("stash-find", move |client| edit::search(client, find.link(), &q).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: a search for a scene's link failed: {}", crate::stash::tasks::describe(&e)));
        }));
        let notice = if search.is_some() { PickNotice::Searching } else { PickNotice::Failed };
        let mut page = Self {
            entry, item, find, query, found: Vec::new(),
            form: FormTable::new(BAND),
            state: PickState { sel: PickRow::Create.key(), notice, busy: false },
            search,
            save: None,
        };
        page.rebuild();
        page
    }

    /// The ids of what is chosen now, of this page's kind.
    fn linked(&self) -> Vec<u64> {
        let f = edit::current(self.item).unwrap_or_default();
        match self.find {
            Find::Link(Link::Studio) => f.studio.map(|s| s.id).into_iter().collect(),
            Find::Link(Link::Performers) => f.performers.iter().map(|p| p.id).collect(),
            Find::Link(Link::Tags) => f.tags.iter().map(|t| t.id).collect(),
            Find::MarkerTag(0) => edit::draft(self.item).and_then(|d| d.tag).map(|t| t.id).into_iter().collect(),
            Find::MarkerTag(marker) => f.markers.iter().filter(|m| m.id == marker).map(|m| m.tag.id).collect(),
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
            PickNotice::Found if matches!(self.find, Find::MarkerTag(_)) => msg::settings_stash_edit_pick_marker_copy(),
            PickNotice::Found => msg::settings_stash_edit_pick_copy(),
            PickNotice::Nothing => msg::settings_stash_edit_pick_nothing(),
            PickNotice::Failed => msg::settings_stash_edit_pick_failed(),
            PickNotice::SaveFailed => msg::settings_stash_edit_copy_save_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(find_title(self.find)),
            &self.query, copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy || self.search.is_some() {
            return;
        }
        let (item, find, name) = (self.item, self.find, self.query.trim().to_string());
        let chosen = match row {
            PickRow::Found(id) if self.linked().contains(&id) => {
                // Already chosen: nothing to change.
                fx.push(Fx::Nav(NavOp::Pop));
                return;
            }
            PickRow::Found(id) => self.found.iter().find(|n| n.id == id).cloned(),
            PickRow::Create => None,
        };
        // The marker being made keeps a found tag without a round trip.
        if let (Find::MarkerTag(0), Some(tag)) = (find, &chosen) {
            let tag = tag.clone();
            edit::edit_draft(item, |d| d.tag = Some(tag));
            fx.push(Fx::Nav(NavOp::Pop));
            return;
        }
        self.save = spawn("stash-edit", move |client| {
            let tag = match chosen {
                Some(n) => n,
                None => edit::create(client, find.link(), &name).map_err(|e| {
                    nj_base::eventlog::log(&format!("stash: a new studio, performer or tag was not made: {}", crate::stash::tasks::describe(&e)));
                })?,
            };
            let change = match find {
                Find::Link(link) => Change::AddLink(link, tag.id),
                Find::MarkerTag(0) => {
                    edit::edit_draft(item, |d| d.tag = Some(tag));
                    return edit::read(client, item).map_err(|_| ());
                }
                Find::MarkerTag(marker) => Change::MarkerTag(marker, tag.id),
            };
            edit::save(client, item, &change).map_err(|e| {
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
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(find_title(self.find))) }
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
        let f = ItemFields { id: 1, tags: vec![named(9, "Night"), named(3, "City")], studio: Some(named(4, "Acme")), ..Default::default() };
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
        let f = ItemFields { id: 1, studio: Some(named(4, "Acme")), ..Default::default() };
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

/// The markers page's heartbeat word.
pub(crate) const MARKERS_NAME: &str = "edit-markers";
/// A marker's page's heartbeat word.
pub(crate) const MARKER_NAME: &str = "edit-marker";

/// A row of the markers page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MarkersRow {
    /// *Add a marker*: a new one on [`EditMarkerPage`].
    Add,
    /// One marker, by Stash id: its own page.
    Marker(u64),
}

impl FormId for MarkersRow {
    fn key(&self) -> RowKey {
        RowKey(match self {
            MarkersRow::Add => 0,
            MarkersRow::Marker(id) => (*id as u32).saturating_add(1),
        })
    }
}

/// A marker's row label: its time and title (its tag's name when it has no title).
fn marker_label(m: &edit::Marker) -> String {
    let name = if m.title.trim().is_empty() { m.tag.name.as_str() } else { m.title.as_str() };
    format!("{}  {}", edit::format_time(m.seconds), name)
}

/// The markers page's rows: *Add a marker*, then each marker, earliest first.
fn markers_form(item: Item, fields: Option<&ItemFields>) -> Form<MarkersRow, MarkersRow, SettingsPage> {
    let dim = fields.is_none();
    let mut section = FormSection::new("")
        .item(MarkersRow::Add, RowKind::Button, MarkersRow::Add, Row::new(msg::settings_stash_edit_add_marker()).dim(dim));
    for m in fields.map(|f| f.markers.as_slice()).unwrap_or_default() {
        section = section.item(MarkersRow::Marker(m.id), RowKind::Nav(SettingsPage::EditMarker(item, m.id)), MarkersRow::Marker(m.id),
            Row::new(marker_label(m)).detail(&m.tag.name).chevron(true).dim(dim));
    }
    Form::new().section(section)
}

struct MarkersState {
    sel: RowKey,
}

impl LogicalState for MarkersState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("edit-markers sel={}", self.sel.0));
    }
}

/// **Markers** of a scene: each one, earliest first, opening its own page, and *Add a marker*.
pub(crate) struct EditMarkersPage {
    entry: EntryId,
    item: Item,
    form: FormTable<MarkersRow, MarkersRow, SettingsPage>,
    state: MarkersState,
    fields: Option<ItemFields>,
}

impl EditMarkersPage {
    pub(crate) fn new(entry: EntryId, item: Item) -> Self {
        let mut page = Self {
            entry, item, form: FormTable::new(BAND),
            state: MarkersState { sel: MarkersRow::Add.key() },
            fields: edit::current(item),
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(markers_form(self.item, self.fields.as_ref()), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(editor_title(self.item.kind)),
            msg::settings_stash_edit_markers(), msg::settings_stash_edit_markers_copy()), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for EditMarkersPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let latest = edit::current(self.item);
                if latest.is_some() && latest != self.fields {
                    self.fields = latest;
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
                if let Some(MarkersRow::Add) = form_activate(&self.form, *key, fx) {
                    if self.fields.is_some() {
                        edit::start_draft(self.item);
                        fx.push(Fx::Nav(NavOp::Push(SettingsPage::EditMarker(self.item, 0))));
                    }
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(EditMarkersPage, InnerHost, view);

impl Screen<InnerHost> for EditMarkersPage {
    fn name(&self) -> &'static str { MARKERS_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(editor_title(self.item.kind))) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

/// A row of a marker's page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MarkerRow { Time, Title, Tag, Create, Delete }

impl FormId for MarkerRow {
    fn key(&self) -> RowKey {
        RowKey(match self { MarkerRow::Time => 0, MarkerRow::Title => 1, MarkerRow::Tag => 2, MarkerRow::Create => 3, MarkerRow::Delete => 4 })
    }
}

/// What a marker's page shows: its time, title and tag, and for a new one whether it can be made.
#[derive(Clone, Debug, Default, PartialEq)]
struct MarkerView {
    seconds: Option<f64>,
    title: String,
    tag: Option<String>,
    ready: bool,
}

/// A marker's page's rows: Time, Title, Tag, then *Create marker* (a new one; dimmed until it has
/// a time and a tag) or *Delete marker*.
fn marker_form(new: bool, view: &MarkerView, busy: bool) -> Form<MarkerRow, MarkerRow, SettingsPage> {
    let none = || msg::settings_stash_edit_empty().to_string();
    let mut section = FormSection::new("")
        .item(MarkerRow::Time, RowKind::Button, MarkerRow::Time,
            Row::new(msg::settings_stash_edit_marker_time()).value(view.seconds.map(edit::format_time).unwrap_or_else(none)).dim(busy))
        .item(MarkerRow::Title, RowKind::Button, MarkerRow::Title,
            Row::new(msg::settings_stash_edit_marker_title()).value(preview(&view.title)).dim(busy))
        .item(MarkerRow::Tag, RowKind::Button, MarkerRow::Tag,
            Row::new(msg::settings_stash_edit_marker_tag()).value(view.tag.clone().unwrap_or_else(none)).dim(busy));
    section = if new {
        section.item(MarkerRow::Create, RowKind::Button, MarkerRow::Create,
            Row::new(msg::settings_stash_edit_create_marker()).dim(busy || !view.ready))
    } else {
        section.item(MarkerRow::Delete, RowKind::Button, MarkerRow::Delete,
            Row::new(msg::settings_stash_edit_delete_marker()).destructive(true).dim(busy))
    };
    Form::new().section(section)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MarkerNotice { None, ConfirmDelete, Failed }

struct MarkerState {
    sel: RowKey,
    notice: MarkerNotice,
    busy: bool,
}

impl LogicalState for MarkerState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("edit-marker sel={} notice={:?} busy={}", self.sel.0, self.notice, self.busy));
    }
}

/// **A marker**: its time, title and tag, each changed at once (`marker` 0: a new one, kept as a
/// draft until *Create marker*), and *Delete marker* after a second OK.
pub(crate) struct EditMarkerPage {
    entry: EntryId,
    item: Item,
    marker: u64,
    form: FormTable<MarkerRow, MarkerRow, SettingsPage>,
    state: MarkerState,
    view_now: MarkerView,
    save: Option<Receiver<Result<ItemFields, ()>>>,
}

impl EditMarkerPage {
    pub(crate) fn new(entry: EntryId, item: Item, marker: u64) -> Self {
        let mut page = Self {
            entry, item, marker, form: FormTable::new(BAND),
            state: MarkerState { sel: MarkerRow::Time.key(), notice: MarkerNotice::None, busy: false },
            view_now: MarkerView::default(),
            save: None,
        };
        page.view_now = page.read_view();
        page.rebuild();
        page
    }

    /// The marker as it is now: the draft's, or the scene's marker.
    fn read_view(&self) -> MarkerView {
        if self.marker == 0 {
            let d = edit::draft(self.item).unwrap_or_default();
            MarkerView { seconds: d.seconds, title: d.title.clone(), tag: d.tag.as_ref().map(|t| t.name.clone()), ready: d.ready() }
        } else {
            edit::current(self.item).and_then(|f| f.markers.into_iter().find(|m| m.id == self.marker))
                .map(|m| MarkerView { seconds: Some(m.seconds), title: m.title, tag: Some(m.tag.name), ready: true })
                .unwrap_or_default()
        }
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(marker_form(self.marker == 0, &self.view_now, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            MarkerNotice::ConfirmDelete => msg::settings_stash_edit_delete_marker_confirm(),
            MarkerNotice::Failed => msg::settings_stash_edit_copy_save_failed(),
            MarkerNotice::None if self.marker == 0 => msg::settings_stash_edit_new_marker_copy(),
            MarkerNotice::None => msg::settings_stash_edit_copy(),
        };
        let title = if self.marker == 0 { msg::settings_stash_edit_add_marker() } else { msg::settings_stash_edit_marker() };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_edit_markers()),
            title, copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy {
            return;
        }
        let (item, marker) = (self.item, self.marker);
        let mut text = |target| fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { item, target }))));
        let change = match row {
            MarkerRow::Time => return text(TextTarget::Marker(MarkerField::Time, marker)),
            MarkerRow::Title => return text(TextTarget::Marker(MarkerField::Title, marker)),
            MarkerRow::Tag => return text(TextTarget::Find(Find::MarkerTag(marker))),
            MarkerRow::Create => {
                let Some(d) = edit::draft(item).filter(|d| d.ready()) else { return };
                Change::CreateMarker { title: d.title, seconds: d.seconds.unwrap_or_default(), tag: d.tag.map_or(0, |t| t.id) }
            }
            MarkerRow::Delete if self.state.notice != MarkerNotice::ConfirmDelete => {
                self.state.notice = MarkerNotice::ConfirmDelete;
                fx.invalidate(nj_machine::present::Provenance::Input);
                return;
            }
            MarkerRow::Delete => Change::DeleteMarker(marker),
        };
        self.save = send_change(item, change);
        self.state.busy = self.save.is_some();
        self.state.notice = if self.save.is_some() { MarkerNotice::None } else { MarkerNotice::Failed };
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for EditMarkerPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(fields) => {
                            let gone_or_made = self.marker == 0 || !fields.markers.iter().any(|m| m.id == self.marker);
                            edit::set_current(fields);
                            // Made or deleted: back to the markers page.
                            if gone_or_made {
                                fx.push(Fx::Nav(NavOp::Pop));
                            }
                        }
                        Err(()) => self.state.notice = MarkerNotice::Failed,
                    }
                    self.rebuild();
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                // A tag name was typed: what Stash has of it.
                if let Some(query) = edit::take_query(self.item, Find::MarkerTag(self.marker)) {
                    edit::set_pick(self.item, Find::MarkerTag(self.marker), query);
                    fx.push(Fx::Nav(NavOp::Push(SettingsPage::PickLink(self.item, Find::MarkerTag(self.marker)))));
                }
                // Follow the text editor's and the results page's changes.
                let now = self.read_view();
                if now != self.view_now && self.save.is_none() {
                    self.view_now = now;
                    self.rebuild();
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    if key != self.state.sel && self.state.notice == MarkerNotice::ConfirmDelete {
                        self.state.notice = MarkerNotice::None;
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(EditMarkerPage, InnerHost, view);

impl Screen<InnerHost> for EditMarkerPage {
    fn name(&self) -> &'static str { MARKER_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_edit_markers())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    fn marker(id: u64, seconds: f64, title: &str) -> edit::Marker {
        edit::Marker { id, seconds, title: title.into(), tag: Named { id: 1, name: "Night".into() } }
    }

    #[test]
    fn markers_list_by_time_and_an_untitled_one_goes_by_its_tag() {
        assert_eq!(marker_label(&marker(1, 90.0, "Bridge")), "1:30  Bridge");
        assert_eq!(marker_label(&marker(1, 5.0, " ")), "0:05  Night");
        let f = ItemFields { id: 3, markers: vec![marker(4, 5.0, "a"), marker(2, 9.0, "b")], ..Default::default() };
        let mut form = FormTable::<MarkersRow, MarkersRow, SettingsPage>::new(BAND);
        form.set(markers_form(Item::scene(3), Some(&f)), None);
        let keys: Vec<u32> = (0..5).filter_map(|i| form.key_at(i)).map(|k| k.0).collect();
        assert_eq!(keys, [0, 5, 3]);
    }

    #[test]
    fn a_new_marker_offers_create_and_an_old_one_delete() {
        let rows = |new: bool| -> Vec<u32> {
            let mut form = FormTable::<MarkerRow, MarkerRow, SettingsPage>::new(BAND);
            form.set(marker_form(new, &MarkerView::default(), false), None);
            (0..6).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
        };
        assert_eq!(rows(true), [0, 1, 2, 3]);
        assert_eq!(rows(false), [0, 1, 2, 4]);
    }

    /// The marker pages' rows fit their column in every language.
    #[test]
    fn every_marker_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let f = ItemFields { id: 3, markers: vec![marker(4, 3725.0, "A marker with a long enough title")], ..Default::default() };
        let view = MarkerView { seconds: Some(3725.0), title: "Title".into(), tag: Some("Night".into()), ready: true };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let mut form = FormTable::<MarkersRow, MarkersRow, SettingsPage>::new(BAND);
            form.table.compact = false;
            form.set(markers_form(Item::scene(3), Some(&f)), None);
            out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} markers", language.tag())));
            for new in [true, false] {
                let mut form = FormTable::<MarkerRow, MarkerRow, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(marker_form(new, &view, false), None);
                out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} marker", language.tag())));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}

/// The gender page's heartbeat word.
pub(crate) const GENDER_NAME: &str = "edit-gender";

/// The gender page's rows: none, then [`edit::GENDERS`], the current one checked.
fn gender_form(current: Option<&str>, busy: bool) -> Form<Choice, Choice, SettingsPage> {
    let mut section = FormSection::new("")
        .item(Choice(0), RowKind::Choice, Choice(0), Row::new(msg::settings_stash_edit_empty()).checked(current.is_none()).dim(busy));
    for (i, g) in edit::GENDERS.iter().enumerate() {
        section = section.item(Choice(i + 1), RowKind::Choice, Choice(i + 1),
            Row::new(gender_text(Some(g))).checked(current == Some(*g)).dim(busy));
    }
    Form::new().section(section)
}

/// **Gender**: a performer's gender, chosen from none and Stash's list. Choosing saves it and
/// returns to the editor.
pub(crate) struct EditGenderPage {
    entry: EntryId,
    item: Item,
    form: FormTable<Choice, Choice, SettingsPage>,
    state: RatingState,
    save: Option<Receiver<Result<ItemFields, ()>>>,
    /// The cursor was put on the current gender (on the first tick, as the rating page does).
    seated: bool,
}

impl EditGenderPage {
    pub(crate) fn new(entry: EntryId, item: Item) -> Self {
        let current = edit::current(item).and_then(|f| f.gender);
        let open_on = current.as_deref().and_then(|g| edit::GENDERS.iter().position(|x| *x == g)).map_or(0, |i| i + 1);
        let mut page = Self {
            entry, item, form: FormTable::new(BAND),
            state: RatingState { sel: RowKey(open_on as u32), busy: false, failed: false },
            save: None,
            seated: false,
        };
        page.rebuild_keeping(Some(Choice(open_on)));
        page
    }

    fn rebuild_keeping(&mut self, keep: Option<Choice>) {
        self.form.table.compact = false;
        let current = edit::current(self.item).and_then(|f| f.gender);
        self.form.set(gender_form(current.as_deref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed { msg::settings_stash_edit_copy_save_failed() } else { "" };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(editor_title(self.item.kind)),
            msg::settings_stash_edit_gender(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for EditGenderPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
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
                        Ok(fields) => {
                            edit::set_current(fields);
                            fx.push(Fx::Nav(NavOp::Pop));
                        }
                        Err(()) => self.state.failed = true,
                    }
                    let keep = self.form.selected_id().copied();
                    self.rebuild_keeping(keep);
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
                let gender = i.checked_sub(1).and_then(|g| edit::GENDERS.get(g)).map(|g| g.to_string());
                self.save = send_change(self.item, Change::Gender(gender));
                self.state.busy = self.save.is_some();
                self.state.failed = self.save.is_none();
                let keep = self.form.selected_id().copied();
                self.rebuild_keeping(keep);
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(EditGenderPage, InnerHost, view);

impl Screen<InnerHost> for EditGenderPage {
    fn name(&self) -> &'static str { GENDER_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(editor_title(self.item.kind))) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod people_tests {
    use super::*;

    #[test]
    fn performers_studios_and_tags_get_their_own_rows() {
        let keys = |item: Item| -> Vec<u32> {
            let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
            form.set(edit_form(item, Some(&ItemFields::default()), false), None);
            (0..40).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
        };
        // A performer: name, disambiguation, aliases, birth, death, country, height, details,
        // gender; rating, favourite; tags; delete.
        assert_eq!(keys(Item::performer(1)), [0, 17, 16, 1, 18, 19, 20, 4, 22, 5, 21, 11, 12]);
        // A studio: name, aliases, details; rating, favourite; parent studio, tags; delete.
        assert_eq!(keys(Item::studio(1)), [0, 16, 4, 5, 21, 9, 11, 12]);
        // A tag: name, aliases, description; favourite; delete.
        assert_eq!(keys(Item::tag(1)), [0, 16, 4, 21, 12]);
    }

    #[test]
    fn the_gender_page_checks_the_current_one() {
        let checked = |g: Option<&str>| -> Vec<usize> {
            let mut form = FormTable::<Choice, Choice, SettingsPage>::new(BAND);
            form.set(gender_form(g, false), None);
            form.table.sections.iter().flat_map(|s| s.rows.iter()).enumerate().filter(|(_, r)| r.checked).map(|(i, _)| i).collect()
        };
        assert_eq!(checked(None), [0]);
        assert_eq!(checked(Some("NON_BINARY")), [6]);
    }

    /// The new kinds' rows and the gender page fit their column in every language.
    #[test]
    fn every_people_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let f = ItemFields { title: "A name long enough to elide".into(), gender: Some("TRANSGENDER_FEMALE".into()), ..Default::default() };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for item in [Item::performer(1), Item::studio(1), Item::tag(1)] {
                let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(edit_form(item, Some(&f), false), None);
                out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} {:?}", language.tag(), item.kind)));
            }
            let mut form = FormTable::<Choice, Choice, SettingsPage>::new(BAND);
            form.table.compact = false;
            form.set(gender_form(None, false), None);
            out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} gender", language.tag())));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}

/// The sources page's heartbeat word.
pub(crate) const SCRAPE_NAME: &str = "scrape";
/// The review page's heartbeat word.
pub(crate) const REVIEW_NAME: &str = "scrape-review";

/// A row of the sources page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourceRow {
    /// One of [`crate::stash::scrape::sources`], by position.
    Source(usize),
    /// *From a page URL*.
    Url,
}

impl FormId for SourceRow {
    fn key(&self) -> RowKey {
        RowKey(match self { SourceRow::Url => 0, SourceRow::Source(i) => *i as u32 + 1 })
    }
}

/// The sources page's rows: each scraper and stash-box, then *From a page URL*.
fn sources_form(sources: &[crate::stash::scrape::Source], busy: bool) -> Form<SourceRow, SourceRow, SettingsPage> {
    use crate::stash::scrape::Source;
    let mut section = FormSection::new("");
    for (i, source) in sources.iter().enumerate() {
        let mut row = Row::new(source.name()).dim(busy);
        if matches!(source, Source::StashBox { .. }) {
            row = row.detail(msg::settings_stash_edit_stash_box());
        }
        section = section.item(SourceRow::Source(i), RowKind::Button, SourceRow::Source(i), row);
    }
    section = section.item(SourceRow::Url, RowKind::Button, SourceRow::Url,
        Row::new(msg::settings_stash_edit_scrape_url()).detail(msg::settings_stash_edit_scrape_url_detail()).dim(busy));
    Form::new().section(section)
}

/// Where the sources page is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ScrapeNotice { Loading, Ready, NoScrapers, Scraping, Nothing, Failed, UrlFailed }

struct ScrapeState {
    sel: RowKey,
    notice: ScrapeNotice,
}

impl LogicalState for ScrapeState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("scrape sel={} notice={:?}", self.sel.0, self.notice));
    }
}

/// **Scrape**: where to scrape an item from. Choosing a scraper or stash-box (or typing a page's
/// URL) scrapes it on a worker, and what was found opens [`ScrapeReviewPage`]; nothing changes
/// until the review applies it.
pub(crate) struct ScrapePage {
    entry: EntryId,
    item: Item,
    form: FormTable<SourceRow, SourceRow, SettingsPage>,
    state: ScrapeState,
    sources: Vec<crate::stash::scrape::Source>,
    load: Option<Receiver<Result<Vec<crate::stash::scrape::Source>, ()>>>,
    scrape: Option<Receiver<Result<Option<crate::stash::scrape::Scraped>, ()>>>,
    /// Whether the scrape running is of a typed page URL (its failure usually means no scraper
    /// in Stash reads that site, so it says so).
    by_url: bool,
}

impl ScrapePage {
    pub(crate) fn new(entry: EntryId, item: Item) -> Self {
        let kind = item.kind;
        let load = spawn("stash-scrapers", move |client| crate::stash::scrape::sources(client, kind).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: the scrapers could not be listed: {}", crate::stash::tasks::describe(&e)));
        }));
        let notice = if load.is_some() { ScrapeNotice::Loading } else { ScrapeNotice::Failed };
        let mut page = Self {
            entry, item, form: FormTable::new(BAND),
            state: ScrapeState { sel: SourceRow::Url.key(), notice },
            sources: Vec::new(), load, scrape: None, by_url: false,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        let busy = matches!(self.state.notice, ScrapeNotice::Loading | ScrapeNotice::Scraping);
        self.form.set(sources_form(&self.sources, busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            ScrapeNotice::Loading | ScrapeNotice::Ready => msg::settings_stash_edit_scrape_copy(),
            ScrapeNotice::NoScrapers => msg::settings_stash_edit_no_scrapers(),
            ScrapeNotice::Scraping => msg::settings_stash_edit_scraping(),
            ScrapeNotice::Nothing => msg::settings_stash_edit_scrape_nothing(),
            ScrapeNotice::Failed => msg::settings_stash_edit_scrape_failed(),
            ScrapeNotice::UrlFailed => msg::settings_stash_edit_scrape_url_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(editor_title(self.item.kind)),
            msg::settings_stash_edit_scrape(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Scrape on a worker: from a source, or from a typed page URL.
    fn start(&mut self, source: Option<crate::stash::scrape::Source>, url: Option<String>) {
        let item = self.item;
        self.by_url = url.is_some();
        self.scrape = spawn("stash-scrape", move |client| {
            let found = match (&source, &url) {
                (Some(source), _) => crate::stash::scrape::scrape(client, item, source),
                (None, Some(url)) => crate::stash::scrape::scrape_url(client, item.kind, url),
                (None, None) => Ok(None),
            };
            found.map_err(|e| nj_base::eventlog::log(&format!("stash: a scrape failed: {}", crate::stash::tasks::describe(&e))))
        });
        self.state.notice = if self.scrape.is_some() { ScrapeNotice::Scraping } else { ScrapeNotice::Failed };
        self.rebuild();
    }
}

impl Machine<InnerHost> for ScrapePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok(sources) => {
                            self.state.notice = if sources.is_empty() { ScrapeNotice::NoScrapers } else { ScrapeNotice::Ready };
                            self.sources = sources;
                        }
                        Err(()) => self.state.notice = ScrapeNotice::Failed,
                    }
                    changed = true;
                    self.rebuild();
                    // Seat the cursor on the first source now that they are listed.
                    let first = self.form.key_at(0).map_or(0, |k| k.0);
                    fx.push(Fx::Deliver(
                        MachineId::Instance(InstanceId(0)),
                        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                            focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: first }),
                        })),
                    ));
                }
                if let Some(answer) = poll(&self.scrape) {
                    self.scrape = None;
                    match answer {
                        Ok(Some(found)) => {
                            crate::stash::scrape::set_result(self.item, found);
                            self.state.notice = ScrapeNotice::Ready;
                            fx.push(Fx::Nav(NavOp::Push(SettingsPage::ScrapeReview(self.item))));
                        }
                        Ok(None) => self.state.notice = ScrapeNotice::Nothing,
                        Err(()) if self.by_url => self.state.notice = ScrapeNotice::UrlFailed,
                        Err(()) => self.state.notice = ScrapeNotice::Failed,
                    }
                    changed = true;
                    self.rebuild();
                }
                // A typed page URL: scrape it.
                if let Some(url) = crate::stash::scrape::take_url(self.item) {
                    self.start(None, Some(url));
                    changed = true;
                }
                // The review applied the scrape: back to the editor.
                if crate::stash::scrape::take_applied(self.item) {
                    fx.push(Fx::Nav(NavOp::Pop));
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
            ScreenEvent::Activate(key) => {
                let Some(row) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if matches!(self.state.notice, ScrapeNotice::Loading | ScrapeNotice::Scraping) {
                    return Handled::Yes;
                }
                match row {
                    SourceRow::Source(i) => {
                        let source = self.sources.get(i).cloned();
                        self.start(source, None);
                    }
                    SourceRow::Url => fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { item: self.item, target: TextTarget::ScrapeUrl })))),
                }
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(ScrapePage, InnerHost, view);

impl Screen<InnerHost> for ScrapePage {
    fn name(&self) -> &'static str { SCRAPE_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(editor_title(self.item.kind))) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

/// A row of the review page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ReviewRow {
    /// A proposal, by position: on keeps it.
    Keep(usize),
    Apply,
}

impl FormId for ReviewRow {
    fn key(&self) -> RowKey {
        RowKey(match self { ReviewRow::Apply => 0, ReviewRow::Keep(i) => *i as u32 + 1 })
    }
}

/// A proposal's row: what it changes and to what, switched on while it is kept. A studio,
/// performer or tag Stash does not have yet says it will be made.
fn proposal_row(kind: ItemKind, p: &crate::stash::scrape::Proposal, keep: bool, busy: bool) -> Row {
    use crate::stash::scrape::Proposal;
    let made = |n: &crate::stash::scrape::ScrapedName| n.stored.is_none();
    let (label, value, new) = match p {
        Proposal::Text(field, v) => (label_of(*field, kind), preview(v), false),
        Proposal::Urls(urls) => (msg::settings_stash_edit_links(), format!("+{}", urls.len()), false),
        Proposal::Cover => (msg::settings_stash_edit_cover(), msg::settings_stash_edit_new_value().to_string(), false),
        Proposal::Studio(n) => (msg::settings_stash_edit_studio(), preview(&n.name), made(n)),
        Proposal::Performer(n) => (msg::settings_stash_edit_performer(), preview(&n.name), made(n)),
        Proposal::Tag(n) => (msg::settings_stash_edit_marker_tag(), preview(&n.name), made(n)),
    };
    // The switch keeps the value column, so a name to be made says so beside the name.
    let value = if new { format!("{value} · {}", msg::settings_stash_edit_will_create()) } else { value };
    Row::new(label).detail(value).toggle(keep).dim(busy)
}

/// The review page's rows: each proposal, then *Apply* (dimmed while nothing is kept).
fn review_form(kind: ItemKind, proposals: &[crate::stash::scrape::Proposal], keep: &[bool], busy: bool) -> Form<ReviewRow, ReviewRow, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, p) in proposals.iter().enumerate() {
        section = section.item(ReviewRow::Keep(i), RowKind::Toggle, ReviewRow::Keep(i), proposal_row(kind, p, keep.get(i).copied().unwrap_or(true), busy));
    }
    let apply = FormSection::new("").visible(!proposals.is_empty())
        .item(ReviewRow::Apply, RowKind::Button, ReviewRow::Apply, Row::new(msg::settings_stash_edit_apply()).dim(busy || !keep.contains(&true)));
    Form::new().section(section).section(apply)
}

struct ReviewState {
    sel: RowKey,
    busy: bool,
    failed: bool,
}

impl LogicalState for ReviewState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.busy).bool(self.failed);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("scrape-review sel={} busy={} failed={}", self.sel.0, self.busy, self.failed));
    }
}

/// **Review**: what a scrape would change, each a switch (all on at first), and *Apply*, which
/// makes what Stash does not have yet and saves the kept changes, then returns to the editor.
pub(crate) struct ScrapeReviewPage {
    entry: EntryId,
    item: Item,
    form: FormTable<ReviewRow, ReviewRow, SettingsPage>,
    state: ReviewState,
    scraped: crate::stash::scrape::Scraped,
    proposals: Vec<crate::stash::scrape::Proposal>,
    keep: Vec<bool>,
    save: Option<Receiver<Result<ItemFields, ()>>>,
}

impl ScrapeReviewPage {
    pub(crate) fn new(entry: EntryId, item: Item) -> Self {
        let scraped = crate::stash::scrape::result(item).unwrap_or_default();
        let proposals = edit::current(item).map(|f| crate::stash::scrape::changes(&f, &scraped)).unwrap_or_default();
        let keep = vec![true; proposals.len()];
        let first = if proposals.is_empty() { ReviewRow::Apply } else { ReviewRow::Keep(0) };
        let mut page = Self {
            entry, item, form: FormTable::new(BAND),
            state: ReviewState { sel: first.key(), busy: false, failed: false },
            scraped, proposals, keep, save: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(review_form(self.item.kind, &self.proposals, &self.keep, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed {
            msg::settings_stash_edit_copy_save_failed()
        } else if self.proposals.is_empty() {
            msg::settings_stash_edit_review_nothing()
        } else {
            msg::settings_stash_edit_review_copy()
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_edit_scrape()),
            msg::settings_stash_edit_review(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for ScrapeReviewPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        // Applied: back to the editor (the sources page follows).
                        Ok(fields) => {
                            edit::set_current(fields);
                            crate::stash::scrape::note_applied(self.item);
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
                let Some(row) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                match row {
                    ReviewRow::Keep(i) => {
                        if let Some(k) = self.keep.get_mut(i) {
                            *k = !*k;
                        }
                    }
                    ReviewRow::Apply if self.keep.contains(&true) => {
                        let kept: Vec<_> = self.proposals.iter().zip(&self.keep).filter(|(_, k)| **k).map(|(p, _)| p.clone()).collect();
                        let (item, scraped) = (self.item, self.scraped.clone());
                        self.save = spawn("stash-scrape", move |client| crate::stash::scrape::apply(client, item, &kept, &scraped).map_err(|e| {
                            nj_base::eventlog::log(&format!("stash: a scrape was not applied: {}", edit::describe(&e)));
                        }));
                        self.state.busy = self.save.is_some();
                        self.state.failed = self.save.is_none();
                    }
                    ReviewRow::Apply => {}
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(ScrapeReviewPage, InnerHost, view);

impl Screen<InnerHost> for ScrapeReviewPage {
    fn name(&self) -> &'static str { REVIEW_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_edit_scrape())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod scrape_tests {
    use super::*;
    use crate::stash::scrape::{Proposal, ScrapedName, Source};

    fn proposals() -> Vec<Proposal> {
        vec![
            Proposal::Text(TextField::Title, "A title".into()),
            Proposal::Studio(ScrapedName { stored: None, name: "New Co".into() }),
            Proposal::Tag(ScrapedName { stored: Some(3), name: "Night".into() }),
        ]
    }

    #[test]
    fn the_review_lists_each_change_and_apply_needs_one_kept() {
        let rows = |keep: &[bool]| {
            let mut form = FormTable::<ReviewRow, ReviewRow, SettingsPage>::new(BAND);
            form.set(review_form(ItemKind::Scene, &proposals(), keep, false), None);
            form
        };
        let form = rows(&[true, true, true]);
        let keys: Vec<u32> = (0..6).filter_map(|i| form.key_at(i)).map(|k| k.0).collect();
        assert_eq!(keys, [1, 2, 3, 0]);
        let all: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(all[1].detail.ends_with(msg::settings_stash_edit_will_create()), "a studio Stash lacks will be made");
        assert_eq!(all[2].detail, "Night", "a tag it has will not");
        let none_kept = rows(&[false, false, false]);
        let apply = none_kept.table.sections.iter().flat_map(|s| s.rows.iter()).last().unwrap();
        assert!(apply.dim, "nothing kept, nothing to apply");
    }

    #[test]
    fn the_sources_page_marks_stash_boxes_and_ends_with_a_page_url() {
        let sources = vec![Source::Scraper { id: "a".into(), name: "A".into() }, Source::StashBox { endpoint: "e".into(), name: "StashDB".into() }];
        let mut form = FormTable::<SourceRow, SourceRow, SettingsPage>::new(BAND);
        form.set(sources_form(&sources, false), None);
        let keys: Vec<u32> = (0..5).filter_map(|i| form.key_at(i)).map(|k| k.0).collect();
        assert_eq!(keys, [1, 2, 0]);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows[1].detail, msg::settings_stash_edit_stash_box());
    }

    /// The scrape pages' rows fit their column in every language.
    #[test]
    fn every_scrape_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let sources = vec![Source::Scraper { id: "a".into(), name: "A scraper with a long name".into() }, Source::StashBox { endpoint: "e".into(), name: "StashDB".into() }];
        let mut all = proposals();
        all.push(Proposal::Urls(vec!["u".into()]));
        all.push(Proposal::Cover);
        all.push(Proposal::Performer(ScrapedName { stored: None, name: "Someone".into() }));
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let mut form = FormTable::<SourceRow, SourceRow, SettingsPage>::new(BAND);
            form.table.compact = false;
            form.set(sources_form(&sources, false), None);
            out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} sources", language.tag())));
            let mut form = FormTable::<ReviewRow, ReviewRow, SettingsPage>::new(BAND);
            form.table.compact = false;
            form.set(review_form(ItemKind::Scene, &all, &vec![true; all.len()], false), None);
            out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} review", language.tag())));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
