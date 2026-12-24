//! Artwork and stream paths: the Jellyfin path the app built → the Stash path that serves it.
//!
//! | The app asks for                         | Stash serves it at                         |
//! | ---------------------------------------- | ------------------------------------------ |
//! | `/Items/{scene}/Images/Primary`          | `/scene/{id}/screenshot`                   |
//! | `/Items/{scene}/Images/Backdrop`         | `/scene/{id}/screenshot`                   |
//! | `/Items/{performer}/Images/Primary`      | `/performer/{id}/image`                    |
//! | `/Items/{studio}/Images/Primary`         | `/studio/{id}/image`                       |
//! | `/Items/{tag}/Images/Primary`            | `/tag/{id}/image`                          |
//! | `/Items/{group}/Images/Primary`          | `/group/{id}/frontimage`                   |
//! | `/Items/{group}/Images/Backdrop`         | `/group/{id}/backimage`                    |
//! | `/Items/{marker}/Images/…`               | the marker's scene's screenshot            |
//! | `/Items/{episode}/Images/…`              | the episode's scene's screenshot           |
//! | `/Items/{series or season}/Images/…`     | its source's picture (a group's cover…)    |
//! | `/Items/{gallery}/Images/…`              | `/gallery/{id}/cover`                      |
//! | `/Items/{image}/Images/Primary`          | `/image/{id}/image` (the picture itself)   |
//! | `/Items/{image}/Images/Thumb`            | `/image/{id}/thumbnail`                    |
//! | `/Videos/{scene}/stream…?static=true`    | `/scene/{id}/stream` (the original file)   |
//!
//! A media URL cannot carry a header, so it carries the API key as Stash's `apikey` query
//! parameter ([`with_key`]); artwork is fetched with the `ApiKey` header instead, which keeps the
//! key out of the image cache's keys.
use super::ids::{self, Kind};

/// The Stash path for an artwork request (`/Items/{id}/Images/{type}…`), or `None` when the path
/// is not artwork or names nothing Stash has a picture for.
pub(crate) fn image_path(jf_path: &str) -> Option<String> {
    let path = jf_path.split('?').next()?;
    let rest = path.strip_prefix("/Items/")?;
    let mut parts = rest.split('/');
    let guid = parts.next()?;
    if parts.next()? != "Images" {
        return None;
    }
    let image_type = parts.next()?;
    let (kind, n) = ids::parse(guid)?;
    let backdrop = image_type.eq_ignore_ascii_case("Backdrop") || image_type.eq_ignore_ascii_case("Thumb");
    Some(match kind {
        Kind::Scene => format!("/scene/{n}/screenshot"),
        Kind::Performer | Kind::Studio | Kind::Tag | Kind::Group => source_image(ids::Source::of(kind, n)?, backdrop)?,
        // A marker's own screenshot exists only once Stash's *Generate* task has made it (until
        // then Stash serves a "Pending Generate" placeholder), so a marker shows its scene's.
        Kind::Episode | Kind::Marker => format!("/scene/{}/screenshot", ids::scene_of(guid)?),
        Kind::Series => source_image(ids::series_of(guid)?, backdrop)?,
        Kind::Season => source_image(ids::season_of(guid)?.0, backdrop)?,
        Kind::Gallery => format!("/gallery/{n}/cover"),
        Kind::Image if image_type.eq_ignore_ascii_case("Thumb") => format!("/image/{n}/thumbnail"),
        Kind::Image => format!("/image/{n}/image"),
        Kind::View | Kind::User | Kind::Server | Kind::SavedFilter => return None,
    })
}

/// The picture of something that holds scenes: a group's front cover (its back cover as a
/// backdrop), a performer's, studio's or tag's image. A saved filter has none.
fn source_image(source: ids::Source, backdrop: bool) -> Option<String> {
    let n = source.stash_id();
    Some(match source {
        ids::Source::Performer(_) => format!("/performer/{n}/image"),
        ids::Source::Studio(_) => format!("/studio/{n}/image"),
        ids::Source::Tag(_) => format!("/tag/{n}/image"),
        ids::Source::Group(_) if backdrop => format!("/group/{n}/backimage"),
        ids::Source::Group(_) => format!("/group/{n}/frontimage"),
        ids::Source::SavedFilter(_) => return None,
    })
}

/// The Stash path for a direct-play stream (`/Videos/{scene}/stream….?static=true…`): the scene's
/// original file, which Stash serves with range requests so the player can seek in it.
pub(crate) fn stream_path(jf_path: &str) -> Option<String> {
    let path = jf_path.split('?').next()?;
    let rest = path.strip_prefix("/Videos/")?;
    let (guid, tail) = rest.split_once('/')?;
    if !tail.starts_with("stream") {
        return None;
    }
    let n = ids::scene_of(guid)?;
    Some(format!("/scene/{n}/stream"))
}

/// `path` with the API key as Stash's `apikey` parameter, for a URL the player opens itself. A
/// server without a password gets the path unchanged; a path that already has a key keeps it.
pub(crate) fn with_key(path: &str, token: &str) -> String {
    let Some(key) = super::credential(token) else { return path.to_string() };
    if path.split(['?', '&']).any(|p| p.starts_with("apikey=")) {
        return path.to_string();
    }
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}apikey={}", crate::catalog::urlenc_str(key))
}

/// Any path the app may hand a media fetcher, rewritten for Stash: artwork and direct streams to
/// their Stash paths, everything else unchanged. The query of a Jellyfin path is dropped with it:
/// its parameters (`maxWidth`, `tag`, `MediaSourceId`, `ApiKey`) mean nothing to Stash.
pub(crate) fn rewrite(jf_path: &str) -> String {
    image_path(jf_path).or_else(|| stream_path(jf_path)).unwrap_or_else(|| jf_path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_maps_to_each_kind_of_stash_image() {
        let scene = ids::guid(Kind::Scene, 4);
        assert_eq!(image_path(&format!("/Items/{scene}/Images/Primary?maxWidth=400&tag=x")).as_deref(), Some("/scene/4/screenshot"));
        assert_eq!(image_path(&format!("/Items/{scene}/Images/Backdrop/0?tag=x")).as_deref(), Some("/scene/4/screenshot"));
        let group = ids::guid(Kind::Group, 1);
        assert_eq!(image_path(&format!("/Items/{group}/Images/Primary")).as_deref(), Some("/group/1/frontimage"));
        assert_eq!(image_path(&format!("/Items/{group}/Images/Backdrop")).as_deref(), Some("/group/1/backimage"));
        let performer = ids::guid(Kind::Performer, 2);
        assert_eq!(image_path(&format!("/Items/{performer}/Images/Primary")).as_deref(), Some("/performer/2/image"));
        assert_eq!(image_path("/Items/36edf81507b5c8eda566778b2a316c29/Images/Primary"), None);
        assert_eq!(image_path(&format!("/Items/{scene}")), None);
    }

    #[test]
    fn series_episodes_and_markers_show_the_right_picture() {
        let group = ids::Source::Group(3);
        let series = ids::series_guid(group).unwrap();
        assert_eq!(image_path(&format!("/Items/{series}/Images/Primary")).as_deref(), Some("/group/3/frontimage"));
        assert_eq!(image_path(&format!("/Items/{series}/Images/Backdrop/0")).as_deref(), Some("/group/3/backimage"));
        let season = ids::season_guid(ids::Source::Tag(8), 2).unwrap();
        assert_eq!(image_path(&format!("/Items/{season}/Images/Primary")).as_deref(), Some("/tag/8/image"));
        let episode = ids::episode_guid(group, 41).unwrap();
        assert_eq!(image_path(&format!("/Items/{episode}/Images/Primary")).as_deref(), Some("/scene/41/screenshot"));
        let marker = ids::marker_guid(41, 7).unwrap();
        assert_eq!(image_path(&format!("/Items/{marker}/Images/Primary")).as_deref(), Some("/scene/41/screenshot"));
        let saved = ids::series_guid(ids::Source::SavedFilter(1)).unwrap();
        assert_eq!(image_path(&format!("/Items/{saved}/Images/Primary")), None, "a saved filter has no picture");
        assert_eq!(stream_path(&format!("/Videos/{episode}/stream.mp4?static=true")).as_deref(), Some("/scene/41/stream"));
    }

    #[test]
    fn a_direct_stream_is_the_scenes_original_file() {
        let scene = ids::guid(Kind::Scene, 12);
        let path = format!("/Videos/{scene}/stream.mkv?static=true&MediaSourceId={scene}&ApiKey=k");
        assert_eq!(stream_path(&path).as_deref(), Some("/scene/12/stream"));
        assert_eq!(stream_path(&format!("/Videos/{scene}/Subtitles/1/0/Stream.srt")), None);
    }

    #[test]
    fn a_key_is_added_once_and_never_for_a_server_without_a_password() {
        assert_eq!(with_key("/scene/1/stream", "abc"), "/scene/1/stream?apikey=abc");
        assert_eq!(with_key("/scene/1/stream.m3u8?resolution=LOW", "abc"), "/scene/1/stream.m3u8?resolution=LOW&apikey=abc");
        assert_eq!(with_key("/scene/1/stream?apikey=abc", "abc"), "/scene/1/stream?apikey=abc");
        assert_eq!(with_key("/scene/1/stream", super::super::NO_PASSWORD), "/scene/1/stream");
    }
}
