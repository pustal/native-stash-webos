//! **Stash server**, pages of the Settings stack: the Stash server's own library folders and
//! transcoding settings, changed from the television (`stash::server`).
//!
//! - [`ServerPage`]: the library folders (each opens [`FolderPage`]), *Add a folder* (opens
//!   [`BrowsePage`]), the two largest transcode sizes and the parallel-task count (each opens
//!   [`ChoicePage`]), and hardware acceleration, a switch.
//! - [`FolderPage`]: what one folder is scanned for (videos and images, videos, images), and
//!   *Remove folder*, which asks for a second OK.
//! - [`BrowsePage`]: the server's disk, one folder at a time: *Add this folder*, *Up one folder*,
//!   and the folders inside.
//! - [`ChoicePage`]: one of the transcode sizes or the parallel-task count.
//!
//! Nothing here blocks the frame: every read and save runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks. Every save sends one setting and answers the settings as Stash
//! now has them, kept in `stash::server::current`; the page underneath follows that on its ticks,
//! so a page that saved only has to pop.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::server::{self, Change, Contents, Directory, Folder, General, Resolution};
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

/// The server page's heartbeat word.
pub(crate) const NAME: &str = "stash-server";
/// The folder page's heartbeat word.
pub(crate) const FOLDER_NAME: &str = "stash-folder";
/// The browse page's heartbeat word.
pub(crate) const BROWSE_NAME: &str = "stash-browse";
/// The choice page's heartbeat word.
pub(crate) const CHOICE_NAME: &str = "stash-choice";

/// Which setting a [`ChoicePage`] chooses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ServerChoice {
    /// The largest transcode Generate makes.
    MaxTranscode,
    /// The largest transcode made while a scene plays.
    MaxStreaming,
    /// How many tasks run at once.
    ParallelTasks,
}

impl ServerChoice {
    /// The setting's name, the choice page's title and its row on the server page.
    fn label(self) -> &'static str {
        match self {
            ServerChoice::MaxTranscode => msg::settings_stash_server_max_transcode(),
            ServerChoice::MaxStreaming => msg::settings_stash_server_max_streaming(),
            ServerChoice::ParallelTasks => msg::settings_stash_server_parallel(),
        }
    }

    /// How many choices there are.
    fn len(self) -> usize {
        match self {
            ServerChoice::MaxTranscode | ServerChoice::MaxStreaming => Resolution::ALL.len(),
            ServerChoice::ParallelTasks => server::PARALLEL.len(),
        }
    }

    /// Choice `i`'s row text.
    fn text(self, i: usize) -> String {
        match self {
            ServerChoice::MaxTranscode | ServerChoice::MaxStreaming => resolution_text(Resolution::ALL[i]),
            ServerChoice::ParallelTasks => parallel_text(server::PARALLEL[i]),
        }
    }

    /// The position of `general`'s value among the choices (`None` for a parallel-task count set
    /// in the web interface that is not one of [`server::PARALLEL`]).
    fn chosen(self, general: &General) -> Option<usize> {
        match self {
            ServerChoice::MaxTranscode => Resolution::ALL.iter().position(|r| *r == general.max_transcode),
            ServerChoice::MaxStreaming => Resolution::ALL.iter().position(|r| *r == general.max_streaming),
            ServerChoice::ParallelTasks => server::PARALLEL.iter().position(|n| *n == general.parallel_tasks),
        }
    }

    /// The change that makes choice `i` the setting.
    fn change(self, i: usize) -> Change {
        match self {
            ServerChoice::MaxTranscode => Change::MaxTranscode(Resolution::ALL[i]),
            ServerChoice::MaxStreaming => Change::MaxStreaming(Resolution::ALL[i]),
            ServerChoice::ParallelTasks => Change::ParallelTasks(server::PARALLEL[i]),
        }
    }

    /// `general`'s value as its row on the server page shows it.
    fn value(self, general: &General) -> String {
        match self {
            ServerChoice::MaxTranscode => resolution_text(general.max_transcode),
            ServerChoice::MaxStreaming => resolution_text(general.max_streaming),
            ServerChoice::ParallelTasks => parallel_text(general.parallel_tasks),
        }
    }
}

/// A transcode size as the viewer reads it.
fn resolution_text(r: Resolution) -> String {
    r.lines().map_or_else(|| msg::settings_stash_server_original().to_string(), str::to_string)
}

/// A parallel-task count as the viewer reads it (`0` is *Automatic*).
fn parallel_text(n: u32) -> String {
    if n == 0 { msg::settings_stash_server_automatic().to_string() } else { n.to_string() }
}

/// What a folder is scanned for, as its row says it.
fn contents_text(c: Contents) -> &'static str {
    match c {
        Contents::Both => msg::settings_stash_server_videos_and_images(),
        Contents::Videos => msg::settings_stash_server_videos(),
        Contents::Images => msg::settings_stash_server_images(),
    }
}

/// Save `change` on a worker; the settings Stash answers come back (and are kept as
/// `server::current`).
fn send(change: Change) -> Option<Receiver<Result<General, ()>>> {
    spawn("stash-server", move |client| server::save(client, &change).map_err(|e| {
        nj_base::eventlog::log(&format!("stash: a server setting was not saved: {}", crate::stash::tasks::describe(&e)));
    }))
}

/// Seat the cursor on row `elem` of page `entry` (a pushed page is entered on its first row by the
/// Settings stack; a page that must open elsewhere does this on its first tick).
fn seat(entry: EntryId, elem: u32, fx: &mut Effects<'_, InnerHost>) {
    fx.push(Fx::Deliver(
        MachineId::Instance(InstanceId(0)),
        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::Elem(FocusKey { entry, elem }) })),
    ));
}

// ── The server page ────────────────────────────────────────────────────────────────────────

/// A row of the server page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowId {
    /// A library folder, by position.
    Folder(usize),
    AddFolder,
    Choice(ServerChoice),
    HardwareAcceleration,
}

impl FormId for RowId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            RowId::AddFolder => 1,
            RowId::Choice(ServerChoice::MaxTranscode) => 2,
            RowId::Choice(ServerChoice::MaxStreaming) => 3,
            RowId::HardwareAcceleration => 4,
            RowId::Choice(ServerChoice::ParallelTasks) => 5,
            RowId::Folder(i) => 100 + *i as u32,
        })
    }
}

/// The server page's rows from the settings (none until they are read), dimmed while a save is
/// on its way.
fn server_form(general: Option<&General>, busy: bool) -> Form<RowId, RowId, SettingsPage> {
    let Some(g) = general else { return Form::new() };
    let mut folders = FormSection::new(msg::settings_stash_server_folders());
    for (i, folder) in g.folders.iter().enumerate() {
        folders = folders.item(RowId::Folder(i), RowKind::Nav(SettingsPage::ServerFolder(i as u32)), RowId::Folder(i),
            Row::new(server::last_part(&folder.path)).detail(folder.path.as_str()).value(contents_text(Contents::of(folder))).chevron(true).dim(busy));
    }
    folders = folders.item(RowId::AddFolder, RowKind::Nav(SettingsPage::BrowseFolder), RowId::AddFolder,
        Row::new(msg::settings_stash_server_add_folder()).detail(msg::settings_stash_server_add_folder_detail()).chevron(true).dim(busy));
    let choice = |which: ServerChoice, detail: &str| {
        Row::new(which.label()).detail(detail).value(which.value(g)).chevron(true).dim(busy)
    };
    let transcoding = FormSection::new(msg::settings_stash_server_transcoding())
        .item(RowId::Choice(ServerChoice::MaxTranscode), RowKind::Nav(SettingsPage::ServerChoice(ServerChoice::MaxTranscode)),
            RowId::Choice(ServerChoice::MaxTranscode), choice(ServerChoice::MaxTranscode, msg::settings_stash_server_max_transcode_detail()))
        .item(RowId::Choice(ServerChoice::MaxStreaming), RowKind::Nav(SettingsPage::ServerChoice(ServerChoice::MaxStreaming)),
            RowId::Choice(ServerChoice::MaxStreaming), choice(ServerChoice::MaxStreaming, msg::settings_stash_server_max_streaming_detail()))
        .item(RowId::HardwareAcceleration, RowKind::Toggle, RowId::HardwareAcceleration,
            Row::new(msg::settings_stash_server_hardware()).detail(msg::settings_stash_server_hardware_detail()).toggle(g.hardware_acceleration).dim(busy))
        .item(RowId::Choice(ServerChoice::ParallelTasks), RowKind::Nav(SettingsPage::ServerChoice(ServerChoice::ParallelTasks)),
            RowId::Choice(ServerChoice::ParallelTasks), choice(ServerChoice::ParallelTasks, msg::settings_stash_server_parallel_detail()));
    Form::new().section(folders).section(transcoding)
}

/// What the server page says above its rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Notice { Loading, Ready, ReadFailed, SaveFailed }

struct ServerState {
    sel: RowKey,
    notice: Notice,
    busy: bool,
    general: Option<General>,
}

impl LogicalState for ServerState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy);
        if let Some(g) = &self.general {
            w.u32(g.folders.len() as u32).bool(g.hardware_acceleration).u32(g.parallel_tasks)
                .str(g.max_transcode.wire()).str(g.max_streaming.wire());
            for f in &g.folders {
                w.str(&f.path).bool(f.exclude_video).bool(f.exclude_image);
            }
        }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-server sel={} notice={:?} busy={} folders={}", self.sel.0, self.notice, self.busy,
            self.general.as_ref().map_or(0, |g| g.folders.len())));
    }
}

/// **Stash server**: the server's library folders and transcoding settings.
pub(crate) struct ServerPage {
    entry: EntryId,
    form: FormTable<RowId, RowId, SettingsPage>,
    state: ServerState,
    read: Option<Receiver<Result<General, ()>>>,
    save: Option<Receiver<Result<General, ()>>>,
}

impl ServerPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let read = spawn("stash-server", |client| server::read(client).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: the server settings could not be read: {}", crate::stash::tasks::describe(&e)));
        }));
        let notice = if read.is_some() { Notice::Loading } else { Notice::ReadFailed };
        let mut page = Self {
            entry, form: FormTable::new(BAND),
            state: ServerState { sel: RowId::AddFolder.key(), notice, busy: false, general: None },
            read, save: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(server_form(self.state.general.as_ref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            Notice::Loading => msg::settings_stash_server_loading(),
            Notice::Ready => msg::settings_stash_server_copy(),
            Notice::ReadFailed => msg::settings_stash_server_read_failed(),
            Notice::SaveFailed => msg::settings_stash_server_save_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()),
            msg::settings_stash_server_title(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Drain the workers and follow `server::current`; whether anything changed.
    fn tick(&mut self) -> bool {
        let mut changed = false;
        let first_read = self.state.general.is_none();
        if let Some(answer) = poll(&self.read) {
            self.read = None;
            match answer {
                Ok(g) => { self.state.general = Some(g); self.state.notice = Notice::Ready; }
                Err(()) => self.state.notice = Notice::ReadFailed,
            }
            changed = true;
        }
        if let Some(answer) = poll(&self.save) {
            self.save = None;
            self.state.busy = false;
            match answer {
                Ok(g) => { self.state.general = Some(g); self.state.notice = Notice::Ready; }
                Err(()) => self.state.notice = Notice::SaveFailed,
            }
            changed = true;
        }
        // A page pushed on top saved: its answer is the settings now.
        if let Some(latest) = server::current() {
            if self.read.is_none() && self.save.is_none() && self.state.general.as_ref() != Some(&latest) {
                self.state.general = Some(latest);
                self.state.notice = Notice::Ready;
                changed = true;
            }
        }
        if changed {
            self.rebuild();
            // The rows appeared: put the cursor on the first one.
            if first_read && self.state.general.is_some() {
                self.state.sel = self.form.key_at(0).unwrap_or(self.state.sel);
            }
        }
        changed
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(id) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy {
            return;
        }
        if id == RowId::HardwareAcceleration {
            if let Some(g) = &self.state.general {
                self.save = send(Change::HardwareAcceleration(!g.hardware_acceleration));
                self.state.busy = self.save.is_some();
                if self.save.is_none() {
                    self.state.notice = Notice::SaveFailed;
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
            }
        }
    }
}

impl Machine<InnerHost> for ServerPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let first_read = self.state.general.is_none();
                if self.tick() {
                    if first_read && self.state.general.is_some() {
                        seat(self.entry, self.state.sel.0, fx);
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

crate::focusable_via_view!(ServerPage, InnerHost, view);

impl Screen<InnerHost> for ServerPage {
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

// ── A library folder ───────────────────────────────────────────────────────────────────────

/// A row of the folder page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FolderRow {
    /// What it is scanned for, by position in [`Contents::ALL`].
    Contents(usize),
    Remove,
}

impl FormId for FolderRow {
    fn key(&self) -> RowKey {
        RowKey(match self { FolderRow::Remove => 0, FolderRow::Contents(i) => *i as u32 + 1 })
    }
}

/// The folder page's rows: the three choices (the folder's own checked), then *Remove folder*.
fn folder_form(folder: &Folder, busy: bool) -> Form<FolderRow, FolderRow, SettingsPage> {
    let now = Contents::of(folder);
    let mut choices = FormSection::new(msg::settings_stash_server_scan_for());
    for (i, c) in Contents::ALL.iter().enumerate() {
        choices = choices.item(FolderRow::Contents(i), RowKind::Choice, FolderRow::Contents(i),
            Row::new(contents_text(*c)).checked(*c == now).dim(busy));
    }
    let remove = FormSection::new("").item(FolderRow::Remove, RowKind::Button, FolderRow::Remove,
        Row::new(msg::settings_stash_server_remove_folder()).detail(msg::settings_stash_server_remove_folder_detail()).dim(busy));
    Form::new().section(choices).section(remove)
}

/// What the folder page says above its rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FolderNotice { Ready, ConfirmRemove, SaveFailed }

struct FolderState {
    sel: RowKey,
    notice: FolderNotice,
    busy: bool,
}

impl LogicalState for FolderState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-folder sel={} notice={:?} busy={}", self.sel.0, self.notice, self.busy));
    }
}

/// **A library folder**: what Stash scans it for, or remove it from the library (its files stay on
/// the disk; the next Clean removes what Stash knew of them).
pub(crate) struct FolderPage {
    entry: EntryId,
    /// The folder as the page opened on it; the page pops if it is no longer in the list.
    folder: Option<Folder>,
    form: FormTable<FolderRow, FolderRow, SettingsPage>,
    state: FolderState,
    save: Option<Receiver<Result<General, ()>>>,
    seated: bool,
}

impl FolderPage {
    pub(crate) fn new(entry: EntryId, index: u32) -> Self {
        let folder = server::current().and_then(|g| g.folders.get(index as usize).cloned());
        let sel = folder.as_ref().map_or(FolderRow::Remove, |f| {
            FolderRow::Contents(Contents::ALL.iter().position(|c| *c == Contents::of(f)).unwrap_or(0))
        }).key();
        let mut page = Self {
            entry, folder, form: FormTable::new(BAND),
            state: FolderState { sel, notice: FolderNotice::Ready, busy: false },
            save: None, seated: false,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        let form = self.folder.as_ref().map_or_else(Form::new, |f| folder_form(f, self.state.busy));
        self.form.set(form, keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            FolderNotice::Ready => msg::settings_stash_server_folder_copy(),
            FolderNotice::ConfirmRemove => msg::settings_stash_server_confirm_remove(),
            FolderNotice::SaveFailed => msg::settings_stash_server_save_failed(),
        };
        let title = self.folder.as_ref().map_or("", |f| server::last_part(&f.path));
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_server_title()), title, copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Save the folder list with this folder changed (`Some`) or removed (`None`).
    fn save_folder(&mut self, replacement: Option<Folder>) {
        let Some(mut folders) = server::current().map(|g| g.folders) else { return };
        // The list as Stash answered last; the folder is found by path, not position, in case it moved.
        let Some(at) = self.folder.as_ref().and_then(|f| folders.iter().position(|x| x.path == f.path)) else { return };
        match replacement {
            Some(f) => folders[at] = f,
            None => { folders.remove(at); }
        }
        self.save = send(Change::Folders(folders));
        self.state.busy = self.save.is_some();
        if self.save.is_none() {
            self.state.notice = FolderNotice::SaveFailed;
        }
    }
}

impl Machine<InnerHost> for FolderPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.folder.is_none() {
                    // Opened on a folder that is not there (a stale position): nothing to do here.
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                if !self.seated {
                    self.seated = true;
                    seat(self.entry, self.state.sel.0, fx);
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        // Saved: the server page follows `server::current`.
                        Ok(_) => fx.push(Fx::Nav(NavOp::Pop)),
                        Err(()) => self.state.notice = FolderNotice::SaveFailed,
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
                    // Moving off Remove takes its question back.
                    if key != self.state.sel && self.state.notice == FolderNotice::ConfirmRemove {
                        self.state.notice = FolderNotice::Ready;
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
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
                    FolderRow::Contents(i) => {
                        let Some(folder) = &self.folder else { return Handled::Yes };
                        if Contents::ALL[i] == Contents::of(folder) {
                            fx.push(Fx::Nav(NavOp::Pop));
                        } else {
                            let changed = Contents::ALL[i].apply(folder);
                            self.save_folder(Some(changed));
                        }
                    }
                    // Removing asks first: the first OK explains, the second removes.
                    FolderRow::Remove if self.state.notice != FolderNotice::ConfirmRemove => self.state.notice = FolderNotice::ConfirmRemove,
                    FolderRow::Remove => self.save_folder(None),
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(FolderPage, InnerHost, view);

impl Screen<InnerHost> for FolderPage {
    fn name(&self) -> &'static str { FOLDER_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_server_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── Browsing the server's folders ──────────────────────────────────────────────────────────

/// A row of the browse page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BrowseRow {
    Add,
    Up,
    /// A folder inside, by position.
    Into(usize),
}

impl FormId for BrowseRow {
    fn key(&self) -> RowKey {
        RowKey(match self { BrowseRow::Add => 0, BrowseRow::Up => 1, BrowseRow::Into(i) => *i as u32 + 2 })
    }
}

/// The browse page's rows for `dir`: *Add this folder* (dimmed when it is already a library
/// folder), *Up one folder* when there is one, then the folders inside.
fn browse_form(dir: Option<&Directory>, already: bool, busy: bool) -> Form<BrowseRow, BrowseRow, SettingsPage> {
    let Some(dir) = dir else { return Form::new() };
    let mut here = FormSection::new("").item(BrowseRow::Add, RowKind::Button, BrowseRow::Add,
        Row::new(msg::settings_stash_server_add_this()).detail(dir.path.as_str()).dim(busy || already));
    if dir.parent.is_some() {
        here = here.item(BrowseRow::Up, RowKind::Button, BrowseRow::Up, Row::new(msg::settings_stash_server_up()).dim(busy));
    }
    let mut inside = FormSection::new(msg::settings_stash_server_inside()).visible(!dir.directories.is_empty());
    for (i, path) in dir.directories.iter().enumerate() {
        inside = inside.item(BrowseRow::Into(i), RowKind::Button, BrowseRow::Into(i), Row::new(server::last_part(path)).chevron(true).dim(busy));
    }
    Form::new().section(here).section(inside)
}

/// What the browse page says above its rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BrowseNotice { Loading, Ready, ReadFailed, SaveFailed }

struct BrowseState {
    sel: RowKey,
    notice: BrowseNotice,
    busy: bool,
    path: String,
}

impl LogicalState for BrowseState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy).str(&self.path);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-browse sel={} notice={:?} busy={}", self.sel.0, self.notice, self.busy));
    }
}

/// **Add a folder**: the server's disk, one folder at a time; *Add this folder* makes the folder
/// shown a library folder (scanned for videos and images) and returns to the server page.
pub(crate) struct BrowsePage {
    entry: EntryId,
    form: FormTable<BrowseRow, BrowseRow, SettingsPage>,
    state: BrowseState,
    dir: Option<Directory>,
    load: Option<Receiver<Result<Directory, ()>>>,
    save: Option<Receiver<Result<General, ()>>>,
}

impl BrowsePage {
    pub(crate) fn new(entry: EntryId) -> Self {
        // Start in the folder the first library folder is in (new ones are usually next to it),
        // else at the server's home folder.
        let start = server::current().and_then(|g| g.folders.first().and_then(|f| server::parent_of(&f.path)));
        let mut page = Self {
            entry, form: FormTable::new(BAND),
            state: BrowseState { sel: BrowseRow::Add.key(), notice: BrowseNotice::Loading, busy: false, path: String::new() },
            dir: None, load: None, save: None,
        };
        page.open(start);
        page.rebuild();
        page
    }

    /// Read folder `path` (`None`: the server's home folder) on a worker.
    fn open(&mut self, path: Option<String>) {
        self.load = spawn("stash-browse", move |client| server::directory(client, path.as_deref()).map_err(|e| {
            nj_base::eventlog::log(&format!("stash: a server folder could not be read: {}", crate::stash::tasks::describe(&e)));
        }));
        self.state.notice = if self.load.is_some() { BrowseNotice::Loading } else { BrowseNotice::ReadFailed };
    }

    /// Whether the folder shown is already a library folder.
    fn already(&self) -> bool {
        let Some(dir) = &self.dir else { return false };
        server::current().is_some_and(|g| g.folders.iter().any(|f| f.path == dir.path))
    }

    fn rebuild(&mut self) {
        self.form.table.compact = false;
        let busy = self.state.busy || self.load.is_some();
        self.form.set(browse_form(self.dir.as_ref(), self.already(), busy), None);
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            BrowseNotice::Loading => msg::settings_stash_server_loading(),
            BrowseNotice::Ready if self.already() => msg::settings_stash_server_already(),
            BrowseNotice::Ready => msg::settings_stash_server_browse_copy(),
            BrowseNotice::ReadFailed => msg::settings_stash_server_browse_failed(),
            BrowseNotice::SaveFailed => msg::settings_stash_server_save_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_server_title()),
            msg::settings_stash_server_add_folder(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for BrowsePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok(dir) => {
                            self.state.path = dir.path.clone();
                            self.dir = Some(dir);
                            self.state.notice = BrowseNotice::Ready;
                        }
                        // A library folder that has gone from the disk can't be opened: try home.
                        Err(()) if self.dir.is_none() && !self.state.path.is_empty() => {}
                        Err(()) => self.state.notice = BrowseNotice::ReadFailed,
                    }
                    self.rebuild();
                    // A new folder's rows: the cursor starts on the first folder inside, or on Add.
                    let first = self.dir.as_ref().filter(|d| !d.directories.is_empty()).map_or(BrowseRow::Add, |_| BrowseRow::Into(0));
                    self.state.sel = first.key();
                    seat(self.entry, self.state.sel.0, fx);
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(_) => fx.push(Fx::Nav(NavOp::Pop)),
                        Err(()) => self.state.notice = BrowseNotice::SaveFailed,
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
                if self.state.busy || self.load.is_some() {
                    return Handled::Yes;
                }
                let Some(dir) = self.dir.clone() else { return Handled::Yes };
                match row {
                    BrowseRow::Add if !self.already() => {
                        let Some(mut folders) = server::current().map(|g| g.folders) else { return Handled::Yes };
                        folders.push(Folder { path: dir.path.clone(), exclude_video: false, exclude_image: false });
                        self.save = send(Change::Folders(folders));
                        self.state.busy = self.save.is_some();
                        if self.save.is_none() {
                            self.state.notice = BrowseNotice::SaveFailed;
                        }
                    }
                    BrowseRow::Add => {}
                    BrowseRow::Up => self.open(dir.parent.clone()),
                    BrowseRow::Into(i) => self.open(dir.directories.get(i).cloned()),
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(BrowsePage, InnerHost, view);

impl Screen<InnerHost> for BrowsePage {
    fn name(&self) -> &'static str { BROWSE_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_server_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── A size or count ────────────────────────────────────────────────────────────────────────

/// A row of the choice page: a position among the setting's choices.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Pick(usize);

impl FormId for Pick {
    fn key(&self) -> RowKey {
        RowKey(self.0 as u32)
    }
}

/// The choice page's rows, the chosen one checked.
fn choice_form(which: ServerChoice, chosen: Option<usize>, busy: bool) -> Form<Pick, Pick, SettingsPage> {
    let mut section = FormSection::new("");
    for i in 0..which.len() {
        section = section.item(Pick(i), RowKind::Choice, Pick(i), Row::new(which.text(i)).checked(chosen == Some(i)).dim(busy));
    }
    Form::new().section(section)
}

struct ChoiceState {
    sel: RowKey,
    busy: bool,
    failed: bool,
}

impl LogicalState for ChoiceState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.busy).bool(self.failed);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-choice sel={} busy={} failed={}", self.sel.0, self.busy, self.failed));
    }
}

/// One of the server's transcode sizes or its parallel-task count: OK on a choice saves it and
/// returns to the server page.
pub(crate) struct ChoicePage {
    entry: EntryId,
    which: ServerChoice,
    chosen: Option<usize>,
    form: FormTable<Pick, Pick, SettingsPage>,
    state: ChoiceState,
    save: Option<Receiver<Result<General, ()>>>,
    seated: bool,
}

impl ChoicePage {
    pub(crate) fn new(entry: EntryId, which: ServerChoice) -> Self {
        let chosen = server::current().and_then(|g| which.chosen(&g));
        let mut page = Self {
            entry, which, chosen, form: FormTable::new(BAND),
            state: ChoiceState { sel: RowKey(chosen.unwrap_or(0) as u32), busy: false, failed: false },
            save: None, seated: false,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(choice_form(self.which, self.chosen, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed { msg::settings_stash_server_save_failed() } else { msg::settings_stash_server_choice_copy() };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_server_title()), self.which.label(), copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for ChoicePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if !self.seated {
                    self.seated = true;
                    seat(self.entry, self.state.sel.0, fx);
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
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => {
                let Some(Pick(i)) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                if self.chosen == Some(i) {
                    // Already the setting: nothing to save.
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                self.save = send(self.which.change(i));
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

crate::focusable_via_view!(ChoicePage, InnerHost, view);

impl Screen<InnerHost> for ChoicePage {
    fn name(&self) -> &'static str { CHOICE_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_server_title())) }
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

    fn general() -> General {
        General {
            folders: vec![
                Folder { path: "/srv/media/Videos".into(), exclude_video: false, exclude_image: true },
                Folder { path: "/srv/media/Pictures".into(), exclude_video: true, exclude_image: false },
            ],
            max_transcode: Resolution::FullHd,
            max_streaming: Resolution::Original,
            hardware_acceleration: false,
            parallel_tasks: 0,
        }
    }

    fn keys<Id: FormId + PartialEq + Clone, A: Clone>(form: &FormTable<Id, A, SettingsPage>) -> Vec<u32> {
        (0..40).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    #[test]
    fn the_server_page_lists_each_folder_then_add_then_transcoding() {
        let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
        form.set(server_form(Some(&general()), false), None);
        assert_eq!(keys(&form), [100, 101, 1, 2, 3, 4, 5]);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows[0].label, "Videos");
        assert_eq!(rows[0].value.as_deref(), Some(msg::settings_stash_server_videos()));
        assert_eq!(rows[3].value.as_deref(), Some("1080p"));
        assert_eq!(rows[4].value.as_deref(), Some(msg::settings_stash_server_original()));
        assert_eq!(rows[6].value.as_deref(), Some(msg::settings_stash_server_automatic()));
        let mut empty = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
        empty.set(server_form(None, false), None);
        assert!(keys(&empty).is_empty(), "no rows before the settings are read");
    }

    #[test]
    fn a_folder_page_checks_what_it_is_scanned_for() {
        let mut form = FormTable::<FolderRow, FolderRow, SettingsPage>::new(BAND);
        form.set(folder_form(&general().folders[1], false), None);
        assert_eq!(keys(&form), [1, 2, 3, 0]);
        let checked: Vec<usize> = form.table.sections.iter().flat_map(|s| s.rows.iter()).enumerate().filter(|(_, r)| r.checked).map(|(i, _)| i).collect();
        assert_eq!(checked, [2], "images only");
    }

    #[test]
    fn browsing_offers_add_up_and_the_folders_inside() {
        let dir = Directory { path: "/srv/media".into(), parent: Some("/srv".into()), directories: vec!["/srv/media/A".into(), "/srv/media/B".into()] };
        let mut form = FormTable::<BrowseRow, BrowseRow, SettingsPage>::new(BAND);
        form.set(browse_form(Some(&dir), false, false), None);
        assert_eq!(keys(&form), [0, 1, 2, 3]);
        let top = Directory { path: "/".into(), parent: None, directories: vec![] };
        form.set(browse_form(Some(&top), true, false), None);
        assert_eq!(keys(&form), [0], "no Up at the top, nothing inside");
        assert!(form.table.sections[0].rows[0].dim, "a library folder can't be added twice");
    }

    #[test]
    fn each_choice_finds_its_setting_and_makes_its_change() {
        let g = general();
        assert_eq!(ServerChoice::MaxTranscode.chosen(&g), Some(3));
        assert_eq!(ServerChoice::ParallelTasks.chosen(&g), Some(0));
        assert_eq!(ServerChoice::ParallelTasks.change(2), Change::ParallelTasks(2));
        assert_eq!(ServerChoice::MaxStreaming.change(5), Change::MaxStreaming(Resolution::Original));
        let odd = General { parallel_tasks: 3, ..g };
        assert_eq!(ServerChoice::ParallelTasks.chosen(&odd), None, "a count set elsewhere checks nothing");
        assert_eq!(ServerChoice::ParallelTasks.value(&odd), "3");
    }

    /// Every row of these pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        let dir = Directory { path: "/srv/media".into(), parent: Some("/srv".into()), directories: vec!["/srv/media/A long folder name".into()] };
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let mut f = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(server_form(Some(&general()), false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} server")));
            let mut f = FormTable::<FolderRow, FolderRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(folder_form(&general().folders[0], false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} folder")));
            let mut f = FormTable::<BrowseRow, BrowseRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(browse_form(Some(&dir), false, false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} browse")));
            for which in [ServerChoice::MaxTranscode, ServerChoice::MaxStreaming, ServerChoice::ParallelTasks] {
                let mut f = FormTable::<Pick, Pick, SettingsPage>::new(BAND);
                f.table.compact = false;
                f.set(choice_form(which, Some(0), false), None);
                out.extend(f.table.app_fit_failures(w, &format!("{tag} choice")));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
