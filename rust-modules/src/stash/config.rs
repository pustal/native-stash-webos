//! **More server settings**: the rest of Stash's own configuration — paths, files, previews,
//! transcoding arguments, logs, session length, DLNA and scraping — plus the server's log, its
//! database (back up, optimise) and whether a newer Stash is out.
//!
//! Settings are grouped as Stash's web interface groups them ([`Group`]). Each group names the
//! fields it shows; which of them this server has, and their types, are read from its schema
//! ([`fields`]), so a field an older Stash lacks is left out and an enum offers exactly the values
//! this server takes. A change sends that one field (`configureGeneral`, `configureDLNA`,
//! `configureScraping` all patch), and the group is read again.
//!
//! Lists (file extensions, exclusion patterns, ffmpeg arguments) are typed as one line with a
//! separator ([`ListSep`]); a list with an entry that itself holds the separator is shown but not
//! offered for editing, since splitting it again would change it.
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_more`), never from the frame.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Map, Value};
use std::sync::Mutex;

/// Which of Stash's configuration sections a group lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    General,
    Dlna,
    Scraping,
}

impl Section {
    /// Its field under `configuration`.
    fn field(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Dlna => "dlna",
            Section::Scraping => "scraping",
        }
    }

    /// Its input type, and the mutation that patches it.
    fn input(self) -> (&'static str, &'static str) {
        match self {
            Section::General => ("ConfigGeneralInput", "configureGeneral"),
            Section::Dlna => ("ConfigDLNAInput", "configureDLNA"),
            Section::Scraping => ("ConfigScrapingInput", "configureScraping"),
        }
    }
}

/// A page of settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Paths,
    Files,
    Previews,
    Transcoding,
    Logs,
    Session,
    Dlna,
    Scraping,
}

impl Group {
    /// Every group, in the order the page lists them.
    pub(crate) const ALL: [Group; 8] =
        [Group::Paths, Group::Files, Group::Previews, Group::Transcoding, Group::Logs, Group::Session, Group::Dlna, Group::Scraping];

    fn section(self) -> Section {
        match self {
            Group::Dlna => Section::Dlna,
            Group::Scraping => Section::Scraping,
            _ => Section::General,
        }
    }

    /// The fields the group shows, in order (those the server lacks are left out).
    pub(crate) fn names(self) -> &'static [&'static str] {
        match self {
            Group::Paths => &["generatedPath", "metadataPath", "cachePath", "blobsPath", "blobsStorage", "databasePath", "backupDirectoryPath",
                "deleteTrashPath", "scrapersPath", "pluginsPath", "ffmpegPath", "ffprobePath", "pythonPath", "customPerformerImageLocation"],
            Group::Files => &["videoExtensions", "imageExtensions", "galleryExtensions", "excludes", "imageExcludes", "calculateMD5",
                "videoFileNamingAlgorithm", "createGalleriesFromFolders", "galleryCoverRegex", "writeImageThumbnails", "createImageClipsFromVideos"],
            Group::Previews => &["previewAudio", "previewSegments", "previewSegmentDuration", "previewExcludeStart", "previewExcludeEnd",
                "previewPreset", "maxMarkerPreviewDuration", "defaultMarkerPreviewDuration", "useCustomSpriteInterval", "spriteInterval",
                "minimumSprites", "maximumSprites", "spriteScreenshotSize", "drawFunscriptHeatmapRange"],
            Group::Transcoding => &["transcodeInputArgs", "transcodeOutputArgs", "liveTranscodeInputArgs", "liveTranscodeOutputArgs"],
            Group::Logs => &["logLevel", "logFile", "logOut", "logAccess", "logFileMaxSize"],
            Group::Session => &["maxSessionAge"],
            Group::Dlna => &["serverName", "enabled", "port", "whitelistedIPs", "interfaces", "videoSortOrder"],
            Group::Scraping => &["scraperUserAgent", "scraperCDPPath", "scraperCertCheck", "excludeTagPatterns"],
        }
    }
}

/// How a list is typed on one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListSep {
    /// "mp4, mkv, avi" — extensions, patterns, addresses.
    Comma,
    /// "-hwaccel auto" — ffmpeg arguments.
    Space,
}

impl ListSep {
    fn of(name: &str) -> ListSep {
        if name.ends_with("Args") { ListSep::Space } else { ListSep::Comma }
    }

    /// Its character.
    fn char(self) -> char {
        match self {
            ListSep::Comma => ',',
            ListSep::Space => ' ',
        }
    }
}

/// What a field holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    Int,
    Float,
    Text,
    /// One of these values.
    Choice(Vec<String>),
    /// A list of text, typed as one line.
    List(ListSep),
}

/// A field of a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) kind: Kind,
}

/// The levels Stash's `logLevel` takes (a String in the schema, a choice in Stash's web UI).
const LOG_LEVELS: [&str; 5] = ["Trace", "Debug", "Info", "Warning", "Error"];

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// The kind of an introspected input field, or `None` for one these pages don't edit (objects).
fn kind_of(name: &str, t: &Value) -> Option<(Kind, Option<String>)> {
    let named = |t: &Value| -> Value { if t["kind"] == "NON_NULL" { t["ofType"].clone() } else { t.clone() } };
    let t = named(t);
    if name == "logLevel" {
        return Some((Kind::Choice(LOG_LEVELS.iter().map(|s| s.to_string()).collect()), None));
    }
    match (t["kind"].as_str(), t["name"].as_str()) {
        (Some("SCALAR"), Some("Boolean")) => Some((Kind::Bool, None)),
        (Some("SCALAR"), Some("Int")) => Some((Kind::Int, None)),
        (Some("SCALAR"), Some("Float")) => Some((Kind::Float, None)),
        (Some("SCALAR"), Some("String")) => Some((Kind::Text, None)),
        // The enum's values come in a second query.
        (Some("ENUM"), Some(e)) => Some((Kind::Choice(Vec::new()), Some(e.to_string()))),
        (Some("LIST"), _) => {
            let inner = named(&t["ofType"]);
            (inner["kind"] == "SCALAR" && inner["name"] == "String").then(|| (Kind::List(ListSep::of(name)), None))
        }
        _ => None,
    }
}

/// The fields of `group` this server has, with their kinds, in the group's order. **Blocking.**
pub(crate) fn fields(client: &Client, group: Group) -> Result<Vec<Field>, GqlError> {
    let (input, _) = group.section().input();
    let data = query(client, "query T($n: String!) { __type(name: $n) { inputFields { name type { kind name ofType { kind name ofType { kind name } } } } } }",
        json!({ "n": input }))?;
    let known: Vec<(String, Kind, Option<String>)> = data["__type"]["inputFields"].as_array().into_iter().flatten().filter_map(|f| {
        let name = f["name"].as_str()?;
        let (kind, enum_name) = kind_of(name, &f["type"])?;
        Some((name.to_string(), kind, enum_name))
    }).collect();
    let mut out = Vec::new();
    for name in group.names() {
        let Some((_, kind, enum_name)) = known.iter().find(|(n, _, _)| n == name) else { continue };
        let kind = match enum_name {
            Some(e) => {
                let values = query(client, "query E($n: String!) { __type(name: $n) { enumValues { name } } }", json!({ "n": e }))?;
                Kind::Choice(values["__type"]["enumValues"].as_array().into_iter().flatten().filter_map(|v| v["name"].as_str().map(str::to_string)).collect())
            }
            None => kind.clone(),
        };
        out.push(Field { name: name.to_string(), kind });
    }
    Ok(out)
}

/// The saved values of `fields` of `group`. **Blocking.**
pub(crate) fn read(client: &Client, group: Group, fields: &[Field]) -> Result<Map<String, Value>, GqlError> {
    if fields.is_empty() {
        return Ok(Map::new());
    }
    let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
    let section = group.section().field();
    let data = query(client, &format!("{{ configuration {{ {section} {{ {} }} }} }}", names.join(" ")), json!({}))?;
    Ok(data["configuration"][section].as_object().cloned().unwrap_or_default())
}

/// Save field `name` of `group` as `value`, then read the group's values again. **Blocking.**
pub(crate) fn save(client: &Client, group: Group, fields: &[Field], name: &str, value: Value) -> Result<Map<String, Value>, GqlError> {
    let (input, mutation) = group.section().input();
    let mut patch = Map::new();
    patch.insert(name.to_string(), value);
    query(client, &format!("mutation Save($i: {input}!) {{ {mutation}(input: $i) {{ __typename }} }}"), json!({ "i": patch }))?;
    read(client, group, fields)
}

/// A value as its row shows it: a number without a needless ".0", a list joined with its
/// separator, empty when unset.
pub(crate) fn text_of(kind: &Kind, value: &Value) -> String {
    match (kind, value) {
        (_, Value::Null) => String::new(),
        (Kind::List(sep), Value::Array(items)) => {
            let joint = match sep { ListSep::Comma => ", ", ListSep::Space => " " };
            items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(joint)
        }
        (_, Value::String(s)) => s.clone(),
        (_, Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        (_, other) => other.to_string(),
    }
}

/// Whether a list can be typed on one line and split back unchanged (no entry holds the
/// separator, and none is empty).
pub(crate) fn list_editable(sep: ListSep, value: &Value) -> bool {
    value.as_array().is_none_or(|items| items.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty() && !s.contains(sep.char()))))
}

/// Why typed text was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueError {
    NotANumber,
}

/// The value to save from what was typed for a field of `kind` (choices and switches aren't typed).
pub(crate) fn value_of(kind: &Kind, typed: &str) -> Result<Value, ValueError> {
    let typed = typed.trim();
    match kind {
        Kind::Int => typed.parse::<i64>().map(Value::from).map_err(|_| ValueError::NotANumber),
        Kind::Float => typed.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::from).ok_or(ValueError::NotANumber),
        Kind::List(sep) => Ok(Value::Array(typed.split(sep.char()).map(str::trim).filter(|s| !s.is_empty()).map(Value::from).collect())),
        Kind::Bool => Ok(Value::from(typed.eq_ignore_ascii_case("true"))),
        Kind::Text | Kind::Choice(_) => Ok(Value::from(typed)),
    }
}

/// A line of the server's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogLine {
    /// Its time as Stash gave it (ISO 8601).
    pub(crate) time: String,
    pub(crate) level: String,
    pub(crate) message: String,
}

impl LogLine {
    /// The time of day it was written ("14:03:22"), or nothing when Stash's time can't be read.
    pub(crate) fn clock(&self) -> &str {
        self.time.split('T').nth(1).and_then(|t| t.get(..8)).unwrap_or("")
    }
}

/// The server's recent log lines, newest first. **Blocking.**
pub(crate) fn log(client: &Client) -> Result<Vec<LogLine>, GqlError> {
    let data = query(client, "{ logs { time level message } }", json!({}))?;
    let mut lines: Vec<LogLine> = data["logs"].as_array().into_iter().flatten().map(|l| LogLine {
        time: l["time"].as_str().unwrap_or("").to_string(),
        level: l["level"].as_str().unwrap_or("").to_string(),
        message: l["message"].as_str().unwrap_or("").to_string(),
    }).collect();
    lines.sort_by(|a, b| b.time.cmp(&a.time));
    Ok(lines)
}

/// Back the database up into Stash's backup folder; answers where it went, when Stash says.
/// **Blocking.**
pub(crate) fn backup(client: &Client) -> Result<String, GqlError> {
    let data = query(client, "mutation { backupDatabase(input: { download: false }) }", json!({}))?;
    Ok(data["backupDatabase"].as_str().unwrap_or("").to_string())
}

/// Start optimising the database (a job on Stash's queue). **Blocking.**
pub(crate) fn optimise(client: &Client) -> Result<(), GqlError> {
    query(client, "mutation { optimiseDatabase }", json!({}))?;
    Ok(())
}

/// Whether the DLNA server is running now (`None`: this Stash has no DLNA status). **Blocking.**
pub(crate) fn dlna_running(client: &Client) -> Result<Option<bool>, GqlError> {
    match query(client, "{ dlnaStatus { running } }", json!({})) {
        Ok(data) => Ok(data["dlnaStatus"]["running"].as_bool()),
        Err(GqlError::Server(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Start or stop the DLNA server now (until Stash restarts, or it is changed again). **Blocking.**
pub(crate) fn set_dlna_running(client: &Client, on: bool) -> Result<(), GqlError> {
    let mutation = if on { "mutation { enableDLNA(input: {}) }" } else { "mutation { disableDLNA(input: {}) }" };
    query(client, mutation, json!({}))?;
    Ok(())
}

/// This server's version, and the newest Stash release, when Stash could find out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Versions {
    pub(crate) running: String,
    pub(crate) latest: Option<String>,
}

impl Versions {
    /// Whether a newer release is out (by its version tag; a build Stash can't compare reads as
    /// current).
    pub(crate) fn newer(&self) -> bool {
        self.latest.as_deref().is_some_and(|l| !l.is_empty() && l.trim_start_matches('v') != self.running.trim_start_matches('v'))
    }
}

/// This server's version and the newest release (Stash asks GitHub itself). **Blocking.**
pub(crate) fn versions(client: &Client) -> Result<Versions, GqlError> {
    let data = query(client, "{ version { version } }", json!({}))?;
    let running = data["version"]["version"].as_str().unwrap_or("").to_string();
    // The latest release needs the server to reach GitHub; without it, the version alone.
    let latest = query(client, "{ latestversion { version shorthash } }", json!({})).ok()
        .and_then(|d| d["latestversion"]["version"].as_str().map(str::to_string));
    Ok(Versions { running, latest })
}

/// A value typed in the text editor for a field, waiting for its group's page: the group, the
/// field's name, and the text.
static TYPED: Mutex<Option<(Group, String, String)>> = Mutex::new(None);

/// Keep `text` typed for field `name` of `group` (the text editor, on OK).
pub(crate) fn set_typed(group: Group, name: &str, text: String) {
    *TYPED.lock().unwrap_or_else(|e| e.into_inner()) = Some((group, name.to_string(), text));
    nj_machine::idle::invalidate();
}

/// A value typed for `group` since the last look, once: the field's name and the text.
pub(crate) fn take_typed(group: Group) -> Option<(String, String)> {
    let mut t = TYPED.lock().unwrap_or_else(|e| e.into_inner());
    if t.as_ref().is_some_and(|(g, _, _)| *g == group) { t.take().map(|(_, n, v)| (n, v)) } else { None }
}

/// Each group's fields and values as its page read them last (the text editor and the choice page
/// find a field by position in these).
static GROUP: Mutex<Option<(Group, Vec<Field>, Map<String, Value>)>> = Mutex::new(None);

/// Keep what a group's page read.
pub(crate) fn keep_group(group: Group, fields: Vec<Field>, values: Map<String, Value>) {
    *GROUP.lock().unwrap_or_else(|e| e.into_inner()) = Some((group, fields, values));
    nj_machine::idle::invalidate();
}

/// Field `index` of `group` and its value, as its page read them.
pub(crate) fn kept_field(group: Group, index: usize) -> Option<(Field, Value)> {
    let g = GROUP.lock().unwrap_or_else(|e| e.into_inner());
    let (_, fields, values) = g.as_ref().filter(|(k, _, _)| *k == group)?;
    let field = fields.get(index)?.clone();
    let value = values.get(&field.name).cloned().unwrap_or(Value::Null);
    Some((field, value))
}

/// What `group`'s page read, if it is the group kept.
pub(crate) fn kept_group(group: Group) -> Option<(Vec<Field>, Map<String, Value>)> {
    GROUP.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(k, _, _)| *k == group).map(|(_, f, v)| (f.clone(), v.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_read_from_the_schema() {
        let t = |v: Value| v;
        assert_eq!(kind_of("calculateMD5", &t(json!({ "kind": "SCALAR", "name": "Boolean" }))).unwrap().0, Kind::Bool);
        assert_eq!(kind_of("previewSegmentDuration", &t(json!({ "kind": "SCALAR", "name": "Float" }))).unwrap().0, Kind::Float);
        assert_eq!(kind_of("previewPreset", &t(json!({ "kind": "ENUM", "name": "PreviewPreset" }))).unwrap().1.as_deref(), Some("PreviewPreset"));
        assert_eq!(kind_of("logLevel", &t(json!({ "kind": "SCALAR", "name": "String" }))).unwrap().0, Kind::Choice(LOG_LEVELS.iter().map(|s| s.to_string()).collect()));
        assert_eq!(kind_of("excludes", &t(json!({ "kind": "LIST", "ofType": { "kind": "NON_NULL", "ofType": { "kind": "SCALAR", "name": "String" } } }))).unwrap().0, Kind::List(ListSep::Comma));
        assert_eq!(kind_of("transcodeInputArgs", &t(json!({ "kind": "LIST", "ofType": { "kind": "SCALAR", "name": "String" } }))).unwrap().0, Kind::List(ListSep::Space));
        assert!(kind_of("stashes", &t(json!({ "kind": "LIST", "ofType": { "kind": "INPUT_OBJECT", "name": "StashConfigInput" } }))).is_none());
    }

    #[test]
    fn values_show_and_parse_by_kind() {
        let list = Kind::List(ListSep::Comma);
        assert_eq!(text_of(&list, &json!(["mp4", "mkv"])), "mp4, mkv");
        assert_eq!(value_of(&list, " mp4 , mkv,, ").unwrap(), json!(["mp4", "mkv"]));
        assert_eq!(text_of(&Kind::List(ListSep::Space), &json!(["-hwaccel", "auto"])), "-hwaccel auto");
        assert_eq!(text_of(&Kind::Float, &json!(0.75)), "0.75");
        assert_eq!(text_of(&Kind::Int, &json!(12.0)), "12");
        assert_eq!(value_of(&Kind::Int, "12"), Ok(json!(12)));
        assert_eq!(value_of(&Kind::Int, "twelve"), Err(ValueError::NotANumber));
        assert_eq!(value_of(&Kind::Float, "0.5"), Ok(json!(0.5)));
    }

    #[test]
    fn a_list_with_its_separator_inside_is_not_typed() {
        assert!(list_editable(ListSep::Comma, &json!(["mp4", "mkv"])));
        assert!(!list_editable(ListSep::Comma, &json!(["a{1,3}"])), "a pattern holding a comma would split");
        assert!(list_editable(ListSep::Comma, &Value::Null));
    }

    #[test]
    fn log_lines_tell_their_time_and_versions_compare() {
        let line = LogLine { time: "2026-12-25T14:03:22.123Z".into(), level: "Info".into(), message: "m".into() };
        assert_eq!(line.clock(), "14:03:22");
        assert!(Versions { running: "v0.32.0".into(), latest: Some("v0.33.0".into()) }.newer());
        assert!(!Versions { running: "v0.32.0".into(), latest: Some("v0.32.0".into()) }.newer());
        assert!(!Versions { running: "v0.32.0".into(), latest: None }.newer());
    }

    #[test]
    fn every_group_has_fields() {
        for g in Group::ALL {
            assert!(!g.names().is_empty());
        }
    }
}
