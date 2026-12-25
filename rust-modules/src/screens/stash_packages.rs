//! **Packages**, pages of the Settings stack: scrapers or plugins installed into Stash from its
//! package sources, updated and removed (`stash::packages`).
//!
//! - [`PackagesPage`]: what is installed (each opens [`InstalledPage`]), *Update all* when any
//!   has an update, and the sources to install more from (each opens [`SourcePage`]). It follows
//!   the job a change started — its own, or one handed over by a page pushed on top
//!   (`stash::packages::hand_job`) — and reads the list again when it is over.
//! - [`InstalledPage`]: one installed package: *Update* (when its source has a newer release) and
//!   *Remove* (a second OK confirms).
//! - [`SourcePage`]: what one source offers; OK on a package not yet installed installs it.
//!
//! Nothing here blocks the frame: every read and change runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::packages::{self, Action, JobState, Kind, Package, Source};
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

/// The packages page's heartbeat word.
pub(crate) const NAME: &str = "stash-packages";
/// The installed package page's heartbeat word.
pub(crate) const INSTALLED_NAME: &str = "stash-package";
/// The source page's heartbeat word.
pub(crate) const SOURCE_NAME: &str = "stash-package-source";

/// How often a running job is asked about, in milliseconds of the frame clock.
const JOB_POLL_MS: u32 = 1_500;

/// A kind's page title.
fn title_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Scraper => msg::settings_stash_packages_scrapers(),
        Kind::Plugin => msg::settings_stash_packages_plugins(),
    }
}

/// A package's version line ("Version 1.2"), or nothing when it has none.
fn version_line(p: &Package) -> String {
    if p.version.is_empty() { String::new() } else { msg::settings_stash_plugins_version(&p.version) }
}

fn log_failure(what: &str, e: &crate::stash::graphql::GqlError) {
    nj_base::eventlog::log(&format!("stash: {what}: {}", crate::stash::tasks::describe(e)));
}

/// Start `action` on `packages` on a worker; answers the job's id.
fn start(kind: Kind, action: Action, packages: Vec<Package>) -> Option<Receiver<Result<String, ()>>> {
    spawn("stash-packages", move |client| packages::start(client, kind, action, &packages)
        .map_err(|e| log_failure("a package change was not started", &e)))
}

/// Seat the cursor on row `elem` of page `entry`.
fn seat(entry: EntryId, elem: u32, fx: &mut Effects<'_, InnerHost>) {
    fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)),
        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::Elem(FocusKey { entry, elem }) }))));
}

// ── The packages page ──────────────────────────────────────────────────────────────────────

/// A row of the packages page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row1 {
    /// An installed package, by position.
    Installed(usize),
    UpdateAll,
    /// A source, by position.
    Source(usize),
}

impl FormId for Row1 {
    fn key(&self) -> RowKey {
        RowKey(match self { Row1::UpdateAll => 0, Row1::Source(i) => 1 + *i as u32, Row1::Installed(i) => 100 + *i as u32 })
    }
}

/// The packages page's rows (none until read): installed, *Update all*, the sources.
fn packages_form(kind: Kind, lists: Option<(&[Package], &[Source])>, busy: bool) -> Form<Row1, Row1, SettingsPage> {
    let Some((installed, sources)) = lists else { return Form::new() };
    let mut mine = FormSection::new(msg::settings_stash_packages_installed()).visible(!installed.is_empty());
    for (i, p) in installed.iter().enumerate() {
        let mut row = Row::new(p.name.as_str()).detail(version_line(p)).chevron(true).dim(busy);
        if let Some(v) = &p.update {
            row = row.value(msg::settings_stash_packages_update_to(v));
        }
        mine = mine.item(Row1::Installed(i), RowKind::Nav(SettingsPage::InstalledPackage(kind, i as u32)), Row1::Installed(i), row);
    }
    let updates = installed.iter().filter(|p| p.update.is_some()).count();
    let all = FormSection::new("").visible(updates > 0).item(Row1::UpdateAll, RowKind::Button, Row1::UpdateAll,
        Row::new(msg::settings_stash_packages_update_all()).detail(msg::settings_stash_packages_update_all_detail(updates as i64)).dim(busy));
    let mut more = FormSection::new(msg::settings_stash_packages_install_from()).visible(!sources.is_empty());
    for (i, s) in sources.iter().enumerate() {
        more = more.item(Row1::Source(i), RowKind::Nav(SettingsPage::PackageSource(kind, i as u32)), Row1::Source(i),
            Row::new(s.name.as_str()).detail(s.url.as_str()).chevron(true).dim(busy));
    }
    Form::new().section(all).section(mine).section(more)
}

/// What the packages page says above its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Notice { Loading, Ready, Working, Done, Failed(String), ReadFailed }

struct PackagesState {
    sel: RowKey,
    notice: Notice,
    installed: u32,
}

impl LogicalState for PackagesState {
    fn write(&self, w: &mut Canon) {
        let n = match &self.notice { Notice::Loading => 0, Notice::Ready => 1, Notice::Working => 2, Notice::Done => 3, Notice::Failed(_) => 4, Notice::ReadFailed => 5 };
        w.u32(self.sel.0).u8(n).u32(self.installed);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-packages sel={} notice={:?} installed={}", self.sel.0, self.notice, self.installed));
    }
}

/// **Scrapers** / **Install or update plugins**: one kind's packages.
pub(crate) struct PackagesPage {
    entry: EntryId,
    kind: Kind,
    form: FormTable<Row1, Row1, SettingsPage>,
    state: PackagesState,
    copy: String,
    lists: Option<(Vec<Package>, Vec<Source>)>,
    read: Option<Receiver<Result<(Vec<Package>, Vec<Source>), ()>>>,
    /// *Update all*'s answer: the job's id.
    starting: Option<Receiver<Result<String, ()>>>,
    /// The job being followed, and its last answer on its way.
    job: Option<String>,
    asking: Option<Receiver<Result<JobState, ()>>>,
    asked_at: Option<u32>,
}

impl PackagesPage {
    pub(crate) fn new(entry: EntryId, kind: Kind) -> Self {
        let mut page = Self {
            entry, kind, form: FormTable::new(BAND),
            state: PackagesState { sel: Row1::UpdateAll.key(), notice: Notice::Loading, installed: 0 },
            copy: String::new(), lists: None, read: None, starting: None, job: None, asking: None, asked_at: None,
        };
        page.read();
        page.rebuild();
        page
    }

    fn read(&mut self) {
        let kind = self.kind;
        self.read = spawn("stash-packages", move |client| {
            let both = packages::installed(client, kind).and_then(|installed| Ok((installed, packages::sources(client, kind)?)));
            both.map_err(|e| log_failure("the packages could not be read", &e))
        });
        if self.read.is_none() {
            self.state.notice = Notice::ReadFailed;
        }
    }

    fn busy(&self) -> bool {
        self.job.is_some() || self.starting.is_some() || self.read.is_some()
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        let lists = self.lists.as_ref().map(|(i, s)| (i.as_slice(), s.as_slice()));
        self.form.set(packages_form(self.kind, lists, self.busy()), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
        self.copy = match &self.state.notice {
            Notice::Loading => msg::settings_stash_server_loading().into(),
            Notice::Ready if self.lists.as_ref().is_some_and(|(i, s)| i.is_empty() && s.is_empty()) => msg::settings_stash_packages_none().into(),
            Notice::Ready => msg::settings_stash_packages_copy().into(),
            Notice::Working => msg::settings_stash_packages_working().into(),
            Notice::Done => msg::settings_stash_packages_done().into(),
            Notice::Failed(why) if why.is_empty() => msg::settings_stash_packages_failed().into(),
            Notice::Failed(why) => msg::settings_stash_packages_failed_because(why),
            Notice::ReadFailed => msg::settings_stash_server_read_failed().into(),
        };
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()), title_of(self.kind), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Drain the workers, follow the job, and take one handed over; whether anything changed.
    fn tick(&mut self, now: u32, fx: &mut Effects<'_, InnerHost>) -> bool {
        let mut changed = false;
        let first = self.lists.is_none();
        if let Some(answer) = poll(&self.read) {
            self.read = None;
            match answer {
                Ok((installed, sources)) => {
                    packages::keep_lists(self.kind, installed.clone(), sources.clone());
                    self.state.installed = installed.len() as u32;
                    self.lists = Some((installed, sources));
                    if matches!(self.state.notice, Notice::Loading) {
                        self.state.notice = Notice::Ready;
                    }
                }
                Err(()) => self.state.notice = Notice::ReadFailed,
            }
            changed = true;
        }
        if let Some(answer) = poll(&self.starting) {
            self.starting = None;
            match answer {
                Ok(id) => { self.job = Some(id); self.state.notice = Notice::Working; }
                Err(()) => self.state.notice = Notice::Failed(String::new()),
            }
            changed = true;
        }
        if let Some(id) = packages::take_job(self.kind) {
            self.job = Some(id);
            self.asked_at = None;
            self.state.notice = Notice::Working;
            changed = true;
        }
        // Follow the job: ask how it is doing every so often; when it is over, read the list again.
        if let Some(answer) = poll(&self.asking) {
            self.asking = None;
            match answer {
                Ok(JobState::Busy) | Err(()) => {}
                Ok(JobState::Done) => { self.job = None; self.state.notice = Notice::Done; self.read(); changed = true; }
                Ok(JobState::Failed(why)) => { self.job = None; self.state.notice = Notice::Failed(why); self.read(); changed = true; }
            }
        }
        if let (Some(id), None) = (&self.job, &self.asking) {
            if self.asked_at.is_none_or(|at| now.wrapping_sub(at) >= JOB_POLL_MS) {
                self.asked_at = Some(now);
                let id = id.clone();
                self.asking = spawn("stash-packages", move |client| packages::job(client, &id).map_err(|e| log_failure("a package job could not be read", &e)));
            }
        }
        if changed {
            self.rebuild();
            if first && self.lists.is_some() {
                self.state.sel = self.form.key_at(0).unwrap_or(self.state.sel);
                seat(self.entry, self.state.sel.0, fx);
            }
        }
        changed
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if row == Row1::UpdateAll && !self.busy() {
            self.starting = start(self.kind, Action::Update, Vec::new());
            if self.starting.is_none() {
                self.state.notice = Notice::Failed(String::new());
            }
            self.rebuild();
            fx.invalidate(nj_machine::present::Provenance::Input);
        }
    }
}

impl Machine<InnerHost> for PackagesPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.tick(t.ms, fx) {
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

crate::focusable_via_view!(PackagesPage, InnerHost, view);

impl Screen<InnerHost> for PackagesPage {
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

// ── One installed package ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row2 { Update, Remove }

impl FormId for Row2 {
    fn key(&self) -> RowKey {
        RowKey(match self { Row2::Update => 0, Row2::Remove => 1 })
    }
}

/// The installed package page's rows: *Update* when there is one, then *Remove*.
fn installed_form(p: &Package, busy: bool) -> Form<Row2, Row2, SettingsPage> {
    let mut section = FormSection::new("");
    if let Some(v) = &p.update {
        section = section.item(Row2::Update, RowKind::Button, Row2::Update, Row::new(msg::settings_stash_packages_update_to(v)).dim(busy));
    }
    section = section.item(Row2::Remove, RowKind::Button, Row2::Remove,
        Row::new(msg::settings_stash_packages_remove()).detail(msg::settings_stash_packages_remove_detail()).dim(busy));
    Form::new().section(section)
}

struct InstalledState {
    sel: RowKey,
    confirm: bool,
    failed: bool,
    busy: bool,
}

impl LogicalState for InstalledState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.confirm).bool(self.failed).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-package sel={} confirm={} failed={} busy={}", self.sel.0, self.confirm, self.failed, self.busy));
    }
}

/// **An installed package**: update it or remove it. Either starts a job, hands it to the packages
/// page, and returns there.
pub(crate) struct InstalledPage {
    entry: EntryId,
    kind: Kind,
    package: Option<Package>,
    form: FormTable<Row2, Row2, SettingsPage>,
    state: InstalledState,
    starting: Option<Receiver<Result<String, ()>>>,
}

impl InstalledPage {
    pub(crate) fn new(entry: EntryId, kind: Kind, index: u32) -> Self {
        let package = packages::kept_installed(kind, index as usize);
        let first = if package.as_ref().is_some_and(|p| p.update.is_some()) { Row2::Update } else { Row2::Remove };
        let mut page = Self {
            entry, kind, package, form: FormTable::new(BAND),
            state: InstalledState { sel: first.key(), confirm: false, failed: false, busy: false },
            starting: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        self.form.table.compact = false;
        let form = self.package.as_ref().map_or_else(Form::new, |p| installed_form(p, self.state.busy));
        let keep = self.form.selected_id().copied();
        self.form.set(form, keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed {
            msg::settings_stash_packages_failed()
        } else if self.state.confirm {
            msg::settings_stash_packages_confirm_remove()
        } else {
            msg::settings_stash_packages_installed_copy()
        };
        let title = self.package.as_ref().map_or("", |p| p.name.as_str());
        TableScreen::new(Header::new(RouteLayout::screen(), Some(title_of(self.kind)), title, copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for InstalledPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.package.is_none() {
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                if let Some(answer) = poll(&self.starting) {
                    self.starting = None;
                    self.state.busy = false;
                    match answer {
                        // Started: the packages page follows it from here.
                        Ok(id) => { packages::hand_job(self.kind, id); fx.push(Fx::Nav(NavOp::Pop)); }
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
                    if key != self.state.sel && self.state.confirm {
                        self.state.confirm = false;
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => {
                let Some(row) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                let Some(p) = self.package.clone() else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                let action = match row {
                    Row2::Update => Some(Action::Update),
                    // Removing asks first.
                    Row2::Remove if !self.state.confirm => { self.state.confirm = true; None }
                    Row2::Remove => Some(Action::Remove),
                };
                if let Some(action) = action {
                    self.starting = start(self.kind, action, vec![p]);
                    self.state.busy = self.starting.is_some();
                    self.state.failed = self.starting.is_none();
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(InstalledPage, InnerHost, view);

impl Screen<InnerHost> for InstalledPage {
    fn name(&self) -> &'static str { INSTALLED_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(title_of(self.kind))) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── A source ───────────────────────────────────────────────────────────────────────────────

/// A row of the source page: a package, by position.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Offer(usize);

impl FormId for Offer {
    fn key(&self) -> RowKey {
        RowKey(self.0 as u32)
    }
}

/// The source page's rows: every package it offers, an installed one marked and dimmed.
fn source_form(kind: Kind, offered: &[Package], busy: bool) -> Form<Offer, Offer, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, p) in offered.iter().enumerate() {
        let installed = packages::is_installed(kind, &p.id);
        let mut row = Row::new(p.name.as_str()).detail(version_line(p)).dim(busy || installed);
        if installed {
            row = row.value(msg::settings_stash_packages_is_installed());
        }
        section = section.item(Offer(i), RowKind::Button, Offer(i), row);
    }
    Form::new().section(section)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SourceNotice { Loading, Ready, Empty, ReadFailed, StartFailed }

struct SourceState {
    sel: RowKey,
    notice: SourceNotice,
    busy: bool,
    count: u32,
}

impl LogicalState for SourceState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy).u32(self.count);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-package-source sel={} notice={:?} busy={} count={}", self.sel.0, self.notice, self.busy, self.count));
    }
}

/// **A package source**: what it offers; OK on one installs it, hands the job to the packages page
/// and returns there.
pub(crate) struct SourcePage {
    entry: EntryId,
    kind: Kind,
    source: Option<Source>,
    offered: Vec<Package>,
    form: FormTable<Offer, Offer, SettingsPage>,
    state: SourceState,
    load: Option<Receiver<Result<Vec<Package>, ()>>>,
    starting: Option<Receiver<Result<String, ()>>>,
}

impl SourcePage {
    pub(crate) fn new(entry: EntryId, kind: Kind, index: u32) -> Self {
        let source = packages::kept_source(kind, index as usize);
        let mut page = Self {
            entry, kind, source, offered: Vec::new(), form: FormTable::new(BAND),
            state: SourceState { sel: RowKey(0), notice: SourceNotice::Loading, busy: false, count: 0 },
            load: None, starting: None,
        };
        // The index is slow to fetch: one fetched this session is used again.
        match page.source.as_ref().and_then(|s| packages::kept_available(kind, &s.url)) {
            Some(offered) => page.take(offered),
            None => {
                let url = page.source.as_ref().map(|s| s.url.clone()).unwrap_or_default();
                page.load = spawn("stash-packages", move |client| packages::available(client, kind, &url)
                    .map_err(|e| log_failure("a package source could not be read", &e)));
                if page.load.is_none() {
                    page.state.notice = SourceNotice::ReadFailed;
                }
            }
        }
        page.rebuild();
        page
    }

    fn take(&mut self, offered: Vec<Package>) {
        self.state.notice = if offered.is_empty() { SourceNotice::Empty } else { SourceNotice::Ready };
        self.state.count = offered.len() as u32;
        self.offered = offered;
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(source_form(self.kind, &self.offered, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            SourceNotice::Loading => msg::settings_stash_packages_fetching(),
            SourceNotice::Ready => msg::settings_stash_packages_source_copy(),
            SourceNotice::Empty => msg::settings_stash_packages_source_empty(),
            SourceNotice::ReadFailed => msg::settings_stash_packages_source_failed(),
            SourceNotice::StartFailed => msg::settings_stash_packages_failed(),
        };
        let title = self.source.as_ref().map_or("", |s| s.name.as_str());
        TableScreen::new(Header::new(RouteLayout::screen(), Some(title_of(self.kind)), title, copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for SourcePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.source.is_none() {
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok(offered) => {
                            if let Some(s) = &self.source {
                                packages::keep_available(self.kind, &s.url, offered.clone());
                            }
                            self.take(offered);
                        }
                        Err(()) => self.state.notice = SourceNotice::ReadFailed,
                    }
                    self.rebuild();
                    seat(self.entry, 0, fx);
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                if let Some(answer) = poll(&self.starting) {
                    self.starting = None;
                    self.state.busy = false;
                    match answer {
                        Ok(id) => { packages::hand_job(self.kind, id); fx.push(Fx::Nav(NavOp::Pop)); }
                        Err(()) => self.state.notice = SourceNotice::StartFailed,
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
                let Some(Offer(i)) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                let Some(p) = self.offered.get(i).cloned() else { return Handled::Yes };
                if self.state.busy || packages::is_installed(self.kind, &p.id) {
                    return Handled::Yes;
                }
                self.starting = start(self.kind, Action::Install, vec![p]);
                self.state.busy = self.starting.is_some();
                if self.starting.is_none() {
                    self.state.notice = SourceNotice::StartFailed;
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(SourcePage, InnerHost, view);

impl Screen<InnerHost> for SourcePage {
    fn name(&self) -> &'static str { SOURCE_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(title_of(self.kind))) }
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

    fn package(id: &str, update: Option<&str>) -> Package {
        Package { id: id.into(), name: format!("Package {id}"), version: "1.0".into(), date: String::new(), source_url: "u".into(), update: update.map(str::to_string) }
    }

    fn keys<Id: FormId + PartialEq + Clone, A: Clone>(form: &FormTable<Id, A, SettingsPage>) -> Vec<u32> {
        (0..40).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    #[test]
    fn update_all_shows_only_when_something_has_an_update() {
        let sources = [Source { name: "Community".into(), url: "u".into() }];
        let mut form = FormTable::<Row1, Row1, SettingsPage>::new(BAND);
        form.set(packages_form(Kind::Scraper, Some((&[package("a", Some("2.0")), package("b", None)], &sources)), false), None);
        assert_eq!(keys(&form), [0, 100, 101, 1]);
        form.set(packages_form(Kind::Scraper, Some((&[package("b", None)], &sources)), false), None);
        assert_eq!(keys(&form), [100, 1], "nothing to update: no Update all");
        form.set(packages_form(Kind::Scraper, None, false), None);
        assert!(keys(&form).is_empty());
    }

    #[test]
    fn an_installed_package_offers_update_only_when_there_is_one() {
        let mut form = FormTable::<Row2, Row2, SettingsPage>::new(BAND);
        form.set(installed_form(&package("a", Some("2.0")), false), None);
        assert_eq!(keys(&form), [0, 1]);
        form.set(installed_form(&package("a", None), false), None);
        assert_eq!(keys(&form), [1]);
    }

    #[test]
    fn a_source_marks_what_is_installed() {
        packages::keep_lists(Kind::Plugin, vec![package("a", None)], vec![]);
        let mut form = FormTable::<Offer, Offer, SettingsPage>::new(BAND);
        form.set(source_form(Kind::Plugin, &[package("a", None), package("b", None)], false), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows[0].dim && rows[0].value.as_deref() == Some(msg::settings_stash_packages_is_installed()));
        assert!(!rows[1].dim && rows[1].value.is_none());
    }

    /// Every row of the three pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        let sources = [Source { name: "Community (stable)".into(), url: "https://stashapp.github.io/CommunityScrapers/stable/index.yml".into() }];
        packages::keep_lists(Kind::Scraper, vec![package("a", None)], vec![]);
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let mut f = FormTable::<Row1, Row1, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(packages_form(Kind::Scraper, Some((&[package("a", Some("2024.06.01"))], &sources)), false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} packages")));
            let mut f = FormTable::<Row2, Row2, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(installed_form(&package("a", Some("2024.06.01")), false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} installed")));
            let mut f = FormTable::<Offer, Offer, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(source_form(Kind::Scraper, &[package("a", None)], false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} source")));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
