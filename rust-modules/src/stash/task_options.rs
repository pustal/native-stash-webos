//! **Task options**: what Scan and Generate do, and the sources Identify looks scenes up in — the
//! defaults Stash keeps for its tasks (`configuration.defaults`), which its web interface's *Tasks*
//! page shows and which this app's *Library tasks* run with.
//!
//! Which on/off options Scan and Generate have depends on the Stash version, so they are read from
//! the server's schema (`tasks::boolean_fields`), not listed here. Stash's `configureDefaults`
//! replaces a task's whole saved set, so a change sends every switch back, built from what Stash
//! holds now — and the task's nested settings too (Generate's preview options), read by the
//! schema's own field names ([`nested_selection`]) and sent back unchanged.
//!
//! Identify's defaults are richer than switches: an ordered list of sources (a scraper or a
//! stash-box server, each with options of its own) and options for the whole run. This app changes
//! only the list — adds a source, moves one up, removes one — and sends everything else back as
//! Stash gave it. So that nothing set in the web interface is lost, the fields read are themselves
//! read from the schema ([`identify_selection`]).
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_task_options`), never from the frame.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Map, Value};
use std::sync::Mutex;

/// A task with on/off options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switches {
    Scan,
    Generate,
}

impl Switches {
    /// Its field under `configuration.defaults` (and in `ConfigDefaultSettingsInput`).
    fn field(self) -> &'static str {
        match self {
            Switches::Scan => "scan",
            Switches::Generate => "generate",
        }
    }

    /// The schema type its saved options are read as.
    fn type_name(self) -> &'static str {
        match self {
            Switches::Scan => "ScanMetadataOptions",
            Switches::Generate => "GenerateMetadataOptions",
        }
    }
}

/// One on/off option and its saved value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Switch {
    /// Stash's name for it (`scanGenerateCovers`).
    pub(crate) name: String,
    pub(crate) on: bool,
}

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// The on/off option names of `type_name`, from the schema.
fn switch_names(client: &Client, type_name: &str) -> Result<Vec<String>, GqlError> {
    let data = query(client, "query Options($name: String!) { __type(name: $name) { fields { name type { kind name ofType { kind name } } } } }",
        json!({ "name": type_name }))?;
    Ok(super::tasks::boolean_fields(&data["__type"]["fields"]))
}

/// The nested settings of options type `type_name` (fields that are objects of scalars, such as
/// Generate's `previewOptions`), as a selection: `previewOptions { previewSegments … }`. Read
/// from the schema, so a nested setting a newer Stash adds is kept too. **Blocking.**
fn nested_selection(client: &Client, type_name: &str) -> Result<String, GqlError> {
    let data = query(client, "query Options($name: String!) { __type(name: $name) { fields { name type { kind name ofType { kind name } \
        fields { name type { kind name ofType { kind name } } } } } } }", json!({ "name": type_name }))?;
    Ok(nested_of(&data["__type"]["fields"]))
}

/// [`nested_selection`]'s work on an introspected field list (each object field carrying its own
/// fields).
fn nested_of(fields: &Value) -> String {
    let mut out = Vec::new();
    for f in fields.as_array().into_iter().flatten() {
        let t = &f["type"];
        let named = if t["kind"] == "NON_NULL" { &t["ofType"] } else { t };
        if named["kind"] != "OBJECT" {
            continue;
        }
        let inner: Vec<&str> = t["fields"].as_array().into_iter().flatten().filter(|g| {
            let gt = &g["type"];
            let gn = if gt["kind"] == "NON_NULL" { &gt["ofType"] } else { gt };
            matches!(gn["kind"].as_str(), Some("SCALAR" | "ENUM"))
        }).filter_map(|g| g["name"].as_str()).collect();
        if let (Some(name), false) = (f["name"].as_str(), inner.is_empty()) {
            out.push(format!("{name} {{ {} }}", inner.join(" ")));
        }
    }
    out.join(" ")
}

/// `which`'s saved defaults: its switches (an option never saved is off), and its nested settings
/// as Stash gave them.
fn saved(client: &Client, which: Switches) -> Result<(Vec<Switch>, Map<String, Value>), GqlError> {
    let names = switch_names(client, which.type_name())?;
    let nested = nested_selection(client, which.type_name())?;
    if names.is_empty() && nested.is_empty() {
        return Ok((Vec::new(), Map::new()));
    }
    let data = query(client, &format!("{{ configuration {{ defaults {{ {} {{ {} {nested} }} }} }} }}", which.field(), names.join(" ")), json!({}))?;
    let saved = &data["configuration"]["defaults"][which.field()];
    let others = saved.as_object().map(|m| m.iter().filter(|(k, v)| !names.contains(k) && v.is_object())
        .map(|(k, v)| (k.clone(), options_input(v))).collect()).unwrap_or_default();
    Ok((names.into_iter().map(|name| Switch { on: saved[&name].as_bool().unwrap_or(false), name }).collect(), others))
}

/// `which`'s options with their saved values (an option never saved is off). **Blocking.**
pub(crate) fn switches(client: &Client, which: Switches) -> Result<Vec<Switch>, GqlError> {
    Ok(saved(client, which)?.0)
}

/// Turn option `name` of `which` on or off, keeping the others and the nested settings as Stash
/// holds them; answers the options as they now are. **Blocking.**
pub(crate) fn set_switch(client: &Client, which: Switches, name: &str, on: bool) -> Result<Vec<Switch>, GqlError> {
    let (mut now, mut input) = saved(client, which)?;
    if let Some(s) = now.iter_mut().find(|s| s.name == name) {
        s.on = on;
    }
    input.extend(now.iter().map(|s| (s.name.clone(), Value::from(s.on))));
    query(client, "mutation Defaults($input: ConfigDefaultSettingsInput!) { configureDefaults(input: $input) { deleteFile } }",
        json!({ "input": { which.field(): input } }))?;
    Ok(now)
}

/// Where Identify looks a scene up.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SourceRef {
    Scraper(String),
    StashBox(String),
}

impl SourceRef {
    /// From an `IdentifySource.source` (`ScraperSource`) answer.
    fn of(v: &Value) -> Option<SourceRef> {
        if let Some(endpoint) = v["stash_box_endpoint"].as_str().filter(|s| !s.is_empty()) {
            return Some(SourceRef::StashBox(endpoint.to_string()));
        }
        v["scraper_id"].as_str().filter(|s| !s.is_empty()).map(|id| SourceRef::Scraper(id.to_string()))
    }

    /// As a `ScraperSourceInput`.
    fn input(&self) -> Value {
        match self {
            SourceRef::Scraper(id) => json!({ "scraper_id": id }),
            SourceRef::StashBox(endpoint) => json!({ "stash_box_endpoint": endpoint }),
        }
    }
}

/// One of Identify's sources: where, and its own options as Stash keeps them (sent back as read).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IdentifySource {
    pub(crate) source: SourceRef,
    /// Its name as the page shows it (the scraper's or the server's; the id when it is gone).
    pub(crate) name: String,
    pub(crate) options: Value,
}

/// Identify's defaults: its sources in the order they are tried, and the run's options (kept as
/// read).
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Identify {
    pub(crate) sources: Vec<IdentifySource>,
    pub(crate) options: Value,
}

/// A source that can be added: where, and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) source: SourceRef,
    pub(crate) name: String,
}

/// A selection of every field of options type `type_name` that can be sent back: scalars and
/// enums (and lists of them) by name, `fieldOptions` with its own fields. Read from the schema so
/// that options set in the web interface — including ones a newer Stash adds — are read and
/// kept. **Blocking.**
fn identify_selection(client: &Client) -> Result<String, GqlError> {
    let data = query(client, "{ __type(name: \"IdentifyMetadataOptions\") { fields { name type { kind name ofType { kind name ofType { kind name ofType { kind name } } } } } } }", json!({}))?;
    Ok(selection_of(&data["__type"]["fields"]))
}

/// [`identify_selection`]'s work on an introspected field list.
fn selection_of(fields: &Value) -> String {
    // The named type under any NON_NULL and LIST wrappers.
    fn base(t: &Value) -> &Value {
        if t["kind"] == "NON_NULL" || t["kind"] == "LIST" { base(&t["ofType"]) } else { t }
    }
    let mut out = Vec::new();
    for f in fields.as_array().into_iter().flatten() {
        let Some(name) = f["name"].as_str() else { continue };
        let named = base(&f["type"]);
        match named["kind"].as_str() {
            Some("SCALAR" | "ENUM") => out.push(name.to_string()),
            Some("OBJECT") if name == "fieldOptions" => out.push("fieldOptions { field strategy createMissing }".into()),
            _ => {}
        }
    }
    out.join(" ")
}

/// The names of the scrapers and stash-box servers Identify can use, and which can be added.
fn choices_of(data: &Value) -> Vec<Choice> {
    let mut out = Vec::new();
    for b in data["configuration"]["general"]["stashBoxes"].as_array().into_iter().flatten() {
        if let Some(endpoint) = b["endpoint"].as_str() {
            let name = b["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(endpoint);
            out.push(Choice { source: SourceRef::StashBox(endpoint.into()), name: name.into() });
        }
    }
    for s in data["listScrapers"].as_array().into_iter().flatten() {
        // Identify looks scenes up by what they are (a fragment), so only scrapers that can do that.
        let fragment = s["scene"]["supported_scrapes"].as_array().is_some_and(|a| a.iter().any(|v| v == "FRAGMENT"));
        if let (true, Some(id)) = (fragment, s["id"].as_str()) {
            out.push(Choice { source: SourceRef::Scraper(id.into()), name: s["name"].as_str().unwrap_or(id).into() });
        }
    }
    out
}

/// Identify's defaults, and the sources that could be added to them. **Blocking.**
pub(crate) fn identify(client: &Client) -> Result<(Identify, Vec<Choice>), GqlError> {
    let options = identify_selection(client)?;
    let data = query(client, &format!("{{ configuration {{ general {{ stashBoxes {{ name endpoint }} }} defaults {{ identify {{ \
        sources {{ source {{ scraper_id stash_box_endpoint }} options {{ {options} }} }} options {{ {options} }} }} }} }} \
        listScrapers(types: [SCENE]) {{ id name scene {{ supported_scrapes }} }} }}"), json!({}))?;
    let choices = choices_of(&data);
    let saved = &data["configuration"]["defaults"]["identify"];
    let name_of = |source: &SourceRef| choices.iter().find(|c| &c.source == source).map(|c| c.name.clone()).unwrap_or_else(|| match source {
        SourceRef::Scraper(id) => id.clone(),
        SourceRef::StashBox(endpoint) => endpoint.clone(),
    });
    let sources = saved["sources"].as_array().into_iter().flatten().filter_map(|s| {
        let source = SourceRef::of(&s["source"])?;
        Some(IdentifySource { name: name_of(&source), options: s["options"].clone(), source })
    }).collect();
    Ok((Identify { sources, options: saved["options"].clone() }, choices))
}

/// `options` as an input: nulls left out (Stash takes an absent field as "not set").
fn options_input(options: &Value) -> Value {
    match options {
        Value::Object(map) => Value::Object(map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), options_input(v))).collect()),
        Value::Array(items) => Value::Array(items.iter().map(options_input).collect()),
        other => other.clone(),
    }
}

/// `identify` as an `IdentifyMetadataInput`.
fn identify_input(identify: &Identify) -> Value {
    let sources: Vec<Value> = identify.sources.iter().map(|s| {
        let mut v = json!({ "source": s.source.input() });
        if s.options.is_object() {
            v["options"] = options_input(&s.options);
        }
        v
    }).collect();
    let mut input = json!({ "sources": sources });
    if identify.options.is_object() {
        input["options"] = options_input(&identify.options);
    }
    input
}

/// Save `identify` as Identify's defaults. **Blocking.**
pub(crate) fn save_identify(client: &Client, identify: &Identify) -> Result<(), GqlError> {
    query(client, "mutation Defaults($input: ConfigDefaultSettingsInput!) { configureDefaults(input: $input) { deleteFile } }",
        json!({ "input": { "identify": identify_input(identify) } }))?;
    Ok(())
}

/// Why Identify did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IdentifyError {
    /// No sources are set up.
    NoSources,
    Gql(GqlError),
}

/// Start Identify with its saved sources and options, for every scene. **Blocking.**
pub(crate) fn run_identify(client: &Client) -> Result<(), IdentifyError> {
    let (saved, _) = identify(client).map_err(IdentifyError::Gql)?;
    if saved.sources.is_empty() {
        return Err(IdentifyError::NoSources);
    }
    query(client, "mutation Identify($input: IdentifyMetadataInput!) { metadataIdentify(input: $input) }", json!({ "input": identify_input(&saved) }))
        .map_err(IdentifyError::Gql)?;
    Ok(())
}

/// Identify's defaults and choices as the sources page read them last (the pages pushed from it
/// find their source by position in these).
static IDENTIFY: Mutex<Option<(Identify, Vec<Choice>)>> = Mutex::new(None);

/// Keep what the sources page read (or saved).
pub(crate) fn keep_identify(identify: Identify, choices: Vec<Choice>) {
    *IDENTIFY.lock().unwrap_or_else(|e| e.into_inner()) = Some((identify, choices));
    nj_machine::idle::invalidate();
}

/// What the sources page read (or saved) last.
pub(crate) fn kept_identify() -> Option<(Identify, Vec<Choice>)> {
    IDENTIFY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_takes_scalars_enums_and_field_options() {
        let fields = json!([
            { "name": "setCoverImage", "type": { "kind": "SCALAR", "name": "Boolean" } },
            { "name": "performerGenders", "type": { "kind": "LIST", "ofType": { "kind": "NON_NULL", "ofType": { "kind": "ENUM", "name": "GenderEnum" } } } },
            { "name": "fieldOptions", "type": { "kind": "LIST", "ofType": { "kind": "OBJECT", "name": "IdentifyFieldOptions" } } },
            { "name": "someObject", "type": { "kind": "OBJECT", "name": "Other" } },
        ]);
        assert_eq!(selection_of(&fields), "setCoverImage performerGenders fieldOptions { field strategy createMissing }");
    }

    #[test]
    fn nested_settings_are_selected_by_their_scalar_fields() {
        let fields = json!([
            { "name": "covers", "type": { "kind": "SCALAR", "name": "Boolean" } },
            { "name": "previewOptions", "type": { "kind": "OBJECT", "name": "GeneratePreviewOptions", "fields": [
                { "name": "previewSegments", "type": { "kind": "SCALAR", "name": "Int" } },
                { "name": "previewPreset", "type": { "kind": "ENUM", "name": "PreviewPreset" } },
            ] } },
        ]);
        assert_eq!(nested_of(&fields), "previewOptions { previewSegments previewPreset }");
    }

    #[test]
    fn choices_are_stash_boxes_and_fragment_scrapers() {
        let data = json!({
            "configuration": { "general": { "stashBoxes": [{ "name": "", "endpoint": "https://stashdb.org/graphql" }] } },
            "listScrapers": [
                { "id": "a", "name": "A", "scene": { "supported_scrapes": ["FRAGMENT", "URL"] } },
                { "id": "b", "name": "B", "scene": { "supported_scrapes": ["URL"] } },
            ]
        });
        let c = choices_of(&data);
        assert_eq!(c.len(), 2, "a URL-only scraper can't identify");
        assert_eq!(c[0].name, "https://stashdb.org/graphql", "no name: the address");
        assert_eq!(c[1].source, SourceRef::Scraper("a".into()));
    }

    #[test]
    fn identify_goes_back_with_its_options_and_without_nulls() {
        let identify = Identify {
            sources: vec![
                IdentifySource { source: SourceRef::StashBox("e".into()), name: "e".into(), options: json!({ "setCoverImage": true, "skipMultipleMatchTag": null }) },
                IdentifySource { source: SourceRef::Scraper("s".into()), name: "s".into(), options: Value::Null },
            ],
            options: json!({ "fieldOptions": [{ "field": "title", "strategy": "OVERWRITE", "createMissing": null }] }),
        };
        assert_eq!(identify_input(&identify), json!({
            "sources": [
                { "source": { "stash_box_endpoint": "e" }, "options": { "setCoverImage": true } },
                { "source": { "scraper_id": "s" } },
            ],
            "options": { "fieldOptions": [{ "field": "title", "strategy": "OVERWRITE" }] }
        }));
    }
}
