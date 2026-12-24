//! **Markers**: Stash's scene markers as a library of their own.
//!
//! A marker is a moment in a scene (a title or a tag, at a time). Here each one is an item that
//! plays its scene *from that moment*: it carries the marker's time as its resume point, so the
//! detail page's *Continue* and a card's play start there, and its picture is its scene's
//! screenshot (a marker's own exists only once Stash's *Generate* task has made it). Playing it reports progress for its scene ([`super::ids::scene_of`]), as playing
//! the scene itself would.
use super::convert::{self, number, text};
use super::gateway::{self, convert_rows, ok, status, Answer, Ctx, Request};
use super::graphql::GqlError;
use super::ids::{self, Kind};
use super::queries;
use serde_json::{json, Value};

/// A marker's display name: its title, else its primary tag's name.
fn label(m: &Value) -> String {
    text(m, "title").map(str::to_string)
        .or_else(|| m.get("primary_tag").and_then(|t| text(t, "name")).map(str::to_string))
        .unwrap_or_else(|| "Marker".into())
}

/// A marker as a playable item: its scene's item, renamed, pictured and started at the marker.
pub(super) fn marker(m: &Value, server_id: &str) -> Option<Value> {
    let scene = m.get("scene").filter(|s| s.is_object())?;
    let scene_id: u64 = text(scene, "id")?.parse().ok()?;
    let marker_id: u64 = text(m, "id")?.parse().ok()?;
    let id = ids::marker_guid(scene_id, marker_id)?;
    let mut item = convert::scene(scene, server_id)?;
    let at = number(m, "seconds").unwrap_or(0.0).max(0.0);
    let name = format!("{} · {}", label(m), convert::scene_title(scene));
    let obj = item.as_object_mut()?;
    obj.insert("Id".into(), json!(id));
    obj.insert("Name".into(), json!(name));
    obj.insert("SortName".into(), json!(name.to_lowercase()));
    obj.insert("ParentId".into(), json!(ids::guid(Kind::View, ids::MARKERS_VIEW)));
    if let Some(c) = text(m, "created_at") {
        obj.insert("DateCreated".into(), json!(c));
    }
    let mut tags: Vec<String> = m.get("primary_tag").and_then(|t| text(t, "name")).map(str::to_string).into_iter().collect();
    tags.extend(m.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(|t| text(t, "name")).map(str::to_string));
    tags.dedup();
    obj.insert("Genres".into(), json!(tags));
    obj.insert("Tags".into(), json!(tags));
    // The marker's moment is where it starts: a resume point at that time.
    let duration = convert::scene_duration(scene).unwrap_or(0.0);
    let mut user = json!({ "PlaybackPositionTicks": convert::ticks(at), "PlayCount": 0, "Played": false, "IsFavorite": false });
    if duration > 0.0 {
        user["PlayedPercentage"] = json!((at / duration * 100.0).clamp(0.0, 100.0));
    }
    obj.insert("UserData".into(), user);
    if let Some(sources) = obj.get_mut("MediaSources").and_then(Value::as_array_mut) {
        for s in sources {
            s["Id"] = json!(id);
        }
    }
    Some(item)
}

/// Stash's marker sort for Jellyfin's `SortBy` (markers sort by title, by their moment, or by when
/// they were made; Stash refuses anything else).
fn sort_of(req: &Request) -> (String, &'static str) {
    let first = req.list("sortby").into_iter().next().unwrap_or_default();
    let desc = req.param("sortorder").is_some_and(|o| o.eq_ignore_ascii_case("Descending"));
    let sort = match first.as_str() {
        "Random" => format!("random_{}", gateway::random_seed()),
        "SortName" | "Name" => "title".into(),
        // Where in its scene the marker is; the rest (dates, rating, plays) are the marker's age,
        // which is all a marker has of them.
        "Runtime" => "seconds".into(),
        _ => "created_at".into(),
    };
    (sort, if desc || first.is_empty() { "DESC" } else { "ASC" })
}

/// `GET /Items` under the *Markers* library: one page of markers, filtered by tag (the genre menu
/// names tags by id, the tag menu by name) and searched by title.
pub(super) fn listing(ctx: &Ctx<'_>, req: &Request, tags: Vec<String>) -> Answer {
    let (page, per_page, start, skip) = gateway::paging(req);
    let (sort, direction) = sort_of(req);
    let mut filter = json!({ "page": page, "per_page": per_page, "sort": sort, "direction": direction });
    if let Some(q) = req.param("searchterm") {
        filter["q"] = json!(q);
    }
    let mut marker_filter = json!({});
    if !tags.is_empty() {
        marker_filter["tags"] = json!({ "value": tags, "modifier": "INCLUDES", "depth": 0 });
    }
    let data = ctx.gql(&queries::find_markers(), json!({ "filter": filter, "scene_marker_filter": marker_filter }))?;
    let (rows, total) = convert_rows(&data["findSceneMarkers"], "scene_markers", |m| marker(m, &ctx.server_id));
    let rows = rows.into_iter().skip(skip).collect();
    Ok(ok(convert::query_result(rows, total, start)))
}

/// The newest markers, for the library's *Recently added* row.
pub(super) fn latest(ctx: &Ctx<'_>, limit: i64) -> Result<Vec<Value>, GqlError> {
    let filter = json!({ "page": 1, "per_page": limit, "sort": "created_at", "direction": "DESC" });
    let data = ctx.gql(&queries::find_markers(), json!({ "filter": filter }))?;
    Ok(convert_rows(&data["findSceneMarkers"], "scene_markers", |m| marker(m, &ctx.server_id)).0)
}

/// The markers named by these ids, in no particular order.
pub(super) fn by_ids(ctx: &Ctx<'_>, guids: &[&str]) -> Result<Vec<Value>, GqlError> {
    let wanted: Vec<String> = guids.iter().filter_map(|g| ids::marker_of(g)).map(|(_, m)| m.to_string()).collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let data = ctx.gql(&queries::find_markers(), json!({ "ids": wanted, "filter": { "per_page": -1 } }))?;
    Ok(convert_rows(&data["findSceneMarkers"], "scene_markers", |m| marker(m, &ctx.server_id)).0)
}

/// `GET /Items/{marker}`.
pub(super) fn item(ctx: &Ctx<'_>, guid: &str) -> Answer {
    Ok(by_ids(ctx, &[guid])?.into_iter().next().map(ok).unwrap_or_else(|| status(404)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_plays_its_scene_from_its_moment() {
        let m = json!({
            "id": "5", "title": "", "seconds": 30.0, "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
            "primary_tag": { "id": "2", "name": "Summit" }, "tags": [{ "id": "1", "name": "Nature" }],
            "scene": { "id": "4", "title": "Mountain Trail", "files": [{ "duration": 120.0, "video_codec": "h264", "audio_codec": "aac", "width": 640, "height": 360, "format": "mp4" }] },
        });
        let v = marker(&m, "srv").unwrap();
        assert_eq!(v["Id"], ids::marker_guid(4, 5).unwrap());
        assert_eq!(v["Name"], "Summit · Mountain Trail", "an untitled marker is named after its tag");
        assert_eq!(v["UserData"]["PlaybackPositionTicks"], convert::ticks(30.0));
        assert_eq!(v["MediaSources"][0]["Id"], v["Id"]);
        assert_eq!(v["Genres"], json!(["Summit", "Nature"]));
        let dto: crate::jf::models::BaseItemDto = serde_json::from_value(v).unwrap();
        assert_eq!(dto.kind, "Movie");
        assert_eq!(ids::scene_of(&dto.id).as_deref(), Some("4"));
    }
}
