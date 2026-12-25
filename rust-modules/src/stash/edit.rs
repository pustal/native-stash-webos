//! **Editing a scene, a gallery or a group** ([`Item`]): reading the fields the TV can change and
//! saving each change to Stash, as Stash for webOS's editor does: every change is saved at once,
//! with no separate Save step.
//!
//! A gallery has a scene's fields less the O-count and markers, and a photographer in place of a
//! director; a group has a name, aliases, date, director, synopsis, rating, studio and tags; a
//! performer a name, disambiguation, aliases, gender, birth and death dates, country, height,
//! details, rating, favourite and tags; a studio a name, aliases, details, rating, favourite,
//! parent studio and tags; a tag a name, aliases, description and favourite ([`TextField::of`] and
//! `screens::stash_edit` list which). What a scene's editor covers
//! (`screens::stash_edit`):
//!
//! * its details: title, date, studio code, director and description, each typed on the TV's
//!   keyboard (`screens::text_edit`);
//! * its rating (none, or half stars up to five: Stash's `rating100` is stars × 20), its O-count
//!   (one more, one fewer) and whether it is organized;
//! * its links: its studio, its performers and its tags, found by name ([`search`]) and created
//!   when Stash has none of that name ([`create`]);
//! * deleting it, with or without its file ([`delete`]);
//! * its markers: a new one at a typed time, with a title and the tag Stash requires, and each
//!   one's title, time and tag changed, or the marker deleted.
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

/// A kind of item the editor opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum ItemKind {
    #[default]
    Scene,
    Gallery,
    Group,
    Performer,
    Studio,
    Tag,
}

impl ItemKind {
    /// It has a rating (a tag has none).
    pub(crate) fn rated(self) -> bool { self != ItemKind::Tag }
    /// It has Organized (scenes and galleries).
    pub(crate) fn organizable(self) -> bool { matches!(self, ItemKind::Scene | ItemKind::Gallery) }
    /// It can be a favourite (performers, studios, tags).
    pub(crate) fn favourable(self) -> bool { matches!(self, ItemKind::Performer | ItemKind::Studio | ItemKind::Tag) }
    /// It has files on disk that can go with it.
    pub(crate) fn has_files(self) -> bool { matches!(self, ItemKind::Scene | ItemKind::Gallery) }
    /// It links to performers.
    pub(crate) fn has_performers(self) -> bool { matches!(self, ItemKind::Scene | ItemKind::Gallery) }
    /// It links to a studio (a studio: its parent studio).
    pub(crate) fn has_studio(self) -> bool { !matches!(self, ItemKind::Performer | ItemKind::Tag) }
    /// It links to tags.
    pub(crate) fn has_tags(self) -> bool { self != ItemKind::Tag }
    /// Its aliases are a list in Stash (a group's are one line of text).
    fn aliases_are_a_list(self) -> bool { matches!(self, ItemKind::Performer | ItemKind::Studio | ItemKind::Tag) }
}

/// An item the editor opens: its kind and Stash id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Item {
    pub(crate) kind: ItemKind,
    pub(crate) id: u64,
}

impl Item {
    pub(crate) const fn scene(id: u64) -> Self { Item { kind: ItemKind::Scene, id } }
    pub(crate) const fn gallery(id: u64) -> Self { Item { kind: ItemKind::Gallery, id } }
    pub(crate) const fn group(id: u64) -> Self { Item { kind: ItemKind::Group, id } }
    pub(crate) const fn performer(id: u64) -> Self { Item { kind: ItemKind::Performer, id } }
    pub(crate) const fn studio(id: u64) -> Self { Item { kind: ItemKind::Studio, id } }
    pub(crate) const fn tag(id: u64) -> Self { Item { kind: ItemKind::Tag, id } }

    /// Stash's names for this kind: the find query, the update mutation and its input type, the
    /// fields read back, and the destroy mutation and its input type.
    fn names(self) -> (&'static str, &'static str, &'static str, &'static str, &'static str, &'static str) {
        match self.kind {
            ItemKind::Scene => ("findScene", "sceneUpdate", "SceneUpdateInput", SCENE_FIELDS, "sceneDestroy", "SceneDestroyInput"),
            ItemKind::Gallery => ("findGallery", "galleryUpdate", "GalleryUpdateInput", GALLERY_FIELDS, "galleryDestroy", "GalleryDestroyInput"),
            ItemKind::Group => ("findGroup", "groupUpdate", "GroupUpdateInput", GROUP_FIELDS, "groupDestroy", "GroupDestroyInput"),
            ItemKind::Performer => ("findPerformer", "performerUpdate", "PerformerUpdateInput", PERFORMER_FIELDS, "performerDestroy", "PerformerDestroyInput"),
            ItemKind::Studio => ("findStudio", "studioUpdate", "StudioUpdateInput", STUDIO_FIELDS, "studioDestroy", "StudioDestroyInput"),
            ItemKind::Tag => ("findTag", "tagUpdate", "TagUpdateInput", TAG_FIELDS, "tagDestroy", "TagDestroyInput"),
        }
    }
}

/// The editable fields of one item, as Stash holds them (a field a kind does not have stays
/// empty).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ItemFields {
    pub(crate) kind: ItemKind,
    pub(crate) id: u64,
    /// A scene's or gallery's title; a group's name.
    pub(crate) title: String,
    /// `YYYY-MM-DD`, or empty.
    pub(crate) date: String,
    pub(crate) code: String,
    pub(crate) director: String,
    /// A gallery's photographer.
    pub(crate) photographer: String,
    /// Other names: a group's line of text, or a performer's, studio's or tag's list joined with
    /// commas.
    pub(crate) aliases: String,
    /// A performer's disambiguation (to tell two of one name apart).
    pub(crate) disambiguation: String,
    /// A performer's death date, `YYYY-MM-DD` or empty.
    pub(crate) death_date: String,
    pub(crate) country: String,
    /// A performer's height in centimetres, as text (empty when unknown).
    pub(crate) height: String,
    /// A performer's gender, in Stash's words (`FEMALE`…), or `None`.
    pub(crate) gender: Option<String>,
    /// A performer, studio or tag is a favourite.
    pub(crate) favorite: bool,
    /// A scene's or gallery's links (page URLs).
    pub(crate) urls: Vec<String>,
    /// A scene's or gallery's details; a group's synopsis.
    pub(crate) details: String,
    /// 0–100 (stars × 20), `None` when unrated.
    pub(crate) rating100: Option<u32>,
    pub(crate) o_counter: u32,
    pub(crate) organized: bool,
    /// The file's (or a gallery's folder's) name, which Stash shows for an untitled item.
    pub(crate) file_name: String,
    pub(crate) studio: Option<Named>,
    pub(crate) performers: Vec<Named>,
    pub(crate) tags: Vec<Named>,
    /// The scene's markers, earliest first.
    pub(crate) markers: Vec<Marker>,
    /// The file's length in seconds (0 when unknown): a marker must start inside it.
    pub(crate) duration: f64,
}

/// One of a scene's markers.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Marker {
    pub(crate) id: u64,
    pub(crate) title: String,
    /// Where it starts, in seconds from the start of the scene.
    pub(crate) seconds: f64,
    /// The tag Stash files it under (every marker has one).
    pub(crate) tag: Named,
}

/// A marker being made: what has been chosen so far, kept until *Create marker*.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MarkerDraft {
    pub(crate) scene: Item,
    pub(crate) title: String,
    pub(crate) seconds: Option<f64>,
    pub(crate) tag: Option<Named>,
}

impl MarkerDraft {
    /// It has what Stash needs: a time and a tag (the title may be empty).
    pub(crate) fn ready(&self) -> bool {
        self.seconds.is_some() && self.tag.is_some()
    }
}

/// What a search is for: one of the scene's links, or a marker's tag (`0` is the marker being made).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Find {
    Link(Link),
    MarkerTag(u64),
}

impl Find {
    /// The kind of thing searched for.
    pub(crate) fn link(self) -> Link {
        match self {
            Find::Link(link) => link,
            Find::MarkerTag(_) => Link::Tags,
        }
    }
}

/// A marker's field typed on the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MarkerField {
    Title,
    Time,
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

impl ItemFields {
    /// The item this is.
    pub(crate) fn item(&self) -> Item {
        Item { kind: self.kind, id: self.id }
    }

    /// The item's name as the app shows it: its title, else its file's name.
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
            TextField::Photographer => &self.photographer,
            TextField::Aliases => &self.aliases,
            TextField::Disambiguation => &self.disambiguation,
            TextField::DeathDate => &self.death_date,
            TextField::Country => &self.country,
            TextField::Height => &self.height,
            TextField::Details => &self.details,
        }
    }
}

/// A field typed on the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TextField {
    /// A scene's or gallery's title; a group's name.
    Title,
    Date,
    Code,
    Director,
    Photographer,
    Aliases,
    Disambiguation,
    DeathDate,
    Country,
    /// A performer's height in centimetres.
    Height,
    /// A scene's, gallery's, performer's or studio's details; a group's synopsis; a tag's
    /// description.
    Details,
}

impl TextField {
    /// The text fields a kind of item has, in the order its editor lists them.
    pub(crate) fn of(kind: ItemKind) -> &'static [TextField] {
        use TextField::*;
        match kind {
            ItemKind::Scene => &[Title, Date, Code, Director, Details],
            ItemKind::Gallery => &[Title, Date, Code, Photographer, Details],
            ItemKind::Group => &[Title, Aliases, Date, Director, Details],
            ItemKind::Performer => &[Title, Disambiguation, Aliases, Date, DeathDate, Country, Height, Details],
            ItemKind::Studio | ItemKind::Tag => &[Title, Aliases, Details],
        }
    }

    /// Stash's name for the field in the kind's update input.
    fn input_name(self, kind: ItemKind) -> &'static str {
        match (self, kind) {
            (TextField::Title, ItemKind::Scene | ItemKind::Gallery) => "title",
            (TextField::Title, _) => "name",
            (TextField::Details, ItemKind::Group) => "synopsis",
            (TextField::Details, ItemKind::Tag) => "description",
            (TextField::Date, ItemKind::Performer) => "birthdate",
            (TextField::Aliases, ItemKind::Performer) => "alias_list",
            (TextField::Disambiguation, _) => "disambiguation",
            (TextField::DeathDate, _) => "death_date",
            (TextField::Country, _) => "country",
            (TextField::Height, _) => "height_cm",
            (TextField::Date, _) => "date",
            (TextField::Code, _) => "code",
            (TextField::Director, _) => "director",
            (TextField::Photographer, _) => "photographer",
            (TextField::Aliases, _) => "aliases",
            (TextField::Details, _) => "details",
        }
    }
}

/// One change to a scene.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Change {
    Text(TextField, String),
    /// `None` clears the rating.
    Rating(Option<u32>),
    Organized(bool),
    /// One more O.
    AddO,
    /// One fewer O (nothing below zero).
    RemoveO,
    /// A performer, studio or tag is (or is not) a favourite.
    Favourite(bool),
    /// A performer's gender, one of [`GENDERS`], or `None`.
    Gender(Option<String>),
    /// The scene's studio (`None`: no studio).
    SetStudio(Option<u64>),
    /// Link one more performer or tag (a studio is set with [`Change::SetStudio`]).
    AddLink(Link, u64),
    /// Unlink a performer or tag.
    RemoveLink(Link, u64),
    /// A new marker.
    CreateMarker { title: String, seconds: f64, tag: u64 },
    MarkerTitle(u64, String),
    MarkerTime(u64, f64),
    MarkerTag(u64, u64),
    DeleteMarker(u64),
}

/// Why a change was not saved.
#[derive(Debug)]
pub(crate) enum EditError {
    /// The typed date is not a date (`YYYY-MM-DD`).
    BadDate,
    /// A marker's time is not inside the scene.
    BadTime,
    /// The change is not one this kind of item has (an O-count or a marker on a gallery).
    NotForThisKind,
    /// A height that is not a whole number of centimetres.
    BadNumber,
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

const SCENE_FIELDS: &str = "id title date code director details urls rating100 o_counter organized files { basename duration } \
    studio { id name } performers { id name } tags { id name } \
    scene_markers { id title seconds primary_tag { id name } }";
const GALLERY_FIELDS: &str = "id title date code photographer details urls rating100 organized files { basename } folder { path } \
    studio { id name } performers { id name } tags { id name }";
const GROUP_FIELDS: &str = "id name aliases date director synopsis rating100 studio { id name } tags { id name }";
const PERFORMER_FIELDS: &str = "id name disambiguation alias_list gender birthdate death_date country height_cm details rating100 favorite tags { id name }";
const STUDIO_FIELDS: &str = "id name aliases details rating100 favorite parent_studio { id name } tags { id name }";
const TAG_FIELDS: &str = "id name aliases description favorite";

/// The genders Stash knows, in its words, in the order the gender page lists them.
pub(crate) const GENDERS: [&str; 6] = ["FEMALE", "MALE", "TRANSGENDER_FEMALE", "TRANSGENDER_MALE", "INTERSEX", "NON_BINARY"];

/// A scene's markers from Stash's answer, earliest first.
fn markers_of(v: &Value) -> Vec<Marker> {
    let mut out: Vec<Marker> = v.as_array().into_iter().flatten().filter_map(|m| Some(Marker {
        id: m["id"].as_str()?.parse().ok()?,
        title: m["title"].as_str().unwrap_or_default().to_string(),
        seconds: m["seconds"].as_f64().unwrap_or(0.0).max(0.0),
        tag: named(&m["primary_tag"]).unwrap_or_default(),
    })).collect();
    out.sort_by(|a, b| a.seconds.total_cmp(&b.seconds).then(a.id.cmp(&b.id)));
    out
}

/// `seconds` as a time on the scene: `m:ss`, or `h:mm:ss` from an hour on (whole seconds).
pub(crate) fn format_time(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// A typed time: `ss`, `m:ss` or `h:mm:ss` (seconds may carry a decimal part). `None` when it is
/// not one, or a part is out of range (minutes or seconds past 59 after the first part).
pub(crate) fn parse_time(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let (last, rest) = parts.split_last()?;
    let seconds: f64 = last.parse().ok().filter(|s: &f64| s.is_finite() && *s >= 0.0)?;
    if !rest.is_empty() && seconds >= 60.0 {
        return None;
    }
    let mut total = seconds;
    for (i, part) in rest.iter().rev().enumerate() {
        let n: u64 = part.parse().ok().filter(|_| part.bytes().all(|b| b.is_ascii_digit()))?;
        // The part just before the seconds is minutes; before that, hours (which may be any size).
        if i == 0 && rest.len() == 2 && n >= 60 {
            return None;
        }
        total += n as f64 * if i == 0 { 60.0 } else { 3600.0 };
    }
    Some(total)
}

/// Is `seconds` a place a marker can start in a scene of `duration` (0: unknown, anything goes)?
pub(crate) fn in_scene(seconds: f64, duration: f64) -> bool {
    seconds >= 0.0 && (duration <= 0.0 || seconds < duration)
}

/// A `{ id name }` object, as Stash answers it.
fn named(v: &Value) -> Option<Named> {
    Some(Named { id: v["id"].as_str()?.parse().ok()?, name: v["name"].as_str().unwrap_or_default().to_string() })
}

/// A list of `{ id name }` objects.
fn named_list(v: &Value) -> Vec<Named> {
    v.as_array().into_iter().flatten().filter_map(named).collect()
}

/// Read Stash's answer for one item of `kind` into [`ItemFields`].
fn fields_of(kind: ItemKind, scene: &Value) -> Option<ItemFields> {
    let id = scene["id"].as_str()?.parse().ok()?;
    let text = |k: &str| scene[k].as_str().unwrap_or_default().to_string();
    let named_kind = !matches!(kind, ItemKind::Scene | ItemKind::Gallery);
    let list = |k: &str| scene[k].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
    // A folder gallery goes by its folder's name.
    let folder = scene["folder"]["path"].as_str().map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string());
    Some(ItemFields {
        kind,
        id,
        title: text(if named_kind { "name" } else { "title" }),
        date: text(if kind == ItemKind::Performer { "birthdate" } else { "date" }),
        code: text("code"),
        director: text("director"),
        photographer: text("photographer"),
        aliases: list("alias_list").or_else(|| list("aliases")).unwrap_or_else(|| text("aliases")),
        disambiguation: text("disambiguation"),
        death_date: text("death_date"),
        country: text("country"),
        height: scene["height_cm"].as_u64().map(|h| h.to_string()).unwrap_or_default(),
        gender: scene["gender"].as_str().map(str::to_string),
        favorite: scene["favorite"].as_bool().unwrap_or(false),
        urls: scene["urls"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
        details: text(match kind { ItemKind::Group => "synopsis", ItemKind::Tag => "description", _ => "details" }),
        rating100: scene["rating100"].as_u64().map(|r| r.min(100) as u32),
        o_counter: scene["o_counter"].as_u64().unwrap_or(0) as u32,
        organized: scene["organized"].as_bool().unwrap_or(false),
        file_name: scene["files"][0]["basename"].as_str().map(str::to_string).or(folder).unwrap_or_default(),
        studio: named(&scene["studio"]).or_else(|| named(&scene["parent_studio"])),
        performers: named_list(&scene["performers"]),
        tags: named_list(&scene["tags"]),
        markers: markers_of(&scene["scene_markers"]),
        duration: scene["files"][0]["duration"].as_f64().unwrap_or(0.0),
    })
}

/// Read an item's editable fields. **Blocking.**
pub(crate) fn read(client: &Client, item: Item) -> Result<ItemFields, GqlError> {
    let (find, _, _, fields, _, _) = item.names();
    let data = query(client, &format!("query Item($id: ID!) {{ {find}(id: $id) {{ {fields} }} }}"),
        json!({ "id": item.id.to_string() }))?;
    fields_of(item.kind, &data[find]).ok_or(GqlError::Malformed)
}

/// Save one change and answer the item as it now is. **Blocking.**
pub(crate) fn save(client: &Client, item: Item, change: &Change) -> Result<ItemFields, EditError> {
    let id = item;
    let sid = item.id.to_string();
    let (_, mutation, input_type, fields, _, _) = item.names();
    let update = |input: Value| -> Result<Value, GqlError> {
        let data = query(client, &format!("mutation Update($input: {input_type}!) {{ {mutation}(input: $input) {{ {fields} }} }}"),
            json!({ "input": input }))?;
        Ok(data[mutation].clone())
    };
    let scene_only = matches!(change, Change::AddO | Change::RemoveO | Change::CreateMarker { .. }
        | Change::MarkerTitle(..) | Change::MarkerTime(..) | Change::MarkerTag(..) | Change::DeleteMarker(_));
    if scene_only && item.kind != ItemKind::Scene {
        return Err(EditError::NotForThisKind);
    }
    let scene = match change {
        Change::Text(TextField::Date | TextField::DeathDate, date) if !is_date(date.trim()) => return Err(EditError::BadDate),
        Change::Text(TextField::Height, h) if !h.trim().is_empty() && h.trim().parse::<u32>().is_err() => return Err(EditError::BadNumber),
        Change::Text(field, text) => {
            let text = text.trim();
            let value = match field {
                // An empty date or height is none: Stash wants null, not an empty string.
                TextField::Date | TextField::DeathDate | TextField::Height if text.is_empty() => Value::Null,
                TextField::Height => Value::from(text.parse::<u32>().unwrap_or_default()),
                // A list of aliases is typed as one line, separated by commas.
                TextField::Aliases if item.kind.aliases_are_a_list() => Value::from(
                    text.split(',').map(str::trim).filter(|a| !a.is_empty()).map(str::to_string).collect::<Vec<_>>()),
                _ => Value::from(text),
            };
            update(json!({ "id": sid, field.input_name(item.kind): value }))?
        }
        Change::Rating(_) if !item.kind.rated() => return Err(EditError::NotForThisKind),
        Change::Rating(r) => update(json!({ "id": sid, "rating100": r }))?,
        Change::Organized(_) if !item.kind.organizable() => return Err(EditError::NotForThisKind),
        Change::Favourite(_) if !item.kind.favourable() => return Err(EditError::NotForThisKind),
        Change::Favourite(on) => update(json!({ "id": sid, "favorite": on }))?,
        Change::Gender(_) if item.kind != ItemKind::Performer => return Err(EditError::NotForThisKind),
        Change::Gender(g) => update(json!({ "id": sid, "gender": g }))?,
        Change::Organized(on) => update(json!({ "id": sid, "organized": on }))?,
        Change::SetStudio(_) if !item.kind.has_studio() => return Err(EditError::NotForThisKind),
        // A studio's studio is its parent.
        Change::SetStudio(studio) => {
            let field = if item.kind == ItemKind::Studio { "parent_id" } else { "studio_id" };
            update(json!({ "id": sid, field: studio.map(|n| n.to_string()) }))?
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
            if (*link == Link::Performers && !item.kind.has_performers()) || (*link == Link::Tags && !item.kind.has_tags()) {
                return Err(EditError::NotForThisKind);
            }
            let list: Vec<String> = ids.iter().map(u64::to_string).collect();
            update(json!({ "id": sid, link.names().3: list }))?
        }
        Change::CreateMarker { seconds, .. } | Change::MarkerTime(_, seconds)
            if !in_scene(*seconds, read(client, id)?.duration) => return Err(EditError::BadTime),
        Change::CreateMarker { title, seconds, tag } => {
            query(client, "mutation Make($input: SceneMarkerCreateInput!) { sceneMarkerCreate(input: $input) { id } }",
                json!({ "input": { "scene_id": sid, "title": title.trim(), "seconds": seconds, "primary_tag_id": tag.to_string() } }))?;
            return read(client, id).map_err(EditError::from).inspect(|_| saved(id));
        }
        Change::MarkerTitle(marker, _) | Change::MarkerTime(marker, _) | Change::MarkerTag(marker, _) => {
            let field = match change {
                Change::MarkerTitle(_, title) => json!({ "title": title.trim() }),
                Change::MarkerTime(_, seconds) => json!({ "seconds": seconds }),
                Change::MarkerTag(_, tag) => json!({ "primary_tag_id": tag.to_string() }),
                _ => unreachable!("matched above"),
            };
            let mut input = field;
            input["id"] = Value::from(marker.to_string());
            query(client, "mutation Change($input: SceneMarkerUpdateInput!) { sceneMarkerUpdate(input: $input) { id } }",
                json!({ "input": input }))?;
            return read(client, id).map_err(EditError::from).inspect(|_| saved(id));
        }
        Change::DeleteMarker(marker) => {
            query(client, "mutation Delete($id: ID!) { sceneMarkerDestroy(id: $id) }", json!({ "id": marker.to_string() }))?;
            return read(client, id).map_err(EditError::from).inspect(|_| saved(id));
        }
        Change::AddO | Change::RemoveO => {
            let name = if *change == Change::AddO { "sceneAddO" } else { "sceneDeleteO" };
            query(client, &format!("mutation O($id: ID!) {{ {name}(id: $id) {{ count }} }}"), json!({ "id": sid }))?;
            return read(client, id).map_err(EditError::from).inspect(|_| saved(id));
        }
    };
    let fields = fields_of(item.kind, &scene).ok_or(EditError::Gql(GqlError::Malformed))?;
    saved(id);
    Ok(fields)
}

/// Stash's name for `field` in `kind`'s update input (`stash::scrape` builds an update of several).
pub(crate) fn input_name(field: TextField, kind: ItemKind) -> &'static str {
    field.input_name(kind)
}

/// Send one update `input` (with its `id`) for `item` and answer the item as it now is: several
/// fields at once, as a scrape applies them. **Blocking.**
pub(crate) fn update_raw(client: &Client, item: Item, input: Value) -> Result<ItemFields, EditError> {
    let (_, mutation, input_type, fields, _, _) = item.names();
    let data = query(client, &format!("mutation Update($input: {input_type}!) {{ {mutation}(input: $input) {{ {fields} }} }}"),
        json!({ "input": input }))?;
    let fields = fields_of(item.kind, &data[mutation]).ok_or(EditError::Gql(GqlError::Malformed))?;
    saved(item);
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

/// Delete `item` from Stash, and a scene's or gallery's file from disk too when `with_file` (a
/// group has none). Stash's generated files (covers, previews) go either way. **Blocking.**
pub(crate) fn delete(client: &Client, item: Item, with_file: bool) -> Result<(), GqlError> {
    let (_, _, _, _, mutation, input_type) = item.names();
    let sid = item.id.to_string();
    let input = match item.kind {
        ItemKind::Scene => json!({ "id": sid, "delete_file": with_file, "delete_generated": true }),
        ItemKind::Gallery => json!({ "ids": [sid], "delete_file": with_file, "delete_generated": true }),
        ItemKind::Group | ItemKind::Performer | ItemKind::Studio | ItemKind::Tag => json!({ "id": sid }),
    };
    let data = query_gql(client, &format!("mutation Delete($input: {input_type}!) {{ {mutation}(input: $input) }}"), json!({ "input": input }))?;
    if data[mutation].as_bool() == Some(true) { Ok(()) } else { Err(GqlError::Malformed) }
}

fn query_gql(client: &Client, document: &str, variables: Value) -> Result<Value, GqlError> {
    query(client, document, variables)
}

/// A name typed to search for, waiting for its page to show the results.
static QUERY: Mutex<Option<(Item, Find, String)>> = Mutex::new(None);

/// Keep `query` as the search for scene `id`'s `link` (the text editor, on OK).
pub(crate) fn set_query(id: Item, link: Find, query: String) {
    *QUERY.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, link, query));
    nj_machine::idle::invalidate();
}

/// A search typed for scene `id`'s `link` since the last look, once.
pub(crate) fn take_query(id: Item, link: Find) -> Option<String> {
    let mut q = QUERY.lock().unwrap_or_else(|e| e.into_inner());
    match q.as_ref() {
        Some((i, l, _)) if *i == id && *l == link => q.take().map(|(_, _, s)| s),
        _ => None,
    }
}

/// The search a results page shows: kept once its links page took it ([`take_query`]), so the
/// results page can read it when it is built and again if the stack rebuilds it.
static PICK: Mutex<Option<(Item, Find, String)>> = Mutex::new(None);

/// Keep `query` as the search the results page for scene `id`'s `link` shows.
pub(crate) fn set_pick(id: Item, link: Find, query: String) {
    *PICK.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, link, query));
}

/// The search the results page for scene `id`'s `link` shows.
pub(crate) fn pick(id: Item, link: Find) -> Option<String> {
    PICK.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        .filter(|(i, l, _)| *i == id && *l == link).map(|(_, _, q)| q.clone())
}

/// The marker being made, if one is.
static DRAFT: Mutex<Option<MarkerDraft>> = Mutex::new(None);

/// Start a new marker for scene `id`, with nothing chosen yet.
pub(crate) fn start_draft(id: Item) {
    *DRAFT.lock().unwrap_or_else(|e| e.into_inner()) = Some(MarkerDraft { scene: id, ..Default::default() });
}

/// The marker being made for scene `id`.
pub(crate) fn draft(id: Item) -> Option<MarkerDraft> {
    DRAFT.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|d| d.scene == id)
}

/// Change the marker being made for scene `id` (nothing when there is none).
pub(crate) fn edit_draft(id: Item, change: impl FnOnce(&mut MarkerDraft)) {
    if let Some(d) = DRAFT.lock().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|d| d.scene == id) {
        change(d);
    }
    nj_machine::idle::invalidate();
}

/// What went wrong, for the log.
pub(crate) fn describe(e: &EditError) -> String {
    match e {
        EditError::BadDate => "the date is not YYYY-MM-DD".into(),
        EditError::BadTime => "the marker's time is not inside the scene".into(),
        EditError::NotForThisKind => "that change is not one this kind of item has".into(),
        EditError::BadNumber => "the height is not a whole number of centimetres".into(),
        EditError::Gql(e) => super::tasks::describe(e),
    }
}

/// The scene being edited, as last read or saved.
static CURRENT: Mutex<Option<ItemFields>> = Mutex::new(None);
/// A scene saved since the loop last looked: its page is read again.
static REFRESH: Mutex<Option<Item>> = Mutex::new(None);

/// The fields of the scene being edited, if they were read.
pub(crate) fn current(item: Item) -> Option<ItemFields> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|f| f.item() == item)
}

/// Keep `fields` as the scene being edited (the editor page calls this after each read or save).
pub(crate) fn set_current(fields: ItemFields) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(fields);
}

/// Note a saved scene: its page is to be read again ([`take_refresh`]).
fn saved(id: Item) {
    *REFRESH.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
    nj_machine::idle::invalidate();
}

/// The scene whose page must be read again, once.
pub(crate) fn take_refresh() -> Option<Item> {
    REFRESH.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The item a page key belongs to, when it is one the editor can open: a scene's own page or a
/// scene listed as a part of a group, performer, studio, tag or saved filter; a gallery; a group's
/// page. A marker's page is not one (its Edit would change a different item than the page shows).
pub(crate) fn editable_of_key(rk: &str) -> Option<Item> {
    let guid = crate::jf::ids::guid_of_key(rk)?;
    let (kind, n) = super::ids::parse(&guid)?;
    match kind {
        super::ids::Kind::Scene => Some(Item::scene(n)),
        super::ids::Kind::Episode => super::ids::episode_of(&guid).map(|(_, scene)| Item::scene(scene)),
        super::ids::Kind::Gallery => Some(Item::gallery(n)),
        super::ids::Kind::Group => Some(Item::group(n)),
        super::ids::Kind::Performer => Some(Item::performer(n)),
        super::ids::Kind::Studio => Some(Item::studio(n)),
        super::ids::Kind::Tag => Some(Item::tag(n)),
        super::ids::Kind::Series => match super::ids::series_of(&guid)? {
            super::ids::Source::Group(g) => Some(Item::group(g)),
            super::ids::Source::Performer(p) => Some(Item::performer(p)),
            super::ids::Source::Studio(st) => Some(Item::studio(st)),
            super::ids::Source::Tag(t) => Some(Item::tag(t)),
            super::ids::Source::SavedFilter(_) => None,
        },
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
        let f = fields_of(ItemKind::Scene, &scene).unwrap();
        assert_eq!((f.id, f.date.as_str(), f.code.as_str(), f.director.as_str()), (42, "2024-05-01", "AB-1", ""));
        assert_eq!((f.rating100, f.o_counter, f.organized), (Some(70), 3, true));
        assert_eq!(f.name(), "walk.mp4", "an untitled scene goes by its file");
        assert_eq!(f.text(TextField::Details), "Long");
        assert!(fields_of(ItemKind::Scene, &json!({ "id": "x" })).is_none());
    }

    #[test]
    fn links_read_from_stashs_answer_and_an_exact_name_needs_no_creating() {
        let scene = json!({ "id": "1", "studio": { "id": "4", "name": "Acme" },
            "performers": [{ "id": "2", "name": "Alex" }], "tags": [{ "id": "9", "name": "Night" }, { "id": "x" }] });
        let f = fields_of(ItemKind::Scene, &scene).unwrap();
        assert_eq!(f.studio, Some(Named { id: 4, name: "Acme".into() }));
        assert_eq!(f.performers.len(), 1);
        assert_eq!(f.tags, [Named { id: 9, name: "Night".into() }], "an entry without a number id is skipped");
        assert!(fields_of(ItemKind::Scene, &json!({ "id": "1", "studio": null })).unwrap().studio.is_none());
        assert!(has_exact(&f.tags, "  night "));
        assert!(!has_exact(&f.tags, "Nigh"));
    }

    #[test]
    fn a_typed_search_is_taken_once_by_its_own_page() {
        let _guard = nj_base::testlock::serial();
        set_query(Item::scene(3), Find::Link(Link::Tags), "nig".into());
        assert_eq!(take_query(Item::scene(3), Find::Link(Link::Performers)), None, "another page's");
        assert_eq!(take_query(Item::scene(3), Find::MarkerTag(0)), None, "a marker's search is another");
        assert_eq!(take_query(Item::scene(3), Find::Link(Link::Tags)).as_deref(), Some("nig"));
        assert_eq!(take_query(Item::scene(3), Find::Link(Link::Tags)), None, "once");
    }

    #[test]
    fn a_gallery_and_a_group_read_into_the_same_fields() {
        let gallery = json!({ "id": "2", "title": "", "photographer": "Ana", "files": [], "folder": { "path": "/media/Holiday Pics" } });
        let g = fields_of(ItemKind::Gallery, &gallery).unwrap();
        assert_eq!((g.item(), g.photographer.as_str(), g.name()), (Item::gallery(2), "Ana", "Holiday Pics"));
        let group = json!({ "id": "1", "name": "Road Trip", "aliases": "RT", "synopsis": "Three drives." });
        let r = fields_of(ItemKind::Group, &group).unwrap();
        assert_eq!((r.title.as_str(), r.aliases.as_str(), r.details.as_str()), ("Road Trip", "RT", "Three drives."));
        assert_eq!(TextField::Title.input_name(ItemKind::Group), "name");
        assert_eq!(TextField::Details.input_name(ItemKind::Group), "synopsis");
        assert_eq!(TextField::Details.input_name(ItemKind::Gallery), "details");
        assert!(TextField::of(ItemKind::Gallery).contains(&TextField::Photographer));
        assert!(!TextField::of(ItemKind::Group).contains(&TextField::Code));
    }

    #[test]
    fn performers_studios_and_tags_read_their_own_fields() {
        let p = fields_of(ItemKind::Performer, &json!({ "id": "3", "name": "Alex", "alias_list": ["Al", "Lex"], "birthdate": "1990-02-01",
            "height_cm": 172, "gender": "FEMALE", "favorite": true, "details": "Bio" })).unwrap();
        assert_eq!((p.title.as_str(), p.aliases.as_str(), p.date.as_str(), p.height.as_str()), ("Alex", "Al, Lex", "1990-02-01", "172"));
        assert_eq!((p.gender.as_deref(), p.favorite, p.details.as_str()), (Some("FEMALE"), true, "Bio"));
        let st = fields_of(ItemKind::Studio, &json!({ "id": "4", "name": "Acme", "aliases": [], "parent_studio": { "id": "1", "name": "Big" } })).unwrap();
        assert_eq!(st.studio.map(|s| s.name).as_deref(), Some("Big"), "a studio's studio is its parent");
        let t = fields_of(ItemKind::Tag, &json!({ "id": "5", "name": "Night", "aliases": ["Dark"], "description": "After sunset" })).unwrap();
        assert_eq!((t.aliases.as_str(), t.details.as_str()), ("Dark", "After sunset"));
        assert_eq!(TextField::Date.input_name(ItemKind::Performer), "birthdate");
        assert_eq!(TextField::Details.input_name(ItemKind::Tag), "description");
        assert_eq!(TextField::Title.input_name(ItemKind::Tag), "name");
        assert!(!ItemKind::Tag.rated() && ItemKind::Tag.favourable() && !ItemKind::Performer.has_studio());
    }

    #[test]
    fn times_read_and_print_as_a_player_shows_them() {
        assert_eq!(parse_time("90"), Some(90.0));
        assert_eq!(parse_time("1:30"), Some(90.0));
        assert_eq!(parse_time(" 1:02:03 "), Some(3723.0));
        assert_eq!(parse_time("0:07.5"), Some(7.5));
        assert_eq!(parse_time("125:00"), Some(7500.0), "minutes may run past an hour when they lead");
        for bad in ["", "1:60", "1:75:00", "a:10", "1::2", "-5", "1:2:3:4", "1:-2"] {
            assert_eq!(parse_time(bad), None, "{bad:?}");
        }
        assert_eq!(format_time(90.0), "1:30");
        assert_eq!(format_time(3723.4), "1:02:03");
        assert_eq!(format_time(5.0), "0:05");
        assert!(in_scene(59.0, 60.0) && !in_scene(60.0, 60.0) && in_scene(5000.0, 0.0));
    }

    #[test]
    fn markers_read_earliest_first_with_their_tag() {
        let scene = json!({ "id": "1", "files": [{ "basename": "a.mp4", "duration": 61.5 }], "scene_markers": [
            { "id": "2", "title": "Late", "seconds": 40.0, "primary_tag": { "id": "3", "name": "Night" } },
            { "id": "1", "title": "Early", "seconds": 5, "primary_tag": { "id": "4", "name": "Day" } } ] });
        let f = fields_of(ItemKind::Scene, &scene).unwrap();
        assert_eq!(f.duration, 61.5);
        assert_eq!(f.markers.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["Early", "Late"]);
        assert_eq!(f.markers[0].tag.name, "Day");
    }

    #[test]
    fn a_draft_needs_a_time_and_a_tag() {
        let _guard = nj_base::testlock::serial();
        start_draft(Item::scene(4));
        assert!(draft(Item::scene(5)).is_none(), "another scene's");
        edit_draft(Item::scene(4), |d| d.seconds = Some(3.0));
        assert!(!draft(Item::scene(4)).unwrap().ready());
        edit_draft(Item::scene(4), |d| d.tag = Some(Named { id: 1, name: "Night".into() }));
        assert!(draft(Item::scene(4)).unwrap().ready(), "an empty title is allowed");
    }

    #[test]
    fn scenes_galleries_and_groups_are_editable_but_a_marker_is_not() {
        use super::super::ids::{guid, Kind};
        let key = |kind, n| crate::jf::ids::rating_key(&guid(kind, n));
        assert_eq!(editable_of_key(&key(Kind::Scene, 9)), Some(Item::scene(9)));
        assert_eq!(editable_of_key(&key(Kind::Gallery, 9)), Some(Item::gallery(9)));
        assert_eq!(editable_of_key(&key(Kind::Marker, (9 << 24) | 1)), None);
        assert_eq!(editable_of_key(&key(Kind::Performer, 9)), Some(Item::performer(9)));
        let group = crate::jf::ids::rating_key(&super::super::ids::series_guid(super::super::ids::Source::Group(4)).unwrap());
        assert_eq!(editable_of_key(&group), Some(Item::group(4)), "a group's page");
        assert_eq!(editable_of_key("not-a-key"), None);
    }
}
