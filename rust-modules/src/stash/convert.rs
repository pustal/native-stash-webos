//! Stash objects → the Jellyfin-shaped JSON the rest of the app reads (`jf::models`).
//!
//! Every function takes the object exactly as a [`super::queries`] fragment asks for it and
//! returns a value that deserializes into `BaseItemDto` (or the DTO named on the function). Absent
//! fields stay absent rather than being sent empty: the models default every field, and an empty
//! string where a date or a number belongs would be a wrong value, not a missing one.
use super::ids::{self, Kind};
use serde_json::{json, Map, Value};

/// 100 ns ticks per second, Jellyfin's time unit.
pub(crate) const TICKS_PER_SECOND: f64 = 10_000_000.0;

/// Seconds → ticks.
pub(crate) fn ticks(seconds: f64) -> i64 {
    (seconds.max(0.0) * TICKS_PER_SECOND).round() as i64
}

/// Ticks → seconds.
pub(crate) fn seconds(ticks: i64) -> f64 {
    ticks.max(0) as f64 / TICKS_PER_SECOND
}

/// A string field of `v`, or `None` when absent, null or empty.
pub(crate) fn text<'a>(v: &'a Value, field: &str) -> Option<&'a str> {
    v.get(field).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

/// A number field of `v` (Stash sends ids as strings and counts as numbers; both are accepted).
pub(crate) fn number(v: &Value, field: &str) -> Option<f64> {
    match v.get(field)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A Stash day (`2025-03-14`) as a Jellyfin date (`2025-03-14T00:00:00.0000000Z`).
fn day_to_date(day: &str) -> Option<String> {
    let d = day.get(..10)?;
    let ok = d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-';
    ok.then(|| format!("{d}T00:00:00.0000000Z"))
}

/// The year of a Stash day.
fn year_of(day: &str) -> Option<i64> {
    day.get(..4)?.parse().ok()
}

/// A short, stable image tag for an object's artwork: changes when the object does, so a new
/// cover is fetched again and an unchanged one comes from the TV's image cache.
fn image_tag(v: &Value) -> String {
    let basis = format!("{}:{}", text(v, "id").unwrap_or(""), text(v, "updated_at").unwrap_or(""));
    format!("{:012x}", ids::server_number(&basis))
}

/// Whether a Stash image path is a real image rather than Stash's placeholder artwork, which
/// Stash marks with `default=true` (a performer or studio without a picture of its own).
fn has_own_image(path: Option<&str>) -> bool {
    path.is_some_and(|p| !p.contains("default=true"))
}

/// A scene's display title: its title, else its file's name without the extension.
pub(crate) fn scene_title(s: &Value) -> String {
    if let Some(t) = text(s, "title") {
        return t.to_string();
    }
    let base = first_file(s).and_then(|f| text(f, "basename")).unwrap_or("");
    match base.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => base.to_string(),
    }
}

/// A scene's primary file (Stash lists the primary first).
pub(crate) fn first_file(s: &Value) -> Option<&Value> {
    s.get("files").and_then(Value::as_array).and_then(|f| f.first())
}

/// A scene's length in seconds, from its file.
pub(crate) fn scene_duration(s: &Value) -> Option<f64> {
    first_file(s).and_then(|f| number(f, "duration")).filter(|d| *d > 0.0)
}

/// Stash's container name → the one Jellyfin reports (and the route planner matches).
fn container(format: &str) -> String {
    match format.to_ascii_lowercase().as_str() {
        "matroska" | "mkv" => "mkv".into(),
        "mov" | "mp4" | "m4v" => "mp4".into(),
        "mpegts" | "ts" => "ts".into(),
        other => other.into(),
    }
}

/// The item list `{Items, TotalRecordCount, StartIndex}` (`QueryResult`).
pub(crate) fn query_result(items: Vec<Value>, total: i64, start: i64) -> Value {
    json!({ "Items": items, "TotalRecordCount": total.max(0), "StartIndex": start.max(0) })
}

/// The library views: *Scenes* (shown as a movie library) and *Groups* (collections).
pub(crate) fn views(server_id: &str) -> Vec<Value> {
    vec![
        json!({
            "Id": ids::guid(Kind::View, ids::SCENES_VIEW), "Name": "Scenes", "ServerId": server_id,
            "Type": "CollectionFolder", "CollectionType": "movies", "IsFolder": true,
        }),
        json!({
            "Id": ids::guid(Kind::View, ids::GROUPS_VIEW), "Name": "Groups", "ServerId": server_id,
            "Type": "CollectionFolder", "CollectionType": "boxsets", "IsFolder": true,
        }),
    ]
}

/// The media source of a scene: its primary file, its streams and what playing it allows.
///
/// Stash reports one video and one audio codec per file (no track list, languages or channel
/// layouts), so a source has at most one stream of each. The route planner decides from these
/// facts whether the TV can play the file itself; Stash's transcodes cover the rest.
pub(crate) fn media_source(s: &Value) -> Option<Value> {
    let id = ids::guid_of_str(Kind::Scene, text(s, "id")?)?;
    let f = first_file(s)?;
    let mut streams = Vec::new();
    if let Some(codec) = text(f, "video_codec") {
        let mut v = json!({
            "Type": "Video", "Index": 0, "Codec": codec.to_ascii_lowercase(), "IsDefault": true,
            "VideoRange": "SDR", "VideoRangeType": "SDR",
        });
        for (from, to) in [("width", "Width"), ("height", "Height"), ("bit_rate", "BitRate")] {
            if let Some(n) = number(f, from).filter(|n| *n > 0.0) {
                v[to] = json!(n.round() as i64);
            }
        }
        if let Some(fps) = number(f, "frame_rate").filter(|n| *n > 0.0) {
            v["AverageFrameRate"] = json!(fps);
            v["RealFrameRate"] = json!(fps);
        }
        streams.push(v);
    }
    if let Some(codec) = text(f, "audio_codec") {
        streams.push(json!({
            "Type": "Audio", "Index": streams.len(), "Codec": codec.to_ascii_lowercase(), "IsDefault": true,
        }));
    }
    let audio_index = streams.iter().position(|st| st["Type"] == "Audio");
    let mut source = json!({
        "Id": id,
        "Name": scene_title(s),
        "Protocol": "File",
        "Container": container(text(f, "format").unwrap_or("")),
        "SupportsDirectPlay": true,
        "SupportsDirectStream": true,
        "SupportsTranscoding": true,
        "MediaStreams": streams,
    });
    if let Some(p) = text(f, "path") {
        source["Path"] = json!(p);
    }
    if let Some(n) = number(f, "size") {
        source["Size"] = json!(n as i64);
    }
    if let Some(n) = number(f, "bit_rate").filter(|n| *n > 0.0) {
        source["Bitrate"] = json!(n as i64);
    }
    if let Some(d) = scene_duration(s) {
        source["RunTimeTicks"] = json!(ticks(d));
    }
    if let Some(i) = audio_index {
        source["DefaultAudioStreamIndex"] = json!(i);
    }
    Some(source)
}

/// A scene as a `Movie` item.
pub(crate) fn scene(s: &Value, server_id: &str) -> Option<Value> {
    let id = ids::guid_of_str(Kind::Scene, text(s, "id")?)?;
    let title = scene_title(s);
    let tags: Vec<&str> = s.get("tags").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|t| text(t, "name")).collect();
    let tag = image_tag(s);
    let mut item = json!({
        "Id": id,
        "Name": title,
        "SortName": title.to_lowercase(),
        "ServerId": server_id,
        "Type": "Movie",
        "MediaType": "Video",
        "IsFolder": false,
        "ParentId": ids::guid(Kind::View, ids::SCENES_VIEW),
        "Genres": tags,
        "Tags": tags,
        "ImageTags": { "Primary": tag },
        "BackdropImageTags": [tag],
    });
    let obj = item.as_object_mut()?;
    if let Some(d) = text(s, "details") {
        obj.insert("Overview".into(), json!(d));
    }
    if let Some(day) = text(s, "date") {
        if let Some(date) = day_to_date(day) {
            obj.insert("PremiereDate".into(), json!(date));
        }
        if let Some(y) = year_of(day) {
            obj.insert("ProductionYear".into(), json!(y));
        }
    }
    if let Some(c) = text(s, "created_at") {
        obj.insert("DateCreated".into(), json!(c));
    }
    if let Some(r) = number(s, "rating100") {
        // Stash rates 0–100; Jellyfin's community rating is 0–10.
        obj.insert("CommunityRating".into(), json!((r / 10.0 * 10.0).round() / 10.0));
    }
    if let Some(studio) = s.get("studio").filter(|v| v.is_object()) {
        if let (Some(name), Some(sid)) = (text(studio, "name"), text(studio, "id").and_then(|i| ids::guid_of_str(Kind::Studio, i))) {
            obj.insert("Studios".into(), json!([{ "Name": name, "Id": sid }]));
        }
    }
    let people: Vec<Value> = s.get("performers").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|p| {
            let pid = ids::guid_of_str(Kind::Performer, text(p, "id")?)?;
            let mut person = json!({ "Name": text(p, "name")?, "Id": pid, "Type": "Actor" });
            if has_own_image(text(p, "image_path")) {
                person["PrimaryImageTag"] = json!(image_tag(p));
            }
            Some(person)
        })
        .collect();
    obj.insert("People".into(), json!(people));
    let f = first_file(s);
    if let Some(d) = scene_duration(s) {
        obj.insert("RunTimeTicks".into(), json!(ticks(d)));
    }
    if let Some(f) = f {
        if let Some(fmt) = text(f, "format") {
            obj.insert("Container".into(), json!(container(fmt)));
        }
        let (w, h) = (number(f, "width").unwrap_or(0.0), number(f, "height").unwrap_or(0.0));
        if w > 0.0 && h > 0.0 {
            obj.insert("Width".into(), json!(w as i64));
            obj.insert("Height".into(), json!(h as i64));
            obj.insert("PrimaryImageAspectRatio".into(), json!(w / h));
        }
    }
    obj.insert("UserData".into(), user_data(s));
    if let Some(source) = media_source(s) {
        obj.insert("MediaStreams".into(), source["MediaStreams"].clone());
        obj.insert("MediaSources".into(), json!([source]));
    }
    obj.insert("Chapters".into(), json!(chapters(s)));
    Some(item)
}

/// The viewer's progress in a scene: resume point, plays, and the last time it was played.
pub(crate) fn user_data(s: &Value) -> Value {
    let plays = number(s, "play_count").unwrap_or(0.0) as i64;
    let resume = number(s, "resume_time").unwrap_or(0.0);
    let mut data = json!({
        "PlaybackPositionTicks": ticks(resume),
        "PlayCount": plays,
        "Played": plays > 0,
        "IsFavorite": false,
    });
    if let Some(d) = scene_duration(s).filter(|_| resume > 0.0) {
        data["PlayedPercentage"] = json!((resume / d * 100.0).clamp(0.0, 100.0));
    }
    if let Some(t) = text(s, "last_played_at") {
        data["LastPlayedDate"] = json!(t);
    }
    data
}

/// A scene's markers as chapters, in time order. A marker without a title is named after its
/// primary tag, as Stash's own player does.
pub(crate) fn chapters(s: &Value) -> Vec<Value> {
    let mut list: Vec<(f64, String)> = s.get("scene_markers").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|m| {
            let at = number(m, "seconds")?;
            let name = text(m, "title").map(str::to_string)
                .or_else(|| m.get("primary_tag").and_then(|t| text(t, "name")).map(str::to_string))
                .unwrap_or_else(|| "Marker".into());
            Some((at, name))
        })
        .collect();
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    list.into_iter().map(|(at, name)| json!({ "StartPositionTicks": ticks(at), "Name": name })).collect()
}

/// A performer as a `Person`: biography, birth and death, and country as the birthplace.
pub(crate) fn performer(p: &Value, server_id: &str) -> Option<Value> {
    let id = ids::guid_of_str(Kind::Performer, text(p, "id")?)?;
    let mut name = text(p, "name")?.to_string();
    if let Some(d) = text(p, "disambiguation") {
        name = format!("{name} ({d})");
    }
    let mut item = json!({
        "Id": id, "Name": name, "SortName": name.to_lowercase(), "ServerId": server_id,
        "Type": "Person", "IsFolder": false,
        "UserData": { "IsFavorite": p.get("favorite").and_then(Value::as_bool).unwrap_or(false) },
    });
    let obj = item.as_object_mut()?;
    if has_own_image(text(p, "image_path")) {
        obj.insert("ImageTags".into(), json!({ "Primary": image_tag(p) }));
    }
    if let Some(d) = text(p, "details") {
        obj.insert("Overview".into(), json!(d));
    }
    if let Some(date) = text(p, "birthdate").and_then(day_to_date) {
        obj.insert("PremiereDate".into(), json!(date));
    }
    if let Some(date) = text(p, "death_date").and_then(day_to_date) {
        obj.insert("EndDate".into(), json!(date));
    }
    if let Some(c) = text(p, "country") {
        obj.insert("ProductionLocations".into(), json!([c]));
    }
    if let Some(n) = number(p, "scene_count") {
        obj.insert("ChildCount".into(), json!(n as i64));
    }
    Some(item)
}

/// A group as a `BoxSet` (collection): its front cover as the poster, its back cover as the
/// backdrop, and its scenes as the members (listed by `ParentId`).
pub(crate) fn group(g: &Value, server_id: &str) -> Option<Value> {
    let id = ids::guid_of_str(Kind::Group, text(g, "id")?)?;
    let name = text(g, "name")?.to_string();
    let tag = image_tag(g);
    let mut item = json!({
        "Id": id, "Name": name, "SortName": name.to_lowercase(), "ServerId": server_id,
        "Type": "BoxSet", "IsFolder": true, "MediaType": "Video",
        "ParentId": ids::guid(Kind::View, ids::GROUPS_VIEW),
    });
    let obj = item.as_object_mut()?;
    let mut images = Map::new();
    if has_own_image(text(g, "front_image_path")) {
        images.insert("Primary".into(), json!(tag));
    }
    obj.insert("ImageTags".into(), Value::Object(images));
    if has_own_image(text(g, "back_image_path")) {
        obj.insert("BackdropImageTags".into(), json!([tag]));
    }
    if let Some(s) = text(g, "synopsis") {
        obj.insert("Overview".into(), json!(s));
    }
    if let Some(day) = text(g, "date") {
        if let Some(date) = day_to_date(day) {
            obj.insert("PremiereDate".into(), json!(date));
        }
        if let Some(y) = year_of(day) {
            obj.insert("ProductionYear".into(), json!(y));
        }
    }
    if let Some(n) = number(g, "scene_count") {
        obj.insert("ChildCount".into(), json!(n as i64));
        obj.insert("RecursiveItemCount".into(), json!(n as i64));
    }
    if let Some(studio) = g.get("studio").filter(|v| v.is_object()) {
        if let (Some(sname), Some(sid)) = (text(studio, "name"), text(studio, "id").and_then(|i| ids::guid_of_str(Kind::Studio, i))) {
            obj.insert("Studios".into(), json!([{ "Name": sname, "Id": sid }]));
        }
    }
    Some(item)
}

/// A tag as a genre entry of the filter menu (`NameIdPair`).
pub(crate) fn genre(t: &Value) -> Option<Value> {
    Some(json!({ "Name": text(t, "name")?, "Id": ids::guid_of_str(Kind::Tag, text(t, "id")?)? }))
}
