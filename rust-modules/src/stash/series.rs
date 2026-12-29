//! **Things that hold scenes, shown as series.**
//!
//! A group, a performer, a studio, a tag and a saved filter each hold scenes in an order. The app
//! already has everything such a thing needs on its *series* page: Play (carry on where you left
//! off), Shuffle, an episode list, and playback that goes on to the next episode, with Previous
//! and Next in the player. So each of them is answered here as a Jellyfin `Series`
//! ([`ids::Source`]), its scenes as the series' `Episode`s, cut into `Season`s of
//! [`SEASON_SIZE`] so a long series never loads more than that at once.
//!
//! | Request                                    | Answered with                                     |
//! | ------------------------------------------ | ------------------------------------------------- |
//! | `/Items?ParentId={Groups, Performers…}`    | the groups, performers… as series ([`listing`])   |
//! | `/Items/{series}`, `/Items/{season}`…      | one series, season or episode ([`item`])          |
//! | `/Shows/{series}/Seasons`                  | its seasons                                       |
//! | `/Shows/{series}/Episodes?SeasonId=`       | one season's scenes, in the series' order         |
//! | `/Shows/{series}/Episodes?AdjacentTo=`     | a scene and the ones either side (Previous/Next)  |
//! | `/Shows/{series}/Episodes?SortBy=Random`   | a shuffle's draw                                  |
//! | `/Shows/NextUp?SeriesId=`                  | the scene Play starts: a resume point, else the   |
//! |                                            | first unwatched, else the first                   |
//!
//! The order of a series is the order its source's page has in Stash: a group's own running order,
//! a saved filter's sort, and newest first for a performer, a studio or a tag.
use super::convert::{self, number, text};
use super::gateway::{self, convert_rows, empty, ok, status, Answer, Ctx, Request};
use super::graphql::GqlError;
use super::ids::{self, Kind, Source, SEASON_SIZE};
use super::{queries, saved};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most scenes a shuffle draws. A shuffle is played a scene at a time, so a few hundred is
/// more than an evening, and it keeps the draw (one id per scene) small on a television.
const SHUFFLE_DRAW: i64 = 300;

/// The most scenes one unpaged episode request (a whole series at once) returns.
const WHOLE_SERIES_LIMIT: i64 = 200;

// ---- what a series holds --------------------------------------------------------------------

/// A source's scenes as Stash lists them: the scene filter that selects them and their order.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Contents {
    pub(super) filter: Value,
    pub(super) sort: String,
    pub(super) direction: &'static str,
}

impl Contents {
    /// Stash's `FindFilterType` for one page of these scenes.
    fn page(&self, page: i64, per_page: i64) -> Value {
        json!({ "page": page.max(1), "per_page": per_page, "sort": self.sort, "direction": self.direction })
    }
}

/// What `source` holds, and in which order.
pub(super) fn contents(ctx: &Ctx<'_>, source: Source) -> Result<Contents, GqlError> {
    let id = source.stash_id();
    let newest = |filter: Value| Contents { filter, sort: "date".into(), direction: "DESC" };
    Ok(match source {
        Source::Group(_) => Contents {
            filter: json!({ "groups": { "value": [id], "modifier": "INCLUDES" } }),
            sort: "group_scene_number".into(),
            direction: "ASC",
        },
        Source::Performer(_) => newest(json!({ "performers": { "value": [id], "modifier": "INCLUDES" } })),
        Source::Studio(_) => newest(json!({ "studios": { "value": [id], "modifier": "INCLUDES", "depth": 0 } })),
        Source::Tag(_) => newest(json!({ "tags": { "value": [id], "modifier": "INCLUDES", "depth": 0 } })),
        Source::SavedFilter(_) => saved::contents(ctx, &id)?,
    })
}

/// How many scenes `contents` holds.
fn count(ctx: &Ctx<'_>, contents: &Contents) -> Result<i64, GqlError> {
    let data = ctx.gql(queries::SCENE_IDS, json!({ "filter": contents.page(1, 0), "scene_filter": contents.filter }))?;
    Ok(data["findScenes"]["count"].as_i64().unwrap_or(0))
}

/// How many seasons `scenes` scenes make.
pub(super) fn seasons_for(scenes: i64) -> i64 {
    (scenes.max(0) + SEASON_SIZE as i64 - 1) / SEASON_SIZE as i64
}

/// The name of season `number` of a series of `scenes` scenes: the range of scenes it holds
/// (`1–100`, `101–163`), which needs no translation.
pub(super) fn season_name(number: i64, scenes: i64) -> String {
    let first = (number - 1) * SEASON_SIZE as i64 + 1;
    let last = (number * SEASON_SIZE as i64).min(scenes.max(first));
    format!("{first}–{last}")
}

// ---- where a scene sits ---------------------------------------------------------------------

/// The ids of a source's scenes in its order, kept for a short while: Previous/Next and the
/// episode page both need to know where a scene sits, and asking for every id each time would be
/// a waste. A handful of series are kept; a new answer replaces the oldest.
struct Order {
    source: Source,
    server: String,
    at: Instant,
    ids: Arc<Vec<u64>>,
}

static ORDERS: Mutex<Vec<Order>> = Mutex::new(Vec::new());

/// How long a series' order is trusted before it is read again.
const ORDER_FRESH: Duration = Duration::from_secs(120);
/// How many series' orders are kept.
const ORDERS_KEPT: usize = 4;

/// Every scene id of `source`, in its order.
fn order(ctx: &Ctx<'_>, source: Source, contents: &Contents) -> Result<Arc<Vec<u64>>, GqlError> {
    {
        let kept = ORDERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(o) = kept.iter().find(|o| o.source == source && o.server == ctx.server_id && o.at.elapsed() < ORDER_FRESH) {
            return Ok(o.ids.clone());
        }
    }
    let data = ctx.gql(queries::SCENE_IDS, json!({ "filter": contents.page(1, -1), "scene_filter": contents.filter }))?;
    let found: Vec<u64> = data["findScenes"]["scenes"].as_array().into_iter().flatten()
        .filter_map(|s| text(s, "id")?.parse().ok()).collect();
    let found = Arc::new(found);
    let mut kept = ORDERS.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|o| o.source != source || o.server != ctx.server_id);
    if kept.len() >= ORDERS_KEPT {
        kept.remove(0);
    }
    kept.push(Order { source, server: ctx.server_id.clone(), at: Instant::now(), ids: found.clone() });
    Ok(found)
}

/// Forget every kept order: a scene was marked watched or unwatched, which moves a saved filter's
/// members and Play's starting point.
pub(super) fn forget_orders() {
    ORDERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

// ---- the series, season and episode items ---------------------------------------------------

/// The view a source's series is listed under.
fn view_of(source: Source) -> u64 {
    match source {
        Source::Group(_) => ids::GROUPS_VIEW,
        Source::Performer(_) => ids::PERFORMERS_VIEW,
        Source::Studio(_) => ids::STUDIOS_VIEW,
        Source::Tag(_) => ids::TAGS_VIEW,
        Source::SavedFilter(_) => ids::SAVED_VIEW,
    }
}

/// A source as a `Series`, from the Stash object its listing query returned (a group, performer,
/// studio or tag with its usual fields, or a saved filter with `scene_count` filled in).
pub(super) fn series(source: Source, v: &Value, server_id: &str) -> Option<Value> {
    let id = ids::series_guid(source)?;
    let mut name = text(v, "name")?.to_string();
    if let Some(d) = text(v, "disambiguation") {
        name = format!("{name} ({d})");
    }
    let scenes = number(v, "scene_count").unwrap_or(0.0) as i64;
    let mut item = json!({
        "Id": id, "Name": name, "SortName": name.to_lowercase(), "ServerId": server_id,
        "Type": "Series", "IsFolder": true, "MediaType": "Video", "Status": "Ended",
        "ParentId": ids::guid(Kind::View, view_of(source)),
        "ChildCount": seasons_for(scenes), "RecursiveItemCount": scenes,
        "UserData": { "IsFavorite": v.get("favorite").and_then(Value::as_bool).unwrap_or(false), "Played": false },
    });
    let obj = item.as_object_mut()?;
    let overview = ["synopsis", "details", "description"].iter().find_map(|f| text(v, f));
    if let Some(o) = overview {
        obj.insert("Overview".into(), json!(o));
    }
    let picture = match source {
        Source::Group(_) => text(v, "front_image_path"),
        Source::SavedFilter(_) => None,
        _ => text(v, "image_path"),
    };
    if convert::has_own_image(picture) {
        let tag = convert::image_tag(v);
        obj.insert("ImageTags".into(), json!({ "Primary": tag }));
        let backdrop = matches!(source, Source::Group(_)).then(|| text(v, "back_image_path")).flatten();
        if convert::has_own_image(backdrop) || !matches!(source, Source::Group(_)) {
            obj.insert("BackdropImageTags".into(), json!([tag]));
        }
    }
    if let Some(day) = text(v, "date").or_else(|| text(v, "birthdate")) {
        convert::insert_day(obj, day);
    }
    if let Some(c) = text(v, "created_at") {
        obj.insert("DateCreated".into(), json!(c));
    }
    if let Some(r) = number(v, "rating100") {
        obj.insert("CommunityRating".into(), json!((r / 10.0 * 10.0).round() / 10.0));
    }
    let studio = v.get("studio").or_else(|| v.get("parent_studio")).filter(|s| s.is_object());
    if let Some((sname, sid)) = studio.and_then(|s| Some((text(s, "name")?, ids::guid_of_str(Kind::Studio, text(s, "id")?)?))) {
        obj.insert("Studios".into(), json!([{ "Name": sname, "Id": sid }]));
    }
    Some(item)
}

/// Season `number` of `series_item` (which holds `scenes` scenes).
fn season(source: Source, number: i64, scenes: i64, series_item: &Value, server_id: &str) -> Option<Value> {
    let id = ids::season_guid(source, number as u64)?;
    let in_season = (scenes - (number - 1) * SEASON_SIZE as i64).clamp(0, SEASON_SIZE as i64);
    let mut item = json!({
        "Id": id, "Name": season_name(number, scenes), "ServerId": server_id,
        "Type": "Season", "IsFolder": true, "IndexNumber": number,
        "SeriesId": series_item["Id"], "SeriesName": series_item["Name"], "ParentId": series_item["Id"],
        "ChildCount": in_season, "RecursiveItemCount": in_season,
        "UserData": { "Played": false, "IsFavorite": false },
    });
    if let Some(tag) = series_item["ImageTags"]["Primary"].as_str() {
        item["ImageTags"] = json!({ "Primary": tag });
        item["SeriesPrimaryImageTag"] = json!(tag);
    }
    Some(item)
}

/// A scene as episode `position` (0-based, in the series' order) of `series_item`.
fn episode(source: Source, scene: &Value, position: i64, scenes: i64, series_item: &Value, server_id: &str) -> Option<Value> {
    let scene_id: u64 = text(scene, "id")?.parse().ok()?;
    let id = ids::episode_guid(source, scene_id)?;
    let mut item = convert::scene(scene, server_id)?;
    let number = position / SEASON_SIZE as i64 + 1;
    let season_id = ids::season_guid(source, number as u64)?;
    let obj = item.as_object_mut()?;
    obj.insert("Id".into(), json!(id));
    obj.insert("Type".into(), json!("Episode"));
    obj.insert("SeriesId".into(), series_item["Id"].clone());
    obj.insert("SeriesName".into(), series_item["Name"].clone());
    obj.insert("SeasonId".into(), json!(season_id));
    obj.insert("SeasonName".into(), json!(season_name(number, scenes)));
    obj.insert("ParentId".into(), json!(season_id));
    obj.insert("IndexNumber".into(), json!(position + 1));
    obj.insert("ParentIndexNumber".into(), json!(number));
    if let Some(tag) = series_item["ImageTags"]["Primary"].as_str() {
        obj.insert("SeriesPrimaryImageTag".into(), json!(tag));
    }
    if let Some(sources) = obj.get_mut("MediaSources").and_then(Value::as_array_mut) {
        for s in sources {
            s["Id"] = json!(id);
        }
    }
    Some(item)
}

/// The Stash object behind a source, with the fields [`series`] reads: one query by id.
fn source_object(ctx: &Ctx<'_>, source: Source) -> Result<Option<Value>, GqlError> {
    let id = source.stash_id();
    let one = json!({ "ids": [id], "filter": { "per_page": 1 } });
    let first = |data: Value, field: &str, list: &str| data[field][list].get(0).cloned();
    Ok(match source {
        Source::Group(_) => first(ctx.gql(&queries::find_groups(), one)?, "findGroups", "groups"),
        Source::Performer(_) => first(ctx.gql(&queries::find_performers(), one)?, "findPerformers", "performers"),
        Source::Studio(_) => first(ctx.gql(&queries::find_studios(), one)?, "findStudios", "studios"),
        Source::Tag(_) => first(ctx.gql(&queries::find_tags(), one)?, "findTags", "tags"),
        Source::SavedFilter(_) => saved::object(ctx, &id)?,
    })
}

/// A source's series item, its contents and how many scenes it holds: what every series, season
/// and episode answer starts from.
struct Opened {
    item: Value,
    contents: Contents,
    scenes: i64,
}

fn open(ctx: &Ctx<'_>, source: Source) -> Result<Option<Opened>, GqlError> {
    let Some(object) = source_object(ctx, source)? else { return Ok(None) };
    let contents = contents(ctx, source)?;
    let mut object = object;
    // A saved filter's scene count is not a field of it, and a performer's or studio's
    // `scene_count` can disagree with what its page lists (a studio's counts its own scenes,
    // the page here lists those too): the listing's own count is the one the seasons are cut by.
    let scenes = count(ctx, &contents)?;
    object["scene_count"] = json!(scenes);
    let Some(item) = series(source, &object, &ctx.server_id) else { return Ok(None) };
    Ok(Some(Opened { item, contents, scenes }))
}

// ---- requests -------------------------------------------------------------------------------

/// `GET /Items/{id}` for a series, season or episode id.
pub(super) fn item(ctx: &Ctx<'_>, guid: &str) -> Answer {
    if let Some(source) = ids::series_of(guid) {
        let Some(mut o) = open(ctx, source)? else { return Ok(status(404)) };
        let mut unwatched = o.contents.clone();
        unwatched.filter["play_count"] = json!({ "value": 0, "modifier": "EQUALS" });
        o.item["UserData"]["UnplayedItemCount"] = json!(count(ctx, &unwatched)?);
        o.item["UserData"]["Played"] = json!(o.item["UserData"]["UnplayedItemCount"] == json!(0) && o.scenes > 0);
        return Ok(ok(o.item));
    }
    if let Some((source, number)) = ids::season_of(guid) {
        let Some(o) = open(ctx, source)? else { return Ok(status(404)) };
        if number == 0 || number as i64 > seasons_for(o.scenes) {
            return Ok(status(404));
        }
        return Ok(season(source, number as i64, o.scenes, &o.item, &ctx.server_id).map(ok).unwrap_or_else(|| status(404)));
    }
    if let Some((source, scene)) = ids::episode_of(guid) {
        return Ok(episodes_by_id(ctx, source, &[scene])?.into_iter().next().map(ok).unwrap_or_else(|| status(404)));
    }
    Ok(status(404))
}

/// The episodes of `source` for these scene ids, in the order asked, each at its place in the
/// series. A scene that is no longer in the series is left out.
pub(super) fn episodes_by_id(ctx: &Ctx<'_>, source: Source, scenes: &[u64]) -> Result<Vec<Value>, GqlError> {
    let Some(o) = open(ctx, source)? else { return Ok(Vec::new()) };
    let order = order(ctx, source, &o.contents)?;
    let asked: Vec<String> = scenes.iter().map(u64::to_string).collect();
    let data = ctx.gql(&queries::find_scenes(), json!({ "ids": asked, "filter": { "per_page": -1 } }))?;
    let rows = data["findScenes"]["scenes"].as_array().cloned().unwrap_or_default();
    Ok(scenes.iter().filter_map(|want| {
        let position = order.iter().position(|id| id == want)? as i64;
        let row = rows.iter().find(|r| text(r, "id") == Some(want.to_string().as_str()))?;
        episode(source, row, position, o.scenes, &o.item, &ctx.server_id)
    }).collect())
}

/// `GET /Shows/{series}/Seasons`.
pub(super) fn seasons(ctx: &Ctx<'_>, guid: &str) -> Answer {
    let Some(source) = ids::series_of(guid) else { return Ok(ok(empty())) };
    let Some(o) = open(ctx, source)? else { return Ok(status(404)) };
    let rows: Vec<Value> = (1..=seasons_for(o.scenes))
        .filter_map(|n| season(source, n, o.scenes, &o.item, &ctx.server_id)).collect();
    let n = rows.len() as i64;
    Ok(ok(convert::query_result(rows, n, 0)))
}

/// `GET /Shows/{series}/Episodes`: one season (`SeasonId`), a scene and its neighbours
/// (`AdjacentTo`), a shuffle's draw (`SortBy=Random`), or a run of the whole series.
pub(super) fn episodes(ctx: &Ctx<'_>, req: &Request, guid: &str) -> Answer {
    let Some(source) = ids::series_of(guid) else { return Ok(ok(empty())) };
    let random = req.list("sortby").iter().any(|s| s.eq_ignore_ascii_case("Random"));
    if random {
        return shuffle_draw(ctx, source, guid, req);
    }
    let Some(o) = open(ctx, source)? else { return Ok(status(404)) };
    if let Some(adjacent) = req.param("adjacentto").and_then(ids::episode_of).filter(|(s, _)| *s == source) {
        let order = order(ctx, source, &o.contents)?;
        let Some(at) = order.iter().position(|id| *id == adjacent.1) else { return Ok(ok(empty())) };
        let near: Vec<u64> = order[at.saturating_sub(1)..(at + 2).min(order.len())].to_vec();
        let rows = episodes_by_id(ctx, source, &near)?;
        let n = rows.len() as i64;
        return Ok(ok(convert::query_result(rows, n, 0)));
    }
    let (first, limit) = match req.param("seasonid").and_then(ids::season_of) {
        Some((s, number)) if s == source && number > 0 => ((number as i64 - 1) * SEASON_SIZE as i64, SEASON_SIZE as i64),
        Some(_) => return Ok(ok(empty())),
        None => (
            req.int("startindex").unwrap_or(0).max(0),
            req.int("limit").unwrap_or(WHOLE_SERIES_LIMIT).clamp(1, WHOLE_SERIES_LIMIT),
        ),
    };
    let rows = run(ctx, source, &o, first, limit)?;
    Ok(ok(convert::query_result(rows, o.scenes, first)))
}

/// The episodes at positions `first..first + limit` of an opened series.
fn run(ctx: &Ctx<'_>, source: Source, o: &Opened, first: i64, limit: i64) -> Result<Vec<Value>, GqlError> {
    // Stash pages by page number: a run that does not start on a page boundary is read as one
    // longer first page with its front dropped (as `gateway::paging` does for listings).
    let (page, per_page, skip) = if first % limit == 0 { (first / limit + 1, limit, 0) } else { (1, first + limit, first) };
    let data = ctx.gql(&queries::find_scenes(), json!({ "filter": o.contents.page(page, per_page), "scene_filter": o.contents.filter }))?;
    let rows = data["findScenes"]["scenes"].as_array().cloned().unwrap_or_default();
    Ok(rows.iter().enumerate().skip(skip as usize)
        .filter_map(|(i, s)| episode(source, s, (page - 1) * per_page + i as i64, o.scenes, &o.item, &ctx.server_id))
        .collect())
}

/// A shuffle's draw: up to [`SHUFFLE_DRAW`] of the series' scenes in a random order, as bare
/// episode ids (the draw is only an order; each scene is read in full when it plays).
fn shuffle_draw(ctx: &Ctx<'_>, source: Source, series_guid: &str, req: &Request) -> Answer {
    let contents = contents(ctx, source)?;
    let limit = req.int("limit").unwrap_or(SHUFFLE_DRAW).clamp(1, SHUFFLE_DRAW);
    let filter = json!({ "page": 1, "per_page": limit, "sort": format!("random_{}", gateway::random_seed()) });
    let data = ctx.gql(queries::SCENE_IDS, json!({ "filter": filter, "scene_filter": contents.filter }))?;
    let rows: Vec<Value> = data["findScenes"]["scenes"].as_array().into_iter().flatten()
        .filter_map(|s| ids::episode_guid(source, text(s, "id")?.parse().ok()?))
        .map(|id| json!({ "Id": id, "Type": "Episode", "SeriesId": series_guid, "IsFolder": false }))
        .collect();
    let n = rows.len() as i64;
    Ok(ok(convert::query_result(rows, n, 0)))
}

/// `GET /Shows/NextUp`: for one series (`SeriesId`), the scene its Play button starts — the first
/// with a resume point, else the first not yet watched, else the first — in the series' order.
/// Without a series there is nothing to carry on with (Stash has no "next" across the library).
pub(super) fn next_up(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let Some(source) = req.param("seriesid").and_then(ids::series_of) else { return Ok(ok(empty())) };
    let Some(o) = open(ctx, source)? else { return Ok(ok(empty())) };
    let mut pick = None;
    for extra in [json!({ "resume_time": { "value": 0, "modifier": "GREATER_THAN" } }), json!({ "play_count": { "value": 0, "modifier": "EQUALS" } }), json!({})] {
        let mut filter = o.contents.filter.clone();
        if let (Some(f), Some(e)) = (filter.as_object_mut(), extra.as_object()) {
            f.extend(e.clone());
        }
        let data = ctx.gql(queries::SCENE_IDS, json!({ "filter": o.contents.page(1, 1), "scene_filter": filter }))?;
        if let Some(id) = data["findScenes"]["scenes"].get(0).and_then(|s| text(s, "id")?.parse::<u64>().ok()) {
            pick = Some(id);
            break;
        }
    }
    let rows = match pick {
        Some(id) => episodes_by_id(ctx, source, &[id])?,
        None => Vec::new(),
    };
    let n = rows.len() as i64;
    Ok(ok(convert::query_result(rows, n, 0)))
}

/// The series' seasons, or a season's episodes, for `/Items?ParentId={series or season}`.
pub(super) fn children(ctx: &Ctx<'_>, req: &Request, parent: &str) -> Option<Answer> {
    if ids::series_of(parent).is_some() {
        return Some(seasons(ctx, parent));
    }
    let (source, _) = ids::season_of(parent)?;
    let series = ids::series_guid(source)?;
    let mut season_req = Request::parse(&format!("/Shows/{series}/Episodes?SeasonId={parent}"), req.method, None);
    season_req.params.extend(req.params.iter().filter(|(k, _)| k.as_str() != "parentid").map(|(k, v)| (k.clone(), v.clone())));
    Some(episodes(ctx, &season_req, &series))
}

/// Marks every scene of a series (or one season of it) watched or unwatched; up to
/// [`WHOLE_SERIES_LIMIT`] scenes, which covers a season and any series short enough to mean it.
pub(super) fn scenes_of_folder(ctx: &Ctx<'_>, guid: &str) -> Result<Option<Vec<String>>, GqlError> {
    let (source, range) = match (ids::series_of(guid), ids::season_of(guid)) {
        (Some(s), _) => (s, (0, WHOLE_SERIES_LIMIT)),
        (_, Some((s, n))) if n > 0 => (s, ((n as i64 - 1) * SEASON_SIZE as i64, SEASON_SIZE as i64)),
        _ => return Ok(None),
    };
    let contents = contents(ctx, source)?;
    let order = order(ctx, source, &contents)?;
    let (from, len) = (range.0.max(0) as usize, range.1.max(0) as usize);
    Ok(Some(order.iter().skip(from).take(len).map(u64::to_string).collect()))
}

// ---- listings of sources --------------------------------------------------------------------

/// Which kind of source a library view lists.
pub(super) fn kind_of_view(view: u64) -> Option<Kind> {
    Some(match view {
        ids::GROUPS_VIEW => Kind::Group,
        ids::PERFORMERS_VIEW => Kind::Performer,
        ids::STUDIOS_VIEW => Kind::Studio,
        ids::TAGS_VIEW => Kind::Tag,
        ids::SAVED_VIEW => Kind::SavedFilter,
        _ => return None,
    })
}

/// The GraphQL query, its object filter's name, and the answer's field and list for a kind of
/// source.
fn listing_query(kind: Kind) -> Option<(String, &'static str, &'static str, &'static str)> {
    Some(match kind {
        Kind::Group => (queries::find_groups(), "group_filter", "findGroups", "groups"),
        Kind::Performer => (queries::find_performers(), "performer_filter", "findPerformers", "performers"),
        Kind::Studio => (queries::find_studios(), "studio_filter", "findStudios", "studios"),
        Kind::Tag => (queries::find_tags(), "tag_filter", "findTags", "tags"),
        _ => return None,
    })
}

/// The object filter that keeps only sources holding something to play, and whether this server
/// can apply it. `scene_count` is a filter on every kind in current Stash, but older servers lack
/// it for some (Stash v0.30 has none on groups, and refuses the whole query over it); there the
/// filter is left out and [`playable_rows`] drops the empty sources from the answer instead.
fn playable_filter(ctx: &Ctx<'_>, filter_name: &str) -> (Value, bool) {
    let type_name = match filter_name {
        "group_filter" => "GroupFilterType",
        "performer_filter" => "PerformerFilterType",
        "studio_filter" => "StudioFilterType",
        "tag_filter" => "TagFilterType",
        _ => return (json!({}), false),
    };
    if filter_has_field(ctx, type_name, "scene_count") {
        (json!({ "scene_count": { "value": 0, "modifier": "GREATER_THAN" } }), true)
    } else {
        (json!({}), false)
    }
}

/// Whether this server's input type `type_name` has the field `field`, from its schema. Asked once
/// per server and type, then remembered for the life of the app (a server's schema changes only
/// when it is upgraded, which restarts it — and a wrong guess here costs only an empty row).
/// A schema that cannot be read is taken to have the field: that is every current Stash.
fn filter_has_field(ctx: &Ctx<'_>, type_name: &str, field: &str) -> bool {
    static KNOWN: Mutex<Vec<(String, String, bool)>> = Mutex::new(Vec::new());
    let server = ctx.client.origin().server_url();
    let key = format!("{type_name}.{field}");
    if let Some(&(_, _, has)) = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(s, k, _)| *s == server && *k == key) {
        return has;
    }
    let has = match ctx.gql("query F($n: String!) { __type(name: $n) { inputFields { name } } }", json!({ "n": type_name })) {
        Ok(data) => data["__type"]["inputFields"].as_array()
            .is_none_or(|fields| fields.iter().any(|f| f["name"] == field)),
        Err(_) => true,
    };
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).push((server, key, has));
    has
}

/// `rows` without the sources that hold no scenes, when the server could not filter them out
/// itself (`filtered` false; see [`playable_filter`]).
fn playable_rows(rows: &Value, filtered: bool) -> Value {
    if filtered {
        return rows.clone();
    }
    Value::Array(rows.as_array().into_iter().flatten()
        .filter(|v| number(v, "scene_count").is_none_or(|n| n > 0.0))
        .cloned().collect())
}

/// Stash's sort for a listing of sources of `kind`, from Jellyfin's `SortBy` (first field) and
/// `SortOrder`. Stash refuses a sort a kind does not have (a tag has no rating), so each menu entry
/// maps to the nearest one that kind has: its own date, else when it was added; its rating, else
/// how many scenes it holds.
pub(super) fn source_sort(req: &Request, kind: Kind) -> (String, &'static str) {
    let first = req.list("sortby").into_iter().next().unwrap_or_default();
    let desc = req.param("sortorder").is_some_and(|o| o.eq_ignore_ascii_case("Descending"));
    let rated = matches!(kind, Kind::Group | Kind::Performer | Kind::Studio);
    let sort = match first.as_str() {
        "Random" => format!("random_{}", gateway::random_seed()),
        "DateCreated" | "DateLastContentAdded" => "created_at".into(),
        "PremiereDate" | "ProductionYear" => match kind {
            Kind::Group => "date".into(),
            Kind::Performer => "birthdate".into(),
            _ => "created_at".into(),
        },
        "CommunityRating" | "CriticRating" if rated => "rating".into(),
        "CommunityRating" | "CriticRating" | "ChildCount" | "RecursiveItemCount" => "scenes_count".into(),
        "DatePlayed" if kind == Kind::Performer => "last_played_at".into(),
        "Runtime" if kind == Kind::Group => "duration".into(),
        "Runtime" => "scenes_count".into(),
        _ => "name".into(),
    };
    (sort, if desc { "DESC" } else { "ASC" })
}

/// `GET /Items` under a library of sources (`ParentId` = the Groups, Performers, Studios, Tags or
/// Saved filters view): one page of them as series, with search, the letter strip and the sort.
pub(super) fn listing(ctx: &Ctx<'_>, req: &Request, kind: Kind) -> Answer {
    if kind == Kind::SavedFilter {
        return saved::listing(ctx, req);
    }
    let Some((query, filter_name, field, list)) = listing_query(kind) else { return Ok(ok(empty())) };
    let (page, per_page, start, skip) = gateway::paging(req);
    let (sort, direction) = source_sort(req, kind);
    let mut filter = json!({ "page": page, "per_page": per_page, "sort": sort, "direction": direction });
    if let Some(q) = req.param("searchterm") {
        filter["q"] = json!(q);
    }
    let mut object_filter = json!({});
    if let Some(regex) = gateway::title_regex(req) {
        object_filter["name"] = json!({ "value": regex, "modifier": "MATCHES_REGEX" });
    }
    if req.list("filters").iter().any(|f| f == "IsFavorite") && kind == Kind::Performer {
        object_filter["filter_favorites"] = json!(true);
    }
    // Only sources that hold something to play (on the server where it can; see `playable_filter`).
    let (playable, filtered) = playable_filter(ctx, filter_name);
    if let Some(map) = playable.as_object() {
        for (k, v) in map {
            object_filter[k] = v.clone();
        }
    }
    let mut data = ctx.gql(&query, json!({ "filter": filter, filter_name: object_filter }))?;
    // An older server lists empty sources too: they are dropped from the page, though its total
    // still counts them, so a page can come up short of `per_page`.
    data[field][list] = playable_rows(&data[field][list], filtered);
    let (rows, total) = convert_rows(&data[field], list, |v| {
        let n: u64 = text(v, "id")?.parse().ok()?;
        series(Source::of(kind, n)?, v, &ctx.server_id)
    });
    let rows = rows.into_iter().skip(skip).collect();
    Ok(ok(convert::query_result(rows, total, start)))
}

/// The newest sources of a library, for its *Recently added* row.
pub(super) fn latest(ctx: &Ctx<'_>, kind: Kind, limit: i64) -> Result<Vec<Value>, GqlError> {
    let Some((query, filter_name, field, list)) = listing_query(kind) else { return Ok(Vec::new()) };
    let filter = json!({ "page": 1, "per_page": limit, "sort": "created_at", "direction": "DESC" });
    let (object_filter, filtered) = playable_filter(ctx, filter_name);
    let mut data = ctx.gql(&query, json!({ "filter": filter, filter_name: object_filter }))?;
    data[field][list] = playable_rows(&data[field][list], filtered);
    Ok(convert_rows(&data[field], list, |v| series(Source::of(kind, text(v, "id")?.parse().ok()?)?, v, &ctx.server_id)).0)
}

/// Series named like `q`, for search: groups, studios, tags and saved filters (performers are
/// found by the people search). Up to `limit` of each kind.
pub(super) fn search(ctx: &Ctx<'_>, q: &str, limit: i64) -> Result<Vec<Value>, GqlError> {
    let mut found = Vec::new();
    for kind in [Kind::Group, Kind::Studio, Kind::Tag] {
        let Some((query, filter_name, field, list)) = listing_query(kind) else { continue };
        let filter = json!({ "page": 1, "per_page": limit, "q": q, "sort": "name", "direction": "ASC" });
        let (object_filter, filtered) = playable_filter(ctx, filter_name);
        let mut data = ctx.gql(&query, json!({ "filter": filter, filter_name: object_filter }))?;
        data[field][list] = playable_rows(&data[field][list], filtered);
        found.extend(convert_rows(&data[field], list, |v| series(Source::of(kind, text(v, "id")?.parse().ok()?)?, v, &ctx.server_id)).0);
    }
    found.extend(saved::search(ctx, q, limit)?);
    Ok(found)
}

/// The favourite studios and tags, as series, for the *Favourites* page (favourite performers are
/// its people row; groups and scenes have no favourite in Stash).
pub(super) fn favourites(ctx: &Ctx<'_>, limit: i64) -> Result<Vec<Value>, GqlError> {
    let mut found = Vec::new();
    for kind in [Kind::Studio, Kind::Tag] {
        let Some((query, filter_name, field, list)) = listing_query(kind) else { continue };
        let filter = json!({ "page": 1, "per_page": limit, "sort": "name", "direction": "ASC" });
        let data = ctx.gql(&query, json!({ "filter": filter, filter_name: { "favorite": true } }))?;
        found.extend(convert_rows(&data[field], list, |v| series(Source::of(kind, text(v, "id")?.parse().ok()?)?, v, &ctx.server_id)).0);
    }
    Ok(found)
}

/// A performer's own series ("all of their scenes"), first on their page.
pub(super) fn performer_series(ctx: &Ctx<'_>, performer: u64) -> Result<Option<Value>, GqlError> {
    Ok(open(ctx, Source::Performer(performer))?.map(|o| o.item))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a server that cannot filter by `scene_count` (groups on Stash v0.30), the empty sources
    /// are dropped from the answer; where the server filtered, the answer is kept as it came.
    #[test]
    fn empty_sources_are_dropped_when_the_server_could_not_filter_them() {
        let rows = json!([{ "id": "1", "scene_count": 3 }, { "id": "2", "scene_count": 0 }, { "id": "3" }]);
        let ids = |v: Value| v.as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(playable_rows(&rows, false)), ["1", "3"], "a row without a count is kept");
        assert_eq!(ids(playable_rows(&rows, true)), ["1", "2", "3"]);
    }

    #[test]
    fn every_sort_menu_entry_is_one_the_kind_has() {
        let sort = |q: &str, kind: Kind| source_sort(&Request::parse(&format!("/Items?{q}"), crate::http::Method::Get, None), kind).0;
        assert_eq!(sort("SortBy=CommunityRating", Kind::Tag), "scenes_count", "a tag has no rating");
        assert_eq!(sort("SortBy=CommunityRating", Kind::Studio), "rating");
        assert_eq!(sort("SortBy=PremiereDate", Kind::Group), "date");
        assert_eq!(sort("SortBy=PremiereDate", Kind::Performer), "birthdate");
        assert_eq!(sort("SortBy=PremiereDate", Kind::Tag), "created_at");
        assert_eq!(sort("SortBy=Runtime", Kind::Group), "duration");
        assert_eq!(sort("SortBy=DatePlayed", Kind::Studio), "name");
        assert_eq!(sort("SortBy=SortName", Kind::Tag), "name");
    }

    #[test]
    fn a_series_is_cut_into_seasons_of_season_size() {
        assert_eq!(seasons_for(0), 0);
        assert_eq!(seasons_for(1), 1);
        assert_eq!(seasons_for(100), 1);
        assert_eq!(seasons_for(101), 2);
        assert_eq!(season_name(1, 37), "1–37");
        assert_eq!(season_name(2, 163), "101–163");
        assert_eq!(season_name(1, 250), "1–100");
    }

    #[test]
    fn a_source_becomes_a_series_with_its_counts_and_picture() {
        let tag = json!({ "id": "8", "name": "Outdoor", "description": "Out in the open.", "image_path": "http://x/tag/8/image",
            "scene_count": 150, "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z" });
        let v = series(Source::Tag(8), &tag, "srv").unwrap();
        assert_eq!(v["Type"], "Series");
        assert_eq!(v["Id"], ids::series_guid(Source::Tag(8)).unwrap());
        assert_eq!(v["ChildCount"], 2, "150 scenes are two seasons");
        assert_eq!(v["RecursiveItemCount"], 150);
        assert_eq!(v["Overview"], "Out in the open.");
        assert!(v["ImageTags"]["Primary"].is_string());
        let dto: crate::jf::models::BaseItemDto = serde_json::from_value(v).unwrap();
        assert_eq!(dto.kind, "Series");
        let bare = json!({ "id": "9", "name": "No picture", "image_path": "http://x/tag/9/image?default=true", "scene_count": 3 });
        assert!(series(Source::Tag(9), &bare, "srv").unwrap()["ImageTags"].is_null(), "Stash's placeholder is not a picture");
    }

    #[test]
    fn a_scene_becomes_an_episode_at_its_place() {
        let tag = json!({ "id": "8", "name": "Outdoor", "scene_count": 150 });
        let series_item = series(Source::Tag(8), &tag, "srv").unwrap();
        let scene = json!({ "id": "42", "title": "Ridge", "files": [{ "duration": 60.0, "video_codec": "h264", "audio_codec": "aac", "width": 1920, "height": 1080, "format": "mp4" }] });
        let e = episode(Source::Tag(8), &scene, 120, 150, &series_item, "srv").unwrap();
        assert_eq!(e["Type"], "Episode");
        assert_eq!(e["Id"], ids::episode_guid(Source::Tag(8), 42).unwrap());
        assert_eq!(e["IndexNumber"], 121);
        assert_eq!(e["ParentIndexNumber"], 2, "position 120 is in the second season");
        assert_eq!(e["SeasonId"], ids::season_guid(Source::Tag(8), 2).unwrap());
        assert_eq!(e["SeriesId"], series_item["Id"]);
        assert_eq!(e["MediaSources"][0]["Id"], e["Id"], "the episode's source is the episode");
        let dto: crate::jf::models::BaseItemDto = serde_json::from_value(e).unwrap();
        assert_eq!(dto.kind, "Episode");
    }
}
