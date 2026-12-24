//! Contract tests against a REAL Stash server, through the same `catalog::Client` and `Jf` ops the
//! app's screens and player use, so they cover the whole path from an app call down to Stash.
//! Ignored by default; run with
//!
//! ```text
//! STASH_URL=http://127.0.0.1:9999 STASH_KEY=… cargo +nightly test --lib stash::live_tests -- --ignored --test-threads=1
//! ```
//!
//! `STASH_KEY` is the server's API key; leave it unset for a Stash without a password. Use a test
//! library: the playback test writes a resume point and play counts. The tests print counts and
//! verdicts only, never titles, paths or keys.
use crate::catalog::{Client, Origin, SectionQuery, TimelineReport, TimelineState, TranscodeOffset, TranscodeSpec};
use crate::jf::{auth, ids, seat};

const CLIENT_ID: &str = "nativestash-stash-live-test";

/// A signed-in client for the server `STASH_URL` names, holding the test lock and the Stash
/// backend switch for as long as it lives.
struct Live {
    client: Client,
    _serial: nj_base::testlock::Serial,
}

impl Drop for Live {
    fn drop(&mut self) {
        super::set_active_for_test(false);
    }
}

fn live() -> Option<Live> {
    let url = std::env::var("STASH_URL").ok()?;
    let key = std::env::var("STASH_KEY").unwrap_or_default();
    let serial = nj_base::testlock::serial();
    super::set_active_for_test(true);
    let origin = Origin::parse(&url)?;
    let info = auth::probe(&origin, CLIENT_ID).expect("the address is a Stash server");
    assert!(info.startup_wizard_completed, "the test server has been set up");
    // An API key goes in the password field, with no username.
    let s = auth::sign_in_with_password(&origin, CLIENT_ID, "", &key).expect("sign-in with the API key");
    seat::register_with(&origin, s.seat());
    Some(Live { client: crate::catalog::unregistered_client(origin, &s.token, CLIENT_ID), _serial: serial })
}

macro_rules! need_live {
    () => {
        match live() {
            Some(l) => l,
            None => {
                eprintln!("STASH_URL unset — skipping");
                return;
            }
        }
    };
}

fn scenes_section(c: &Client) -> i64 {
    let secs = c.sections().expect("sections");
    let scenes = secs.directory.iter().find(|d| d.title == "Scenes").expect("a Scenes library");
    scenes.key.parse().expect("a numeric section key")
}

#[test]
#[ignore]
fn live_libraries_pages_artwork_and_filters() {
    let l = need_live!();
    let c = &l.client;
    let scenes = scenes_section(c);
    let j = c.jf().expect("a seat");
    let page = j
        .section_page(&SectionQuery { section_key: scenes, sort: "addedAt:desc", filters: &[], start: 0, size: 5, include_meta: true }, &[], &|| true)
        .expect("page");
    eprintln!("scenes: total {} page {}", page.total, page.items.len());
    assert!(page.total > 0 && page.total >= page.items.len() as i64);
    assert!(page.meta.as_ref().is_some_and(|m| !m.types[0].sort.is_empty()));

    // A second page of a different size starts where the first left off, and an unaligned start
    // (the app's read-ahead) gives the same rows as the aligned listing.
    let all = j.section_page(&SectionQuery { section_key: scenes, sort: "titleSort", filters: &[], start: 0, size: 6, include_meta: false }, &[], &|| true).unwrap();
    let tail = j.section_page(&SectionQuery { section_key: scenes, sort: "titleSort", filters: &[], start: 2, size: 3, include_meta: false }, &[], &|| true).unwrap();
    let ids_of = |p: &crate::jf::JfPage| p.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids_of(&tail), ids_of(&all)[2..(2 + tail.items.len()).min(all.items.len())]);

    let first = &page.items[0];
    let img = c.image_transcode_path(&crate::jf::images::primary(first), 300, 170, false);
    assert!(img.starts_with("/Items/") && img.contains("/Images/Primary"), "artwork is asked for as Jellyfin's");
    let bytes = c.fetch_built(&img).expect("cover bytes from Stash");
    assert!(bytes.len() > 1000, "a real image, {} bytes", bytes.len());

    let genres = c.section_directory(scenes, "genre", None).expect("tags as genres");
    eprintln!("tags: {}", genres.directory.len());
    if let Some(g) = genres.directory.first() {
        let f = vec![("genre".to_string(), g.key.clone())];
        let p = j.section_page(&SectionQuery { section_key: scenes, sort: "titleSort", filters: &f, start: 0, size: 50, include_meta: false }, &[], &|| true).expect("tag page");
        assert!(p.total > 0 && p.total <= page.total, "a used tag lists some scenes, not all of a bigger library");
    }
    let unwatched = vec![("unwatched".to_string(), "1".to_string())];
    let p = j.section_page(&SectionQuery { section_key: scenes, sort: "titleSort", filters: &unwatched, start: 0, size: 50, include_meta: false }, &[], &|| true).unwrap();
    assert!(p.items.iter().all(|i| i.user_data.as_ref().is_none_or(|u| u.play_count == 0)));
    let before = |letter| j.count_before(scenes, "Movie", &[], letter).expect("letter count");
    assert!(before('a') <= before('m') && before('m') <= before('z') && before('z') <= page.total);
}

#[test]
#[ignore]
fn live_home_detail_people_groups_and_search() {
    let l = need_live!();
    let c = &l.client;
    let j = c.jf().expect("a seat");
    let shelves = j.home_shelves(12).expect("home shelves").shelves;
    eprintln!("home shelves: {:?}", shelves.iter().map(|s| (s.identifier.as_str(), s.items.len())).collect::<Vec<_>>());
    assert!(!shelves.is_empty(), "Recently added");
    let cw = j.continue_watching_items(12).expect("continue watching");
    eprintln!("continue watching: {}", cw.len());
    let lh = j.library_shelves(scenes_section(c), 10).expect("library shelves");
    eprintln!("library shelves: {:?}", lh.iter().map(|s| (s.identifier.as_str(), s.items.len())).collect::<Vec<_>>());

    let rk = ids::rating_key(&shelves[0].items[0].id);
    let d = c.metadata(&rk).expect("detail");
    eprintln!("detail: kind {} media {} chapters {} roles {}", d.kind, d.media.len(), d.chapter.len(), d.role.len());
    assert_eq!(d.kind, "movie");
    assert!(!d.media.is_empty(), "a scene carries its file");
    let p = &d.media[0].part[0];
    assert!(p.key.starts_with("/Videos/") && p.key.contains("static=true"));
    let _ = j.similar_items(&d.rating_key).expect("similar");
    let _ = c.extras(&d.rating_key).expect("extras");

    // Every performer of the scene is a person with a filmography that includes it.
    if let Some(role) = d.role.first() {
        let films = j.person_items(&role.tag_key).expect("filmography");
        assert!(films.iter().any(|f| ids::rating_key(&f.id) == rk), "the performer's scenes include this one");
        let profile = j.person_profile(&role.tag_key).expect("profile");
        eprintln!("person: bio {} born {}", !profile.bio.is_empty(), !profile.born.is_empty());
    }

    // Groups are collections, their scenes in running order.
    if let crate::catalog::collections::CollectionOutcome::Ok(groups) = j.section_collections(0, 0, 20) {
        eprintln!("groups: {}", groups.metadata.len());
        if let Some(g) = groups.metadata.first() {
            match j.collection_members(&g.rating_key, 0, 0) {
                crate::catalog::collections::CollectionOutcome::Ok(m) => eprintln!("group members: {}", m.items.len()),
                _ => panic!("a group's members could not be read"),
            }
        }
    }

    let q: String = d.title.chars().take(4).collect();
    let s = j.search_results(&q, 10).expect("search");
    let hits: usize = s.groups.iter().map(|(_, rows)| rows.len()).sum::<usize>() + s.people.len();
    eprintln!("search groups {} hits {hits}", s.groups.len());
    assert!(hits > 0, "a scene's own title prefix finds something");
}

#[test]
#[ignore]
fn live_playback_reports_and_watched_state() {
    let l = need_live!();
    let c = &l.client;
    let scenes = scenes_section(c);
    let page = c.jf().expect("a seat")
        .section_page(&SectionQuery { section_key: scenes, sort: "titleSort", filters: &[], start: 0, size: 1, include_meta: false }, &[], &|| true)
        .expect("page");
    let rk = ids::rating_key(&page.items[0].id);
    let d = c.metadata(&rk).expect("detail");
    let part = d.media[0].part[0].key.clone();

    let session = "stash-live-test-session";
    let n = c.negotiate(&crate::catalog::PlaybackAsk {
        rk: &rk, session, media_source_id: crate::jf::convert::media_source_id(&part), audio_index: None,
        subtitle_index: None, start_ticks: 0, ceiling: None,
        direct_play: true, live: false, direct_unproven: false, video_copy: true, forced: false, burn: false, hls_segment_secs: None,
        caps: nj_platform::devcaps::caps(),
    }).playable().expect("negotiated");
    eprintln!("negotiated: {} video {}->{} audio {}->{}", n.method.as_str(), n.video.source, n.video.output, n.audio.source, n.audio.output);

    let url = c.direct_play_url(&part, session);
    assert!(url.path.contains("/scene/") && url.path.contains("/stream"), "the original file, from Stash");
    // The ranged GET the player makes first.
    let r = crate::http::request_bulk(c.origin(), &url.path, crate::http::Method::Get, &["Range: bytes=0-1023"], None).expect("range");
    assert!(r.status == 206 || r.status == 200, "direct play answered {}", r.status);

    for (t, state) in [(1000, TimelineState::Playing), (6000, TimelineState::Paused), (9000, TimelineState::Stopped)] {
        let ok = c.timeline(&TimelineReport { rating_key: &rk, state, time_ms: t, duration_ms: d.duration, session, presented: true,
            play_queue_id: "", play_queue_item_id: "", audio_stream_id: 0, subtitle_stream_id: 0 });
        assert!(ok, "{} report", state.as_str());
    }

    let spec = TranscodeSpec {
        rating_key: &rk, session: "stash-live-test-encode", encoder_session: "stash-live-test-encode", continues: "",
        contract: crate::catalog::EncodeContract { remux: false, no_video_copy: true,
            ceiling: Some(crate::catalog::Ceiling { max_kbps: 3000, max_w: 1280, max_h: 720 }), ..Default::default() },
        audio_stream_id: 0, subtitle_stream_id: 0, offset: TranscodeOffset::from_seconds(30),
        caps: nj_platform::devcaps::caps(),
    };
    let enc = c.transcode(&spec).playable().expect("transcode");
    eprintln!("encode: {} video {}->{} audio {}->{} url-kind {}", enc.method.as_str(), enc.video.source, enc.video.output,
        enc.audio.source, enc.audio.output, if enc.url.contains(".m3u8") { "hls" } else { "progressive" });
    assert_eq!(enc.method, crate::catalog::PlayMethod::Transcode);
    assert!(enc.url.contains("/scene/") && enc.url.contains("apikey=").eq(&std::env::var("STASH_KEY").is_ok_and(|k| !k.is_empty())));
    let start = crate::catalog::StreamUrl::parse(&enc.url);
    let first = crate::jf::live_tests::first_bytes(c.origin(), &start.path);
    eprintln!("encode first bytes: {:?}", first.as_ref().map(|(s, n)| (s.as_str(), n)));
    assert!(first.is_some_and(|(s, n)| s.contains(" 200 ") && n > 0));
    assert!(c.transcode_stop("stash-live-test-encode"));

    assert!(c.scrobble(&rk));
    assert!(c.metadata(&rk).unwrap().view_count > 0);
    assert!(c.unscrobble(&rk));
    assert_eq!(c.metadata(&rk).unwrap().view_count, 0);
}
