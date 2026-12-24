//! **Edit scene**, pages of the Settings stack: a Stash scene's editor, opened by the Edit disc on
//! the scene's page (the loop presents Settings rooted at [`SettingsPage::EditScene`]).
//!
//! [`EditScenePage`] lists what can be changed (`stash::edit`): the details, each typed on the TV's
//! keyboard in the text editor (`screens::text_edit`, asked for with `LoopReq::EditText`), the
//! rating (its own page, [`EditRatingPage`]), the O-count and Organized. Every change is saved to
//! Stash at once, as in Stash for webOS; there is no Save step.
//!
//! The pages never block the frame: reading the scene and saving a change run on worker threads
//! and hand back the scene as Stash now holds it, which the page shows (and keeps as
//! `stash::edit::current`, where the text editor and the rating page read it). After a save, the
//! loop asks the scene's own page to read it again (`stash::edit::take_refresh`).
use std::borrow::Cow;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::stash::edit::{self, Change, SceneFields, TextField};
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
enum RowId { Text(TextField), Rating, AddO, RemoveO, Organized }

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
    Form::new().section(details).section(rating)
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
}

/// The page's text under its title.
fn copy_of(notice: Notice) -> &'static str {
    match notice {
        Notice::Loading => msg::settings_stash_edit_copy_loading(),
        Notice::Ready => msg::settings_stash_edit_copy(),
        Notice::ReadFailed => msg::settings_stash_edit_copy_read_failed(),
        Notice::SaveFailed => msg::settings_stash_edit_copy_save_failed(),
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
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy);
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
                fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg { scene: self.scene, field }))));
                return;
            }
            // A `Nav` row: the form pushed the rating page itself.
            RowId::Rating => return,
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
        let keys: Vec<u32> = (0..12).filter_map(|i| form.key_at(i)).map(|k| k.0).collect();
        assert_eq!(keys, (0..=8).collect::<Vec<u32>>());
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
