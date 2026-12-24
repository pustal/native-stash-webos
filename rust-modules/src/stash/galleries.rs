//! **Galleries**: Stash's image galleries as a library, and the hand-off to the image viewer.
//!
//! A gallery is listed like a scene (a `Movie` in the *Galleries* library, under the app's
//! *Scenes* tab): its cover, title, date, details, performers, studio and tags, so its page is the
//! detail page the app already has. Its **Play** opens the full-screen image viewer
//! (`screens::image_viewer`) instead of the video player: [`intercept`] recognises a gallery at
//! the one door every playback passes (`route::request_play_inner`), keeps it for the app loop
//! ([`take_request`]), and the loop presents the viewer. The viewer reads the gallery's images
//! itself ([`image_ids`]).
use super::convert::{self, number, text};
use super::gateway::{self, convert_rows, ok, status, Answer, Ctx, Request};
use super::graphql::{self, GqlError};
use super::ids::{self, Kind};
use crate::catalog::Client;
use serde_json::{json, Value};
use std::sync::Mutex;

/// What a gallery card and page read.
const GALLERY_FIELDS: &str = "
fragment GalleryFields on Gallery {
  id title date details rating100 image_count created_at updated_at
  files { basename } folder { path }
  studio { id name } performers { id name image_path } tags { id name }
}";

fn find_galleries() -> String {
    format!(
        "query FindGalleries($filter: FindFilterType, $gallery_filter: GalleryFilterType, $ids: [ID!]) {{
  findGalleries(filter: $filter, gallery_filter: $gallery_filter, ids: $ids) {{ count galleries {{ ...GalleryFields }} }}
}}{GALLERY_FIELDS}"
    )
}

/// A gallery's display name: its title, else its zip file's or folder's name.
fn name_of(g: &Value) -> String {
    if let Some(t) = text(g, "title") {
        return t.to_string();
    }
    let from_file = g.get("files").and_then(Value::as_array).and_then(|f| f.first()).and_then(|f| text(f, "basename"));
    let from_folder = g.get("folder").and_then(|f| text(f, "path")).and_then(|p| p.rsplit(['/', '\\']).next());
    let raw = from_file.or(from_folder).unwrap_or("Gallery");
    raw.rsplit_once('.').filter(|(stem, ext)| !stem.is_empty() && ext.len() <= 4).map_or(raw, |(stem, _)| stem).to_string()
}

/// A gallery as an item of the *Galleries* library. It carries one media source with no streams,
/// so the detail page offers Play (which [`intercept`] turns into the viewer).
pub(super) fn gallery(g: &Value, server_id: &str) -> Option<Value> {
    let id = ids::guid_of_str(Kind::Gallery, text(g, "id")?)?;
    let name = name_of(g);
    let tag = convert::image_tag(g);
    let tags: Vec<&str> = g.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(|t| text(t, "name")).collect();
    let mut item = json!({
        "Id": id, "Name": name, "SortName": name.to_lowercase(), "ServerId": server_id,
        "Type": "Movie", "MediaType": "Video", "IsFolder": false,
        "ParentId": ids::guid(Kind::View, ids::GALLERIES_VIEW),
        "Genres": tags, "Tags": g.get("studio").and_then(|s| text(s, "name")).into_iter().collect::<Vec<_>>(),
        "ImageTags": { "Primary": tag }, "BackdropImageTags": [tag],
        "ChildCount": number(g, "image_count").unwrap_or(0.0) as i64,
        "UserData": { "Played": false, "PlayCount": 0, "PlaybackPositionTicks": 0, "IsFavorite": false },
        "MediaSources": [{ "Id": id, "Protocol": "File", "Type": "Default", "Container": "gallery", "MediaStreams": [],
            "SupportsDirectPlay": false, "SupportsDirectStream": false, "SupportsTranscoding": false }],
        "MediaStreams": [],
    });
    let obj = item.as_object_mut()?;
    if let Some(d) = text(g, "details") {
        obj.insert("Overview".into(), json!(d));
    }
    if let Some(day) = text(g, "date") {
        convert::insert_day(obj, day);
    }
    if let Some(c) = text(g, "created_at") {
        obj.insert("DateCreated".into(), json!(c));
    }
    if let Some(r) = number(g, "rating100") {
        obj.insert("CommunityRating".into(), json!((r / 10.0 * 10.0).round() / 10.0));
    }
    if let Some((sname, sid)) = g.get("studio").filter(|s| s.is_object()).and_then(|s| Some((text(s, "name")?, ids::guid_of_str(Kind::Studio, text(s, "id")?)?))) {
        obj.insert("Studios".into(), json!([{ "Name": sname, "Id": sid }]));
    }
    let people: Vec<Value> = g.get("performers").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|p| Some(json!({ "Name": text(p, "name")?, "Id": ids::guid_of_str(Kind::Performer, text(p, "id")?)?, "Type": "Actor" })))
        .collect();
    obj.insert("People".into(), json!(people));
    Some(item)
}

/// Stash's gallery sort for Jellyfin's `SortBy`.
fn sort_of(req: &Request) -> (String, &'static str) {
    let first = req.list("sortby").into_iter().next().unwrap_or_default();
    let desc = req.param("sortorder").is_some_and(|o| o.eq_ignore_ascii_case("Descending"));
    let sort = match first.as_str() {
        "Random" => format!("random_{}", gateway::random_seed()),
        "DateCreated" => "created_at".into(),
        "PremiereDate" | "ProductionYear" => "date".into(),
        "CommunityRating" | "CriticRating" => "rating".into(),
        "Runtime" | "ChildCount" => "images_count".into(),
        _ => "title".into(),
    };
    (sort, if desc { "DESC" } else { "ASC" })
}

/// `GET /Items` under the *Galleries* library: one page of galleries, searched by title.
pub(super) fn listing(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let (page, per_page, start, skip) = gateway::paging(req);
    let (sort, direction) = sort_of(req);
    let mut filter = json!({ "page": page, "per_page": per_page, "sort": sort, "direction": direction });
    if let Some(q) = req.param("searchterm") {
        filter["q"] = json!(q);
    }
    let mut gallery_filter = json!({ "image_count": { "value": 0, "modifier": "GREATER_THAN" } });
    if let Some(regex) = gateway::title_regex(req) {
        gallery_filter["title"] = json!({ "value": regex, "modifier": "MATCHES_REGEX" });
    }
    let data = ctx.gql(&find_galleries(), json!({ "filter": filter, "gallery_filter": gallery_filter }))?;
    let (rows, total) = convert_rows(&data["findGalleries"], "galleries", |g| gallery(g, &ctx.server_id));
    let rows = rows.into_iter().skip(skip).collect();
    Ok(ok(convert::query_result(rows, total, start)))
}

/// The newest galleries, for the library's *Recently added* row.
pub(super) fn latest(ctx: &Ctx<'_>, limit: i64) -> Result<Vec<Value>, GqlError> {
    let filter = json!({ "page": 1, "per_page": limit, "sort": "created_at", "direction": "DESC" });
    let gallery_filter = json!({ "image_count": { "value": 0, "modifier": "GREATER_THAN" } });
    let data = ctx.gql(&find_galleries(), json!({ "filter": filter, "gallery_filter": gallery_filter }))?;
    Ok(convert_rows(&data["findGalleries"], "galleries", |g| gallery(g, &ctx.server_id)).0)
}

/// The galleries named by these item ids.
pub(super) fn by_ids(ctx: &Ctx<'_>, guids: &[String]) -> Result<Vec<Value>, GqlError> {
    let wanted: Vec<String> = guids.iter().filter_map(|g| ids::stash_id(g, Kind::Gallery)).collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let data = ctx.gql(&find_galleries(), json!({ "ids": wanted, "filter": { "per_page": -1 } }))?;
    Ok(convert_rows(&data["findGalleries"], "galleries", |g| gallery(g, &ctx.server_id)).0)
}

/// `GET /Items/{gallery}`.
pub(super) fn item(ctx: &Ctx<'_>, guid: &str) -> Answer {
    Ok(by_ids(ctx, &[guid.to_string()])?.into_iter().next().map(ok).unwrap_or_else(|| status(404)))
}

/// Galleries named like `q`, for search.
pub(super) fn search(ctx: &Ctx<'_>, q: &str, limit: i64) -> Result<Vec<Value>, GqlError> {
    let filter = json!({ "page": 1, "per_page": limit, "q": q, "sort": "title", "direction": "ASC" });
    let data = ctx.gql(&find_galleries(), json!({ "filter": filter }))?;
    Ok(convert_rows(&data["findGalleries"], "galleries", |g| gallery(g, &ctx.server_id)).0)
}

// ---- the viewer ------------------------------------------------------------------------------

/// Whether the app key `rk` (a decimal rating key) names a Stash gallery.
pub(crate) fn is_gallery_key(rk: &str) -> bool {
    crate::jf::ids::guid_of_key(rk).is_some_and(|g| ids::stash_id(&g, Kind::Gallery).is_some())
}

/// The most images the viewer pages through in one gallery.
pub(crate) const MAX_IMAGES: i64 = 2000;

/// A gallery's images, in its own order (by file path, which is how a zip or a folder reads), as
/// Stash image ids. Blocks on the network: called from the viewer's worker.
pub(crate) fn image_ids(client: &Client, gallery: u64) -> Result<Vec<u64>, GqlError> {
    let document = "query GalleryImages($filter: FindFilterType, $image_filter: ImageFilterType) {
  findImages(filter: $filter, image_filter: $image_filter) { images { id } }
}";
    let variables = json!({
        "filter": { "page": 1, "per_page": MAX_IMAGES, "sort": "path", "direction": "ASC" },
        "image_filter": { "galleries": { "value": [gallery.to_string()], "modifier": "INCLUDES" } },
    });
    let data = graphql::query(client, &client.current_token(), document, variables)?;
    Ok(data["findImages"]["images"].as_array().into_iter().flatten().filter_map(|i| text(i, "id")?.parse().ok()).collect())
}

/// The artwork path the viewer draws an image from (`media::image_path` maps it to Stash's own).
pub(crate) fn image_path(image: u64) -> String {
    format!("/Items/{}/Images/Primary", ids::guid(Kind::Image, image))
}

/// A gallery the viewer should open, kept from the playback door until the loop presents it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ViewerRequest {
    /// The server the gallery is on (the raw `catalog::ServerId`).
    pub(crate) sid: u16,
    /// The Stash gallery id.
    pub(crate) gallery: u64,
}

static PENDING: Mutex<Option<ViewerRequest>> = Mutex::new(None);

/// If the item `guid` is a gallery, keep it for the viewer and answer `true`: the caller then
/// starts no playback. Anything else is `false` and plays as usual.
pub(crate) fn intercept(sid: u16, guid: &str) -> bool {
    if !super::active() {
        return false;
    }
    let Some(gallery) = ids::stash_id(guid, Kind::Gallery).and_then(|n| n.parse().ok()) else { return false };
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(ViewerRequest { sid, gallery });
    true
}

/// The gallery the viewer should open now, once.
pub(crate) fn take_request() -> Option<ViewerRequest> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gallery_is_a_playable_item_named_after_its_file_when_untitled() {
        let g = json!({ "id": "3", "title": "", "image_count": 4, "files": [{ "basename": "Holiday.zip" }],
            "performers": [{ "id": "1", "name": "Alex Rivera" }], "tags": [{ "id": "2", "name": "Travel" }], "studio": null });
        let v = gallery(&g, "srv").unwrap();
        assert_eq!(v["Name"], "Holiday");
        assert_eq!(v["Id"], ids::guid(Kind::Gallery, 3));
        assert_eq!(v["ChildCount"], 4);
        assert_eq!(v["MediaSources"][0]["Id"], v["Id"], "the page offers Play");
        let dto: crate::jf::models::BaseItemDto = serde_json::from_value(v).unwrap();
        assert_eq!(dto.kind, "Movie");
        assert_eq!(name_of(&json!({ "title": "Beach" })), "Beach");
        assert_eq!(name_of(&json!({ "folder": { "path": "/photos/Summer 2025" } })), "Summer 2025");
    }

    #[test]
    fn only_a_gallery_is_kept_for_the_viewer() {
        let _serial = nj_base::testlock::serial();
        super::super::set_active_for_test(true);
        let _ = take_request();
        assert!(!intercept(1, &ids::guid(Kind::Scene, 3)), "a scene plays");
        assert_eq!(take_request(), None);
        assert!(intercept(1, &ids::guid(Kind::Gallery, 3)));
        assert_eq!(take_request(), Some(ViewerRequest { sid: 1, gallery: 3 }));
        assert_eq!(take_request(), None, "once");
        super::super::set_active_for_test(false);
        assert!(!intercept(1, &ids::guid(Kind::Gallery, 3)), "only with the Stash backend");
    }
}
