//! **Library tasks**: Stash's Scan, Generate, Auto tag and Clean, started from the television, and
//! the job queue that shows how they are getting on.
//!
//! Scan and Generate run with the options saved in Stash's own *Tasks* page
//! (`configuration.defaults`), so a task started here does what the same button in the web
//! interface does. Which options there are depends on the Stash version, so their names are read
//! from the server's own schema ([`option_names`]) rather than listed here: an option added in a
//! newer Stash is carried along, and one an older Stash lacks is never asked for.
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_tasks`), never from the frame.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Map, Value};

/// A library task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Task {
    /// Find new and changed files in the library folders.
    Scan,
    /// Make the covers, previews, sprites and the rest that Generate's saved options name.
    Generate,
    /// Match performers, studios and tags by name in file paths, for every scene.
    AutoTag,
    /// Look every scene up in Identify's saved sources (`task_options::run_identify`).
    Identify,
    /// Remove what no longer has a file on disk from the database.
    Clean,
}

/// One job on Stash's queue, as the status line shows it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Job {
    /// What the job is doing, in Stash's own words ("Scanning...", "Generating...").
    pub(crate) description: String,
    /// How far along, 0.0–1.0, when Stash knows.
    pub(crate) progress: Option<f64>,
    /// Whether it is being stopped.
    pub(crate) stopping: bool,
}

/// Why a task could not be started or read.
pub(crate) fn describe(e: &GqlError) -> String {
    match e {
        GqlError::Transport => "the server did not answer".into(),
        GqlError::Unauthorized => "the server refused the sign-in".into(),
        GqlError::Status(code) => format!("the server answered {code}"),
        GqlError::Server(message) => message.clone(),
        GqlError::Malformed => "the server's answer could not be read".into(),
    }
}

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// The yes/no option names of a Stash options type (`ScanMetadataOptions`,
/// `GenerateMetadataOptions`), from the server's schema.
fn option_names(client: &Client, type_name: &str) -> Result<Vec<String>, GqlError> {
    let data = query(client, "query Options($name: String!) { __type(name: $name) { fields { name type { kind name ofType { kind name } } } } }",
        json!({ "name": type_name }))?;
    Ok(boolean_fields(&data["__type"]["fields"]))
}

/// The names of the `Boolean` (or `Boolean!`) fields of an introspected field list.
pub(super) fn boolean_fields(fields: &Value) -> Vec<String> {
    fields.as_array().into_iter().flatten().filter_map(|f| {
        let t = &f["type"];
        let named = if t["kind"] == "NON_NULL" { &t["ofType"] } else { t };
        (named["kind"] == "SCALAR" && named["name"] == "Boolean").then(|| f["name"].as_str().map(str::to_string)).flatten()
    }).collect()
}

/// The saved defaults of one task (`scan` or `generate` under `configuration.defaults`), as the
/// input of its mutation. An empty set (nothing saved, or none of the options readable) is `{}`,
/// which Stash runs with its own defaults.
fn saved_defaults(client: &Client, field: &str, type_name: &str) -> Result<Value, GqlError> {
    let names = option_names(client, type_name)?;
    if names.is_empty() {
        return Ok(json!({}));
    }
    let document = format!("query Defaults {{ configuration {{ defaults {{ {field} {{ {} }} }} }} }}", names.join(" "));
    let data = query(client, &document, json!({}))?;
    let saved = &data["configuration"]["defaults"][field];
    let mut input = Map::new();
    for name in names {
        if let Some(b) = saved.get(&name).and_then(Value::as_bool) {
            input.insert(name, json!(b));
        }
    }
    Ok(Value::Object(input))
}

/// Start `task`. Returns once Stash has queued it (the work itself runs on the server).
pub(crate) fn start(client: &Client, task: Task) -> Result<(), GqlError> {
    match task {
        Task::Scan => {
            let input = saved_defaults(client, "scan", "ScanMetadataOptions")?;
            query(client, "mutation Scan($input: ScanMetadataInput!) { metadataScan(input: $input) }", json!({ "input": input }))?;
        }
        Task::Generate => {
            let input = saved_defaults(client, "generate", "GenerateMetadataOptions")?;
            query(client, "mutation Generate($input: GenerateMetadataInput!) { metadataGenerate(input: $input) }", json!({ "input": input }))?;
        }
        Task::AutoTag => {
            // `*` is "every one", as Stash's own Auto Tag button sends it.
            let input = json!({ "performers": ["*"], "studios": ["*"], "tags": ["*"] });
            query(client, "mutation AutoTag($input: AutoTagMetadataInput!) { metadataAutoTag(input: $input) }", json!({ "input": input }))?;
        }
        Task::Identify => {
            return super::task_options::run_identify(client).map_err(|e| match e {
                super::task_options::IdentifyError::Gql(g) => g,
                // Callers that want to say so check the sources first (`screens::stash_tasks`).
                super::task_options::IdentifyError::NoSources => GqlError::Server("no Identify sources are set up".into()),
            });
        }
        Task::Clean => {
            query(client, "mutation Clean($input: CleanMetadataInput!) { metadataClean(input: $input) }", json!({ "input": { "dryRun": false } }))?;
        }
    }
    Ok(())
}

/// Stop every queued and running job.
pub(crate) fn stop_all(client: &Client) -> Result<(), GqlError> {
    query(client, "mutation StopAll { stopAllJobs }", json!({}))?;
    Ok(())
}

/// The job Stash is working on now (the first one not finished), or `None` when it is idle.
pub(crate) fn current(client: &Client) -> Result<Option<Job>, GqlError> {
    let data = query(client, "query Jobs { jobQueue { status description progress } }", json!({}))?;
    Ok(current_of(&data["jobQueue"]))
}

/// [`current`]'s choice from a `jobQueue` answer.
pub(super) fn current_of(queue: &Value) -> Option<Job> {
    queue.as_array().into_iter().flatten()
        .find(|j| matches!(j["status"].as_str(), Some("RUNNING" | "READY" | "STOPPING")))
        .map(|j| Job {
            description: j["description"].as_str().unwrap_or("").trim().to_string(),
            progress: j["progress"].as_f64().filter(|p| (0.0..=1.0).contains(p)),
            stopping: j["status"] == "STOPPING",
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yes_no_options_are_carried() {
        let fields = json!([
            { "name": "covers", "type": { "kind": "SCALAR", "name": "Boolean", "ofType": null } },
            { "name": "sprites", "type": { "kind": "NON_NULL", "name": null, "ofType": { "kind": "SCALAR", "name": "Boolean" } } },
            { "name": "previewOptions", "type": { "kind": "OBJECT", "name": "GeneratePreviewOptions", "ofType": null } },
            { "name": "count", "type": { "kind": "SCALAR", "name": "Int", "ofType": null } },
        ]);
        assert_eq!(boolean_fields(&fields), ["covers", "sprites"]);
        assert!(boolean_fields(&Value::Null).is_empty());
    }

    #[test]
    fn the_status_line_follows_the_first_unfinished_job() {
        let queue = json!([
            { "status": "FINISHED", "description": "Scanning...", "progress": 1.0 },
            { "status": "RUNNING", "description": " Generating... ", "progress": 0.42 },
            { "status": "READY", "description": "Cleaning...", "progress": null },
        ]);
        assert_eq!(current_of(&queue), Some(Job { description: "Generating...".into(), progress: Some(0.42), stopping: false }));
        assert_eq!(current_of(&json!([{ "status": "FINISHED", "description": "x" }])), None, "idle");
        assert_eq!(current_of(&Value::Null), None);
        let stopping = current_of(&json!([{ "status": "STOPPING", "description": "Scanning...", "progress": -1 }])).unwrap();
        assert!(stopping.stopping && stopping.progress.is_none());
    }
}
