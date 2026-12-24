//! **Editing a scene**: reading the fields the TV can change and saving each change to Stash, as
//! Stash for webOS's editor does: every change is saved at once, with no separate Save step.
//!
//! What a scene's editor covers here (`screens::stash_edit`):
//!
//! * its details: title, date, studio code, director and description, each typed on the TV's
//!   keyboard (`screens::text_edit`);
//! * its rating (none, or half stars up to five: Stash's `rating100` is stars × 20), its O-count
//!   (one more, one fewer) and whether it is organized;
//! * its links: its studio, its performers and its tags, found by name ([`search`]) and created
//!   when Stash has none of that name ([`create`]);
//! * deleting it, with or without its file ([`delete`]).
//!
//! Every call here is a **blocking** GraphQL round trip for a worker thread, never for the frame.
//!
//! This module also keeps the two facts the editor's screens and the loop share:
//!
//! * the fields of the scene being edited ([`current`]), read once by the editor page and then
//!   kept in step with each save, so the text editor opens on the text the page shows;
//! * the page that must be read again after a save ([`take_refresh`]): the loop drains it and asks
//!   the scene's own page to refetch, so the change shows when the editor closes.
use std::sync::Mutex;
use super::graphql::{self, GqlError};
use crate::catalog::Client;
use serde_json::{json, Value};

/// The editable fields of one scene, as Stash holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SceneFields {
    pub(crate) id: u64,
    pub(crate) title: String,
    /// `YYYY-MM-DD`, or empty.
    pub(crate) date: String,
    pub(crate) code: String,
    pub(crate) director: String,
    pub(crate) details: String,
    /// 0–100 (stars × 20), `None` when unrated.
    pub(crate) rating100: Option<u32>,
    pub(crate) o_counter: u32,
    pub(crate) organized: bool,
    /// The file's name, which Stash shows for an untitled scene.
    pub(crate) file_name: String,
    pub(crate) studio: Option<Named>,
    pub(crate) performers: Vec<Named>,
    pub(crate) tags: Vec<Named>,
}

/// A studio, performer or tag a scene links to: its Stash id and name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Named {
    pub(crate) id: u64,
    pub(crate) name: String,
}

/// A kind of link a scene has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Link {
    /// One studio, or none.
    Studio,
    Performers,
    Tags,
}

impl Link {
    /// Stash's names for this kind: the find query, its result list, the create mutation and the
    /// `SceneUpdateInput` field.
    fn names(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Link::Studio => ("findStudios", "studios", "studioCreate", "studio_id"),
            Link::Performers => ("findPerformers", "performers", "performerCreate", "performer_ids"),
            Link::Tags => ("findTags", "tags", "tagCreate", "tag_ids"),
        }
    }
}

impl SceneFields {
    /// The scene's name as the app shows it: its title, else its file's name.
    pub(crate) fn name(&self) -> &str {
        if self.title.trim().is_empty() { &self.file_name } else { &self.title }
    }

    /// The text of a text field.
    pub(crate) fn text(&self, field: TextField) -> &str {
        match field {
            TextField::Title => &self.title,
            TextField::Date => &self.date,
            TextField::Code => &self.code,
            TextField::Director => &self.director,
            TextField::Details => &self.details,
        }
    }
}

/// A field typed on the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TextField {
    Title,
    Date,
    Code,
    Director,
    Details,
}

impl TextField {
    /// Stash's name for the field in `SceneUpdateInput`.
    fn input_name(self) -> &'static str {
        match self {
            TextField::Title => "title",
            TextField::Date => "date",
            TextField::Code => "code",
            TextField::Director => "director",
            TextField::Details => "details",
        }
    }
}

/// One change to a scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Text(TextField, String),
    /// `None` clears the rating.
    Rating(Option<u32>),
    Organized(bool),
    /// One more O.
    AddO,
    /// One fewer O (nothing below zero).
    RemoveO,
    /// The scene's studio (`None`: no studio).
    SetStudio(Option<u64>),
    /// Link one more performer or tag (a studio is set with [`Change::SetStudio`]).
    AddLink(Link, u64),
    /// Unlink a performer or tag.
    RemoveLink(Link, u64),
}

/// Why a change was not saved.
#[derive(Debug)]
pub(crate) enum EditError {
    /// The typed date is not a date (`YYYY-MM-DD`).
    BadDate,
    Gql(GqlError),
}

impl From<GqlError> for EditError {
    fn from(e: GqlError) -> Self { EditError::Gql(e) }
}

/// The rating choices, in the order the rating page lists them: none, then half stars up to five,
/// as `rating100` values.
pub(crate) const RATINGS: [Option<u32>; 11] =
    [None, Some(10), Some(20), Some(30), Some(40), Some(50), Some(60), Some(70), Some(80), Some(90), Some(100)];

/// A `rating100` as stars, `"3.5 ★"`; `None` when unrated. Values between half stars (Stash's
/// web interface can set any whole number) round to the nearest half star.
pub(crate) fn stars(rating100: Option<u32>) -> Option<String> {
    let r = rating100?;
    let halves = (r.min(100) + 5) / 10; // nearest half star, 0..=10
    Some(if halves % 2 == 0 { format!("{} ★", halves / 2) } else { format!("{}.5 ★", halves / 2) })
}

/// Is `date` something Stash takes for a scene's date: empty (no date) or `YYYY-MM-DD` with a real
/// month and day?
pub(crate) fn is_date(date: &str) -> bool {
    if date.is_empty() {
        return true;
    }
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| date.get(r).and_then(|s| s.parse::<u32>().ok().filter(|_| s.bytes().all(|c| c.is_ascii_digit())));
    let (Some(year), Some(month), Some(day)) = (num(0..4), num(5..7), num(8..10)) else { return false };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

fn query(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    graphql::query(client, &client.current_token(), document, variables)
}

const SCENE_FIELDS: &str = "id title date code director details rating100 o_counter organized files { basename } \
    studio { id name } performers { id name } tags { id name }";

/// A `{ id name }` object, as Stash answers it.
fn named(v: &Value) -> Option<Named> {
    Some(Named { id: v["id"].as_str()?.parse().ok()?, name: v["name"].as_str().unwrap_or_default().to_string() })
}

/// A list of `{ id name }` objects.
fn named_list(v: &Value) -> Vec<Named> {
    v.as_array().into_iter().flatten().filter_map(named).collect()
}

/// Read Stash's answer for one scene into [`SceneFields`].
fn fields_of(scene: &Value) -> Option<SceneFields> {
    let id = scene["id"].as_str()?.parse().ok()?;
    let text = |k: &str| scene[k].as_str().unwrap_or_default().to_string();
    Some(SceneFields {
        id,
        title: text("title"),
        date: text("date"),
        code: text("code"),
        director: text("director"),
        details: text("details"),
        rating100: scene["rating100"].as_u64().map(|r| r.min(100) as u32),
        o_counter: scene["o_counter"].as_u64().unwrap_or(0) as u32,
        organized: scene["organized"].as_bool().unwrap_or(false),
        file_name: scene["files"][0]["basename"].as_str().unwrap_or_default().to_string(),
        studio: named(&scene["studio"]),
        performers: named_list(&scene["performers"]),
        tags: named_list(&scene["tags"]),
    })
}

/// Read a scene's editable fields. **Blocking.**
pub(crate) fn read(client: &Client, id: u64) -> Result<SceneFields, GqlError> {
    let data = query(client, &format!("query Scene($id: ID!) {{ findScene(id: $id) {{ {SCENE_FIELDS} }} }}"),
        json!({ "id": id.to_string() }))?;
    fields_of(&data["findScene"]).ok_or(GqlError::Malformed)
}

/// Save one change and answer the scene as it now is. **Blocking.**
pub(crate) fn save(client: &Client, id: u64, change: &Change) -> Result<SceneFields, EditError> {
    let sid = id.to_string();
    let update = |input: Value| -> Result<Value, GqlError> {
        query(client, &format!("mutation Update($input: SceneUpdateInput!) {{ sceneUpdate(input: $input) {{ {SCENE_FIELDS} }} }}"),
            json!({ "input": input }))
    };
    let scene = match change {
        Change::Text(TextField::Date, date) if !is_date(date.trim()) => return Err(EditError::BadDate),
        Change::Text(field, text) => {
            let text = text.trim();
            // An empty date is no date: Stash wants null, not an empty string.
            let value = if *field == TextField::Date && text.is_empty() { Value::Null } else { Value::from(text) };
            update(json!({ "id": sid, field.input_name(): value }))?["sceneUpdate"].clone()
        }
        Change::Rating(r) => update(json!({ "id": sid, "rating100": r }))?["sceneUpdate"].clone(),
        Change::Organized(on) => update(json!({ "id": sid, "organized": on }))?["sceneUpdate"].clone(),
        Change::SetStudio(studio) => {
            update(json!({ "id": sid, "studio_id": studio.map(|n| n.to_string()) }))?["sceneUpdate"].clone()
        }
        Change::AddLink(link, n) | Change::RemoveLink(link, n) => {
            // Stash takes the whole list: read it now, so a change made elsewhere is kept.
            let now = read(client, id)?;
            let mut ids: Vec<u64> = match link {
                Link::Performers => now.performers.iter().map(|p| p.id).collect(),
                Link::Tags => now.tags.iter().map(|t| t.id).collect(),
                Link::Studio => return save(client, id, &Change::SetStudio(matches!(change, Change::AddLink(..)).then_some(*n))),
            };
            ids.retain(|i| i != n);
            if matches!(change, Change::AddLink(..)) {
                ids.push(*n);
            }
            let list: Vec<String> = ids.iter().map(u64::to_string).collect();
            update(json!({ "id": sid, link.names().3: list }))?["sceneUpdate"].clone()
        }
        Change::AddO | Change::RemoveO => {
            let name = if *change == Change::AddO { "sceneAddO" } else { "sceneDeleteO" };
            query(client, &format!("mutation O($id: ID!) {{ {name}(id: $id) {{ count }} }}"), json!({ "id": sid }))?;
            return read(client, id).map_err(EditError::from).inspect(|_| saved(id));
        }
    };
    let fields = fields_of(&scene).ok_or(EditError::Gql(GqlError::Malformed))?;
    saved(id);
    Ok(fields)
}

/// Studios, performers or tags whose names contain `query`, by name, at most [`SEARCH_LIMIT`].
/// **Blocking.**
pub(crate) fn search(client: &Client, link: Link, query: &str) -> Result<Vec<Named>, GqlError> {
    let (find, list, _, _) = link.names();
    let data = query_gql(client, &format!(
        "query Find($q: String!, $n: Int!) {{ {find}(filter: {{ q: $q, per_page: $n, sort: \"name\", direction: ASC }}) {{ {list} {{ id name }} }} }}"),
        json!({ "q": query.trim(), "n": SEARCH_LIMIT }))?;
    Ok(named_list(&data[find][list]))
}

/// The most results a search lists.
pub(crate) const SEARCH_LIMIT: i64 = 40;

/// Make a studio, performer or tag of this name (name only, as Stash for webOS's pickers do).
/// **Blocking.**
pub(crate) fn create(client: &Client, link: Link, name: &str) -> Result<Named, GqlError> {
    let (_, _, mutation, _) = link.names();
    let input_type = match link { Link::Studio => "StudioCreateInput", Link::Performers => "PerformerCreateInput", Link::Tags => "TagCreateInput" };
    let data = query_gql(client, &format!("mutation Create($input: {input_type}!) {{ {mutation}(input: $input) {{ id name }} }}"),
        json!({ "input": { "name": name.trim() } }))?;
    named(&data[mutation]).ok_or(GqlError::Malformed)
}

/// Is one of `results` named exactly `query` (ignoring case and surrounding spaces)? Then there is
/// nothing to create.
pub(crate) fn has_exact(results: &[Named], query: &str) -> bool {
    let q = query.trim().to_lowercase();
    results.iter().any(|n| n.name.trim().to_lowercase() == q)
}

/// Delete scene `id` from Stash, and its file from disk too when `with_file`. Stash's generated
/// files (covers, previews) go either way. **Blocking.**
pub(crate) fn delete(client: &Client, id: u64, with_file: bool) -> Result<(), GqlError> {
    let data = query_gql(client, "mutation Delete($input: SceneDestroyInput!) { sceneDestroy(input: $input) }",
        json!({ "input": { "id": id.to_string(), "delete_file": with_file, "delete_generated": true } }))?;
    if data["sceneDestroy"].as_bool() == Some(true) { Ok(()) } else { Err(GqlError::Malformed) }
}

fn query_gql(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    query(client, document, variables)
}

/// A name typed to search for, waiting for its links page to show the results.
static QUERY: Mutex<Option<(u64, Link, String)>> = Mutex::new(None);

/// Keep `query` as the search for scene `id`'s `link` (the text editor, on OK).
pub(crate) fn set_query(id: u64, link: Link, query: String) {
    *QUERY.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, link, query));
    nj_machine::idle::invalidate();
}

/// A search typed for scene `id`'s `link` since the last look, once.
pub(crate) fn take_query(id: u64, link: Link) -> Option<String> {
    let mut q = QUERY.lock().unwrap_or_else(|e| e.into_inner());
    match q.as_ref() {
        Some((i, l, _)) if *i == id && *l == link => q.take().map(|(_, _, s)| s),
        _ => None,
    }
}

/// The search a results page shows: kept once its links page took it ([`take_query`]), so the
/// results page can read it when it is built and again if the stack rebuilds it.
static PICK: Mutex<Option<(u64, Link, String)>> = Mutex::new(None);

/// Keep `query` as the search the results page for scene `id`'s `link` shows.
pub(crate) fn set_pick(id: u64, link: Link, query: String) {
    *PICK.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, link, query));
}

/// The search the results page for scene `id`'s `link` shows.
pub(crate) fn pick(id: u64, link: Link) -> Option<String> {
    PICK.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        .filter(|(i, l, _)| *i == id && *l == link).map(|(_, _, q)| q.clone())
}

/// What went wrong, for the log.
pub(crate) fn describe(e: &EditError) -> String {
    match e {
        EditError::BadDate => "the date is not YYYY-MM-DD".into(),
        EditError::Gql(e) => super::tasks::describe(e),
    }
}

/// The scene being edited, as last read or saved.
static CURRENT: Mutex<Option<SceneFields>> = Mutex::new(None);
/// A scene saved since the loop last looked: its page is read again.
static REFRESH: Mutex<Option<u64>> = Mutex::new(None);

/// The fields of the scene being edited, if they were read.
pub(crate) fn current(id: u64) -> Option<SceneFields> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|f| f.id == id)
}

/// Keep `fields` as the scene being edited (the editor page calls this after each read or save).
pub(crate) fn set_current(fields: SceneFields) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(fields);
}

/// Note a saved scene: its page is to be read again ([`take_refresh`]).
fn saved(id: u64) {
    *REFRESH.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
    nj_machine::idle::invalidate();
}

/// The scene whose page must be read again, once.
pub(crate) fn take_refresh() -> Option<u64> {
    REFRESH.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The scene a page key belongs to, when it is a scene the editor can open: a scene's own page,
/// or a scene listed as a part of a group, performer, studio, tag or saved filter. A marker's page
/// is not one (its Edit would change a different item than the page shows).
pub(crate) fn editable_scene_of_key(rk: &str) -> Option<u64> {
    let guid = crate::jf::ids::guid_of_key(rk)?;
    let (kind, n) = super::ids::parse(&guid)?;
    match kind {
        super::ids::Kind::Scene => Some(n),
        super::ids::Kind::Episode => super::ids::episode_of(&guid).map(|(_, scene)| scene),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratings_read_as_half_stars() {
        assert_eq!(stars(None), None);
        assert_eq!(stars(Some(0)).as_deref(), Some("0 ★"));
        assert_eq!(stars(Some(70)).as_deref(), Some("3.5 ★"));
        assert_eq!(stars(Some(100)).as_deref(), Some("5 ★"));
        assert_eq!(stars(Some(84)).as_deref(), Some("4 ★"), "84 is nearer 4 than 4.5");
        assert_eq!(stars(Some(85)).as_deref(), Some("4.5 ★"));
        assert_eq!(stars(Some(250)).as_deref(), Some("5 ★"));
        assert_eq!(RATINGS.iter().filter_map(|r| stars(*r)).count(), 10);
    }

    #[test]
    fn a_date_is_empty_or_a_real_day() {
        for good in ["", "2024-02-29", "1999-12-31", "2025-01-01"] {
            assert!(is_date(good), "{good:?}");
        }
        for bad in ["2023-02-29", "2024-13-01", "2024-00-10", "2024-1-1", "24-01-01", "2024/01/01", "2024-01-32", "abcd-ef-gh", "2024-01-0x"] {
            assert!(!is_date(bad), "{bad:?}");
        }
    }

    #[test]
    fn stashs_answer_reads_into_the_fields() {
        let scene = json!({
            "id": "42", "title": "", "date": "2024-05-01", "code": "AB-1", "director": null, "details": "Long",
            "rating100": 70, "o_counter": 3, "organized": true, "files": [{ "basename": "walk.mp4" }]
        });
        let f = fields_of(&scene).unwrap();
        assert_eq!((f.id, f.date.as_str(), f.code.as_str(), f.director.as_str()), (42, "2024-05-01", "AB-1", ""));
        assert_eq!((f.rating100, f.o_counter, f.organized), (Some(70), 3, true));
        assert_eq!(f.name(), "walk.mp4", "an untitled scene goes by its file");
        assert_eq!(f.text(TextField::Details), "Long");
        assert!(fields_of(&json!({ "id": "x" })).is_none());
    }

    #[test]
    fn links_read_from_stashs_answer_and_an_exact_name_needs_no_creating() {
        let scene = json!({ "id": "1", "studio": { "id": "4", "name": "Acme" },
            "performers": [{ "id": "2", "name": "Alex" }], "tags": [{ "id": "9", "name": "Night" }, { "id": "x" }] });
        let f = fields_of(&scene).unwrap();
        assert_eq!(f.studio, Some(Named { id: 4, name: "Acme".into() }));
        assert_eq!(f.performers.len(), 1);
        assert_eq!(f.tags, [Named { id: 9, name: "Night".into() }], "an entry without a number id is skipped");
        assert!(fields_of(&json!({ "id": "1", "studio": null })).unwrap().studio.is_none());
        assert!(has_exact(&f.tags, "  night "));
        assert!(!has_exact(&f.tags, "Nigh"));
    }

    #[test]
    fn a_typed_search_is_taken_once_by_its_own_page() {
        let _guard = nj_base::testlock::serial();
        set_query(3, Link::Tags, "nig".into());
        assert_eq!(take_query(3, Link::Performers), None, "another page's");
        assert_eq!(take_query(3, Link::Tags).as_deref(), Some("nig"));
        assert_eq!(take_query(3, Link::Tags), None, "once");
    }

    #[test]
    fn a_scene_or_a_part_is_editable_but_a_marker_is_not() {
        use super::super::ids::{guid, Kind};
        let key = |kind, n| crate::jf::ids::rating_key(&guid(kind, n));
        assert_eq!(editable_scene_of_key(&key(Kind::Scene, 9)), Some(9));
        assert_eq!(editable_scene_of_key(&key(Kind::Gallery, 9)), None);
        assert_eq!(editable_scene_of_key(&key(Kind::Marker, (9 << 24) | 1)), None);
        assert_eq!(editable_scene_of_key("not-a-key"), None);
    }
}
