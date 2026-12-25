//! **Plugins**, pages of the Settings stack: the Stash server's installed plugins (`stash::plugins`).
//!
//! - [`PluginsPage`]: every plugin, on or off, each opening [`PluginPage`]; and *Reload plugins*,
//!   for a plugin added or changed on the server.
//! - [`PluginPage`]: one plugin: a switch that turns it on or off, its tasks (OK starts one on
//!   Stash's job queue, where the *Library tasks* page follows it), and its own settings — a
//!   yes/no setting is a switch, a number or text opens the text editor (`screens::text_edit`,
//!   which hands what was typed back through `stash::plugins::set_typed`).
//!
//! Nothing here blocks the frame: every read and save runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks. Every change answers the plugin list as Stash now has it, kept
//! in `stash::plugins::current`, which the list page follows on its ticks.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::plugins::{self, Plugin, SettingKind};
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
pub(crate) const NAME: &str = "stash-plugins";
/// The plugin page's heartbeat word.
pub(crate) const PLUGIN_NAME: &str = "stash-plugin";

/// The longest description or value a row shows, in characters.
const PREVIEW_CHARS: usize = 48;

/// `text` on one line, shortened to [`PREVIEW_CHARS`] with an ellipsis.
fn preview(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= PREVIEW_CHARS {
        return line;
    }
    let cut: String = line.chars().take(PREVIEW_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// On or Off, as a plugin's row says it.
fn on_off(on: bool) -> &'static str {
    if on { msg::settings_stash_plugins_on() } else { msg::settings_stash_plugins_off() }
}

fn log_failure(what: &str, e: &crate::stash::graphql::GqlError) {
    nj_base::eventlog::log(&format!("stash: {what}: {}", crate::stash::tasks::describe(e)));
}

// ── The list ───────────────────────────────────────────────────────────────────────────────

/// A row of the list page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListRow {
    /// A plugin, by position in the list.
    Plugin(usize),
    Reload,
    /// Install, update or remove plugin packages (`screens::stash_packages`).
    Packages,
}

impl FormId for ListRow {
    fn key(&self) -> RowKey {
        RowKey(match self { ListRow::Reload => 0, ListRow::Packages => 1_000, ListRow::Plugin(i) => *i as u32 + 1 })
    }
}

/// The list page's rows: each plugin (none until read), then *Reload plugins*.
fn list_form(plugins: Option<&[Plugin]>, busy: bool) -> Form<ListRow, ListRow, SettingsPage> {
    let Some(plugins) = plugins else { return Form::new() };
    let mut installed = FormSection::new(msg::settings_stash_plugins_installed()).visible(!plugins.is_empty());
    for (i, p) in plugins.iter().enumerate() {
        installed = installed.item(ListRow::Plugin(i), RowKind::Nav(SettingsPage::Plugin(i as u32)), ListRow::Plugin(i),
            Row::new(p.name.as_str()).detail(preview(&p.description)).value(on_off(p.enabled)).chevron(true).dim(busy));
    }
    let reload = FormSection::new("").item(ListRow::Reload, RowKind::Button, ListRow::Reload,
        Row::new(msg::settings_stash_plugins_reload()).detail(msg::settings_stash_plugins_reload_detail()).dim(busy))
        .item(ListRow::Packages, RowKind::Nav(SettingsPage::Packages(crate::stash::packages::Kind::Plugin)), ListRow::Packages,
            Row::new(msg::settings_stash_packages_plugins()).detail(msg::settings_stash_packages_plugins_detail()).chevron(true).dim(busy));
    Form::new().section(installed).section(reload)
}

/// What the list page says above its rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListNotice { Loading, Ready, None, ReadFailed }

struct ListState {
    sel: RowKey,
    notice: ListNotice,
    busy: bool,
    count: u32,
}

impl LogicalState for ListState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy).u32(self.count);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-plugins sel={} notice={:?} busy={} count={}", self.sel.0, self.notice, self.busy, self.count));
    }
}

/// **Plugins**: the server's installed plugins.
pub(crate) struct PluginsPage {
    entry: EntryId,
    form: FormTable<ListRow, ListRow, SettingsPage>,
    state: ListState,
    plugins: Option<Vec<Plugin>>,
    /// A read or a reload on its way.
    load: Option<Receiver<Result<Vec<Plugin>, ()>>>,
}

impl PluginsPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let load = spawn("stash-plugins", |client| plugins::list(client).map_err(|e| log_failure("the plugins could not be read", &e)));
        let notice = if load.is_some() { ListNotice::Loading } else { ListNotice::ReadFailed };
        let mut page = Self {
            entry, form: FormTable::new(BAND),
            state: ListState { sel: ListRow::Reload.key(), notice, busy: load.is_some(), count: 0 },
            plugins: None, load,
        };
        page.rebuild();
        page
    }

    fn take(&mut self, list: Vec<Plugin>) {
        self.state.notice = if list.is_empty() { ListNotice::None } else { ListNotice::Ready };
        self.state.count = list.len() as u32;
        self.plugins = Some(list);
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(list_form(self.plugins.as_deref(), self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            ListNotice::Loading => msg::settings_stash_server_loading(),
            ListNotice::Ready => msg::settings_stash_plugins_copy(),
            ListNotice::None => msg::settings_stash_plugins_none(),
            ListNotice::ReadFailed => msg::settings_stash_server_read_failed(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()),
            msg::settings_stash_plugins_title(), copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for PluginsPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                let first = self.plugins.is_none();
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    self.state.busy = false;
                    match answer {
                        Ok(list) => self.take(list),
                        Err(()) => self.state.notice = ListNotice::ReadFailed,
                    }
                    changed = true;
                }
                // A plugin page changed something: the list follows.
                if let Some(latest) = plugins::current() {
                    if self.load.is_none() && self.plugins.as_ref() != Some(&latest) {
                        self.take(latest);
                        changed = true;
                    }
                }
                if changed {
                    self.rebuild();
                    // The rows appeared: the cursor starts on the first.
                    if first && self.plugins.is_some() {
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

impl PluginsPage {
    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if row == ListRow::Reload && !self.state.busy {
            self.load = spawn("stash-plugins", |client| plugins::reload(client).map_err(|e| log_failure("the plugins were not reloaded", &e)));
            self.state.busy = self.load.is_some();
            if self.load.is_none() {
                self.state.notice = ListNotice::ReadFailed;
            }
            self.rebuild();
            fx.invalidate(nj_machine::present::Provenance::Input);
        }
    }
}

crate::focusable_via_view!(PluginsPage, InnerHost, view);

impl Screen<InnerHost> for PluginsPage {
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

// ── One plugin ─────────────────────────────────────────────────────────────────────────────

/// A row of the plugin page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PluginRow {
    Enabled,
    /// A task, by position.
    Task(usize),
    /// A setting, by position.
    Setting(usize),
}

impl FormId for PluginRow {
    fn key(&self) -> RowKey {
        RowKey(match self { PluginRow::Enabled => 0, PluginRow::Task(i) => 100 + *i as u32, PluginRow::Setting(i) => 200 + *i as u32 })
    }
}

/// The plugin page's rows: the switch; its tasks (dimmed while it is off); its settings.
fn plugin_form(p: &Plugin, busy: bool) -> Form<PluginRow, PluginRow, SettingsPage> {
    let detail = if p.version.is_empty() { String::new() } else { msg::settings_stash_plugins_version(&p.version) };
    let on = FormSection::new("").item(PluginRow::Enabled, RowKind::Toggle, PluginRow::Enabled,
        Row::new(msg::settings_stash_plugins_enabled()).detail(detail).toggle(p.enabled).dim(busy));
    let mut tasks = FormSection::new(msg::settings_stash_plugins_tasks()).visible(!p.tasks.is_empty());
    for (i, t) in p.tasks.iter().enumerate() {
        tasks = tasks.item(PluginRow::Task(i), RowKind::Button, PluginRow::Task(i),
            Row::new(t.name.as_str()).detail(preview(&t.description)).dim(busy || !p.enabled));
    }
    let mut settings = FormSection::new(msg::settings_stash_plugins_settings()).visible(!p.settings.is_empty());
    for (i, s) in p.settings.iter().enumerate() {
        let row = Row::new(s.label.as_str()).detail(preview(&s.description)).dim(busy);
        let (kind, row) = match s.kind {
            SettingKind::Boolean => (RowKind::Toggle, row.toggle(p.flag(s))),
            SettingKind::Number | SettingKind::Text => {
                let text = p.text(s);
                let value = if text.is_empty() { msg::settings_stash_edit_empty().to_string() } else { preview(&text) };
                (RowKind::Button, row.value(value).chevron(true))
            }
        };
        settings = settings.item(PluginRow::Setting(i), kind, PluginRow::Setting(i), row);
    }
    Form::new().section(on).section(tasks).section(settings)
}

/// What the plugin page says above its rows (its description when there is nothing to say).
#[derive(Clone, Debug, PartialEq, Eq)]
enum PluginNotice { Ready, Started(String), RunFailed, SaveFailed, NotANumber }

struct PluginState {
    sel: RowKey,
    notice: PluginNotice,
    busy: bool,
}

impl LogicalState for PluginState {
    fn write(&self, w: &mut Canon) {
        let notice = match &self.notice {
            PluginNotice::Ready => 0, PluginNotice::Started(_) => 1, PluginNotice::RunFailed => 2,
            PluginNotice::SaveFailed => 3, PluginNotice::NotANumber => 4,
        };
        w.u32(self.sel.0).u8(notice).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-plugin sel={} notice={:?} busy={}", self.sel.0, self.notice, self.busy));
    }
}

/// **A plugin**: on or off, its tasks and its settings.
pub(crate) struct PluginPage {
    entry: EntryId,
    /// Its position in the list it was opened from (the text editor finds the setting by it).
    index: u32,
    /// The plugin as Stash answered last (`None`: not in the list; the page closes).
    plugin: Option<Plugin>,
    form: FormTable<PluginRow, PluginRow, SettingsPage>,
    state: PluginState,
    /// The page's text, rebuilt with the rows.
    copy: String,
    save: Option<Receiver<Result<Vec<Plugin>, ()>>>,
    run: Option<Receiver<Result<String, ()>>>,
}

impl PluginPage {
    pub(crate) fn new(entry: EntryId, index: u32) -> Self {
        let plugin = plugins::current().and_then(|list| list.into_iter().nth(index as usize));
        let mut page = Self {
            entry, index, plugin, form: FormTable::new(BAND),
            state: PluginState { sel: PluginRow::Enabled.key(), notice: PluginNotice::Ready, busy: false },
            copy: String::new(), save: None, run: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        let form = self.plugin.as_ref().map_or_else(Form::new, |p| plugin_form(p, self.state.busy));
        self.form.set(form, keep.as_ref());
        self.form.table.list_focused = true;
        // The plugin's own description, unless there is something to say.
        self.copy = match &self.state.notice {
            PluginNotice::Ready => self.plugin.as_ref().map(|p| p.description.clone()).unwrap_or_default(),
            PluginNotice::Started(task) => msg::settings_stash_plugins_started(task),
            PluginNotice::RunFailed => msg::settings_stash_plugins_run_failed().into(),
            PluginNotice::SaveFailed => msg::settings_stash_server_save_failed().into(),
            PluginNotice::NotANumber => msg::settings_stash_plugins_not_a_number().into(),
        };
    }

    fn view(&self) -> TableScreen<'_> {
        let title = self.plugin.as_ref().map_or("", |p| p.name.as_str());
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_plugins_title()), title, &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Save a change on a worker: the switch, or one setting's value.
    fn send(&mut self, change: impl FnOnce(&crate::catalog::Client, &str) -> Result<Vec<Plugin>, crate::stash::graphql::GqlError> + Send + 'static) {
        let Some(id) = self.plugin.as_ref().map(|p| p.id.clone()) else { return };
        self.save = spawn("stash-plugin", move |client| change(client, &id).map_err(|e| log_failure("a plugin change was not saved", &e)));
        self.state.busy = self.save.is_some();
        if self.save.is_none() {
            self.state.notice = PluginNotice::SaveFailed;
        }
    }

    /// A value typed in the text editor for one of this plugin's settings: check it, then save it.
    fn take_typed(&mut self) -> bool {
        let Some(p) = &self.plugin else { return false };
        let Some((name, text)) = plugins::take_typed(&p.id) else { return false };
        let Some(setting) = p.settings.iter().find(|s| s.name == name) else { return false };
        match plugins::value_of(setting.kind, &text) {
            Ok(value) => {
                self.state.notice = PluginNotice::Ready;
                self.send(move |client, id| plugins::save_setting(client, id, &name, value));
            }
            Err(plugins::ValueError::NotANumber) => self.state.notice = PluginNotice::NotANumber,
        }
        true
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        let Some(p) = self.plugin.clone() else { return };
        if self.state.busy || self.run.is_some() {
            return;
        }
        match row {
            PluginRow::Enabled => {
                let on = !p.enabled;
                self.state.notice = PluginNotice::Ready;
                self.send(move |client, id| plugins::set_enabled(client, id, on));
            }
            PluginRow::Task(i) if p.enabled => {
                let Some(task) = p.tasks.get(i).map(|t| t.name.clone()) else { return };
                let id = p.id.clone();
                self.run = spawn("stash-plugin", move |client| plugins::run_task(client, &id, &task).map(|()| task)
                    .map_err(|e| log_failure("a plugin task was not started", &e)));
                if self.run.is_none() {
                    self.state.notice = PluginNotice::RunFailed;
                }
            }
            PluginRow::Task(_) => {}
            PluginRow::Setting(i) => {
                let Some(setting) = p.settings.get(i) else { return };
                match setting.kind {
                    SettingKind::Boolean => {
                        let (name, value) = (setting.name.clone(), serde_json::Value::from(!p.flag(setting)));
                        self.state.notice = PluginNotice::Ready;
                        self.send(move |client, id| plugins::save_setting(client, id, &name, value));
                    }
                    SettingKind::Number | SettingKind::Text => {
                        fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg::plugin_setting(self.index, i as u32)))));
                    }
                }
            }
        }
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for PluginPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.plugin.is_none() {
                    // Opened on a position no longer in the list: nothing to show.
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                let mut changed = self.take_typed();
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(list) => {
                            let id = self.plugin.as_ref().map(|p| p.id.clone()).unwrap_or_default();
                            self.plugin = list.into_iter().find(|p| p.id == id);
                        }
                        Err(()) => self.state.notice = PluginNotice::SaveFailed,
                    }
                    changed = true;
                }
                if let Some(answer) = poll(&self.run) {
                    self.run = None;
                    self.state.notice = match answer {
                        Ok(task) => PluginNotice::Started(task),
                        Err(()) => PluginNotice::RunFailed,
                    };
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

crate::focusable_via_view!(PluginPage, InnerHost, view);

impl Screen<InnerHost> for PluginPage {
    fn name(&self) -> &'static str { PLUGIN_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_plugins_title())) }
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
    use crate::stash::plugins::{PluginTask, Setting};

    fn plugin(enabled: bool) -> Plugin {
        let mut values = serde_json::Map::new();
        values.insert("loud".into(), serde_json::Value::from(true));
        values.insert("repeat".into(), serde_json::Value::from(3));
        Plugin {
            id: "nstest".into(), name: "Native Stash Test Plugin".into(), description: "A plugin for tests.".into(),
            version: "1.0".into(), enabled,
            tasks: vec![PluginTask { name: "Say hello".into(), description: "Logs a greeting and finishes.".into() }],
            settings: vec![
                Setting { name: "loud".into(), label: "Loud greeting".into(), description: "Shout it.".into(), kind: SettingKind::Boolean },
                Setting { name: "repeat".into(), label: "Repeat".into(), description: String::new(), kind: SettingKind::Number },
                Setting { name: "greeting".into(), label: "Greeting".into(), description: String::new(), kind: SettingKind::Text },
            ],
            values,
        }
    }

    fn keys<Id: FormId + PartialEq + Clone, A: Clone>(form: &FormTable<Id, A, SettingsPage>) -> Vec<u32> {
        (0..40).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    #[test]
    fn the_list_shows_each_plugin_then_reload() {
        let mut form = FormTable::<ListRow, ListRow, SettingsPage>::new(BAND);
        form.set(list_form(Some(&[plugin(true), plugin(false)]), false), None);
        assert_eq!(keys(&form), [1, 2, 0, 1_000]);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows[0].value.as_deref(), Some(msg::settings_stash_plugins_on()));
        assert_eq!(rows[1].value.as_deref(), Some(msg::settings_stash_plugins_off()));
        form.set(list_form(Some(&[]), false), None);
        assert_eq!(keys(&form), [0, 1_000], "no plugins: only Reload and packages");
    }

    #[test]
    fn a_plugin_page_has_its_switch_tasks_and_settings() {
        let mut form = FormTable::<PluginRow, PluginRow, SettingsPage>::new(BAND);
        form.set(plugin_form(&plugin(true), false), None);
        assert_eq!(keys(&form), [0, 100, 200, 201, 202]);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows[0].toggle == Some(true));
        assert!(!rows[1].dim, "a task runs while the plugin is on");
        assert_eq!(rows[2].toggle, Some(true), "a yes/no setting is a switch");
        assert_eq!(rows[3].value.as_deref(), Some("3"));
        assert_eq!(rows[4].value.as_deref(), Some(msg::settings_stash_edit_empty()));
        form.set(plugin_form(&plugin(false), false), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert!(rows[1].dim, "not while it is off");
    }

    #[test]
    fn a_long_description_is_shortened() {
        let long = "word ".repeat(30);
        let p = preview(&long);
        assert!(p.ends_with('…') && p.chars().count() <= PREVIEW_CHARS);
    }

    /// Every row of both pages fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let mut f = FormTable::<ListRow, ListRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(list_form(Some(&[plugin(true)]), false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} plugins")));
            let mut f = FormTable::<PluginRow, PluginRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(plugin_form(&plugin(true), false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} plugin")));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
