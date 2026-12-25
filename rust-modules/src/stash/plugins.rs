//! **Plugins**: the Stash server's installed plugins, turned on or off, their own settings changed,
//! and their tasks run, from the television — what the web interface's *Settings → Plugins* page
//! does.
//!
//! A plugin's settings are declared by the plugin itself (a name, a label, and one of three types:
//! yes/no, a number, or text) and saved by Stash as one map per plugin
//! (`configuration.plugins[id]`). Stash's `configurePlugin` replaces that whole map, so a change
//! is made to the map Stash holds *now* — read again just before the save — never to a copy the
//! page read a while ago: a value set elsewhere in the meantime is kept.
//!
//! Installing, updating and removing plugin packages is not here (it shares Stash's package
//! machinery with scrapers, and comes with them).
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_plugins`), never from the frame. The list the pages show lives in
//! [`current`], so the plugin page and the list under it agree.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Map, Value};
use std::sync::Mutex;

/// The type of a plugin setting (`PluginSettingTypeEnum`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingKind {
    Boolean,
    Number,
    Text,
}

impl SettingKind {
    /// The type Stash's enum name stands for; anything unknown is treated as text, which every
    /// value can be shown and typed as.
    fn from_wire(name: &str) -> SettingKind {
        match name {
            "BOOLEAN" => SettingKind::Boolean,
            "NUMBER" => SettingKind::Number,
            _ => SettingKind::Text,
        }
    }
}

/// One of a plugin's settings, as the plugin declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    /// Its key in the plugin's settings map.
    pub(crate) name: String,
    /// Its label (the key when the plugin gives none).
    pub(crate) label: String,
    pub(crate) description: String,
    pub(crate) kind: SettingKind,
}

/// One of a plugin's tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginTask {
    pub(crate) name: String,
    pub(crate) description: String,
}

/// An installed plugin.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plugin {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) enabled: bool,
    pub(crate) tasks: Vec<PluginTask>,
    pub(crate) settings: Vec<Setting>,
    /// Its saved settings (`configuration.plugins[id]`); a setting never saved is absent.
    pub(crate) values: Map<String, Value>,
}

impl Plugin {
    /// Setting `setting`'s saved value as yes/no (unset is no).
    pub(crate) fn flag(&self, setting: &Setting) -> bool {
        self.values.get(&setting.name).is_some_and(|v| v.as_bool().unwrap_or(false))
    }

    /// Setting `setting`'s saved value as text: a number without a needless ".0", text as it is,
    /// and empty when unset.
    pub(crate) fn text(&self, setting: &Setting) -> String {
        match self.values.get(&setting.name) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
                _ => n.to_string(),
            },
            Some(other) => other.to_string(),
        }
    }
}

/// Why a typed setting value was refused before it was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueError {
    /// A number setting was given something that is not a number.
    NotANumber,
}

/// The value to save for `kind` from what was typed: text as typed (trimmed), a number parsed
/// (empty clears it), and yes/no from "true"/"false".
pub(crate) fn value_of(kind: SettingKind, typed: &str) -> Result<Value, ValueError> {
    let typed = typed.trim();
    match kind {
        SettingKind::Text => Ok(Value::from(typed)),
        SettingKind::Number if typed.is_empty() => Ok(Value::Null),
        SettingKind::Number => {
            if let Ok(n) = typed.parse::<i64>() {
                return Ok(Value::from(n));
            }
            typed.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::from).ok_or(ValueError::NotANumber)
        }
        SettingKind::Boolean => Ok(Value::from(typed.eq_ignore_ascii_case("true"))),
    }
}

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// The plugins from a `{ plugins … configuration { plugins } }` answer, sorted by name.
fn plugins_of(data: &Value) -> Option<Vec<Plugin>> {
    let saved = data["configuration"]["plugins"].as_object();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("").to_string();
    let mut list: Vec<Plugin> = data["plugins"].as_array()?.iter().filter_map(|p| {
        let id = p["id"].as_str()?.to_string();
        Some(Plugin {
            name: p["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&id).to_string(),
            description: text(p, "description"),
            version: text(p, "version"),
            enabled: p["enabled"].as_bool().unwrap_or(false),
            tasks: p["tasks"].as_array().map(|a| a.iter().filter_map(|t| Some(PluginTask {
                name: t["name"].as_str()?.to_string(),
                description: text(t, "description"),
            })).collect()).unwrap_or_default(),
            settings: p["settings"].as_array().map(|a| a.iter().filter_map(|s| {
                let name = s["name"].as_str()?.to_string();
                Some(Setting {
                    label: s["display_name"].as_str().filter(|l| !l.is_empty()).unwrap_or(&name).to_string(),
                    description: text(s, "description"),
                    kind: SettingKind::from_wire(s["type"].as_str().unwrap_or("")),
                    name,
                })
            }).collect()).unwrap_or_default(),
            values: saved.and_then(|m| m.get(&id)).and_then(Value::as_object).cloned().unwrap_or_default(),
            id,
        })
    }).collect();
    list.sort_by_key(|p| p.name.to_lowercase());
    Some(list)
}

/// Read the plugins, and keep them as [`current`]. **Blocking.**
pub(crate) fn list(client: &Client) -> Result<Vec<Plugin>, GqlError> {
    let data = query(client, "{ plugins { id name description version enabled tasks { name description } \
        settings { name display_name description type } } configuration { plugins } }", json!({}))?;
    let plugins = plugins_of(&data).ok_or(GqlError::Malformed)?;
    set_current(plugins.clone());
    Ok(plugins)
}

/// Turn plugin `id` on or off; answers the list as it now is. **Blocking.**
pub(crate) fn set_enabled(client: &Client, id: &str, on: bool) -> Result<Vec<Plugin>, GqlError> {
    let mut map = Map::new();
    map.insert(id.to_string(), Value::from(on));
    query(client, "mutation On($map: BoolMap!) { setPluginsEnabled(enabledMap: $map) }", json!({ "map": map }))?;
    list(client)
}

/// Save setting `name` of plugin `id` as `value` (`Null` removes it), keeping every other saved
/// value as Stash holds it now; answers the list as it now is. **Blocking.**
pub(crate) fn save_setting(client: &Client, id: &str, name: &str, value: Value) -> Result<Vec<Plugin>, GqlError> {
    let now = query(client, "{ configuration { plugins } }", json!({}))?;
    let mut values = now["configuration"]["plugins"][id].as_object().cloned().unwrap_or_default();
    if value.is_null() {
        values.remove(name);
    } else {
        values.insert(name.to_string(), value);
    }
    query(client, "mutation Save($id: ID!, $input: Map!) { configurePlugin(plugin_id: $id, input: $input) }",
        json!({ "id": id, "input": values }))?;
    list(client)
}

/// Start task `task` of plugin `id` (it runs on Stash's job queue, so the *Library tasks* page
/// follows it). **Blocking.**
pub(crate) fn run_task(client: &Client, id: &str, task: &str) -> Result<(), GqlError> {
    query(client, "mutation Run($id: ID!, $task: String) { runPluginTask(plugin_id: $id, task_name: $task) }",
        json!({ "id": id, "task": task }))?;
    Ok(())
}

/// Have Stash read its plugin files again (after one was added or changed on the server); answers
/// the list as it now is. **Blocking.**
pub(crate) fn reload(client: &Client) -> Result<Vec<Plugin>, GqlError> {
    query(client, "mutation { reloadPlugins }", json!({}))?;
    list(client)
}

/// The plugins Stash answered last.
static CURRENT: Mutex<Option<Vec<Plugin>>> = Mutex::new(None);

/// The plugins Stash answered last, if read this session.
pub(crate) fn current() -> Option<Vec<Plugin>> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Keep `plugins` as the list Stash answered last, and wake the frame so open pages follow.
fn set_current(plugins: Vec<Plugin>) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(plugins);
    nj_machine::idle::invalidate();
}

/// A setting value typed in the text editor, waiting for the plugin page to save it: the plugin's
/// id, the setting's name, and the text.
static TYPED: Mutex<Option<(String, String, String)>> = Mutex::new(None);

/// Keep `text` typed for setting `name` of plugin `id` (the text editor, on OK).
pub(crate) fn set_typed(id: &str, name: &str, text: String) {
    *TYPED.lock().unwrap_or_else(|e| e.into_inner()) = Some((id.to_string(), name.to_string(), text));
    nj_machine::idle::invalidate();
}

/// A value typed for one of plugin `id`'s settings since the last look, once: the setting's name
/// and the text.
pub(crate) fn take_typed(id: &str) -> Option<(String, String)> {
    let mut t = TYPED.lock().unwrap_or_else(|e| e.into_inner());
    if t.as_ref().is_some_and(|(p, _, _)| p == id) { t.take().map(|(_, n, v)| (n, v)) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> Value {
        json!({
            "plugins": [
                { "id": "zed", "name": "Zed", "description": "", "version": "2", "enabled": false, "tasks": [], "settings": [] },
                { "id": "nstest", "name": "Native Stash Test Plugin", "description": "A test.", "version": "1.0", "enabled": true,
                  "tasks": [{ "name": "Say hello", "description": "Logs a greeting." }],
                  "settings": [
                    { "name": "greeting", "display_name": "Greeting", "description": "", "type": "STRING" },
                    { "name": "loud", "display_name": "", "description": "", "type": "BOOLEAN" },
                    { "name": "repeat", "display_name": "Repeat", "description": "", "type": "NUMBER" }
                  ] }
            ],
            "configuration": { "plugins": { "nstest": { "loud": true, "repeat": 3.0, "greeting": "hi" } } }
        })
    }

    #[test]
    fn plugins_read_sorted_with_their_saved_values() {
        let list = plugins_of(&answer()).unwrap();
        assert_eq!(list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["nstest", "zed"]);
        let p = &list[0];
        assert_eq!(p.tasks.len(), 1);
        assert_eq!(p.settings[1].label, "loud", "no label: the key");
        assert_eq!(p.settings[1].kind, SettingKind::Boolean);
        assert!(p.flag(&p.settings[1]));
        assert_eq!(p.text(&p.settings[2]), "3", "a whole number shows without .0");
        assert_eq!(p.text(&p.settings[0]), "hi");
        assert!(list[1].values.is_empty());
        assert!(plugins_of(&json!({})).is_none());
    }

    #[test]
    fn typed_values_are_checked_by_kind() {
        assert_eq!(value_of(SettingKind::Number, " 12 "), Ok(Value::from(12)));
        assert_eq!(value_of(SettingKind::Number, "1.5"), Ok(Value::from(1.5)));
        assert_eq!(value_of(SettingKind::Number, ""), Ok(Value::Null), "empty clears it");
        assert_eq!(value_of(SettingKind::Number, "lots"), Err(ValueError::NotANumber));
        assert_eq!(value_of(SettingKind::Text, "  a b "), Ok(Value::from("a b")));
        assert_eq!(value_of(SettingKind::Boolean, "TRUE"), Ok(Value::from(true)));
    }

    #[test]
    fn a_typed_value_is_taken_once_by_its_plugin() {
        set_typed("nstest", "greeting", "hello".into());
        assert_eq!(take_typed("other"), None);
        assert_eq!(take_typed("nstest"), Some(("greeting".into(), "hello".into())));
        assert_eq!(take_typed("nstest"), None);
    }
}
