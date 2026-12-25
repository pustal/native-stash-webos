//! **More server settings**, pages of the Settings stack (`stash::config`).
//!
//! - [`MorePage`]: the setting groups (each opens [`GroupPage`]), *Show the log* ([`LogPage`]),
//!   *Database* ([`DatabasePage`]) and *Check for a newer Stash*.
//! - [`GroupPage`]: one group's settings, read from the server's schema: a switch for yes/no, a
//!   choice page ([`ChoicePage`]) for a setting with set values, the text editor for numbers, text
//!   and lists (`screens::text_edit`, which hands what was typed back through
//!   `stash::config::set_typed`). The DLNA group also starts or stops the DLNA server now.
//! - [`LogPage`]: the server's recent log, newest first; OK on a line shows it in full.
//! - [`DatabasePage`]: back up the database, and optimise it (a second OK confirms).
//!
//! Nothing here blocks the frame: every read and save runs on a worker (`stash_edit::spawn`) and
//! is drained on the page's ticks. A group's fields and values live in
//! `stash::config::kept_group` between its page and the pages pushed over it.
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::stash::config::{self, Field, Group, Kind, LogLine, Versions};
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
use serde_json::{Map, Value};
use super::family::{form_activate, form_focus, form_right_target, InnerHost, SettingsPage};
use super::registry::{AppFx, LoopReq, TextEditArg, BAND};
use super::stash_edit::{poll, spawn};

/// The page's heartbeat word.
pub(crate) const NAME: &str = "stash-more";
/// A group page's heartbeat word.
pub(crate) const GROUP_NAME: &str = "stash-config";
/// The choice page's heartbeat word.
pub(crate) const CHOICE_NAME: &str = "stash-config-choice";
/// The log page's heartbeat word.
pub(crate) const LOG_NAME: &str = "stash-log";
/// The database page's heartbeat word.
pub(crate) const DATABASE_NAME: &str = "stash-database";

/// The most log lines the page lists.
const LOG_LINES: usize = 200;
/// The longest value or message a row shows, in characters.
const PREVIEW_CHARS: usize = 40;

fn log_failure(what: &str, e: &crate::stash::graphql::GqlError) {
    nj_base::eventlog::log(&format!("stash: {what}: {}", crate::stash::tasks::describe(e)));
}

/// Seat the cursor on row `elem` of page `entry`.
fn seat(entry: EntryId, elem: u32, fx: &mut Effects<'_, InnerHost>) {
    fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)),
        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::Elem(FocusKey { entry, elem }) }))));
}

/// `text` on one line, shortened to `max` characters with an ellipsis.
fn preview(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

/// A group's name.
pub(crate) fn group_title(group: Group) -> &'static str {
    match group {
        Group::Paths => msg::settings_stash_more_paths(),
        Group::Files => msg::settings_stash_more_files(),
        Group::Previews => msg::settings_stash_more_previews(),
        Group::Transcoding => msg::settings_stash_more_transcoding(),
        Group::Logs => msg::settings_stash_more_logs(),
        Group::Session => msg::settings_stash_more_session(),
        Group::Dlna => msg::settings_stash_more_dlna(),
        Group::Scraping => msg::settings_stash_more_scraping(),
    }
}

/// A group's line under its name.
fn group_detail(group: Group) -> &'static str {
    match group {
        Group::Paths => msg::settings_stash_more_paths_detail(),
        Group::Files => msg::settings_stash_more_files_detail(),
        Group::Previews => msg::settings_stash_more_previews_detail(),
        Group::Transcoding => msg::settings_stash_more_transcoding_detail(),
        Group::Logs => msg::settings_stash_more_logs_detail(),
        Group::Session => msg::settings_stash_more_session_detail(),
        Group::Dlna => msg::settings_stash_more_dlna_detail(),
        Group::Scraping => msg::settings_stash_more_scraping_detail(),
    }
}

/// "scraperCDPPath" → "Scraper CDP path": the label for a field this app has no words for.
fn spell_out(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        let prev_lower = i > 0 && chars[i - 1].is_lowercase();
        if i == 0 {
            out.extend(c.to_uppercase());
        } else if c.is_uppercase() && (prev_lower || next_lower) {
            out.push(' ');
            // Keep an acronym's capitals ("CDP"), lower a word's first letter.
            if next_lower { out.extend(c.to_lowercase()) } else { out.push(*c) }
        } else {
            out.push(*c);
        }
    }
    out
}

/// A field's label: words for the fields these pages list, else its name spelled out.
pub(crate) fn field_label(name: &str) -> Cow<'static, str> {
    match labels::of(name) {
        Some(words) => Cow::Borrowed(words),
        None => Cow::Owned(spell_out(name)),
    }
}

/// The field labels these pages list (`settings.stash_more.f_*`), by Stash's field name.
mod labels {
    use nj_platform::i18n::msg;

    /// Field `name`'s label, if these pages have words for it.
    pub(super) fn of(name: &str) -> Option<&'static str> {
        Some(match name {
        "generatedPath" => msg::settings_stash_more_f_generated_path(),
        "metadataPath" => msg::settings_stash_more_f_metadata_path(),
        "cachePath" => msg::settings_stash_more_f_cache_path(),
        "blobsPath" => msg::settings_stash_more_f_blobs_path(),
        "blobsStorage" => msg::settings_stash_more_f_blobs_storage(),
        "databasePath" => msg::settings_stash_more_f_database_path(),
        "backupDirectoryPath" => msg::settings_stash_more_f_backup_directory_path(),
        "deleteTrashPath" => msg::settings_stash_more_f_delete_trash_path(),
        "scrapersPath" => msg::settings_stash_more_f_scrapers_path(),
        "pluginsPath" => msg::settings_stash_more_f_plugins_path(),
        "ffmpegPath" => msg::settings_stash_more_f_ffmpeg_path(),
        "ffprobePath" => msg::settings_stash_more_f_ffprobe_path(),
        "pythonPath" => msg::settings_stash_more_f_python_path(),
        "customPerformerImageLocation" => msg::settings_stash_more_f_custom_performer_image_location(),
        "videoExtensions" => msg::settings_stash_more_f_video_extensions(),
        "imageExtensions" => msg::settings_stash_more_f_image_extensions(),
        "galleryExtensions" => msg::settings_stash_more_f_gallery_extensions(),
        "excludes" => msg::settings_stash_more_f_excludes(),
        "imageExcludes" => msg::settings_stash_more_f_image_excludes(),
        "calculateMD5" => msg::settings_stash_more_f_calculate_md5(),
        "videoFileNamingAlgorithm" => msg::settings_stash_more_f_video_file_naming_algorithm(),
        "createGalleriesFromFolders" => msg::settings_stash_more_f_create_galleries_from_folders(),
        "galleryCoverRegex" => msg::settings_stash_more_f_gallery_cover_regex(),
        "writeImageThumbnails" => msg::settings_stash_more_f_write_image_thumbnails(),
        "createImageClipsFromVideos" => msg::settings_stash_more_f_create_image_clips_from_videos(),
        "previewAudio" => msg::settings_stash_more_f_preview_audio(),
        "previewSegments" => msg::settings_stash_more_f_preview_segments(),
        "previewSegmentDuration" => msg::settings_stash_more_f_preview_segment_duration(),
        "previewExcludeStart" => msg::settings_stash_more_f_preview_exclude_start(),
        "previewExcludeEnd" => msg::settings_stash_more_f_preview_exclude_end(),
        "previewPreset" => msg::settings_stash_more_f_preview_preset(),
        "maxMarkerPreviewDuration" => msg::settings_stash_more_f_max_marker_preview_duration(),
        "defaultMarkerPreviewDuration" => msg::settings_stash_more_f_default_marker_preview_duration(),
        "useCustomSpriteInterval" => msg::settings_stash_more_f_use_custom_sprite_interval(),
        "spriteInterval" => msg::settings_stash_more_f_sprite_interval(),
        "minimumSprites" => msg::settings_stash_more_f_minimum_sprites(),
        "maximumSprites" => msg::settings_stash_more_f_maximum_sprites(),
        "spriteScreenshotSize" => msg::settings_stash_more_f_sprite_screenshot_size(),
        "drawFunscriptHeatmapRange" => msg::settings_stash_more_f_draw_funscript_heatmap_range(),
        "transcodeInputArgs" => msg::settings_stash_more_f_transcode_input_args(),
        "transcodeOutputArgs" => msg::settings_stash_more_f_transcode_output_args(),
        "liveTranscodeInputArgs" => msg::settings_stash_more_f_live_transcode_input_args(),
        "liveTranscodeOutputArgs" => msg::settings_stash_more_f_live_transcode_output_args(),
        "logLevel" => msg::settings_stash_more_f_log_level(),
        "logFile" => msg::settings_stash_more_f_log_file(),
        "logOut" => msg::settings_stash_more_f_log_out(),
        "logAccess" => msg::settings_stash_more_f_log_access(),
        "logFileMaxSize" => msg::settings_stash_more_f_log_file_max_size(),
        "maxSessionAge" => msg::settings_stash_more_f_max_session_age(),
        "serverName" => msg::settings_stash_more_f_server_name(),
        "enabled" => msg::settings_stash_more_f_enabled(),
        "port" => msg::settings_stash_more_f_port(),
        "whitelistedIPs" => msg::settings_stash_more_f_whitelisted_i_ps(),
        "interfaces" => msg::settings_stash_more_f_interfaces(),
        "videoSortOrder" => msg::settings_stash_more_f_video_sort_order(),
        "scraperUserAgent" => msg::settings_stash_more_f_scraper_user_agent(),
        "scraperCDPPath" => msg::settings_stash_more_f_scraper_cdp_path(),
        "scraperCertCheck" => msg::settings_stash_more_f_scraper_cert_check(),
        "excludeTagPatterns" => msg::settings_stash_more_f_exclude_tag_patterns(),
            _ => return None,
        })
    }
}

// ── The page ───────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MoreRow {
    Group(Group),
    Log,
    Database,
    Update,
}

impl FormId for MoreRow {
    fn key(&self) -> RowKey {
        RowKey(match self {
            MoreRow::Group(g) => *g as u32,
            MoreRow::Log => 20,
            MoreRow::Database => 21,
            MoreRow::Update => 22,
        })
    }
}

fn more_form(busy: bool) -> Form<MoreRow, MoreRow, SettingsPage> {
    let mut groups = FormSection::new(msg::settings_stash_more_settings());
    for g in Group::ALL {
        groups = groups.item(MoreRow::Group(g), RowKind::Nav(SettingsPage::ConfigGroup(g)), MoreRow::Group(g),
            Row::new(group_title(g)).detail(group_detail(g)).chevron(true));
    }
    let server = FormSection::new(msg::settings_stash_more_server())
        .item(MoreRow::Log, RowKind::Nav(SettingsPage::ServerLog), MoreRow::Log,
            Row::new(msg::settings_stash_more_log()).detail(msg::settings_stash_more_log_detail()).chevron(true))
        .item(MoreRow::Database, RowKind::Nav(SettingsPage::Database), MoreRow::Database,
            Row::new(msg::settings_stash_more_database()).detail(msg::settings_stash_more_database_detail()).chevron(true))
        .item(MoreRow::Update, RowKind::Button, MoreRow::Update,
            Row::new(msg::settings_stash_more_update()).detail(msg::settings_stash_more_update_detail()).dim(busy));
    Form::new().section(groups).section(server)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MoreNotice { Ready, Checking, Versions(Versions), Failed }

struct MoreState {
    sel: RowKey,
    notice: u8,
}

impl LogicalState for MoreState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-more sel={} notice={}", self.sel.0, self.notice));
    }
}

/// **More server settings**.
pub(crate) struct MorePage {
    entry: EntryId,
    form: FormTable<MoreRow, MoreRow, SettingsPage>,
    state: MoreState,
    notice: MoreNotice,
    copy: String,
    check: Option<Receiver<Result<Versions, ()>>>,
}

impl MorePage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry, form: FormTable::new(BAND), state: MoreState { sel: MoreRow::Group(Group::Paths).key(), notice: 0 },
            notice: MoreNotice::Ready, copy: String::new(), check: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(more_form(self.check.is_some()), keep.as_ref());
        self.form.table.list_focused = true;
        self.copy = match &self.notice {
            MoreNotice::Ready => msg::settings_stash_more_copy().into(),
            MoreNotice::Checking => msg::settings_stash_more_checking().into(),
            MoreNotice::Versions(v) if v.newer() => msg::settings_stash_more_newer(v.latest.as_deref().unwrap_or(""), &v.running),
            MoreNotice::Versions(v) if v.latest.is_some() => msg::settings_stash_more_current(&v.running),
            MoreNotice::Versions(v) => msg::settings_stash_more_unknown(&v.running),
            MoreNotice::Failed => msg::settings_stash_server_read_failed().into(),
        };
        self.state.notice = match &self.notice { MoreNotice::Ready => 0, MoreNotice::Checking => 1, MoreNotice::Versions(_) => 2, MoreNotice::Failed => 3 };
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::settings_stash_more_title(), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if row == MoreRow::Update && self.check.is_none() {
            self.check = spawn("stash-more", |client| config::versions(client).map_err(|e| log_failure("the Stash version could not be read", &e)));
            self.notice = if self.check.is_some() { MoreNotice::Checking } else { MoreNotice::Failed };
            self.rebuild();
            fx.invalidate(nj_machine::present::Provenance::Input);
        }
    }
}

impl Machine<InnerHost> for MorePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if let Some(answer) = poll(&self.check) {
                    self.check = None;
                    self.notice = match answer { Ok(v) => MoreNotice::Versions(v), Err(()) => MoreNotice::Failed };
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

crate::focusable_via_view!(MorePage, InnerHost, view);

impl Screen<InnerHost> for MorePage {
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

// ── A group ────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FieldRow {
    /// The DLNA server, running now or not.
    DlnaNow,
    /// A field, by position.
    Field(usize),
}

impl FormId for FieldRow {
    fn key(&self) -> RowKey {
        RowKey(match self { FieldRow::DlnaNow => 0, FieldRow::Field(i) => 1 + *i as u32 })
    }
}

/// What a field's row does.
fn field_row(group: Group, index: usize, field: &Field, value: &Value, busy: bool) -> (RowKind<SettingsPage>, Row) {
    let row = Row::new(field_label(&field.name)).dim(busy);
    let shown = |text: String| if text.is_empty() { msg::settings_stash_edit_empty().to_string() } else { preview(&text, PREVIEW_CHARS) };
    match &field.kind {
        Kind::Bool => (RowKind::Toggle, row.toggle(value.as_bool().unwrap_or(false))),
        Kind::Choice(_) => (RowKind::Nav(SettingsPage::ConfigChoice(group, index as u32)), row.value(shown(config::text_of(&field.kind, value))).chevron(true)),
        Kind::List(sep) if !config::list_editable(*sep, value) => {
            let count = value.as_array().map_or(0, Vec::len);
            (RowKind::Button, row.value(msg::settings_stash_more_entries(count as i64)).detail(msg::settings_stash_more_web_only()).dim(true))
        }
        _ => (RowKind::Button, row.value(shown(config::text_of(&field.kind, value))).chevron(true)),
    }
}

/// A group's rows: the DLNA server's state (DLNA only, when the server says), then each field.
fn group_form(group: Group, fields: &[Field], values: &Map<String, Value>, dlna: Option<bool>, busy: bool) -> Form<FieldRow, FieldRow, SettingsPage> {
    let now = FormSection::new("").visible(group == Group::Dlna && dlna.is_some())
        .item(FieldRow::DlnaNow, RowKind::Toggle, FieldRow::DlnaNow,
            Row::new(msg::settings_stash_more_dlna_now()).detail(msg::settings_stash_more_dlna_now_detail()).toggle(dlna.unwrap_or(false)).dim(busy));
    let mut section = FormSection::new("");
    for (i, f) in fields.iter().enumerate() {
        let value = values.get(&f.name).cloned().unwrap_or(Value::Null);
        let (kind, row) = field_row(group, i, f, &value, busy);
        section = section.item(FieldRow::Field(i), kind, FieldRow::Field(i), row);
    }
    Form::new().section(now).section(section)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GroupNotice { Loading, Ready, ReadFailed, SaveFailed, NotANumber }

struct GroupState {
    sel: RowKey,
    notice: GroupNotice,
    busy: bool,
}

impl LogicalState for GroupState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-config sel={} notice={:?} busy={}", self.sel.0, self.notice, self.busy));
    }
}

/// What a group's read answers: its fields, their values, and (for DLNA) whether the server runs.
type GroupRead = (Vec<Field>, Map<String, Value>, Option<bool>);

/// **A group of settings**.
pub(crate) struct GroupPage {
    entry: EntryId,
    group: Group,
    fields: Vec<Field>,
    values: Map<String, Value>,
    dlna: Option<bool>,
    form: FormTable<FieldRow, FieldRow, SettingsPage>,
    state: GroupState,
    load: Option<Receiver<Result<GroupRead, ()>>>,
    save: Option<Receiver<Result<Map<String, Value>, ()>>>,
    dlna_change: Option<Receiver<Result<bool, ()>>>,
}

impl GroupPage {
    pub(crate) fn new(entry: EntryId, group: Group) -> Self {
        let load = spawn("stash-config", move |client| {
            let read = config::fields(client, group).and_then(|fields| {
                let values = config::read(client, group, &fields)?;
                let dlna = if group == Group::Dlna { config::dlna_running(client)? } else { None };
                Ok((fields, values, dlna))
            });
            read.map_err(|e| log_failure("server settings could not be read", &e))
        });
        let notice = if load.is_some() { GroupNotice::Loading } else { GroupNotice::ReadFailed };
        let mut page = Self {
            entry, group, fields: Vec::new(), values: Map::new(), dlna: None, form: FormTable::new(BAND),
            state: GroupState { sel: RowKey(1), notice, busy: false }, load, save: None, dlna_change: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(group_form(self.group, &self.fields, &self.values, self.dlna, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = match self.state.notice {
            GroupNotice::Loading => msg::settings_stash_server_loading(),
            GroupNotice::Ready if self.group == Group::Paths => msg::settings_stash_more_paths_copy(),
            GroupNotice::Ready => msg::settings_stash_more_group_copy(),
            GroupNotice::ReadFailed => msg::settings_stash_server_read_failed(),
            GroupNotice::SaveFailed => msg::settings_stash_server_save_failed(),
            GroupNotice::NotANumber => msg::settings_stash_plugins_not_a_number(),
        };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_more_title()), group_title(self.group), copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Save `value` for field `name` on a worker.
    fn send(&mut self, name: String, value: Value) {
        let (group, fields) = (self.group, self.fields.clone());
        self.save = spawn("stash-config", move |client| config::save(client, group, &fields, &name, value)
            .map_err(|e| log_failure("a server setting was not saved", &e)));
        self.state.busy = self.save.is_some();
        self.state.notice = if self.save.is_some() { GroupNotice::Ready } else { GroupNotice::SaveFailed };
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy {
            return;
        }
        match row {
            FieldRow::DlnaNow => {
                let on = !self.dlna.unwrap_or(false);
                self.dlna_change = spawn("stash-config", move |client| config::set_dlna_running(client, on).map(|()| on)
                    .map_err(|e| log_failure("the DLNA server was not changed", &e)));
                self.state.busy = self.dlna_change.is_some();
            }
            FieldRow::Field(i) => {
                let Some(field) = self.fields.get(i).cloned() else { return };
                let value = self.values.get(&field.name).cloned().unwrap_or(Value::Null);
                match &field.kind {
                    Kind::Bool => self.send(field.name, Value::from(!value.as_bool().unwrap_or(false))),
                    Kind::Choice(_) => return,
                    Kind::List(sep) if !config::list_editable(*sep, &value) => return,
                    _ => fx.push(Fx::App(AppFx::Loop(LoopReq::EditText(TextEditArg::config(self.group, i as u32))))),
                }
            }
        }
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for GroupPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok((fields, values, dlna)) => {
                            config::keep_group(self.group, fields.clone(), values.clone());
                            (self.fields, self.values, self.dlna) = (fields, values, dlna);
                            self.state.notice = GroupNotice::Ready;
                        }
                        Err(()) => self.state.notice = GroupNotice::ReadFailed,
                    }
                    self.rebuild();
                    seat(self.entry, self.form.key_at(0).map_or(1, |k| k.0), fx);
                    changed = true;
                }
                if let Some(answer) = poll(&self.save) {
                    self.save = None;
                    self.state.busy = false;
                    match answer {
                        Ok(values) => { config::keep_group(self.group, self.fields.clone(), values.clone()); self.values = values; }
                        Err(()) => self.state.notice = GroupNotice::SaveFailed,
                    }
                    changed = true;
                }
                if let Some(answer) = poll(&self.dlna_change) {
                    self.dlna_change = None;
                    self.state.busy = false;
                    match answer {
                        Ok(on) => self.dlna = Some(on),
                        Err(()) => self.state.notice = GroupNotice::SaveFailed,
                    }
                    changed = true;
                }
                // A value typed in the text editor: check it, then save it.
                if let Some((name, text)) = config::take_typed(self.group) {
                    if let Some(field) = self.fields.iter().find(|f| f.name == name).cloned() {
                        match config::value_of(&field.kind, &text) {
                            Ok(value) => self.send(name, value),
                            Err(config::ValueError::NotANumber) => self.state.notice = GroupNotice::NotANumber,
                        }
                        changed = true;
                    }
                }
                // The choice page saved: follow it.
                if let Some((_, values)) = config::kept_group(self.group) {
                    if self.load.is_none() && self.save.is_none() && values != self.values {
                        self.values = values;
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

crate::focusable_via_view!(GroupPage, InnerHost, view);

impl Screen<InnerHost> for GroupPage {
    fn name(&self) -> &'static str { GROUP_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_more_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── A setting's choices ────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Pick(usize);

impl FormId for Pick {
    fn key(&self) -> RowKey {
        RowKey(self.0 as u32)
    }
}

fn choice_form(values: &[String], chosen: Option<usize>, busy: bool) -> Form<Pick, Pick, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, v) in values.iter().enumerate() {
        section = section.item(Pick(i), RowKind::Choice, Pick(i), Row::new(v.as_str()).checked(chosen == Some(i)).dim(busy));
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
        out.push_str(&format!("stash-config-choice sel={} busy={} failed={}", self.sel.0, self.busy, self.failed));
    }
}

/// **A setting with set values**: OK on one saves it and returns.
pub(crate) struct ChoicePage {
    entry: EntryId,
    group: Group,
    field: Option<Field>,
    /// The field's label, the page's title.
    title: String,
    choices: Vec<String>,
    chosen: Option<usize>,
    form: FormTable<Pick, Pick, SettingsPage>,
    state: ChoiceState,
    save: Option<Receiver<Result<Map<String, Value>, ()>>>,
    seated: bool,
}

impl ChoicePage {
    pub(crate) fn new(entry: EntryId, group: Group, index: u32) -> Self {
        let kept = config::kept_field(group, index as usize);
        let (field, choices, chosen) = match kept {
            Some((field, value)) => {
                let choices = match &field.kind { Kind::Choice(c) => c.clone(), _ => Vec::new() };
                let chosen = value.as_str().and_then(|v| choices.iter().position(|c| c == v));
                (Some(field), choices, chosen)
            }
            None => (None, Vec::new(), None),
        };
        let title = field.as_ref().map_or_else(String::new, |f| field_label(&f.name).into_owned());
        let mut page = Self {
            entry, group, field, title, choices, chosen, form: FormTable::new(BAND),
            state: ChoiceState { sel: RowKey(chosen.unwrap_or(0) as u32), busy: false, failed: false }, save: None, seated: false,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(choice_form(&self.choices, self.chosen, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        let copy = if self.state.failed { msg::settings_stash_server_save_failed() } else { msg::settings_stash_server_choice_copy() };
        TableScreen::new(Header::new(RouteLayout::screen(), Some(group_title(self.group)), &self.title, copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for ChoicePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.field.is_none() {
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
                        Ok(values) => {
                            let fields = config::kept_group(self.group).map(|(f, _)| f).unwrap_or_default();
                            config::keep_group(self.group, fields, values);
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
                let Some(Pick(i)) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.state.busy {
                    return Handled::Yes;
                }
                if self.chosen == Some(i) {
                    fx.push(Fx::Nav(NavOp::Pop));
                    return Handled::Yes;
                }
                let (Some(field), Some(value)) = (self.field.clone(), self.choices.get(i).cloned()) else { return Handled::Yes };
                let group = self.group;
                let fields = config::kept_group(group).map(|(f, _)| f).unwrap_or_default();
                self.save = spawn("stash-config", move |client| config::save(client, group, &fields, &field.name, Value::from(value))
                    .map_err(|e| log_failure("a server setting was not saved", &e)));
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
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(group_title(self.group))) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── The log ────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct LineRow(usize);

impl FormId for LineRow {
    fn key(&self) -> RowKey {
        RowKey(self.0 as u32)
    }
}

/// The log's rows: each line's message (shortened), its level and time.
fn log_form(lines: &[LogLine]) -> Form<LineRow, LineRow, SettingsPage> {
    let mut section = FormSection::new("");
    for (i, l) in lines.iter().take(LOG_LINES).enumerate() {
        section = section.item(LineRow(i), RowKind::Button, LineRow(i),
            Row::new(preview(&l.message, PREVIEW_CHARS + 16)).detail(l.level.as_str()).value(l.clock()));
    }
    Form::new().section(section)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LogNotice { Loading, Ready, Empty, ReadFailed }

struct LogState {
    sel: RowKey,
    notice: LogNotice,
    shown: Option<u32>,
}

impl LogicalState for LogState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice as u8).u32(self.shown.map_or(u32::MAX, |s| s));
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-log sel={} notice={:?} shown={:?}", self.sel.0, self.notice, self.shown));
    }
}

/// **The server's log**: newest first; OK on a line shows it in full above the list.
pub(crate) struct LogPage {
    entry: EntryId,
    lines: Vec<LogLine>,
    form: FormTable<LineRow, LineRow, SettingsPage>,
    state: LogState,
    copy: String,
    load: Option<Receiver<Result<Vec<LogLine>, ()>>>,
}

impl LogPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let load = spawn("stash-log", |client| config::log(client).map_err(|e| log_failure("the server log could not be read", &e)));
        let notice = if load.is_some() { LogNotice::Loading } else { LogNotice::ReadFailed };
        let mut page = Self { entry, lines: Vec::new(), form: FormTable::new(BAND), state: LogState { sel: RowKey(0), notice, shown: None }, copy: String::new(), load };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = true;
        self.form.set(log_form(&self.lines), keep.as_ref());
        self.form.table.list_focused = true;
        self.copy = match (self.state.notice, self.state.shown.and_then(|i| self.lines.get(i as usize))) {
            (_, Some(line)) => format!("{} · {}\n{}", line.level, line.clock(), line.message),
            (LogNotice::Loading, _) => msg::settings_stash_server_loading().into(),
            (LogNotice::Ready, _) => msg::settings_stash_more_log_copy().into(),
            (LogNotice::Empty, _) => msg::settings_stash_more_log_empty().into(),
            (LogNotice::ReadFailed, _) => msg::settings_stash_server_read_failed().into(),
        };
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_more_title()), msg::settings_stash_more_log(), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for LogPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if let Some(answer) = poll(&self.load) {
                    self.load = None;
                    match answer {
                        Ok(lines) => {
                            self.state.notice = if lines.is_empty() { LogNotice::Empty } else { LogNotice::Ready };
                            self.lines = lines;
                        }
                        Err(()) => self.state.notice = LogNotice::ReadFailed,
                    }
                    self.rebuild();
                    seat(self.entry, 0, fx);
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    // Moving on puts the page's own words back.
                    if key != self.state.sel && self.state.shown.is_some() {
                        self.state.shown = None;
                        self.rebuild();
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => {
                if let Some(LineRow(i)) = form_activate(&self.form, *key, fx) {
                    self.state.shown = Some(i as u32);
                    self.rebuild();
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(LogPage, InnerHost, view);

impl Screen<InnerHost> for LogPage {
    fn name(&self) -> &'static str { LOG_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_more_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

// ── The database ───────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DbRow { Backup, Optimise }

impl FormId for DbRow {
    fn key(&self) -> RowKey {
        RowKey(match self { DbRow::Backup => 0, DbRow::Optimise => 1 })
    }
}

fn database_form(busy: bool) -> Form<DbRow, DbRow, SettingsPage> {
    Form::new().section(FormSection::new("")
        .item(DbRow::Backup, RowKind::Button, DbRow::Backup,
            Row::new(msg::settings_stash_more_backup()).detail(msg::settings_stash_more_backup_detail()).dim(busy))
        .item(DbRow::Optimise, RowKind::Button, DbRow::Optimise,
            Row::new(msg::settings_stash_more_optimise()).detail(msg::settings_stash_more_optimise_detail()).dim(busy)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DbNotice { Ready, BackingUp, BackedUp(String), ConfirmOptimise, Optimising, Failed }

struct DbState {
    sel: RowKey,
    notice: u8,
}

impl LogicalState for DbState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u8(self.notice);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-database sel={} notice={}", self.sel.0, self.notice));
    }
}

/// **The database**: back it up, or optimise it.
pub(crate) struct DatabasePage {
    entry: EntryId,
    form: FormTable<DbRow, DbRow, SettingsPage>,
    state: DbState,
    notice: DbNotice,
    copy: String,
    backup: Option<Receiver<Result<String, ()>>>,
    optimise: Option<Receiver<Result<(), ()>>>,
}

impl DatabasePage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry, form: FormTable::new(BAND), state: DbState { sel: DbRow::Backup.key(), notice: 0 },
            notice: DbNotice::Ready, copy: String::new(), backup: None, optimise: None,
        };
        page.rebuild();
        page
    }

    fn busy(&self) -> bool {
        self.backup.is_some() || self.optimise.is_some()
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(database_form(self.busy()), keep.as_ref());
        self.form.table.list_focused = true;
        self.copy = match &self.notice {
            DbNotice::Ready => msg::settings_stash_more_database_copy().into(),
            DbNotice::BackingUp => msg::settings_stash_more_backing_up().into(),
            DbNotice::BackedUp(path) if path.is_empty() => msg::settings_stash_more_backed_up().into(),
            DbNotice::BackedUp(path) => msg::settings_stash_more_backed_up_to(path),
            DbNotice::ConfirmOptimise => msg::settings_stash_more_confirm_optimise().into(),
            DbNotice::Optimising => msg::settings_stash_more_optimising().into(),
            DbNotice::Failed => msg::settings_stash_server_save_failed().into(),
        };
        self.state.notice = match &self.notice {
            DbNotice::Ready => 0, DbNotice::BackingUp => 1, DbNotice::BackedUp(_) => 2, DbNotice::ConfirmOptimise => 3, DbNotice::Optimising => 4, DbNotice::Failed => 5,
        };
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_stash_more_title()), msg::settings_stash_more_database(), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
}

impl Machine<InnerHost> for DatabasePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                let mut changed = false;
                if let Some(answer) = poll(&self.backup) {
                    self.backup = None;
                    self.notice = match answer { Ok(path) => DbNotice::BackedUp(path), Err(()) => DbNotice::Failed };
                    changed = true;
                }
                if let Some(answer) = poll(&self.optimise) {
                    self.optimise = None;
                    self.notice = match answer { Ok(()) => DbNotice::Optimising, Err(()) => DbNotice::Failed };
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
                    if key != self.state.sel && self.notice == DbNotice::ConfirmOptimise {
                        self.notice = DbNotice::Ready;
                        self.rebuild();
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => {
                let Some(row) = form_activate(&self.form, *key, fx) else { return Handled::Yes };
                if self.busy() {
                    return Handled::Yes;
                }
                match row {
                    DbRow::Backup => {
                        self.backup = spawn("stash-database", |client| config::backup(client).map_err(|e| log_failure("the database was not backed up", &e)));
                        self.notice = if self.backup.is_some() { DbNotice::BackingUp } else { DbNotice::Failed };
                    }
                    // Optimising asks first: Stash may be slow while it runs.
                    DbRow::Optimise if self.notice != DbNotice::ConfirmOptimise => self.notice = DbNotice::ConfirmOptimise,
                    DbRow::Optimise => {
                        self.optimise = spawn("stash-database", |client| config::optimise(client).map_err(|e| log_failure("the database was not optimised", &e)));
                        if self.optimise.is_none() {
                            self.notice = DbNotice::Failed;
                        }
                    }
                }
                self.rebuild();
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(DatabasePage, InnerHost, view);

impl Screen<InnerHost> for DatabasePage {
    fn name(&self) -> &'static str { DATABASE_NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_stash_more_title())) }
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
    use crate::stash::config::ListSep;
    use serde_json::json;

    fn keys<Id: FormId + PartialEq + Clone, A: Clone>(form: &FormTable<Id, A, SettingsPage>) -> Vec<u32> {
        (0..60).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    fn sample() -> (Vec<Field>, Map<String, Value>) {
        let fields = vec![
            Field { name: "calculateMD5".into(), kind: Kind::Bool },
            Field { name: "videoFileNamingAlgorithm".into(), kind: Kind::Choice(vec!["MD5".into(), "OSHASH".into()]) },
            Field { name: "videoExtensions".into(), kind: Kind::List(ListSep::Comma) },
            Field { name: "excludes".into(), kind: Kind::List(ListSep::Comma) },
            Field { name: "previewSegments".into(), kind: Kind::Int },
        ];
        let values = json!({ "calculateMD5": true, "videoFileNamingAlgorithm": "OSHASH", "videoExtensions": ["mp4", "mkv"],
            "excludes": ["sample{1,3}"], "previewSegments": 12 }).as_object().cloned().unwrap();
        (fields, values)
    }

    #[test]
    fn known_fields_have_words_and_others_are_spelled_out() {
        assert_eq!(field_label("calculateMD5"), msg::settings_stash_more_f_calculate_md5());
        assert_eq!(spell_out("scraperCDPPath"), "Scraper CDP path");
        assert_eq!(spell_out("someNewOption"), "Some new option");
    }

    #[test]
    fn a_group_shows_each_kind_of_field_its_own_way() {
        let (fields, values) = sample();
        let mut form = FormTable::<FieldRow, FieldRow, SettingsPage>::new(BAND);
        form.set(group_form(Group::Files, &fields, &values, None, false), None);
        assert_eq!(keys(&form), [1, 2, 3, 4, 5], "no DLNA row outside DLNA");
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows[0].toggle, Some(true));
        assert_eq!(rows[1].value.as_deref(), Some("OSHASH"));
        assert_eq!(rows[2].value.as_deref(), Some("mp4, mkv"));
        assert!(rows[3].dim, "a pattern holding a comma is not typed here");
        assert_eq!(rows[4].value.as_deref(), Some("12"));
        form.set(group_form(Group::Dlna, &[], &Map::new(), Some(true), false), None);
        assert_eq!(keys(&form), [0], "DLNA can be started or stopped now");
    }

    #[test]
    fn log_lines_list_newest_first_with_their_time() {
        let lines = vec![LogLine { time: "2026-12-25T10:00:01Z".into(), level: "Info".into(), message: "Hello".into() }];
        let mut form = FormTable::<LineRow, LineRow, SettingsPage>::new(BAND);
        form.set(log_form(&lines), None);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows[0].value.as_deref(), Some("10:00:01"));
    }

    /// Every row of these pages fits its column in every language the app ships — every field
    /// label of every group included.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        let all: Vec<Field> = Group::ALL.iter().flat_map(|g| g.names().iter()).map(|n| Field { name: (*n).into(), kind: Kind::Bool }).collect();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let mut f = FormTable::<MoreRow, MoreRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(more_form(false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} more")));
            let mut f = FormTable::<FieldRow, FieldRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(group_form(Group::Dlna, &all, &Map::new(), Some(false), false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} fields")));
            let mut f = FormTable::<DbRow, DbRow, SettingsPage>::new(BAND);
            f.table.compact = false;
            f.set(database_form(false), None);
            out.extend(f.table.app_fit_failures(w, &format!("{tag} database")));
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
