//! **Task options**, pages of the Settings stack: what Scan and Generate do, and Identify's sources
//! (`stash::task_options`), opened from *Library tasks*.
//!
//! - [`TaskOptionsPage`]: *Scan options*, *Generate options* (each opens [`SwitchesPage`]) and
//!   *Identify sources* (opens [`IdentifySourcesPage`]).
//! - [`SwitchesPage`]: one task's on/off options, each saved as it is switched.
//! - [`IdentifySourcesPage`]: the sources Identify tries, in order (each opens
//!   [`IdentifySourcePage`], which moves it up or removes it), and *Add a source* (opens
//!   [`AddIdentifySourcePage`]).
//!
//! Option names come from the server's schema, so an option this app has no words for is shown
//! by its own name, spelled out ("Scan generate foo").
//!
//! Nothing here blocks the frame: every read and save runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks. Identify's sources live in `stash::task_options::kept_identify`
//! between the pages, so the list follows a change made on a page pushed over it.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::task_options::{self, Choice, Identify, Switch, Switches};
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
use super::registry::BAND;
use super::stash_edit::{poll, spawn};

/// The options page's heartbeat word.
pub(crate) const NAME: &str = "stash-task-options";
/// The switches page's heartbeat word.
pub(crate) const SWITCHES_NAME: &str = "stash-task-switches";
/// The Identify sources page's heartbeat word.
pub(crate) const SOURCES_NAME: &str = "stash-identify-sources";
/// The Identify source page's heartbeat word.
pub(crate) const SOURCE_NAME: &str = "stash-identify-source";
/// The add-a-source page's heartbeat word.
pub(crate) const ADD_NAME: &str = "stash-identify-add";

fn log_failure(what: &str, e: &crate::stash::graphql::GqlError) {
    nj_base::eventlog::log(&format!("stash: {what}: {}", crate::stash::tasks::describe(e)));
}

/// Seat the cursor on row `elem` of page `entry`.
fn seat(entry: EntryId, elem: u32, fx: &mut Effects<'_, InnerHost>) {
    fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)),
        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::Elem(FocusKey { entry, elem }) }))));
}

/// A task option's label: words for the ones Stash has today (Scan's `scanGenerate…` options are
/// what Generate makes during a scan, so they share Generate's words), else the name spelled out.
pub(crate) fn switch_label(name: &str) -> Cow<'static, str> {
    let key = name.strip_prefix("scanGenerate").map(|rest| {
        let mut c = rest.chars();
        c.next().map_or(String::new(), |f| f.to_lowercase().chain(c).collect())
    });
    let words = match key.as_deref().unwrap_or(name) {
        "rescan" => msg::settings_stash_options_rescan(),
        "covers" => msg::settings_stash_options_covers(),
        "previews" => msg::settings_stash_options_previews(),
        "imagePreviews" => msg::settings_stash_options_image_previews(),
        "sprites" => msg::settings_stash_options_sprites(),
        "phashes" => msg::settings_stash_options_phashes(),
        "imagePhashes" => msg::settings_stash_options_image_phashes(),
        "thumbnails" | "imageThumbnails" => msg::settings_stash_options_thumbnails(),
        "clipPreviews" => msg::settings_stash_options_clip_previews(),
        "markers" => msg::settings_stash_options_markers(),
        "markerImagePreviews" => msg::settings_stash_options_marker_image_previews(),
        "markerScreenshots" => msg::settings_stash_options_marker_screenshots(),
        "transcodes" => msg::settings_stash_options_transcodes(),
        "forceTranscodes" => msg::settings_stash_options_force_transcodes(),
        "interactiveHeatmapsSpeeds" => msg::settings_stash_options_heatmaps(),
        "overwrite" => msg::settings_stash_options_overwrite(),
        _ => return Cow::Owned(spell_out(name)),
    };
    Cow::Borrowed(words)
}

/// "scanGenerateFoo" → "Scan generate foo".
fn spell_out(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if i == 0 {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

// ── The options page ───────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OptRow { Scan, Generate, Identify }

impl FormId for OptRow {
    fn key(&self) -> RowKey {
        RowKey(match self { OptRow::Scan => 0, OptRow::Generate => 1, OptRow::Identify => 2 })
    }
}

fn options_form() -> Form<OptRow, OptRow, SettingsPage> {
    Form::new().section(FormSection::new("")
        .item(OptRow::Scan, RowKind::Nav(SettingsPage::TaskSwitches(Switches::Scan)), OptRow::Scan,
            Row::new(msg::settings_stash_options_scan()).detail(msg::settings_stash_options_scan_detail()).chevron(true))
        .item(OptRow::Generate, RowKind::Nav(SettingsPage::TaskSwitches(Switches::Generate)), OptRow::Generate,
            Row::new(msg::settings_stash_options_generate()).detail(msg::settings_stash_options_generate_detail()).chevron(true))
        .item(OptRow::Identify, RowKind::Nav(SettingsPage::IdentifySources), OptRow::Identify,
            Row::new(msg::settings_stash_options_identify()).detail(msg::settings_stash_options_identify_detail()).chevron(true)))
}

struct OptState {
    sel: RowKey,
}

impl LogicalState for OptState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-task-options sel={}", self.sel.0));
    }
}

/// **Task options**.
pub(crate) struct TaskOptionsPage {
    entry: EntryId,
    form: FormTable<OptRow, OptRow, SettingsPage>,
    state: OptState,
}

impl TaskOptionsPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut form = FormTable::new(BAND);
        form.table.compact = false;
        form.set(options_form(), None);
        form.table.list_focused = true;
        Self { entry, form, state: OptState { sel: OptRow::Scan.key() } }
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_tasks_title()), msg::settings_stash_options_title(),
            msg::settings_stash_options_copy()), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for TaskOptionsPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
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

crate::focusable_via_view!(TaskOptionsPage, InnerHost, view);

impl Screen<InnerHost> for TaskOptionsPage {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_tasks_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── One task's switches ────────────────────────────────────────────────────────────────────

/// A row of the switches page: an option, by position.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct SwitchRow(usize);

impl FormId for SwitchRow {
    fn key(&self) -> RowKey {
        RowKey(self.0 as u32)
    }
}

fn switches_form(switches: &[Switch], busy: bool) -> Form<SwitchRow, SwitchRow, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, s) in switches.iter().enumerate() {
        section = section.item(SwitchRow(i), RowKind::Toggle, SwitchRow(i), Row::new(switch_label(&s.name)).toggle(s.on).dim(busy));
    }
    Form::new().section(section)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SwitchNotice { Loading, Ready, ReadFailed, SaveFailed }

struct SwitchState {
    sel: RowKey,
    notice: SwitchNotice,
    busy: bool,
    on: u32,
}

impl LogicalState for SwitchState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy).u32(self.on);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-task-switches sel={} notice={:?} busy={} on={}", self.sel.0, self.notice, self.busy, self.on));
    }
}

/// **Scan options** / **Generate options**.
pub(crate) struct SwitchesPage {
    entry: EntryId,
    which: Switches,
    switches: Vec<Switch>,
    form: FormTable<SwitchRow, SwitchRow, SettingsPage>,
    state: SwitchState,
    load: Option<Receiver<Result<Vec<Switch>, ()>>>,
    save: Option<Receiver<Result<Vec<Switch>, ()>>>,
}

impl SwitchesPage {
    pub(crate) fn new(entry: EntryId, which: Switches) -> Self {
        let load = spawn("stash-task-options", move |client| task_options::switches(client, which).map_err(|e| log_failure("the task options could not be read", &e)));
        let notice = if load.is_some() { SwitchNotice::Loading } else { SwitchNotice::ReadFailed };
        let mut page = Self {
            entry, which, switches: Vec::new(), form: FormTable::new(BAND),
            state: SwitchState { sel: RowKey(0), notice, busy: false, on: 0 }, load, save: None,
        };
        page.rebuild();
        page
    }

    fn take(&mut self, switches: Vec<Switch>) {
        self.state.on = switches.iter().filter(|s| s.on).count() as u32;
        self.switches = switches;
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(switches_form(&self.switches, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            SwitchNotice::Loading => msg::settings_stash_server_loading(),
            SwitchNotice::Ready => msg::settings_stash_options_switches_copy(),
            SwitchNotice::ReadFailed => msg::settings_stash_server_read_failed(),
            SwitchNotice::SaveFailed => msg::settings_stash_server_save_failed(),
        };
        let title = match self.which {
            Switches::Scan => msg::settings_stash_options_scan(),
            Switches::Generate => msg::settings_stash_options_generate(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_options_title()), title, copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for SwitchesPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok(switches) => { self.take(switches); self.state.notice = SwitchNotice::Ready; }
                        Err(()) => self.state.notice = SwitchNotice::ReadFailed,
                    }
                    changed = true;
                    self.rebuild();
                    seat(self.entry, 0, fx);
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(switches) => { self.take(switches); self.state.notice = SwitchNotice::Ready; }
                        Err(()) => self.state.notice = SwitchNotice::SaveFailed,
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
                let Some(SwitchRow(i)) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                let Some(s) = self.switches.get(i) else { return Handled::Yes };
                let (which, name, on) = (self.which, s.name.clone(), !s.on);
                self.save = spawn("stash-task-options", move |client| task_options::set_switch(client, which, &name, on)
                    .map_err(|e| log_failure("a task option was not saved", &e)));
                self.state.busy = self.save.is_some();
                if self.save.is_none() {
                    self.state.notice = SwitchNotice::SaveFailed;
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(SwitchesPage, InnerHost, view);

impl Screen<InnerHost> for SwitchesPage {
    fn name(&self) -> &'static str { SWITCHES_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_options_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── Identify's sources ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourcesRow {
    /// A source, by position.
    Source(usize),
    Add,
}

impl FormId for SourcesRow {
    fn key(&self) -> RowKey {
        RowKey(match self { SourcesRow::Add => 0, SourcesRow::Source(i) => 1 + *i as u32 })
    }
}

/// The sources left to add: the choices not already in the list.
fn left_to_add<'a>(identify: &Identify, choices: &'a [Choice]) -> Vec<&'a Choice> {
    choices.iter().filter(|c| !identify.sources.iter().any(|s| s.source == c.source)).collect()
}

/// The sources page's rows (none until read): each source, numbered in the order it is tried, then
/// *Add a source*, dimmed when there is nothing left to add.
fn sources_form(read: Option<&(Identify, Vec<Choice>)>) -> Form<SourcesRow, SourcesRow, SettingsPage> {
    let Some((identify, choices)) = read else { return Form::new() };
    let mut list = FormSection::new(msg::settings_stash_options_tried_in_order()).visible(!identify.sources.is_empty());
    for (i, s) in identify.sources.iter().enumerate() {
        list = list.item(SourcesRow::Source(i), RowKind::Nav(SettingsPage::IdentifySource(i as u32)), SourcesRow::Source(i),
            Row::new(format!("{}. {}", i + 1, s.name)).chevron(true));
    }
    let left = left_to_add(identify, choices).len();
    let add = FormSection::new("").item(SourcesRow::Add, RowKind::Nav(SettingsPage::AddIdentifySource), SourcesRow::Add,
        Row::new(msg::settings_stash_options_add_source()).detail(msg::settings_stash_options_add_source_detail()).chevron(true).dim(left == 0));
    Form::new().section(list).section(add)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourcesNotice { Loading, Ready, ReadFailed }

struct SourcesState {
    sel: RowKey,
    notice: SourcesNotice,
    count: u32,
}

impl LogicalState for SourcesState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).u32(self.count);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-identify-sources sel={} notice={:?} count={}", self.sel.0, self.notice, self.count));
    }
}

/// **Identify sources**.
pub(crate) struct IdentifySourcesPage {
    entry: EntryId,
    read_data: Option<(Identify, Vec<Choice>)>,
    form: FormTable<SourcesRow, SourcesRow, SettingsPage>,
    state: SourcesState,
    load: Option<Receiver<Result<(Identify, Vec<Choice>), ()>>>,
}

impl IdentifySourcesPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let load = spawn("stash-task-options", |client| task_options::identify(client).map_err(|e| log_failure("Identify's sources could not be read", &e)));
        let notice = if load.is_some() { SourcesNotice::Loading } else { SourcesNotice::ReadFailed };
        let mut page = Self { entry, read_data: None, form: FormTable::new(BAND), state: SourcesState { sel: SourcesRow::Add.key(), notice, count: 0 }, load };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(sources_form(self.read_data.as_ref()), keep.as_ref());
        self.form.table.list_focused = true;
        self.state.count = self.read_data.as_ref().map_or(0, |(i, _)| i.sources.len() as u32);
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            SourcesNotice::Loading => msg::settings_stash_server_loading(),
            SourcesNotice::Ready if self.state.count == 0 => msg::settings_stash_options_no_sources(),
            SourcesNotice::Ready => msg::settings_stash_options_sources_copy(),
            SourcesNotice::ReadFailed => msg::settings_stash_server_read_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_options_title()), msg::settings_stash_options_identify(), copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for IdentifySourcesPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok(read) => {
                            task_options::keep_identify(read.0.clone(), read.1.clone());
                            self.read_data = Some(read);
                            self.state.notice = SourcesNotice::Ready;
                        }
                        Err(()) => self.state.notice = SourcesNotice::ReadFailed,
                    }
                    self.rebuild();
                    seat(self.entry, self.form.key_at(0).map_or(0, |k| k.0), fx);
                    changed = true;
                }
                // A page pushed on top changed the list.
                if let Some(latest) = task_options::kept_identify() {
                    if self.load.is_none() && self.read_data.as_ref() != Some(&latest) {
                        self.read_data = Some(latest);
                        changed = true;
                    }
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

crate::focusable_via_view!(IdentifySourcesPage, InnerHost, view);

impl Screen<InnerHost> for IdentifySourcesPage {
    fn name(&self) -> &'static str { SOURCES_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_options_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

/// Save `identify` on a worker; answers it back (to keep) when Stash took it.
fn send_identify(identify: Identify) -> Option<Receiver<Result<Identify, ()>>> {
    spawn("stash-task-options", move |client| task_options::save_identify(client, &identify).map(|()| identify)
        .map_err(|e| log_failure("Identify's sources were not saved", &e)))
}

// ── One source ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourceRow { Up, Remove }

impl FormId for SourceRow {
    fn key(&self) -> RowKey {
        RowKey(match self { SourceRow::Up => 0, SourceRow::Remove => 1 })
    }
}

/// The source page's rows: *Move up* (not for the first), then *Remove*.
fn source_form(index: usize, busy: bool) -> Form<SourceRow, SourceRow, SettingsPage> {
    let mut section = FormSection::new("");
    if index > 0 {
        section = section.item(SourceRow::Up, RowKind::Button, SourceRow::Up, Row::new(msg::settings_stash_options_move_up()).detail(msg::settings_stash_options_move_up_detail()).dim(busy));
    }
    section = section.item(SourceRow::Remove, RowKind::Button, SourceRow::Remove, Row::new(msg::settings_stash_options_remove_source()).dim(busy));
    Form::new().section(section)
}

struct SourceState {
    failed: bool,
    busy: bool,
}

impl LogicalState for SourceState {
    fn write(&self, w: &mut Canon) {
        w.bool(self.failed).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-identify-source failed={} busy={}", self.failed, self.busy));
    }
}

/// **An Identify source**: move it up, or remove it.
pub(crate) struct IdentifySourcePage {
    entry: EntryId,
    index: usize,
    read_data: Option<(Identify, Vec<Choice>)>,
    form: FormTable<SourceRow, SourceRow, SettingsPage>,
    state: SourceState,
    save: Option<Receiver<Result<Identify, ()>>>,
}

impl IdentifySourcePage {
    pub(crate) fn new(entry: EntryId, index: u32) -> Self {
        let index = index as usize;
        let read_data = task_options::kept_identify().filter(|(i, _)| index < i.sources.len());
        let mut page = Self { entry, index, read_data, form: FormTable::new(BAND), state: SourceState { failed: false, busy: false }, save: None };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        self.form.table.compact = false;
        let keep = self.form.selected_id().copied();
        self.form.set(source_form(self.index, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let name = self.read_data.as_ref().and_then(|(i, _)| i.sources.get(self.index)).map_or("", |s| s.name.as_str());
        let copy = if self.state.failed { msg::settings_stash_server_save_failed() } else { msg::settings_stash_options_source_copy() };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_options_identify()), name, copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for IdentifySourcePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.read_data.is_none() {
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(identify) => {
                            let choices = self.read_data.as_ref().map(|(_, c)| c.clone()).unwrap_or_default();
                            task_options::keep_identify(identify, choices);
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
            ScreenEvent::FocusMoved { to, .. } => { form_focus(&mut self.form, to.elem); Handled::Yes }
            ScreenEvent::Activate(key) => {
                let Some(row) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                let Some((mut identify, _)) = self.read_data.clone() else { return Handled::Yes };
                if self.state.busy || self.index >= identify.sources.len() {
                    return Handled::Yes;
                }
                match row {
                    SourceRow::Up if self.index > 0 => identify.sources.swap(self.index, self.index - 1),
                    SourceRow::Up => return Handled::Yes,
                    SourceRow::Remove => { identify.sources.remove(self.index); }
                }
                self.save = send_identify(identify);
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

crate::focusable_via_view!(IdentifySourcePage, InnerHost, view);

impl Screen<InnerHost> for IdentifySourcePage {
    fn name(&self) -> &'static str { SOURCE_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_options_identify())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── Adding a source ────────────────────────────────────────────────────────────────────────

/// A row of the add page: a choice, by position among those left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct AddRow(usize);

impl FormId for AddRow {
    fn key(&self) -> RowKey {
        RowKey(self.0 as u32)
    }
}

/// The add page's rows: each source not yet in the list, a stash-box server marked as one.
fn add_form(left: &[&Choice], busy: bool) -> Form<AddRow, AddRow, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, c) in left.iter().enumerate() {
        let mut row = Row::new(c.name.as_str()).dim(busy);
        if matches!(c.source, task_options::SourceRef::StashBox(_)) {
            row = row.detail(msg::settings_stash_edit_stash_box());
        }
        section = section.item(AddRow(i), RowKind::Button, AddRow(i), row);
    }
    Form::new().section(section)
}

struct AddState {
    failed: bool,
    busy: bool,
}

impl LogicalState for AddState {
    fn write(&self, w: &mut Canon) {
        w.bool(self.failed).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-identify-add failed={} busy={}", self.failed, self.busy));
    }
}

/// **Add a source**: OK on one adds it at the end of the list and returns.
pub(crate) struct AddIdentifySourcePage {
    entry: EntryId,
    read_data: Option<(Identify, Vec<Choice>)>,
    form: FormTable<AddRow, AddRow, SettingsPage>,
    state: AddState,
    save: Option<Receiver<Result<Identify, ()>>>,
}

impl AddIdentifySourcePage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut page = Self { entry, read_data: task_options::kept_identify(), form: FormTable::new(BAND), state: AddState { failed: false, busy: false }, save: None };
        page.rebuild();
        page
    }

    fn left(&self) -> Vec<Choice> {
        self.read_data.as_ref().map(|(i, c)| left_to_add(i, c).into_iter().cloned().collect()).unwrap_or_default()
    }

    fn rebuild(&mut self) {
        self.form.table.compact = false;
        let left = self.left();
        let refs: Vec<&Choice> = left.iter().collect();
        self.form.set(add_form(&refs, self.state.busy), None);
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed {
            msg::settings_stash_server_save_failed()
        } else if self.left().is_empty() {
            msg::settings_stash_options_nothing_to_add()
        } else {
            msg::settings_stash_options_add_copy()
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_options_identify()), msg::settings_stash_options_add_source(), copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for AddIdentifySourcePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(identify) => {
                            let choices = self.read_data.as_ref().map(|(_, c)| c.clone()).unwrap_or_default();
                            task_options::keep_identify(identify, choices);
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
            ScreenEvent::FocusMoved { to, .. } => { form_focus(&mut self.form, to.elem); Handled::Yes }
            ScreenEvent::Activate(key) => {
                let Some(AddRow(i)) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                let (Some(choice), Some((mut identify, _))) = (self.left().get(i).cloned(), self.read_data.clone()) else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                // A new source starts with no options of its own: the run's options apply to it.
                identify.sources.push(task_options::IdentifySource { source: choice.source, name: choice.name, options: serde_json::Value::Null });
                self.save = send_identify(identify);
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

crate::focusable_via_view!(AddIdentifySourcePage, InnerHost, view);

impl Screen<InnerHost> for AddIdentifySourcePage {
    fn name(&self) -> &'static str { ADD_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_options_identify())) }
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
    use crate::stash::task_options::{IdentifySource, SourceRef};

    fn keys<Id: FormId + PartialEq + Clone, A: Clone>(form: &FormTable<Id, A, SettingsPage>) -> Vec<u32> {
        (0..30).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    fn read() -> (Identify, Vec<Choice>) {
        let db = Choice { source: SourceRef::StashBox("https://stashdb.org/graphql".into()), name: "StashDB".into() };
        let s = Choice { source: SourceRef::Scraper("s".into()), name: "Some scraper".into() };
        let identify = Identify { sources: vec![IdentifySource { source: db.source.clone(), name: db.name.clone(), options: serde_json::Value::Null }], options: serde_json::Value::Null };
        (identify, vec![db, s])
    }

    #[test]
    fn known_options_have_words_and_unknown_ones_are_spelled_out() {
        assert_eq!(switch_label("scanGenerateCovers"), msg::settings_stash_options_covers());
        assert_eq!(switch_label("covers"), msg::settings_stash_options_covers());
        assert_eq!(switch_label("scanGenerateThumbnails"), msg::settings_stash_options_thumbnails());
        assert_eq!(switch_label("newOptionFromTheFuture"), "New option from the future");
    }

    #[test]
    fn sources_are_numbered_and_add_offers_only_what_is_left() {
        let r = read();
        let mut form = FormTable::<SourcesRow, SourcesRow, SettingsPage>::new(BAND);
        form.set(sources_form(Some(&r)), None);
        assert_eq!(keys(&form), [1, 0]);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows[0].label, "1. StashDB");
        let left = left_to_add(&r.0, &r.1);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "Some scraper");
    }

    #[test]
    fn the_first_source_cannot_move_up() {
        let mut form = FormTable::<SourceRow, SourceRow, SettingsPage>::new(BAND);
        form.set(source_form(0, false), None);
        assert_eq!(keys(&form), [1]);
        form.set(source_form(2, false), None);
        assert_eq!(keys(&form), [0, 1]);
    }

    /// Every row of these pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        let names = ["rescan", "scanGenerateCovers", "scanGeneratePreviews", "scanGenerateImagePreviews", "scanGenerateSprites", "scanGeneratePhashes",
            "scanGenerateImagePhashes", "scanGenerateThumbnails", "scanGenerateClipPreviews", "markers", "markerImagePreviews", "markerScreenshots",
            "transcodes", "forceTranscodes", "interactiveHeatmapsSpeeds", "imageThumbnails", "overwrite"];
        let switches: Vec<Switch> = names.iter().map(|n| Switch { name: (*n).into(), on: true }).collect();
        let r = read();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let mut f = FormTable::<OptRow, OptRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(options_form(), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} options")));
            let mut f = FormTable::<SwitchRow, SwitchRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(switches_form(&switches, false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} switches")));
            let mut f = FormTable::<SourcesRow, SourcesRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(sources_form(Some(&r)), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} sources")));
            let mut f = FormTable::<SourceRow, SourceRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(source_form(1, false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} source")));
            let left = left_to_add(&r.0, &r.1);
            let mut f = FormTable::<AddRow, AddRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(add_form(&left, false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} add")));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
