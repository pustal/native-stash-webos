//! **Scraping** a scene or gallery: asking one of the scrapers set up in Stash (or a stash-box
//! server, or a scraper that reads a page's URL) for an item's details, and applying the ones the
//! viewer keeps, as Stash for webOS's scraper does.
//!
//! The flow, driven by `screens::stash_edit`'s scrape pages:
//!
//! 1. [`sources`] lists where to look: the scrapers that can scrape this kind from what Stash
//!    already knows of it (a "fragment" scrape), and for a scene the stash-box servers;
//! 2. [`scrape`] (or [`scrape_url`]) asks one and answers a [`Scraped`] item;
//! 3. [`changes`] lists what in it would change the item, each a [`Proposal`] the viewer can skip;
//! 4. [`apply`] makes the studios, performers and tags Stash does not have yet (name only) and
//!    saves the kept proposals in one update.
//!
//! Performers and tags are **added** to the item's own, never replace them; a studio replaces the
//! item's studio. Every call is a **blocking** GraphQL round trip for a worker thread.
use std::sync::Mutex;
use super::edit::{self, EditError, Item, ItemFields, ItemKind, Link, Named, TextField};
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Value};

/// Where to scrape from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// A scraper set up in Stash, by its id, and its name.
    Scraper { id: String, name: String },
    /// A stash-box server, by its endpoint, and its name.
    StashBox { endpoint: String, name: String },
}

impl Source {
    /// The name the sources page shows.
    pub(crate) fn name(&self) -> &str {
        match self {
            Source::Scraper { name, .. } | Source::StashBox { name, .. } => name,
        }
    }

    /// Stash's `ScraperSourceInput` for this source.
    fn input(&self) -> Value {
        match self {
            Source::Scraper { id, .. } => json!({ "scraper_id": id }),
            Source::StashBox { endpoint, .. } => json!({ "stash_box_endpoint": endpoint }),
        }
    }
}

/// A studio, performer or tag a scraper named: Stash's id for it when it already has one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScrapedName {
    pub(crate) stored: Option<u64>,
    pub(crate) name: String,
}

/// What a scraper answered for an item (an empty field: it said nothing of it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scraped {
    pub(crate) title: String,
    pub(crate) date: String,
    pub(crate) code: String,
    /// A scene's director, or a gallery's photographer.
    pub(crate) person: String,
    pub(crate) details: String,
    pub(crate) urls: Vec<String>,
    pub(crate) studio: Option<ScrapedName>,
    pub(crate) performers: Vec<ScrapedName>,
    pub(crate) tags: Vec<ScrapedName>,
    /// A scene's cover, as a data URL.
    pub(crate) image: Option<String>,
}

/// One thing a scrape would change, which the viewer can keep or skip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Proposal {
    /// A text field's new value.
    Text(TextField, String),
    /// Links (page URLs) the item does not have yet.
    Urls(Vec<String>),
    /// A new cover for a scene.
    Cover,
    /// The item's studio, made in Stash first when it has none of that name.
    Studio(ScrapedName),
    /// A performer to add, made first when Stash has none of that name.
    Performer(ScrapedName),
    /// A tag to add, made first when Stash has none of that name.
    Tag(ScrapedName),
}

/// The text field a scrape's person fills: a scene's director, a gallery's photographer.
fn person_field(kind: ItemKind) -> TextField {
    if kind == ItemKind::Gallery { TextField::Photographer } else { TextField::Director }
}

/// The kinds that can be scraped here.
pub(crate) fn scrapable(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::Scene | ItemKind::Gallery)
}

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

/// Where `kind` can be scraped from: the scrapers that scrape it from what Stash knows of it, and
/// for a scene the stash-box servers. **Blocking.**
pub(crate) fn sources(client: &Client, kind: ItemKind) -> Result<Vec<Source>, GqlError> {
    let (ty, field) = if kind == ItemKind::Gallery { ("GALLERY", "gallery") } else { ("SCENE", "scene") };
    let data = query(client, &format!(
        "query Sources {{ listScrapers(types: [{ty}]) {{ id name {field} {{ supported_scrapes }} }} configuration {{ general {{ stashBoxes {{ name endpoint }} }} }} }}"),
        json!({}))?;
    let mut out: Vec<Source> = data["listScrapers"].as_array().into_iter().flatten()
        .filter(|s| s[field]["supported_scrapes"].as_array().is_some_and(|a| a.iter().any(|x| x == "FRAGMENT")))
        .filter_map(|s| Some(Source::Scraper { id: s["id"].as_str()?.to_string(), name: s["name"].as_str().unwrap_or_default().to_string() }))
        .collect();
    if kind == ItemKind::Scene {
        out.extend(data["configuration"]["general"]["stashBoxes"].as_array().into_iter().flatten().filter_map(|b| {
            let endpoint = b["endpoint"].as_str()?.to_string();
            let name = b["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&endpoint).to_string();
            Some(Source::StashBox { endpoint, name })
        }));
    }
    Ok(out)
}

/// The fields asked of a scrape.
fn scraped_fields(kind: ItemKind) -> &'static str {
    if kind == ItemKind::Gallery {
        "title code details photographer urls date studio { stored_id name } performers { stored_id name } tags { stored_id name }"
    } else {
        "title code details director urls date image studio { stored_id name } performers { stored_id name } tags { stored_id name }"
    }
}

/// A scraped `{ stored_id name }`.
fn scraped_name(v: &Value) -> Option<ScrapedName> {
    let name = v["name"].as_str()?.trim().to_string();
    (!name.is_empty()).then(|| ScrapedName { stored: v["stored_id"].as_str().and_then(|s| s.parse().ok()), name })
}

/// Stash's answer for one scraped item.
fn scraped_of(v: &Value) -> Option<Scraped> {
    if !v.is_object() {
        return None;
    }
    let text = |k: &str| v[k].as_str().unwrap_or_default().trim().to_string();
    let names = |k: &str| v[k].as_array().into_iter().flatten().filter_map(scraped_name).collect::<Vec<_>>();
    Some(Scraped {
        title: text("title"),
        date: text("date"),
        code: text("code"),
        person: if v["photographer"].is_string() { text("photographer") } else { text("director") },
        details: text("details"),
        urls: v["urls"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
        studio: scraped_name(&v["studio"]),
        performers: names("performers"),
        tags: names("tags"),
        image: v["image"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
    })
}

/// Ask `source` for `item`'s details: `None` when it found nothing. **Blocking.**
pub(crate) fn scrape(client: &Client, item: Item, source: &Source) -> Result<Option<Scraped>, GqlError> {
    let (query_name, id_field) = if item.kind == ItemKind::Gallery { ("scrapeSingleGallery", "gallery_id") } else { ("scrapeSingleScene", "scene_id") };
    let input_type = if item.kind == ItemKind::Gallery { "ScrapeSingleGalleryInput" } else { "ScrapeSingleSceneInput" };
    let data = query(client, &format!(
        "query Scrape($source: ScraperSourceInput!, $input: {input_type}!) {{ {query_name}(source: $source, input: $input) {{ {} }} }}",
        scraped_fields(item.kind)),
        json!({ "source": source.input(), "input": { id_field: item.id.to_string() } }))?;
    Ok(data[query_name].as_array().and_then(|a| a.first()).and_then(scraped_of))
}

/// Ask the scraper that reads `url` for the item it shows: `None` when none could. **Blocking.**
pub(crate) fn scrape_url(client: &Client, kind: ItemKind, url: &str) -> Result<Option<Scraped>, GqlError> {
    let query_name = if kind == ItemKind::Gallery { "scrapeGalleryURL" } else { "scrapeSceneURL" };
    let data = query(client, &format!("query Scrape($url: String!) {{ {query_name}(url: $url) {{ {} }} }}", scraped_fields(kind)),
        json!({ "url": url.trim() }))?;
    Ok(scraped_of(&data[query_name]))
}

/// Does `item` already link `name` (by Stash id, or by name ignoring case)?
fn has(linked: &[Named], name: &ScrapedName) -> bool {
    linked.iter().any(|n| name.stored == Some(n.id) || n.name.trim().eq_ignore_ascii_case(&name.name))
}

/// What in `scraped` would change `fields`: each text field it fills with something new, the links
/// it adds, a cover, a different studio, and the performers and tags the item does not have.
pub(crate) fn changes(fields: &ItemFields, scraped: &Scraped) -> Vec<Proposal> {
    let mut out = Vec::new();
    let person = person_field(fields.kind);
    for (field, value) in [(TextField::Title, &scraped.title), (TextField::Date, &scraped.date), (TextField::Code, &scraped.code),
        (person, &scraped.person), (TextField::Details, &scraped.details)] {
        // A date Stash would refuse is not offered.
        if !value.is_empty() && value != fields.text(field) && (field != TextField::Date || edit::is_date(value)) {
            out.push(Proposal::Text(field, value.clone()));
        }
    }
    let known: Vec<&str> = fields.urls.iter().map(String::as_str).collect();
    let new_urls: Vec<String> = scraped.urls.iter().filter(|u| !known.contains(&u.as_str())).cloned().collect();
    if !new_urls.is_empty() {
        out.push(Proposal::Urls(new_urls));
    }
    if fields.kind == ItemKind::Scene && scraped.image.is_some() {
        out.push(Proposal::Cover);
    }
    if let Some(studio) = &scraped.studio {
        if !fields.studio.as_ref().is_some_and(|s| has(std::slice::from_ref(s), studio)) {
            out.push(Proposal::Studio(studio.clone()));
        }
    }
    out.extend(scraped.performers.iter().filter(|p| !has(&fields.performers, p)).cloned().map(Proposal::Performer));
    out.extend(scraped.tags.iter().filter(|t| !has(&fields.tags, t)).cloned().map(Proposal::Tag));
    out
}

/// The Stash id for a scraped name: its own, or a new one of `link` made with its name.
fn stored_or_made(client: &Client, link: Link, name: &ScrapedName) -> Result<u64, GqlError> {
    match name.stored {
        Some(id) => Ok(id),
        None => edit::create(client, link, &name.name).map(|n| n.id),
    }
}

/// Save the `kept` proposals to `item` in one update, making the studios, performers and tags
/// Stash does not have first. Answers the item as it now is. **Blocking.**
pub(crate) fn apply(client: &Client, item: Item, kept: &[Proposal], scraped: &Scraped) -> Result<ItemFields, EditError> {
    let now = edit::read(client, item)?;
    let mut input = serde_json::Map::new();
    input.insert("id".into(), Value::from(item.id.to_string()));
    let mut performers: Vec<u64> = now.performers.iter().map(|p| p.id).collect();
    let mut tags: Vec<u64> = now.tags.iter().map(|t| t.id).collect();
    let mut urls = now.urls.clone();
    for p in kept {
        match p {
            Proposal::Text(field, value) => {
                input.insert(edit::input_name(*field, item.kind).into(), Value::from(value.as_str()));
            }
            Proposal::Urls(new) => urls.extend(new.iter().cloned()),
            Proposal::Cover => {
                if let Some(image) = &scraped.image {
                    input.insert("cover_image".into(), Value::from(image.as_str()));
                }
            }
            Proposal::Studio(name) => {
                input.insert("studio_id".into(), Value::from(stored_or_made(client, Link::Studio, name)?.to_string()));
            }
            Proposal::Performer(name) => performers.push(stored_or_made(client, Link::Performers, name)?),
            Proposal::Tag(name) => tags.push(stored_or_made(client, Link::Tags, name)?),
        }
    }
    // Each id once, in the order first seen (a scraped name can match one the item has).
    let ids = |v: &mut Vec<u64>| {
        let mut seen = std::collections::HashSet::new();
        v.retain(|id| seen.insert(*id));
        v.iter().map(u64::to_string).collect::<Vec<_>>()
    };
    if kept.iter().any(|p| matches!(p, Proposal::Performer(_))) {
        input.insert("performer_ids".into(), json!(ids(&mut performers)));
    }
    if kept.iter().any(|p| matches!(p, Proposal::Tag(_))) {
        input.insert("tag_ids".into(), json!(ids(&mut tags)));
    }
    if kept.iter().any(|p| matches!(p, Proposal::Urls(_))) {
        input.insert("urls".into(), json!(urls));
    }
    edit::update_raw(client, item, Value::Object(input))
}

/// A page URL typed to scrape, waiting for the sources page to scrape it.
static URL: Mutex<Option<(Item, String)>> = Mutex::new(None);

/// Keep `url` to scrape for `item` (the text editor, on OK).
pub(crate) fn set_url(item: Item, url: String) {
    *URL.lock().unwrap_or_else(|e| e.into_inner()) = Some((item, url));
    nj_machine::idle::invalidate();
}

/// A page URL typed for `item` since the last look, once.
pub(crate) fn take_url(item: Item) -> Option<String> {
    let mut u = URL.lock().unwrap_or_else(|e| e.into_inner());
    if u.as_ref().is_some_and(|(i, _)| *i == item) { u.take().map(|(_, s)| s) } else { None }
}

/// The scrape a review page shows: the item's, and what was found.
static RESULT: Mutex<Option<(Item, Scraped)>> = Mutex::new(None);
/// A scrape was applied: the sources page closes too.
static APPLIED: Mutex<Option<Item>> = Mutex::new(None);

/// Keep `scraped` as the result the review page for `item` shows.
pub(crate) fn set_result(item: Item, scraped: Scraped) {
    *RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some((item, scraped));
}

/// The result the review page for `item` shows.
pub(crate) fn result(item: Item) -> Option<Scraped> {
    RESULT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(i, _)| *i == item).map(|(_, s)| s.clone())
}

/// Note that a scrape of `item` was applied (the review page, on success).
pub(crate) fn note_applied(item: Item) {
    *APPLIED.lock().unwrap_or_else(|e| e.into_inner()) = Some(item);
}

/// A scrape of `item` was applied since the last look, once (the sources page then closes).
pub(crate) fn take_applied(item: Item) -> bool {
    let mut a = APPLIED.lock().unwrap_or_else(|e| e.into_inner());
    if *a == Some(item) {
        *a = None;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(stored: Option<u64>, n: &str) -> ScrapedName { ScrapedName { stored, name: n.into() } }

    #[test]
    fn a_scrape_reads_with_stashs_ids_for_what_it_has() {
        let v = json!({ "title": " T ", "director": "D", "urls": ["u"], "studio": { "stored_id": null, "name": "New Co" },
            "performers": [{ "stored_id": "1", "name": "Alex" }, { "stored_id": null, "name": "  " }], "tags": [] });
        let s = scraped_of(&v).unwrap();
        assert_eq!((s.title.as_str(), s.person.as_str()), ("T", "D"));
        assert_eq!(s.studio, Some(name(None, "New Co")));
        assert_eq!(s.performers, [name(Some(1), "Alex")], "a nameless performer is dropped");
        assert!(scraped_of(&Value::Null).is_none());
        let g = scraped_of(&json!({ "photographer": "P" })).unwrap();
        assert_eq!(g.person, "P", "a gallery's person is its photographer");
    }

    #[test]
    fn only_what_would_change_is_proposed() {
        let fields = ItemFields {
            kind: ItemKind::Scene, id: 1, title: "Same".into(), details: "Old".into(),
            performers: vec![Named { id: 1, name: "Alex".into() }], tags: vec![Named { id: 3, name: "Night".into() }],
            studio: Some(Named { id: 4, name: "Acme".into() }), urls: vec!["a".into()],
            ..Default::default()
        };
        let scraped = Scraped {
            title: "Same".into(), details: "New".into(), date: "2020-02-30".into(), person: "Dir".into(),
            urls: vec!["a".into(), "b".into()], studio: Some(name(Some(4), "Acme")),
            performers: vec![name(Some(1), "Alex"), name(None, "Bea")], tags: vec![name(None, "night"), name(None, "Rain")],
            image: Some("data:image/jpeg;base64,AA".into()), ..Default::default()
        };
        let p = changes(&fields, &scraped);
        assert_eq!(p, [
            Proposal::Text(TextField::Director, "Dir".into()),
            Proposal::Text(TextField::Details, "New".into()),
            Proposal::Urls(vec!["b".into()]),
            Proposal::Cover,
            Proposal::Performer(name(None, "Bea")),
            Proposal::Tag(name(None, "Rain")),
        ], "the same title, an impossible date, the same studio and names already there are not offered");
    }

    #[test]
    fn a_galleries_person_is_its_photographer_and_it_has_no_cover() {
        let fields = ItemFields { kind: ItemKind::Gallery, id: 2, ..Default::default() };
        let scraped = Scraped { person: "P".into(), image: Some("x".into()), ..Default::default() };
        assert_eq!(changes(&fields, &scraped), [Proposal::Text(TextField::Photographer, "P".into())]);
    }
}
