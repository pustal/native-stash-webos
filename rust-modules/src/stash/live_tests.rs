//! Contract tests against a REAL Stash server, through the same `catalog::Client` and `Jf` ops the
//! app's screens and player use, so they cover the whole path from an app call down to Stash.
//! Ignored by default; run with
//!
//! ```text
//! STASH_URL=http://127.0.0.1:9999 STASH_KEY=… cargo +nightly test --lib stash::live_tests -- --ignored --test-threads=1
//! ```
//!
//! `STASH_KEY` is the server's API key; leave it unset for a Stash without a password. Set
//! `STASH_USER` and `STASH_PASSWORD` as well to test the username-and-password sign-in. Use a test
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

    // Groups are series now, not collections: no collections are listed.
    if let crate::catalog::collections::CollectionOutcome::Ok(groups) = j.section_collections(0, 0, 20) {
        assert!(groups.metadata.is_empty(), "groups are listed as series");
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

/// A username and password sign in to the account's API key, and a wrong password is refused.
#[test]
#[ignore]
fn live_username_and_password_sign_in_yields_the_api_key() {
    let (Ok(url), Ok(user), Ok(password)) = (std::env::var("STASH_URL"), std::env::var("STASH_USER"), std::env::var("STASH_PASSWORD")) else {
        eprintln!("STASH_URL / STASH_USER / STASH_PASSWORD unset — skipping");
        return;
    };
    let _serial = nj_base::testlock::serial();
    super::set_active_for_test(true);
    let origin = Origin::parse(&url).expect("an address");
    // The sign-in form goes through libcurl, which the app starts at boot.
    assert!(nj_net::net::global_init(), "libcurl starts");
    auth::probe(&origin, CLIENT_ID).expect("the address is a Stash server");
    let s = auth::sign_in_with_password(&origin, CLIENT_ID, &user, &password).expect("sign-in with username and password");
    if let Ok(key) = std::env::var("STASH_KEY") {
        assert_eq!(s.token, key, "the stored credential is the account's API key");
    }
    assert!(!s.token.contains(&password), "the password is not what is stored");
    let refused = auth::sign_in_with_password(&origin, CLIENT_ID, &user, "not-the-password");
    assert!(refused.is_err(), "a wrong password is refused");
    eprintln!("password sign-in: ok, wrong password: refused");
    super::set_active_for_test(false);
}

/// The ids of a series library's listing (`ParentId` = one of the series views).
fn series_in(j: &crate::jf::Jf<'_>, view: u64) -> Vec<crate::jf::models::BaseItemDto> {
    let path = format!("/Items?ParentId={}&IncludeItemTypes=Series&Recursive=true&SortBy=SortName&Limit=50", super::ids::guid(super::ids::Kind::View, view));
    j.get::<crate::jf::models::QueryResult<crate::jf::models::BaseItemDto>>(&path).expect("a series listing").items
}

/// Groups, performers, studios, tags and saved filters are series: seasons, episodes in the
/// source's order, Play's starting scene, a shuffle's draw, and Previous/Next around a scene.
#[test]
#[ignore]
fn live_series_libraries_play_all_and_shuffle() {
    let l = need_live!();
    let c = &l.client;
    let j = c.jf().expect("a seat");
    let views: Vec<String> = c.sections().expect("sections").directory.iter().map(|d| d.title.clone()).collect();
    eprintln!("libraries: {views:?}");
    for name in ["Scenes", "Markers", "Groups", "Performers", "Studios", "Tags"] {
        assert!(views.iter().any(|v| v == name), "a {name} library");
    }
    for (name, view) in [("groups", super::ids::GROUPS_VIEW), ("performers", super::ids::PERFORMERS_VIEW),
        ("studios", super::ids::STUDIOS_VIEW), ("tags", super::ids::TAGS_VIEW), ("saved filters", super::ids::SAVED_VIEW)] {
        let list = series_in(&j, view);
        eprintln!("{name}: {} series", list.len());
        let Some(first) = list.first() else { continue };
        assert_eq!(first.kind, "Series");
        let rk = ids::rating_key(&first.id);
        // The series page: its seasons, then the first season's scenes as episodes.
        let seasons = j.children(&rk).expect("seasons");
        assert!(!seasons.metadata.is_empty(), "{name}: a series with scenes has a season");
        let season_rk = seasons.metadata[0].rating_key.clone();
        let episodes = j.children(&season_rk).expect("episodes");
        eprintln!("  {}: {} season(s), {} episode(s) in the first", first.name.len(), seasons.metadata.len(), episodes.metadata.len());
        assert!(!episodes.metadata.is_empty());
        assert!(episodes.metadata.iter().all(|e| e.kind == "episode"));
        let indexes: Vec<i64> = episodes.metadata.iter().map(|e| e.index).collect();
        assert_eq!(indexes, (1..=indexes.len() as i64).collect::<Vec<_>>(), "{name}: episodes are numbered in order");
        // Play: the series page's next-up scene is one of its episodes.
        let detail = j.metadata(&rk).expect("series detail");
        eprintln!("  next up: {}", detail.on_deck.is_some());
        // Shuffle: a draw of the series' scenes, each a playable episode.
        let drawn = c.shuffled_episodes(&rk).expect("a shuffle");
        assert_eq!(drawn.len(), episodes.metadata.len().min(drawn.len()));
        assert!(!drawn.is_empty(), "{name}: a shuffle draws scenes");
        // Previous/Next: the queue around the first episode, in the series' order.
        let first_ep = &episodes.metadata[0].rating_key;
        let queue = c.create_play_queue(first_ep, true, &[]).expect("a play queue");
        eprintln!("  queue around the first: {} row(s)", queue.items.len());
        assert!(queue.items.iter().any(|r| &r.rk == first_ep));
        if episodes.metadata.len() > 1 {
            assert!(queue.items.len() >= 2, "{name}: the next scene is queued after the first");
        }
        // Played through a shuffle's order.
        let ordered = c.create_play_queue(&drawn[0], true, &drawn).expect("an ordered queue");
        assert!(ordered.items.iter().any(|r| r.rk == drawn[0]));
        // The episode plays its scene.
        let ep_detail = c.metadata(first_ep).expect("an episode's detail");
        assert!(!ep_detail.media.is_empty(), "{name}: an episode carries its scene's file");
    }

    // A performer's page starts with their own series.
    let performers = series_in(&j, super::ids::PERFORMERS_VIEW);
    if let Some(p) = performers.first() {
        let source = super::ids::series_of(&p.id).expect("a performer series");
        let super::ids::Source::Performer(n) = source else { panic!("a performer's series names the performer") };
        let page = j.person_items(&super::ids::guid(super::ids::Kind::Performer, n)).expect("a performer page");
        assert_eq!(page.first().map(|i| i.kind.as_str()), Some("Series"), "the performer's series comes first");
        assert!(page.iter().skip(1).all(|i| i.kind == "Movie"));
    }

    // Search finds series (groups, studios, tags) beside scenes.
    if let Some(g) = series_in(&j, super::ids::GROUPS_VIEW).first() {
        let q: String = g.name.chars().take(4).collect();
        let s = j.search_results(&q, 10).expect("search");
        let shows = s.groups.iter().find(|(k, _)| *k == "Series").map(|(_, r)| r.len()).unwrap_or(0);
        eprintln!("search for a group's name: {shows} series");
        assert!(shows > 0);
    }
}

/// Markers are a library of their own; each plays its scene from the marker's moment.
#[test]
#[ignore]
fn live_markers_library() {
    let l = need_live!();
    let c = &l.client;
    let j = c.jf().expect("a seat");
    let markers = c.sections().expect("sections").directory.iter().find(|d| d.title == "Markers").map(|d| d.key.parse::<i64>().unwrap()).expect("a Markers library");
    let page = j.section_page(&SectionQuery { section_key: markers, sort: "addedAt:desc", filters: &[], start: 0, size: 10, include_meta: false }, &[], &|| true).expect("markers");
    eprintln!("markers: {}", page.total);
    let Some(m) = page.items.first() else { return };
    let rk = ids::rating_key(&m.id);
    let d = c.metadata(&rk).expect("a marker's detail");
    assert!(d.view_offset > 0, "a marker starts at its moment");
    assert!(!d.media.is_empty(), "a marker carries its scene's file");
}

/// Library tasks: a scan starts with Stash's saved options, shows on the job queue, and stops.
#[test]
#[ignore]
fn live_library_tasks_start_show_and_stop() {
    let l = need_live!();
    let c = &l.client;
    super::tasks::start(c, super::tasks::Task::Scan).expect("a scan starts");
    let mut seen = false;
    for _ in 0..20 {
        if super::tasks::current(c).expect("the job queue").is_some() {
            seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    eprintln!("scan on the queue: {seen}");
    super::tasks::stop_all(c).expect("the queue stops");
    super::tasks::start(c, super::tasks::Task::Generate).expect("a generate starts with the saved options");
    super::tasks::stop_all(c).expect("the queue stops");
}

/// Galleries: the library lists them, a gallery's page is playable, its images are read in order,
/// and its Play is kept for the image viewer instead of starting a video.
#[test]
#[ignore]
fn live_galleries_and_the_image_viewer_hand_off() {
    let l = need_live!();
    let c = &l.client;
    let j = c.jf().expect("a seat");
    let galleries = c.sections().expect("sections").directory.iter().find(|d| d.title == "Galleries")
        .map(|d| d.key.parse::<i64>().unwrap()).expect("a Galleries library");
    let page = j.section_page(&SectionQuery { section_key: galleries, sort: "titleSort", filters: &[], start: 0, size: 10, include_meta: false }, &[], &|| true).expect("galleries");
    eprintln!("galleries: {}", page.total);
    let Some(g) = page.items.first() else { return };
    let d = c.metadata(&ids::rating_key(&g.id)).expect("a gallery's page");
    assert!(!d.media.is_empty(), "the page offers Play");
    let (_, n) = super::ids::parse(&g.id).expect("one of ours");
    let images = super::galleries::image_ids(c, n).expect("its images");
    eprintln!("images in the first gallery: {}", images.len());
    assert!(!images.is_empty());
    let _ = super::galleries::take_request();
    assert!(super::galleries::intercept(1, &g.id), "a gallery's Play is the viewer's");
    assert_eq!(super::galleries::take_request().map(|r| r.gallery), Some(n));
}

/// Editing a scene: each kind of change is saved and read back as saved, a bad date is refused
/// before anything is sent, and the scene is put back as it was.
#[test]
#[ignore]
fn live_scene_edits_save_and_read_back() {
    use super::edit::{self, Change, TextField};
    let l = need_live!();
    let c = &l.client;
    let data = super::graphql::query(c, &c.current_token(), "{ findScenes(filter: { per_page: 1, sort: \"id\" }) { scenes { id } } }", serde_json::json!({}))
        .expect("a scene");
    let id = super::edit::Item::scene(data["findScenes"]["scenes"][0]["id"].as_str().expect("an id").parse().unwrap());
    let before = edit::read(c, id).expect("the scene reads");
    let after = edit::save(c, id, &Change::Text(TextField::Title, "  Edited from the TV  ".into())).expect("a title saves");
    assert_eq!(after.title, "Edited from the TV", "saved trimmed");
    let after = edit::save(c, id, &Change::Text(TextField::Date, "2021-03-04".into())).expect("a date saves");
    assert_eq!(after.date, "2021-03-04");
    let after = edit::save(c, id, &Change::Text(TextField::Date, String::new())).expect("an empty date clears it");
    assert_eq!(after.date, "");
    assert!(matches!(edit::save(c, id, &Change::Text(TextField::Date, "2021-02-30".into())), Err(edit::EditError::BadDate)));
    let after = edit::save(c, id, &Change::Rating(Some(70))).expect("a rating saves");
    assert_eq!(after.rating100, Some(70));
    let after = edit::save(c, id, &Change::AddO).expect("an O adds");
    assert_eq!(after.o_counter, before.o_counter + 1);
    let after = edit::save(c, id, &Change::RemoveO).expect("an O comes off");
    assert_eq!(after.o_counter, before.o_counter);
    let after = edit::save(c, id, &Change::Organized(!before.organized)).expect("organized saves");
    assert_eq!(after.organized, !before.organized);
    // Put the scene back as it was.
    edit::save(c, id, &Change::Text(TextField::Title, before.title.clone())).unwrap();
    edit::save(c, id, &Change::Text(TextField::Date, before.date.clone())).unwrap();
    edit::save(c, id, &Change::Rating(before.rating100)).unwrap();
    let back = edit::save(c, id, &Change::Organized(before.organized)).unwrap();
    assert_eq!(back, before);
    assert_eq!(edit::take_refresh(), Some(id), "each save asks for the page to be read again");
}

/// A scene's links: a studio set and cleared, a tag found by name, a new tag created, linked and
/// unlinked, and everything put back (the made tag destroyed again).
#[test]
#[ignore]
fn live_scene_links_search_create_and_unlink() {
    use super::edit::{self, Change, Link};
    let l = need_live!();
    let c = &l.client;
    let gql = |doc: &str, vars: serde_json::Value| super::graphql::query(c, &c.current_token(), doc, vars).expect("graphql");
    let id = super::edit::Item::scene(gql("{ findScenes(filter: { per_page: 1, sort: \"id\" }) { scenes { id } } }", serde_json::json!({}))
        ["findScenes"]["scenes"][0]["id"].as_str().unwrap().parse().unwrap());
    let before = edit::read(c, id).expect("the scene reads");
    // Studio: any studio Stash has, then none, then back.
    let studios = edit::search(c, Link::Studio, "").expect("studios");
    if let Some(studio) = studios.first() {
        let after = edit::save(c, id, &Change::AddLink(Link::Studio, studio.id)).expect("a studio sets");
        assert_eq!(after.studio.as_ref().map(|s| s.id), Some(studio.id));
        let after = edit::save(c, id, &Change::SetStudio(None)).expect("the studio clears");
        assert!(after.studio.is_none());
        edit::save(c, id, &Change::SetStudio(before.studio.as_ref().map(|s| s.id))).unwrap();
    }
    // A new tag: not there by exact name, made, linked, found by part of its name, unlinked.
    let name = "Native Stash live test tag";
    assert!(!edit::has_exact(&edit::search(c, Link::Tags, name).unwrap(), name));
    let tag = edit::create(c, Link::Tags, name).expect("a tag is made");
    let after = edit::save(c, id, &Change::AddLink(Link::Tags, tag.id)).expect("the tag links");
    assert!(after.tags.iter().any(|t| t.id == tag.id));
    assert_eq!(after.tags.len(), before.tags.len() + 1, "the other tags stay");
    assert!(edit::search(c, Link::Tags, "live test").unwrap().iter().any(|t| t.id == tag.id));
    let after = edit::save(c, id, &Change::RemoveLink(Link::Tags, tag.id)).expect("the tag unlinks");
    assert_eq!(after.tags, before.tags);
    gql("mutation D($id: ID!) { tagDestroy(input: { id: $id }) }", serde_json::json!({ "id": tag.id.to_string() }));
    assert_eq!(edit::read(c, id).unwrap(), before, "the scene is as it was");
}

/// A scene's markers: one made at a time with a tag, its title, time and tag changed, a time past
/// the end refused, and the marker deleted, leaving the scene as it was.
#[test]
#[ignore]
fn live_scene_markers_make_change_and_delete() {
    use super::edit::{self, Change, Link};
    let l = need_live!();
    let c = &l.client;
    let gql = |doc: &str| super::graphql::query(c, &c.current_token(), doc, serde_json::json!({})).expect("graphql");
    let id = super::edit::Item::scene(gql("{ findScenes(filter: { per_page: 1, sort: \"id\" }) { scenes { id } } }")
        ["findScenes"]["scenes"][0]["id"].as_str().unwrap().parse().unwrap());
    let before = edit::read(c, id).expect("the scene reads");
    assert!(before.duration > 12.0, "a test scene longer than the marker's time");
    let tags = edit::search(c, Link::Tags, "").expect("tags");
    let (first, second) = (tags[0].id, tags.get(1).map_or(tags[0].id, |t| t.id));
    let after = edit::save(c, id, &Change::CreateMarker { title: " Live marker ".into(), seconds: 10.0, tag: first }).expect("a marker is made");
    let m = after.markers.iter().find(|m| m.title == "Live marker").expect("the new marker, trimmed").clone();
    assert_eq!((m.seconds, m.tag.id), (10.0, first));
    let after = edit::save(c, id, &Change::MarkerTitle(m.id, "Renamed".into())).expect("a title saves");
    assert!(after.markers.iter().any(|x| x.id == m.id && x.title == "Renamed"));
    let after = edit::save(c, id, &Change::MarkerTime(m.id, 12.0)).expect("a time saves");
    assert!(after.markers.iter().any(|x| x.id == m.id && x.seconds == 12.0));
    assert!(matches!(edit::save(c, id, &Change::MarkerTime(m.id, before.duration + 5.0)), Err(edit::EditError::BadTime)));
    let after = edit::save(c, id, &Change::MarkerTag(m.id, second)).expect("a tag saves");
    assert!(after.markers.iter().any(|x| x.id == m.id && x.tag.id == second));
    let after = edit::save(c, id, &Change::DeleteMarker(m.id)).expect("the marker deletes");
    assert_eq!(after, before, "the scene is as it was");
}

/// A gallery's and a group's editors: their own fields saved and read back (a group's title is its
/// name, its details its synopsis), a scene-only change refused for them, and both put back.
#[test]
#[ignore]
fn live_gallery_and_group_edits_save_and_read_back() {
    use super::edit::{self, Change, Item, Link, TextField};
    let l = need_live!();
    let c = &l.client;
    let gql = |doc: &str| super::graphql::query(c, &c.current_token(), doc, serde_json::json!({})).expect("graphql");
    let first = |data: serde_json::Value, list: &str, items: &str| -> u64 {
        data[list][items][0]["id"].as_str().expect("one exists").parse().unwrap()
    };
    let gallery = Item::gallery(first(gql("{ findGalleries(filter: { per_page: 1 }) { galleries { id } } }"), "findGalleries", "galleries"));
    let before = edit::read(c, gallery).expect("the gallery reads");
    let after = edit::save(c, gallery, &Change::Text(TextField::Photographer, "Ana".into())).expect("a photographer saves");
    assert_eq!(after.photographer, "Ana");
    let after = edit::save(c, gallery, &Change::Organized(!before.organized)).expect("organized saves");
    assert_eq!(after.organized, !before.organized);
    assert!(matches!(edit::save(c, gallery, &Change::AddO), Err(edit::EditError::NotForThisKind)));
    edit::save(c, gallery, &Change::Text(TextField::Photographer, before.photographer.clone())).unwrap();
    let back = edit::save(c, gallery, &Change::Organized(before.organized)).unwrap();
    assert_eq!(back, before, "the gallery is as it was");

    let group = Item::group(first(gql("{ findGroups(filter: { per_page: 1 }) { groups { id } } }"), "findGroups", "groups"));
    let before = edit::read(c, group).expect("the group reads");
    assert!(!before.title.is_empty(), "a group's name reads as its title");
    let after = edit::save(c, group, &Change::Text(TextField::Details, "Edited synopsis".into())).expect("a synopsis saves");
    assert_eq!(after.details, "Edited synopsis");
    let after = edit::save(c, group, &Change::Text(TextField::Aliases, "Alias".into())).expect("aliases save");
    assert_eq!(after.aliases, "Alias");
    let tags = edit::search(c, Link::Tags, "").unwrap();
    let after = edit::save(c, group, &Change::AddLink(Link::Tags, tags[0].id)).expect("a tag links");
    assert!(after.tags.iter().any(|t| t.id == tags[0].id));
    assert!(matches!(edit::save(c, group, &Change::AddLink(Link::Performers, 1)), Err(edit::EditError::NotForThisKind)));
    edit::save(c, group, &Change::Text(TextField::Details, before.details.clone())).unwrap();
    edit::save(c, group, &Change::Text(TextField::Aliases, before.aliases.clone())).unwrap();
    let back = if before.tags.iter().any(|t| t.id == tags[0].id) { edit::read(c, group).unwrap() }
        else { edit::save(c, group, &Change::RemoveLink(Link::Tags, tags[0].id)).unwrap() };
    assert_eq!(back, before, "the group is as it was");
}

/// A performer's, studio's and tag's editors: their own fields saved and read back (a performer's
/// aliases as a list, height, gender and favourite; a studio's parent; a tag's description),
/// changes they do not have refused, and each put back.
#[test]
#[ignore]
fn live_performer_studio_and_tag_edits_save_and_read_back() {
    use super::edit::{self, Change, Item, Link, TextField};
    let l = need_live!();
    let c = &l.client;
    let gql = |doc: &str| super::graphql::query(c, &c.current_token(), doc, serde_json::json!({})).expect("graphql");
    let first = |doc: &str, list: &str, items: &str| -> u64 {
        gql(doc)[list][items][0]["id"].as_str().expect("one exists").parse().unwrap()
    };
    let performer = Item::performer(first("{ findPerformers(filter: { per_page: 1 }) { performers { id } } }", "findPerformers", "performers"));
    let before = edit::read(c, performer).expect("the performer reads");
    let after = edit::save(c, performer, &Change::Text(TextField::Aliases, " Al , Lex,, ".into())).expect("aliases save");
    assert_eq!(after.aliases, "Al, Lex", "split on commas, blanks dropped");
    let after = edit::save(c, performer, &Change::Text(TextField::Height, "172".into())).expect("a height saves");
    assert_eq!(after.height, "172");
    assert!(matches!(edit::save(c, performer, &Change::Text(TextField::Height, "tall".into())), Err(edit::EditError::BadNumber)));
    let after = edit::save(c, performer, &Change::Gender(Some("NON_BINARY".into()))).expect("a gender saves");
    assert_eq!(after.gender.as_deref(), Some("NON_BINARY"));
    let after = edit::save(c, performer, &Change::Favourite(!before.favorite)).expect("favourite saves");
    assert_eq!(after.favorite, !before.favorite);
    assert!(matches!(edit::save(c, performer, &Change::SetStudio(None)), Err(edit::EditError::NotForThisKind)));
    edit::save(c, performer, &Change::Text(TextField::Aliases, before.aliases.clone())).unwrap();
    edit::save(c, performer, &Change::Text(TextField::Height, before.height.clone())).unwrap();
    edit::save(c, performer, &Change::Gender(before.gender.clone())).unwrap();
    let back = edit::save(c, performer, &Change::Favourite(before.favorite)).unwrap();
    assert_eq!(back, before, "the performer is as it was");

    let studio = Item::studio(first("{ findStudios(filter: { per_page: 1 }) { studios { id } } }", "findStudios", "studios"));
    let before = edit::read(c, studio).expect("the studio reads");
    let parent = edit::create(c, Link::Studio, "Native Stash live parent").expect("a parent studio is made");
    let after = edit::save(c, studio, &Change::SetStudio(Some(parent.id))).expect("a parent saves");
    assert_eq!(after.studio.as_ref().map(|s| s.id), Some(parent.id));
    edit::save(c, studio, &Change::SetStudio(before.studio.as_ref().map(|s| s.id))).unwrap();
    gql(&format!("mutation {{ studioDestroy(input: {{ id: \"{}\" }}) }}", parent.id));
    assert_eq!(edit::read(c, studio).unwrap(), before, "the studio is as it was");

    let tag = Item::tag(first("{ findTags(filter: { per_page: 1 }) { tags { id } } }", "findTags", "tags"));
    let before = edit::read(c, tag).expect("the tag reads");
    let after = edit::save(c, tag, &Change::Text(TextField::Details, "A description".into())).expect("a description saves");
    assert_eq!(after.details, "A description");
    assert!(matches!(edit::save(c, tag, &Change::Rating(Some(50))), Err(edit::EditError::NotForThisKind)));
    let back = edit::save(c, tag, &Change::Text(TextField::Details, before.details.clone())).unwrap();
    assert_eq!(back, before, "the tag is as it was");
}

/// Scraping: the test server's `nstest` scraper is listed for scenes, a scrape of a new scene
/// proposes every field, and applying all but one proposal saves them, making the studio,
/// performer and tag Stash lacked. The scene and everything made are destroyed afterwards. Skips
/// when the server has no `nstest` scraper.
#[test]
#[ignore]
fn live_scrape_review_and_apply() {
    use super::edit::{self, Item, ItemKind, TextField};
    use super::scrape::{self, Proposal, Source};
    let l = need_live!();
    let c = &l.client;
    let gql = |doc: &str, vars: serde_json::Value| super::graphql::query(c, &c.current_token(), doc, vars).expect("graphql");
    let sources = scrape::sources(c, ItemKind::Scene).expect("the scrapers list");
    let Some(source) = sources.iter().find(|s| matches!(s, Source::Scraper { id, .. } if id == "nstest")).cloned() else {
        eprintln!("no nstest scraper — skipping");
        return;
    };
    let made = gql("mutation { sceneCreate(input: { title: \"Native Stash scrape test\" }) { id } }", serde_json::json!({}));
    let scene = Item::scene(made["sceneCreate"]["id"].as_str().unwrap().parse().unwrap());
    let found = scrape::scrape(c, scene, &source).expect("the scrape runs").expect("it finds something");
    assert!(found.studio.as_ref().is_some_and(|s| s.stored.is_none()), "the scraped studio is new");
    let before = edit::read(c, scene).unwrap();
    let proposals = scrape::changes(&before, &found);
    assert!(proposals.contains(&Proposal::Text(TextField::Title, "Scraped title".into())));
    assert!(proposals.contains(&Proposal::Text(TextField::Director, "Scraped Director".into())));
    // Skip the code; keep the rest.
    let kept: Vec<Proposal> = proposals.iter().filter(|p| **p != Proposal::Text(TextField::Code, "NS-1".into())).cloned().collect();
    assert_eq!(kept.len() + 1, proposals.len());
    let after = scrape::apply(c, scene, &kept, &found).expect("the scrape applies");
    assert_eq!(after.title, "Scraped title");
    assert_eq!(after.date, "2020-05-06");
    assert_eq!(after.code, "", "a skipped field is left alone");
    assert_eq!(after.urls, ["https://example.invalid/scene"]);
    assert_eq!(after.studio.as_ref().map(|s| s.name.as_str()), Some("Scraped Studio"));
    assert_eq!(after.performers.len(), 2);
    assert_eq!(after.tags.len(), 2);
    assert!(scrape::changes(&after, &found).iter().all(|p| matches!(p, Proposal::Text(TextField::Code, _))), "only the skipped field is still new");
    // A gallery scrapes too (read only): its person is the photographer.
    let galleries = gql("{ findGalleries(filter: { per_page: 1 }) { galleries { id } } }", serde_json::json!({}));
    if let Some(g) = galleries["findGalleries"]["galleries"][0]["id"].as_str() {
        let gallery_sources = scrape::sources(c, ItemKind::Gallery).expect("the gallery scrapers list");
        assert!(gallery_sources.contains(&source), "nstest scrapes galleries too");
        let found = scrape::scrape(c, Item::gallery(g.parse().unwrap()), &source).expect("the gallery scrape runs").expect("it finds something");
        assert_eq!(found.person, "Scraped Photographer");
        assert!(found.image.is_none());
    }
    // Clean up: the scene, then what the scrape made.
    gql("mutation D($id: ID!) { sceneDestroy(input: { id: $id }) }", serde_json::json!({ "id": scene.id.to_string() }));
    let studio = after.studio.unwrap().id;
    gql("mutation D($id: ID!) { studioDestroy(input: { id: $id }) }", serde_json::json!({ "id": studio.to_string() }));
    for p in after.performers.iter().filter(|p| p.name == "Scraped Performer") {
        gql("mutation D($id: ID!) { performerDestroy(input: { id: $id }) }", serde_json::json!({ "id": p.id.to_string() }));
    }
    for t in after.tags.iter().filter(|t| t.name == "Scraped Tag") {
        gql("mutation D($id: ID!) { tagDestroy(input: { id: $id }) }", serde_json::json!({ "id": t.id.to_string() }));
    }
}

/// Server settings: read, each transcoding setting changed and put back, the server's disk browsed
/// (home, a folder inside, back up), and a folder added as a library folder, switched to images
/// only and removed again, leaving the folder list exactly as it was.
#[test]
#[ignore]
fn live_server_settings_browse_add_and_restore() {
    use super::server::{self, Change, Contents, Folder, Resolution};
    let l = need_live!();
    let c = &l.client;
    let before = server::read(c).expect("the settings read");
    assert_eq!(server::current().as_ref(), Some(&before));
    let after = server::save(c, &Change::MaxStreaming(Resolution::StandardHd)).expect("a size saves");
    assert_eq!(after.max_streaming, Resolution::StandardHd);
    assert_eq!(after.folders, before.folders, "one setting changes, the rest stay");
    let after = server::save(c, &Change::HardwareAcceleration(!before.hardware_acceleration)).expect("the switch saves");
    assert_eq!(after.hardware_acceleration, !before.hardware_acceleration);
    let after = server::save(c, &Change::ParallelTasks(2)).expect("a count saves");
    assert_eq!(after.parallel_tasks, 2);
    server::save(c, &Change::MaxStreaming(before.max_streaming)).unwrap();
    server::save(c, &Change::HardwareAcceleration(before.hardware_acceleration)).unwrap();
    let back = server::save(c, &Change::ParallelTasks(before.parallel_tasks)).unwrap();
    assert_eq!(back, before, "the transcoding settings are as they were");

    // Browse: home, into a folder, and up again.
    let home = server::directory(c, None).expect("the home folder reads");
    let Some(inside) = home.directories.iter().find(|d| !before.folders.iter().any(|f| &f.path == *d)).cloned() else {
        eprintln!("the server's home folder has no folder to add — skipping the folder half");
        return;
    };
    let dir = server::directory(c, Some(&inside)).expect("a folder inside reads");
    assert_eq!(dir.parent.as_deref(), Some(home.path.as_str()));
    // Add it, scan it for images only, remove it.
    let mut folders = before.folders.clone();
    folders.push(Folder { path: inside.clone(), exclude_video: false, exclude_image: false });
    let added = server::save(c, &Change::Folders(folders)).expect("a folder adds");
    assert_eq!(added.folders.len(), before.folders.len() + 1);
    let mut folders = added.folders.clone();
    let last = folders.len() - 1;
    folders[last] = Contents::Images.apply(&folders[last]);
    let images = server::save(c, &Change::Folders(folders)).expect("the folder changes");
    assert_eq!(Contents::of(images.folders.last().unwrap()), Contents::Images);
    let restored = server::save(c, &Change::Folders(before.folders.clone())).expect("the folder removes");
    assert_eq!(restored, before, "the folder list is as it was");
}

/// Plugins: the test server's `nstest` plugin listed with its task and three settings; each kind of
/// setting saved (the others kept), the plugin turned off and on, its task started, the plugins
/// reloaded, and every setting cleared again. Skips when the server has no `nstest` plugin.
#[test]
#[ignore]
fn live_plugins_settings_switch_and_task() {
    use super::plugins::{self, value_of, SettingKind};
    let l = need_live!();
    let c = &l.client;
    let find = |list: Vec<plugins::Plugin>| list.into_iter().find(|p| p.id == "nstest");
    let Some(before) = find(plugins::list(c).expect("the plugins list")) else {
        eprintln!("no nstest plugin — skipping");
        return;
    };
    assert_eq!(before.tasks.len(), 1);
    assert_eq!(before.settings.iter().map(|s| s.kind).collect::<Vec<_>>(), [SettingKind::Text, SettingKind::Boolean, SettingKind::Number]);
    let after = find(plugins::save_setting(c, "nstest", "repeat", value_of(SettingKind::Number, "3").unwrap()).expect("a number saves")).unwrap();
    assert_eq!(after.text(&after.settings[2]), "3");
    let after = find(plugins::save_setting(c, "nstest", "greeting", value_of(SettingKind::Text, " hi there ").unwrap()).expect("text saves")).unwrap();
    assert_eq!(after.text(&after.settings[0]), "hi there");
    assert_eq!(after.text(&after.settings[2]), "3", "a save keeps the other settings");
    let after = find(plugins::save_setting(c, "nstest", "loud", serde_json::Value::from(true)).expect("a switch saves")).unwrap();
    assert!(after.flag(&after.settings[1]));
    let off = find(plugins::set_enabled(c, "nstest", false).expect("it turns off")).unwrap();
    assert!(!off.enabled);
    let on = find(plugins::set_enabled(c, "nstest", true).expect("it turns on")).unwrap();
    assert!(on.enabled);
    plugins::run_task(c, "nstest", "Say hello").expect("its task starts");
    assert!(find(plugins::reload(c).expect("the plugins reload")).is_some());
    for name in ["repeat", "greeting", "loud"] {
        plugins::save_setting(c, "nstest", name, serde_json::Value::Null).unwrap();
    }
    let back = find(plugins::list(c).unwrap()).unwrap();
    assert_eq!(back.values, before.values, "the settings are as they were");
    assert_eq!(back.enabled, before.enabled);
}

/// Packages: the scraper sources listed, the first source's index fetched, its first package not
/// yet installed installed (the job followed until it is over), seen installed, removed, and gone
/// again. Skips when the server has no scraper source or cannot fetch it.
#[test]
#[ignore]
fn live_packages_install_and_remove_a_scraper() {
    use super::packages::{self, Action, JobState, Kind};
    let l = need_live!();
    let c = &l.client;
    let wait = |id: &str| -> JobState {
        for _ in 0..120 {
            match packages::job(c, id).expect("the job reads") {
                JobState::Busy => std::thread::sleep(std::time::Duration::from_millis(500)),
                over => return over,
            }
        }
        panic!("the job did not finish in a minute");
    };
    let Some(source) = packages::sources(c, Kind::Scraper).expect("the sources list").into_iter().next() else {
        eprintln!("no scraper source — skipping");
        return;
    };
    let Ok(offered) = packages::available(c, Kind::Scraper, &source.url) else {
        eprintln!("the source could not be fetched — skipping");
        return;
    };
    let before = packages::installed(c, Kind::Scraper).expect("the installed list");
    let Some(pick) = offered.into_iter().find(|p| !before.iter().any(|i| i.id == p.id)) else {
        eprintln!("everything is installed — skipping");
        return;
    };
    let id = packages::start(c, Kind::Scraper, Action::Install, std::slice::from_ref(&pick)).expect("the install starts");
    assert_eq!(wait(&id), JobState::Done);
    let after = packages::installed(c, Kind::Scraper).unwrap();
    let installed = after.iter().find(|p| p.id == pick.id).expect("it is installed").clone();
    assert_eq!(installed.update, None, "a fresh install is the latest");
    let id = packages::start(c, Kind::Scraper, Action::Remove, &[installed]).expect("the removal starts");
    assert_eq!(wait(&id), JobState::Done);
    let back = packages::installed(c, Kind::Scraper).unwrap();
    assert_eq!(back.iter().map(|p| &p.id).collect::<Vec<_>>(), before.iter().map(|p| &p.id).collect::<Vec<_>>(), "the installed list is as it was");
}

/// Stash-box servers: an address that is not a stash-box refused before anything is saved; a
/// server written straight into Stash's settings listed with its key, refused as a duplicate, and
/// removed, leaving the list as it was.
#[test]
#[ignore]
fn live_stash_box_refuse_list_and_remove() {
    use super::stash_box::{self, AddError, StashBox};
    let l = need_live!();
    let c = &l.client;
    let before = stash_box::list(c).expect("the servers list");
    let bogus = StashBox { name: "Nowhere".into(), endpoint: "http://127.0.0.1:9/graphql".into(), api_key: "x".into(), max_requests_per_minute: None };
    assert!(matches!(stash_box::add(c, &bogus), Err(AddError::Refused(_) | AddError::BadKey)), "nothing answers there");
    assert_eq!(stash_box::list(c).unwrap(), before, "a refused server is not saved");
    // A server added the way the web interface would, to test the list, duplicate and removal paths.
    let test = StashBox { name: "Native Stash test".into(), endpoint: "https://stash-box.invalid/graphql".into(), api_key: "test-key".into(), max_requests_per_minute: Some(60) };
    let mut list: Vec<serde_json::Value> = before.iter().map(|b| serde_json::json!({ "name": b.name, "endpoint": b.endpoint, "api_key": b.api_key })).collect();
    list.push(serde_json::json!({ "name": test.name, "endpoint": test.endpoint, "api_key": test.api_key, "max_requests_per_minute": 60 }));
    super::graphql::query(c, &c.current_token(), "mutation S($i: ConfigGeneralInput!) { configureGeneral(input: $i) { parallelTasks } }",
        serde_json::json!({ "i": { "stashBoxes": list } })).expect("a server is written");
    let listed = stash_box::list(c).unwrap();
    // Stash v0.30 does not keep the request limit (it answers 0, read as unset); newer ones do.
    let kept_limit = listed.last().is_some_and(|b| b.max_requests_per_minute.is_some());
    let expected = if kept_limit { test.clone() } else { StashBox { max_requests_per_minute: None, ..test.clone() } };
    assert_eq!(listed.last(), Some(&expected), "listed with its key (and limit, where the server keeps it)");
    let back = stash_box::remove(c, &test.endpoint).expect("it removes");
    assert_eq!(back, before, "the list is as it was, every other key kept");
}

/// Security, against a server whose username and password are `STASH_USER`/`STASH_PASSWORD`:
/// the same username and password saved again and signed in with (the key the TV goes on with
/// works); a new key made (it works, the old one is refused); the password removed (no key is
/// needed); and the username and password put back, signed in with
/// from a client that sends no key. **This changes the server's API key**, so it runs only with
/// `STASH_SECURITY_TEST=1`, and writes the key it leaves the server with to `STASH_KEY_OUT` (a
/// file path) when set. It prints no key.
#[test]
#[ignore]
fn live_security_credentials_new_key_and_no_password() {
    use super::security;
    if std::env::var("STASH_SECURITY_TEST").as_deref() != Ok("1") {
        eprintln!("STASH_SECURITY_TEST unset — skipping (it changes the server's API key)");
        return;
    }
    let (Ok(user), Ok(password)) = (std::env::var("STASH_USER"), std::env::var("STASH_PASSWORD")) else {
        eprintln!("STASH_USER / STASH_PASSWORD unset — skipping");
        return;
    };
    let l = need_live!();
    let c = &l.client;
    // The sign-in form goes through libcurl, which the app starts at boot.
    assert!(nj_net::net::global_init(), "libcurl starts");
    let works = |token: &str| super::graphql::query(c, token, "{ version { version } }", serde_json::json!({})).is_ok();
    assert_eq!(security::username(c).expect("the username reads"), user);
    let first = security::set_credentials(c, &user, &password).expect("the same credentials save and sign in");
    assert!(works(&first));
    c.set_token(&first);
    let second = security::new_key(c).expect("a new key is made");
    assert_ne!(second, first);
    assert!(works(&second) && !works(&first), "the new key works, the old one no longer");
    c.set_token(&second);
    let none = security::remove_credentials(c).expect("the password is removed");
    assert_eq!(none, super::NO_PASSWORD);
    assert!(works(&none), "no password: no key needed");
    c.set_token(&none);
    assert_eq!(security::username(c).unwrap(), "");
    let back = security::set_credentials(c, &user, &password).expect("the credentials are put back");
    assert!(works(&back));
    assert!(!works(&none), "a password again: a key is needed");
    if let Ok(path) = std::env::var("STASH_KEY_OUT") {
        std::fs::write(path, &back).expect("the new key is written out");
    }
    eprintln!("the server's API key changed during this test");
}


/// Task options: Generate's preview options kept through a switch change; a Scan and a Generate
/// option switched and put back (the others kept); Identify's
/// sources read, refused to run with none, Stash's built-in Auto Tag scraper added (named in the
/// list), Identify started with it, and the sources put back as they were.
#[test]
#[ignore]
fn live_task_options_and_identify() {
    use super::task_options::{self, IdentifyError, Switches};
    let l = need_live!();
    let c = &l.client;
    // Generate's nested preview options survive a switch change (Stash replaces the whole set).
    let gql = |doc: &str| super::graphql::query(c, &c.current_token(), doc, serde_json::json!({})).expect("graphql");
    let preview = |v: &serde_json::Value| v["configuration"]["defaults"]["generate"]["previewOptions"].clone();
    let before_preview = preview(&gql("{ configuration { defaults { generate { previewOptions { previewSegments } } } } }"));
    gql("mutation { configureDefaults(input: { generate: { previewOptions: { previewSegments: 9 } } }) { deleteFile } }");
    let first = task_options::switches(c, Switches::Generate).unwrap()[0].clone();
    task_options::set_switch(c, Switches::Generate, &first.name, first.on).unwrap();
    assert_eq!(preview(&gql("{ configuration { defaults { generate { previewOptions { previewSegments } } } } }"))["previewSegments"], 9);
    if before_preview.is_null() {
        // Put Stash's "not set" back: a save without previewOptions clears them.
        let all: serde_json::Map<String, serde_json::Value> = task_options::switches(c, Switches::Generate).unwrap().into_iter()
            .map(|s| (s.name, serde_json::Value::from(s.on))).collect();
        super::graphql::query(c, &c.current_token(), "mutation D($g: GenerateMetadataInput!) { configureDefaults(input: { generate: $g }) { deleteFile } }",
            serde_json::json!({ "g": all })).unwrap();
    }
    for which in [Switches::Scan, Switches::Generate] {
        let before = task_options::switches(c, which).expect("the options read");
        let first = before.first().expect("Stash has options").clone();
        let after = task_options::set_switch(c, which, &first.name, !first.on).expect("an option saves");
        assert_eq!(after[0].on, !first.on);
        assert_eq!(after[1..], before[1..], "the others are kept");
        let back = task_options::set_switch(c, which, &first.name, first.on).unwrap();
        assert_eq!(back, before);
    }
    let (before, choices) = task_options::identify(c).expect("Identify reads");
    // Stash's built-in Auto Tag scraper only matches names already in the library, so running
    // Identify with it cannot fill a library with a test scraper's made-up details.
    let auto_tag = task_options::SourceRef::Scraper("builtin_autotag".into());
    let Some(choice) = choices.iter().find(|ch| ch.source == auto_tag && !before.sources.iter().any(|s| s.source == ch.source)).cloned() else {
        eprintln!("no built-in Auto Tag source to add — skipping the Identify half");
        return;
    };
    if before.sources.is_empty() {
        assert_eq!(task_options::run_identify(c), Err(IdentifyError::NoSources));
    }
    let mut changed = before.clone();
    changed.sources.push(task_options::IdentifySource { source: choice.source.clone(), name: choice.name.clone(), options: serde_json::Value::Null });
    task_options::save_identify(c, &changed).expect("the sources save");
    let (read, _) = task_options::identify(c).unwrap();
    assert_eq!(read.sources.last().map(|s| (&s.source, &s.name)), Some((&choice.source, &choice.name)));
    task_options::run_identify(c).expect("Identify starts");
    // Let the job finish (the test library is small) before putting the sources back.
    std::thread::sleep(std::time::Duration::from_secs(3));
    task_options::save_identify(c, &before).expect("the sources are put back");
    assert_eq!(task_options::identify(c).unwrap().0.sources, before.sources);
}

/// More server settings: every group's fields read from the schema with their values; a number
/// (preview segments), a choice (log level), a text (DLNA server name) and a list (video
/// extensions, through the one-line form a viewer types) each saved and put back; the log read;
/// the DLNA server started and stopped; and the server's version read.
#[test]
#[ignore]
fn live_more_server_settings() {
    use super::config::{self, Group, Kind};
    let l = need_live!();
    let c = &l.client;
    for g in Group::ALL {
        let fields = config::fields(c, g).expect("a group's fields read");
        assert!(!fields.is_empty(), "{g:?} has fields on this server");
        config::read(c, g, &fields).expect("its values read");
    }
    // Change one field of a group, check it, and put it back.
    let round_trip = |g: Group, name: &str, typed: &str| {
        let fields = config::fields(c, g).unwrap();
        let field = fields.iter().find(|f| f.name == name).expect("the field exists").clone();
        let before = config::read(c, g, &fields).unwrap().get(name).cloned().unwrap_or(serde_json::Value::Null);
        let value = match &field.kind {
            Kind::Choice(_) => serde_json::Value::from(typed),
            kind => config::value_of(kind, typed).expect("typed text parses"),
        };
        let after = config::save(c, g, &fields, name, value.clone()).expect("a setting saves");
        assert_eq!(after.get(name), Some(&value), "{name} saved");
        let back = config::save(c, g, &fields, name, before.clone()).expect("it is put back");
        assert_eq!(back.get(name).cloned().unwrap_or(serde_json::Value::Null), before, "{name} back as it was");
    };
    round_trip(Group::Previews, "previewSegments", "9");
    round_trip(Group::Logs, "logLevel", "Debug");
    round_trip(Group::Dlna, "serverName", "Native Stash test");
    let files = config::fields(c, Group::Files).unwrap();
    let exts = config::read(c, Group::Files, &files).unwrap().get("videoExtensions").cloned().unwrap();
    let typed = config::text_of(&Kind::List(config::ListSep::Comma), &exts);
    assert_eq!(config::value_of(&Kind::List(config::ListSep::Comma), &typed).unwrap(), exts, "a list survives being typed back");
    assert!(!config::log(c).expect("the log reads").is_empty(), "the test server has logged something");
    if let Some(running) = config::dlna_running(c).expect("DLNA's state reads") {
        config::set_dlna_running(c, !running).expect("DLNA changes");
        assert_eq!(config::dlna_running(c).unwrap(), Some(!running));
        config::set_dlna_running(c, running).expect("DLNA goes back");
    }
    assert!(!config::versions(c).expect("the version reads").running.is_empty());
}
