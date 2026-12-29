//! **Stash-box servers**: the stash-box instances (such as StashDB) Stash identifies and scrapes
//! scenes against, added and removed from the television — what the web interface's *Settings →
//! Metadata Providers → Stash-box Endpoints* does.
//!
//! Stash keeps them as one list in `configuration.general.stashBoxes`, each with its API key, and
//! takes the whole list back on a save: so a change is made to the list Stash holds *now*, read
//! just before the save, and every server's key (which the television never shows) is sent back
//! as Stash gave it.
//!
//! A server is checked with Stash's own `validateStashBoxCredentials` before it is added, so a
//! mistyped address or key is caught on the television, not on the first scrape.
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_boxes`), never from the frame.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Value};
use std::sync::Mutex;

/// A stash-box server.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct StashBox {
    pub(crate) name: String,
    /// Its GraphQL address (`https://stashdb.org/graphql`).
    pub(crate) endpoint: String,
    /// Its API key: sent back on every save, never shown or logged.
    pub(crate) api_key: String,
    /// Stash's request limit for it, kept as it was.
    pub(crate) max_requests_per_minute: Option<i64>,
}

// Written by hand so the API key never reaches a log line or a test failure.
impl std::fmt::Debug for StashBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StashBox").field("name", &self.name).field("endpoint", &self.endpoint).finish_non_exhaustive()
    }
}

/// StashDB's address, offered when a server is added (it is the stash-box most people use).
pub(crate) const STASHDB_ENDPOINT: &str = "https://stashdb.org/graphql";

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// The servers of a `stashBoxes` answer.
fn boxes_of(list: &Value) -> Vec<StashBox> {
    list.as_array().map(|a| a.iter().filter_map(|b| Some(StashBox {
        name: b["name"].as_str().unwrap_or("").to_string(),
        endpoint: b["endpoint"].as_str()?.to_string(),
        api_key: b["api_key"].as_str().unwrap_or("").to_string(),
        // 0 is "not set" (Stash's own default applies); older servers (v0.30) also answer 0 for a
        // limit they did not keep.
        max_requests_per_minute: b["max_requests_per_minute"].as_i64().filter(|n| *n > 0),
    })).collect()).unwrap_or_default()
}

/// A server as `StashBoxInput`.
fn input_of(b: &StashBox) -> Value {
    let mut v = json!({ "name": b.name, "endpoint": b.endpoint, "api_key": b.api_key });
    if let Some(n) = b.max_requests_per_minute {
        v["max_requests_per_minute"] = json!(n);
    }
    v
}

/// The servers, and keep them as [`current`]. **Blocking.**
pub(crate) fn list(client: &Client) -> Result<Vec<StashBox>, GqlError> {
    let data = query(client, "{ configuration { general { stashBoxes { name endpoint api_key max_requests_per_minute } } } }", json!({}))?;
    let boxes = boxes_of(&data["configuration"]["general"]["stashBoxes"]);
    set_current(boxes.clone());
    Ok(boxes)
}

/// Save `boxes` as the whole list; answers it as Stash now has it. **Blocking.**
fn save(client: &Client, boxes: &[StashBox]) -> Result<Vec<StashBox>, GqlError> {
    let data = query(client, "mutation Save($input: ConfigGeneralInput!) { configureGeneral(input: $input) \
        { stashBoxes { name endpoint api_key max_requests_per_minute } } }",
        json!({ "input": { "stashBoxes": boxes.iter().map(input_of).collect::<Vec<_>>() } }))?;
    let boxes = boxes_of(&data["configureGeneral"]["stashBoxes"]);
    set_current(boxes.clone());
    Ok(boxes)
}

/// Why a server was not added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AddError {
    /// The server answered, and refused the API key.
    BadKey,
    /// The server refused the address or key: Stash's words when they are short enough to show,
    /// else empty.
    Refused(String),
    /// A server with that address is already in the list.
    Duplicate,
    Gql(GqlError),
}

impl From<GqlError> for AddError {
    fn from(e: GqlError) -> Self {
        AddError::Gql(e)
    }
}

/// Check `b` with the server itself, then add it to the list Stash holds now. **Blocking.**
pub(crate) fn add(client: &Client, b: &StashBox) -> Result<Vec<StashBox>, AddError> {
    let data = query(client, "query Check($input: StashBoxInput!) { validateStashBoxCredentials(input: $input) { valid status } }",
        json!({ "input": input_of(b) }))?;
    let check = &data["validateStashBoxCredentials"];
    if !check["valid"].as_bool().unwrap_or(false) {
        return Err(refusal(check["status"].as_str().unwrap_or("")));
    }
    let mut boxes = list(client)?;
    if boxes.iter().any(|x| x.endpoint.trim_end_matches('/') == b.endpoint.trim_end_matches('/')) {
        return Err(AddError::Duplicate);
    }
    boxes.push(b.clone());
    Ok(save(client, &boxes)?)
}

/// What a failed check means for the viewer. Stash passes on the server's own error, which can be
/// raw JSON: an unauthorised answer means the key, and anything long or machine-shaped is reduced
/// to a plain refusal.
fn refusal(status: &str) -> AddError {
    let lower = status.to_lowercase();
    if lower.contains("401") || lower.contains("403") || lower.contains("unauthori") {
        return AddError::BadKey;
    }
    let readable = status.len() <= 80 && !status.contains(['{', '}']);
    AddError::Refused(if readable { status.trim().to_string() } else { String::new() })
}

/// Remove the server at `endpoint` from the list Stash holds now. **Blocking.**
pub(crate) fn remove(client: &Client, endpoint: &str) -> Result<Vec<StashBox>, GqlError> {
    let mut boxes = list(client)?;
    boxes.retain(|b| b.endpoint != endpoint);
    save(client, &boxes)
}

/// The servers Stash answered last.
static CURRENT: Mutex<Option<Vec<StashBox>>> = Mutex::new(None);

/// The servers Stash answered last, if read this session.
pub(crate) fn current() -> Option<Vec<StashBox>> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_current(boxes: Vec<StashBox>) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(boxes);
    nj_machine::idle::invalidate();
}

/// A server being added: what has been typed so far, kept between the add page and the text
/// editor.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Draft {
    pub(crate) name: String,
    pub(crate) endpoint: String,
    pub(crate) api_key: String,
}

/// Which of a [`Draft`]'s fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Name,
    Endpoint,
    ApiKey,
}

impl Draft {
    /// A field's text.
    pub(crate) fn get(&self, field: Field) -> &str {
        match field {
            Field::Name => &self.name,
            Field::Endpoint => &self.endpoint,
            Field::ApiKey => &self.api_key,
        }
    }

    /// Whether every field has something in it.
    pub(crate) fn complete(&self) -> bool {
        [&self.name, &self.endpoint, &self.api_key].iter().all(|f| !f.trim().is_empty())
    }

    /// The server it describes.
    pub(crate) fn to_box(&self) -> StashBox {
        StashBox { name: self.name.trim().into(), endpoint: self.endpoint.trim().into(), api_key: self.api_key.trim().into(), max_requests_per_minute: None }
    }
}

/// The draft of the server being added.
static DRAFT: Mutex<Option<Draft>> = Mutex::new(None);

/// Start a new draft, with StashDB's name and address filled in.
pub(crate) fn start_draft() {
    *DRAFT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Draft { name: "StashDB".into(), endpoint: STASHDB_ENDPOINT.into(), api_key: String::new() });
}

/// The draft (empty when none was started).
pub(crate) fn draft() -> Draft {
    DRAFT.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// Set one of the draft's fields (the text editor, on OK).
pub(crate) fn set_draft(field: Field, text: String) {
    let mut d = DRAFT.lock().unwrap_or_else(|e| e.into_inner());
    let draft = d.get_or_insert_with(Draft::default);
    match field {
        Field::Name => draft.name = text,
        Field::Endpoint => draft.endpoint = text,
        Field::ApiKey => draft.api_key = text,
    }
    drop(d);
    nj_machine::idle::invalidate();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_read_and_write_back_with_their_keys() {
        let v = json!([{ "name": "StashDB", "endpoint": STASHDB_ENDPOINT, "api_key": "secret", "max_requests_per_minute": 240 }, { "name": "x" }]);
        let boxes = boxes_of(&v);
        assert_eq!(boxes.len(), 1, "no address: not a server");
        assert_eq!(input_of(&boxes[0]), json!({ "name": "StashDB", "endpoint": STASHDB_ENDPOINT, "api_key": "secret", "max_requests_per_minute": 240 }));
        assert!(!format!("{:?}", boxes[0]).contains("secret"), "the key never reaches a log line");
    }

    #[test]
    fn a_refusal_is_put_in_words() {
        assert_eq!(refusal(r#"Unknown error: {"networkErrors":{"code":401}}"#), AddError::BadKey);
        assert_eq!(refusal("dial tcp: connection refused"), AddError::Refused("dial tcp: connection refused".into()));
        assert_eq!(refusal(&"x{".repeat(60)), AddError::Refused(String::new()));
    }

    #[test]
    fn a_draft_starts_as_stashdb_and_needs_every_field() {
        start_draft();
        let d = draft();
        assert_eq!(d.endpoint, STASHDB_ENDPOINT);
        assert!(!d.complete(), "no key yet");
        set_draft(Field::ApiKey, " key ".into());
        let d = draft();
        assert!(d.complete());
        assert_eq!(d.to_box().api_key, "key");
    }
}
