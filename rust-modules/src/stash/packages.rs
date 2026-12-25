//! **Packages**: scrapers and plugins installed into Stash from its package sources (by default the
//! community indexes on GitHub), updated, and removed, from the television — what the web
//! interface's *Settings → Metadata Providers → Available scrapers* and *Settings → Plugins →
//! Available plugins* do.
//!
//! Stash fetches the indexes and the packages itself, so the television only names what it wants:
//! a package by its id and the source it comes from. Installing, updating and removing each run as
//! a job on Stash's queue; [`job`] follows one until it is over, and Stash reloads its scrapers or
//! plugins when it is.
//!
//! Everything here blocks on the network, so it is called from a worker thread
//! (`screens::stash_packages`), never from the frame.
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Value};
use std::sync::Mutex;

/// Which kind of package (`PackageType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Scraper,
    Plugin,
}

impl Kind {
    /// Stash's enum name.
    fn wire(self) -> &'static str {
        match self {
            Kind::Scraper => "Scraper",
            Kind::Plugin => "Plugin",
        }
    }

    /// The `configuration.general` field holding this kind's sources.
    fn sources_field(self) -> &'static str {
        match self {
            Kind::Scraper => "scraperPackageSources",
            Kind::Plugin => "pluginPackageSources",
        }
    }
}

/// A package, installed or offered by a source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Package {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    /// When this version was published (Stash's timestamp, ISO 8601), empty when unknown.
    pub(crate) date: String,
    /// The index it comes from.
    pub(crate) source_url: String,
    /// For an installed package: the newer version its source offers, if there is one.
    pub(crate) update: Option<String>,
}

/// A package source (an index of packages).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub(crate) name: String,
    pub(crate) url: String,
}

/// How a job on Stash's queue is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JobState {
    /// Waiting or running.
    Busy,
    /// Over, and it worked (also when Stash no longer remembers it).
    Done,
    /// Over, and it did not: Stash's reason, when it gave one.
    Failed(String),
}

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

/// Whether `newer` is a later release than `older`: by date when both have one (the indexes date
/// every release), else by a differing version.
fn is_newer(older: &Package, newer: &Value) -> bool {
    let (date, version) = (text(newer, "date"), text(newer, "version"));
    if !older.date.is_empty() && !date.is_empty() {
        return date > older.date;
    }
    !version.is_empty() && version != older.version
}

/// A package from a `Package` answer; an installed one's `source_package` says whether its source
/// has a newer release.
fn package_of(v: &Value) -> Option<Package> {
    let mut p = Package {
        id: v["package_id"].as_str()?.to_string(),
        name: v["name"].as_str().filter(|n| !n.is_empty()).or(v["package_id"].as_str())?.to_string(),
        version: text(v, "version"),
        date: text(v, "date"),
        source_url: text(v, "sourceURL"),
        update: None,
    };
    let source = &v["source_package"];
    if source.is_object() && is_newer(&p, source) {
        let version = text(source, "version");
        p.update = Some(if version.is_empty() { text(source, "date") } else { version });
    }
    Some(p)
}

/// The packages of a list answer, sorted by name.
fn packages_of(list: &Value) -> Vec<Package> {
    let mut out: Vec<Package> = list.as_array().map(|a| a.iter().filter_map(package_of).collect()).unwrap_or_default();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// The installed packages of `kind`, each with any update its source offers. **Blocking.**
pub(crate) fn installed(client: &Client, kind: Kind) -> Result<Vec<Package>, GqlError> {
    let data = query(client, &format!("{{ installedPackages(type: {}) {{ package_id name version date sourceURL \
        source_package {{ version date }} }} }}", kind.wire()), json!({}))?;
    Ok(packages_of(&data["installedPackages"]))
}

/// The package sources of `kind`. **Blocking.**
pub(crate) fn sources(client: &Client, kind: Kind) -> Result<Vec<Source>, GqlError> {
    let data = query(client, &format!("{{ configuration {{ general {{ {} {{ name url }} }} }} }}", kind.sources_field()), json!({}))?;
    Ok(data["configuration"]["general"][kind.sources_field()].as_array().map(|a| a.iter().filter_map(|s| {
        let url = s["url"].as_str()?.to_string();
        Some(Source { name: s["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&url).to_string(), url })
    }).collect()).unwrap_or_default())
}

/// What source `url` offers of `kind`, sorted by name. Stash fetches the index (it can take a few
/// seconds). **Blocking.**
pub(crate) fn available(client: &Client, kind: Kind, url: &str) -> Result<Vec<Package>, GqlError> {
    let data = query(client, &format!("query Available($source: String!) {{ availablePackages(type: {}, source: $source) \
        {{ package_id name version date sourceURL }} }}", kind.wire()), json!({ "source": url }))?;
    Ok(packages_of(&data["availablePackages"]))
}

/// What to do with packages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Install,
    Update,
    Remove,
}

/// Start `action` on `packages` of `kind` (an update with none updates everything); answers the
/// job's id. **Blocking.**
pub(crate) fn start(client: &Client, kind: Kind, action: Action, packages: &[Package]) -> Result<String, GqlError> {
    let mutation = match action {
        Action::Install => "installPackages",
        Action::Update => "updatePackages",
        Action::Remove => "uninstallPackages",
    };
    // An update takes no list to mean "all"; install and remove always name theirs.
    let (var_type, specs) = if action == Action::Update && packages.is_empty() {
        ("[PackageSpecInput!]", Value::Null)
    } else {
        ("[PackageSpecInput!]!", json!(packages.iter().map(|p| json!({ "id": p.id, "sourceURL": p.source_url })).collect::<Vec<_>>()))
    };
    let data = query(client, &format!("mutation Packages($packages: {var_type}) {{ {mutation}(type: {}, packages: $packages) }}", kind.wire()),
        json!({ "packages": specs }))?;
    data[mutation].as_str().map(str::to_string).or_else(|| data[mutation].as_i64().map(|n| n.to_string())).ok_or(GqlError::Malformed)
}

/// How job `id` is doing. **Blocking.**
pub(crate) fn job(client: &Client, id: &str) -> Result<JobState, GqlError> {
    let data = query(client, "query Job($id: ID!) { findJob(input: { id: $id }) { status error } }", json!({ "id": id }))?;
    Ok(job_state(&data["findJob"]))
}

/// A `findJob` answer as a [`JobState`]; a job Stash no longer remembers is over.
fn job_state(job: &Value) -> JobState {
    match job["status"].as_str() {
        Some("READY" | "RUNNING" | "STOPPING") => JobState::Busy,
        Some("FAILED" | "CANCELLED") => JobState::Failed(text(job, "error")),
        _ => JobState::Done,
    }
}

/// A source's packages, kept between the source page and the install it starts (the index is slow
/// to fetch, so the page does not fetch it twice).
static AVAILABLE: Mutex<Option<(Kind, String, Vec<Package>)>> = Mutex::new(None);

/// Keep `packages` as what source `url` offers of `kind`.
pub(crate) fn keep_available(kind: Kind, url: &str, packages: Vec<Package>) {
    *AVAILABLE.lock().unwrap_or_else(|e| e.into_inner()) = Some((kind, url.to_string(), packages));
}

/// What source `url` offers of `kind`, if fetched this session.
pub(crate) fn kept_available(kind: Kind, url: &str) -> Option<Vec<Package>> {
    AVAILABLE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        .filter(|(k, u, _)| *k == kind && u == url).map(|(_, _, p)| p.clone())
}

/// The installed packages and the sources of one kind, as the packages page read them last
/// (the pages pushed from it find their package or source by position in these).
static LISTS: Mutex<Option<(Kind, Vec<Package>, Vec<Source>)>> = Mutex::new(None);

/// Keep what the packages page read of `kind`.
pub(crate) fn keep_lists(kind: Kind, installed: Vec<Package>, sources: Vec<Source>) {
    *LISTS.lock().unwrap_or_else(|e| e.into_inner()) = Some((kind, installed, sources));
}

/// Installed package `index` of `kind`, as the packages page read it.
pub(crate) fn kept_installed(kind: Kind, index: usize) -> Option<Package> {
    LISTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(k, _, _)| *k == kind).and_then(|(_, i, _)| i.get(index).cloned())
}

/// Source `index` of `kind`, as the packages page read it.
pub(crate) fn kept_source(kind: Kind, index: usize) -> Option<Source> {
    LISTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(k, _, _)| *k == kind).and_then(|(_, _, s)| s.get(index).cloned())
}

/// Whether package `id` of `kind` is installed, as the packages page read it.
pub(crate) fn is_installed(kind: Kind, id: &str) -> bool {
    LISTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|(k, i, _)| *k == kind && i.iter().any(|p| p.id == id))
}

/// A job started from a page pushed over the packages page, for that page to follow: its kind and
/// Stash's id for it.
static JOB: Mutex<Option<(Kind, String)>> = Mutex::new(None);

/// Hand job `id` (on `kind`'s packages) to the packages page to follow.
pub(crate) fn hand_job(kind: Kind, id: String) {
    *JOB.lock().unwrap_or_else(|e| e.into_inner()) = Some((kind, id));
    nj_machine::idle::invalidate();
}

/// A job handed over for `kind` since the last look, once.
pub(crate) fn take_job(kind: Kind) -> Option<String> {
    let mut j = JOB.lock().unwrap_or_else(|e| e.into_inner());
    if j.as_ref().is_some_and(|(k, _)| *k == kind) { j.take().map(|(_, id)| id) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installed_package_knows_of_a_newer_release() {
        let v = json!({ "package_id": "abc", "name": "ABC", "version": "1", "date": "2024-01-01T00:00:00Z", "sourceURL": "u",
            "source_package": { "version": "2", "date": "2024-06-01T00:00:00Z" } });
        assert_eq!(package_of(&v).unwrap().update.as_deref(), Some("2"));
        let same = json!({ "package_id": "abc", "name": "", "version": "1", "date": "2024-01-01T00:00:00Z", "sourceURL": "u",
            "source_package": { "version": "1", "date": "2024-01-01T00:00:00Z" } });
        let p = package_of(&same).unwrap();
        assert_eq!(p.update, None);
        assert_eq!(p.name, "abc", "no name: its id");
        let undated = json!({ "package_id": "x", "name": "X", "version": "a1b2", "sourceURL": "u", "source_package": { "version": "c3d4" } });
        assert_eq!(package_of(&undated).unwrap().update.as_deref(), Some("c3d4"), "undated: a different version");
    }

    #[test]
    fn packages_sort_by_name_and_jobs_read_their_state() {
        let list = json!([{ "package_id": "b", "name": "beta", "sourceURL": "" }, { "package_id": "a", "name": "Alpha", "sourceURL": "" }]);
        assert_eq!(packages_of(&list).iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(job_state(&json!({ "status": "RUNNING" })), JobState::Busy);
        assert_eq!(job_state(&json!({ "status": "FAILED", "error": "no network" })), JobState::Failed("no network".into()));
        assert_eq!(job_state(&json!({ "status": "FINISHED" })), JobState::Done);
        assert_eq!(job_state(&Value::Null), JobState::Done, "forgotten: over");
    }

    #[test]
    fn a_kept_index_is_found_only_for_its_source() {
        keep_available(Kind::Scraper, "u", vec![]);
        assert!(kept_available(Kind::Scraper, "u").is_some());
        assert!(kept_available(Kind::Plugin, "u").is_none());
        assert!(kept_available(Kind::Scraper, "v").is_none());
    }
}
