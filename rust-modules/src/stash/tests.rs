//! Tests of the Stash backend that need no server: request parsing, the listing rules, and the
//! conversion of Stash objects into the item model, checked by deserializing the converted JSON
//! into the very DTOs the rest of the app reads.
use super::convert;
use super::gateway::test_support::*;
use super::ids::{self, Kind};
use crate::http::Method;
use crate::jf::models::{BaseItemDto, PublicSystemInfo, QueryResult};
use serde_json::{json, Value};

/// A scene as `queries::SCENE_FIELDS` asks for it (taken from a Stash v0.32 answer).
fn scene_fixture() -> Value {
    json!({
        "id": "4", "title": "Mountain Trail", "details": "Up to the ridge and back.", "date": "2025-08-30",
        "rating100": 100, "created_at": "2026-12-24T06:15:18Z", "updated_at": "2026-12-24T06:17:01Z",
        "resume_time": 35.5, "play_count": 2, "last_played_at": "2026-12-24T07:00:00Z",
        "files": [{ "path": "/media/Mountain Trail.mkv", "basename": "Mountain Trail.mkv", "size": 3667358,
            "duration": 120.02, "video_codec": "h264", "audio_codec": "aac", "width": 640, "height": 360,
            "frame_rate": 25, "bit_rate": 244000, "format": "matroska" }],
        "paths": { "screenshot": "http://x/scene/4/screenshot", "sprite": null, "vtt": null },
        "studio": { "id": "1", "name": "Bright Pictures" },
        "performers": [
            { "id": "1", "name": "Alex Rivera", "image_path": "http://x/performer/1/image?t=1&default=true" },
            { "id": "3", "name": "Kim Lee", "image_path": "http://x/performer/3/image?t=2" },
        ],
        "tags": [{ "id": "1", "name": "Nature" }, { "id": "2", "name": "Travel" }],
        "scene_markers": [
            { "id": "2", "title": "", "seconds": 60, "end_seconds": null, "primary_tag": { "name": "The ridge" } },
            { "id": "1", "title": "Trailhead", "seconds": 15, "end_seconds": null, "primary_tag": { "name": "Travel" } },
        ],
        "groups": [{ "group": { "id": "1", "name": "Road Trip" }, "scene_index": 3 }],
        "captions": [],
    })
}

#[test]
fn a_scene_becomes_a_movie_the_item_model_reads() {
    let v = convert::scene(&scene_fixture(), "srv").expect("converts");
    let it: BaseItemDto = serde_json::from_value(v).expect("deserializes as BaseItemDto");
    assert_eq!(it.kind, "Movie");
    assert_eq!(it.name, "Mountain Trail");
    assert_eq!(ids::parse(&it.id), Some((Kind::Scene, 4)));
    assert_eq!(it.run_time_ticks, Some(1_200_200_000));
    assert_eq!(it.production_year, Some(2025));
    assert_eq!(it.community_rating, Some(10.0), "Stash's 100 is Jellyfin's 10");
    assert_eq!(it.genres, ["Nature", "Travel"]);
    assert_eq!(it.studios[0].name, "Bright Pictures");
    let ud = it.user_data.expect("user data");
    assert_eq!((ud.playback_position_ticks, ud.play_count, ud.played), (355_000_000, 2, true));
}

#[test]
fn performers_are_cast_and_only_real_pictures_get_an_image_tag() {
    let it: BaseItemDto = serde_json::from_value(convert::scene(&scene_fixture(), "s").unwrap()).unwrap();
    assert_eq!(it.people.len(), 2);
    assert!(it.people.iter().all(|p| p.kind == "Actor"));
    assert!(it.people[0].primary_image_tag.is_none(), "Stash's placeholder is not a picture");
    assert!(it.people[1].primary_image_tag.is_some());
}

#[test]
fn markers_are_chapters_in_time_order_named_by_title_or_tag() {
    let it: BaseItemDto = serde_json::from_value(convert::scene(&scene_fixture(), "s").unwrap()).unwrap();
    let chapters: Vec<(i64, String)> = it.chapters.iter()
        .map(|c| (c.start_position_ticks, c.name.clone().unwrap_or_default())).collect();
    assert_eq!(chapters, [(150_000_000, "Trailhead".to_string()), (600_000_000, "The ridge".to_string())]);
}

#[test]
fn the_media_source_states_the_files_container_and_codecs() {
    let it: BaseItemDto = serde_json::from_value(convert::scene(&scene_fixture(), "s").unwrap()).unwrap();
    let src = &it.media_sources[0];
    assert_eq!(src.container.as_deref(), Some("mkv"), "matroska is reported as Jellyfin names it");
    assert!(src.supports_direct_play && src.supports_transcoding);
    let codecs: Vec<(&str, &str)> = src.media_streams.iter()
        .map(|s| (s.kind.as_str(), s.codec.as_deref().unwrap_or(""))).collect();
    assert_eq!(codecs, [("Video", "h264"), ("Audio", "aac")]);
    assert_eq!(src.media_streams[0].width, Some(640));
    assert_eq!(src.default_audio_stream_index, Some(1));
}

#[test]
fn an_untitled_scene_is_named_after_its_file() {
    let mut s = scene_fixture();
    s["title"] = json!("");
    assert_eq!(convert::scene_title(&s), "Mountain Trail");
}

#[test]
fn the_libraries_are_two_movie_libraries_and_the_series_libraries() {
    let all = convert::views("s", true);
    let views: QueryResult<BaseItemDto> = serde_json::from_value(convert::query_result(all, 8, 0)).unwrap();
    let kinds: Vec<_> = views.items.iter().map(|v| (v.name.as_str(), v.collection_type.as_deref().unwrap_or(""))).collect();
    assert_eq!(kinds, [("Scenes", "movies"), ("Markers", "movies"), ("Galleries", "movies"), ("Groups", "tvshows"), ("Performers", "tvshows"),
        ("Studios", "tvshows"), ("Tags", "tvshows"), ("Saved filters", "tvshows")]);
    assert!(views.items.iter().all(|v| crate::jf::convert::section(v).is_some()), "the app accepts every view as a library");
    assert_eq!(convert::views("s", false).len(), 7, "no saved filters, no Saved filters library");
}

#[test]
fn requests_parse_case_insensitively_and_decode_their_values() {
    let r = Request::parse("/Items?IncludeItemTypes=Movie&searchTerm=tom%20%26%20jerry&Limit=5", Method::Get, None);
    assert_eq!(r.params.get("searchterm").map(String::as_str), Some("tom & jerry"));
    assert_eq!(r.params.get("limit").map(String::as_str), Some("5"));
    assert_eq!(percent_decode("a+b%2Cc%zz"), "a b,c%zz");
}

#[test]
fn a_listing_lists_what_its_types_and_parent_say() {
    let t = |q: &str| target(&Request::parse(&format!("/Items?{q}"), Method::Get, None));
    assert_eq!(t("IncludeItemTypes=Movie"), Target::Scenes);
    assert_eq!(t("IncludeItemTypes=BoxSet"), Target::Nothing, "groups are series, not collections");
    assert_eq!(t("IncludeItemTypes=Series"), Target::Nothing, "series are listed by their library");
    assert_eq!(t(&format!("ParentId={}", ids::guid(Kind::Group, 1))), Target::Scenes, "a group's members are scenes");
}

#[test]
fn the_letter_strip_filters_titles_from_and_before_a_letter() {
    let re = |q: &str| title_regex(&Request::parse(&format!("/Items?{q}"), Method::Get, None));
    assert_eq!(re("NameStartsWith=M").as_deref(), Some("(?i)^m"));
    assert_eq!(re("NameLessThan=c").as_deref(), Some("(?i)^([^a-z]|[a-b])"));
    assert_eq!(re("NameLessThan=a").as_deref(), Some("(?i)^[^a-z]"));
    assert_eq!(re("Limit=1"), None);
}

#[test]
fn a_bitrate_ceiling_picks_the_largest_transcode_that_fits() {
    assert_eq!(resolution_for(None), "ORIGINAL");
    assert_eq!(resolution_for(Some(200_000_000)), "ORIGINAL");
    assert_eq!(resolution_for(Some(8_000_000)), "STANDARD_HD");
    assert_eq!(resolution_for(Some(500_000)), "LOW");
}

#[test]
fn the_probe_answer_is_one_the_sign_in_accepts() {
    let _serial = nj_base::testlock::serial();
    super::set_active_for_test(true);
    let info: PublicSystemInfo = serde_json::from_value(json!({
        "ServerName": "Stash", "Version": "v0.32.1", "ProductName": super::PRODUCT,
        "Id": ids::guid(Kind::Server, 1), "StartupWizardCompleted": true,
    })).unwrap();
    let accepted = crate::jf::auth::is_supported_product(&info.product_name);
    let jellyfin_refused = !crate::jf::auth::is_supported_product("Jellyfin Server");
    super::set_active_for_test(false);
    assert!(accepted, "a Stash server is accepted");
    assert!(jellyfin_refused, "and a Jellyfin one is not, in Native Stash");
}

#[test]
fn stashs_sign_in_page_is_recognised_and_another_is_not() {
    let stash = br#"<html><head><title>Login</title><script src="login/locale"></script></head>
        <body><script>var localeStrings = {"login":"Login"};</script></body></html>"#;
    assert!(is_stash_sign_in_page(stash));
    assert!(!is_stash_sign_in_page(b"<html><title>Login</title><form action=/login></form></html>"));
}

#[test]
fn the_sign_in_form_encodes_both_fields() {
    assert_eq!(sign_in_form("admin", "p&ss w=rd"), "username=admin&password=p%26ss%20w%3Drd");
    assert_eq!(sign_in_form("", ""), "username=&password=");
}

#[test]
fn only_stash_s_session_cookie_counts_as_a_sign_in() {
    let set = |c: &[&str]| c.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(session_cookie(&set(&["other=1", "session=abc=="])).as_deref(), Some("session=abc=="));
    assert_eq!(session_cookie(&set(&["sessionid=1"])), None, "a different name is not the session");
    assert_eq!(session_cookie(&[]), None, "a refused sign-in sets no cookie");
}
