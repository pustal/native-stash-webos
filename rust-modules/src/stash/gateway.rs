//! **The gateway**: answers each Jellyfin request the app makes from Stash's GraphQL API.
//!
//! [`answer`] is called by `catalog::Client::jf_send` in place of a network request. It reads the
//! request (method, path and query, JSON body), runs the GraphQL it needs, and returns a reply
//! shaped like the one a Jellyfin server sends, so the caller cannot tell the difference. A
//! request with no Stash counterpart answers `404` and is logged (`stash: no answer for …`), which
//! is how a gap shows up in the event log rather than as a wrong screen.
//!
//! What each request becomes:
//!
//! | Request                                   | From Stash                                              |
//! | ----------------------------------------- | ------------------------------------------------------- |
//! | `GET /System/Info/Public`                 | `version`, `systemStatus` (the probe)                   |
//! | `POST /Users/AuthenticateByName`          | the API key, checked, or a username and password traded |
//! |                                           | for it on Stash's sign-in page                          |
//! | `GET /Users/Me`                           | the account's username                                  |
//! | `GET /UserViews`                          | the libraries ([`convert::views`])                      |
//! | `GET /Items`                              | a listing, a search, a performer's page, favourites, or |
//! |                                           | the items named by `Ids`; series libraries and series   |
//! |                                           | contents are [`series`]'s, markers [`markers`]'         |
//! | `GET /Items/{id}`                         | one scene, performer, marker, series, season, episode   |
//! | `GET /Items/Latest`                       | the newest scenes, markers, groups or performers        |
//! | `GET /UserItems/Resume`                   | scenes with a resume point, last played first           |
//! | `GET /Shows/…`                            | a series' seasons, episodes and next scene ([`series`]) |
//! | `GET /Items/{id}/Similar`                 | scenes sharing a performer, studio or tag               |
//! | `GET /Items/Filters`, `/Items/Filters2`   | the tags and studios used on scenes                     |
//! | `GET /Persons`                            | performers matching a search, or the favourite ones     |
//! | `POST /Items/{id}/PlaybackInfo`           | the scene's file; a Stash transcode when asked for      |
//! | `POST /Sessions/Playing…`                 | resume point and play count ([`super::sessions`])       |
//! | `POST`/`DELETE /UserPlayedItems/{id}`     | `sceneAddPlay` / `sceneResetPlayCount`, for a scene or  |
//! |                                           | each scene of a series or season                        |
//! | `POST`/`DELETE /UserFavoriteItems/{id}`   | a performer's, studio's or tag's favourite flag         |
//!
//! Requests for things Stash does not have (TV shows, Live TV, Quick Connect, intros, media
//! segments, special features) get the empty answer a Jellyfin server without them gives.
use super::convert::{self, text};
use super::graphql::{self, GqlError};
use super::ids::{self, Kind};
use super::{galleries, markers, media, queries, saved, series, sessions};
use crate::catalog::Client;
use crate::http::{Method, Reply};
use serde_json::{json, Value};
use std::collections::HashMap;

/// The most items one listing request returns when it names no limit. Jellyfin answers such a
/// request with everything; a big Stash library would make that a very large answer, and the app
/// only asks without a limit for short lists (a group's members, a scene's chapters).
const UNBOUNDED_LIMIT: i64 = 500;

/// Answer one Jellyfin request from Stash. `None` when the server could not be reached, which the
/// caller treats exactly like a network failure.
pub(crate) fn answer(client: &Client, path: &str, method: Method, body: Option<&[u8]>) -> Option<Reply> {
    let req = Request::parse(path, method, body);
    // A developer build logs what each screen asks for — the path and the names of its parameters,
    // never their values (a search, a key) — which is how a screen's requests are mapped.
    #[cfg(feature = "devtriggers")]
    {
        let mut names: Vec<&str> = req.params.keys().map(String::as_str).collect();
        names.sort_unstable();
        nj_base::eventlog::log(&format!("stash: {} /{} [{}]", method.as_str(), req.segments.join("/"), names.join(",")));
    }
    let ctx = Ctx {
        client,
        token: client.current_token(),
        server_id: ids::guid(Kind::Server, ids::server_number(&client.origin().server_url())),
    };
    match route(&ctx, &req) {
        Ok(reply) => Some(reply),
        Err(GqlError::Transport) => None,
        Err(GqlError::Unauthorized) => Some(status(401)),
        Err(GqlError::Status(code)) => Some(status(code)),
        Err(GqlError::Server(_)) | Err(GqlError::Malformed) => Some(status(500)),
    }
}

/// One parsed request.
pub(super) struct Request {
    pub(super) method: Method,
    /// The path's segments, without the query (`["Items", "Latest"]`).
    pub(super) segments: Vec<String>,
    /// The query parameters, keys lower-cased (Jellyfin's are case-insensitive), values decoded.
    pub(super) params: HashMap<String, String>,
    /// The JSON body, or `Null`.
    pub(super) body: Value,
}

impl Request {
    pub(super) fn parse(path: &str, method: Method, body: Option<&[u8]>) -> Self {
        let (p, q) = path.split_once('?').unwrap_or((path, ""));
        let segments = p.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
        let params = q.split('&').filter_map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (!k.is_empty()).then(|| (k.to_ascii_lowercase(), percent_decode(v)))
        }).collect();
        let body = body.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(Value::Null);
        Self { method, segments, params, body }
    }

    pub(super) fn param(&self, key: &str) -> Option<&str> {
        self.params.get(key).map(String::as_str).filter(|v| !v.is_empty())
    }

    pub(super) fn int(&self, key: &str) -> Option<i64> {
        self.param(key)?.parse().ok()
    }

    /// A comma-separated list parameter.
    pub(super) fn list(&self, key: &str) -> Vec<String> {
        self.param(key).map(|v| v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    }
}

/// What every handler needs.
pub(super) struct Ctx<'a> {
    pub(super) client: &'a Client,
    pub(super) token: String,
    pub(super) server_id: String,
}

impl Ctx<'_> {
    pub(super) fn gql(&self, document: &str, variables: Value) -> Result<Value, GqlError> {
        graphql::query(self.client, &self.token, document, variables)
    }
}

pub(super) type Answer = Result<Reply, GqlError>;

fn route(ctx: &Ctx<'_>, req: &Request) -> Answer {
    use Method::{Delete, Get, Post};
    let segs: Vec<&str> = req.segments.iter().map(String::as_str).collect();
    match (req.method, segs.as_slice()) {
        (Get, ["System", "Info", "Public"]) | (Get, ["System", "Info"]) => system_info(ctx),
        (Get, ["Users", "Public"]) => Ok(ok(json!([]))),
        (Post, ["Users", "AuthenticateByName"]) => authenticate(ctx, req),
        (Get, ["Users", "Me"]) => me(ctx),
        (Post, ["Users", "Configuration"]) | (Post, ["Sessions", "Capabilities", ..]) | (Post, ["Sessions", "Logout"]) => Ok(status(204)),
        (Get, ["QuickConnect", "Enabled"]) => Ok(ok(json!(false))),
        (_, ["QuickConnect", ..]) => Ok(status(401)),
        (Get, ["UserViews"]) => {
            let views = convert::views(&ctx.server_id, saved::any(ctx));
            let n = views.len() as i64;
            Ok(ok(convert::query_result(views, n, 0)))
        }
        (Get, ["Items"]) => items(ctx, req),
        (Get, ["Items", "Latest"]) => latest(ctx, req),
        (Get, ["Items", "Filters"]) | (Get, ["Items", "Filters2"]) => filters(ctx, req),
        (Get, ["UserItems", "Resume"]) => resume(ctx, req),
        (Get, ["Items", id]) => item(ctx, id),
        (Get, ["Items", id, "Similar"]) => similar(ctx, req, id),
        (Get, ["Items", _, "SpecialFeatures"]) | (Get, ["Items", _, "LocalTrailers"]) => Ok(ok(json!([]))),
        (Get, ["Items", _, "Intros"]) | (Get, ["Items", _, "Collections"]) | (Get, ["Items", _, "ThemeMedia"]) => Ok(ok(empty())),
        (Post, ["Items", id, "PlaybackInfo"]) => playback_info(ctx, req, id),
        (Get, ["Persons"]) => persons(ctx, req),
        (Get, ["Shows", "NextUp"]) => series::next_up(ctx, req),
        (Get, ["Shows", id, "Seasons"]) => series::seasons(ctx, id),
        (Get, ["Shows", id, "Episodes"]) => series::episodes(ctx, req, id),
        (Get, ["Shows", ..]) | (Get, ["LiveTv", ..]) | (Get, ["MediaSegments", _]) | (Get, ["Playlists", ..]) => Ok(ok(empty())),
        (Get, ["Localization", "Cultures"]) => Ok(ok(cultures())),
        (Post, ["Sessions", "Playing"]) => session(ctx, req, sessions::Report::Start),
        (Post, ["Sessions", "Playing", "Progress"]) | (Post, ["Sessions", "Playing", "Ping"]) => session(ctx, req, sessions::Report::Progress),
        (Post, ["Sessions", "Playing", "Stopped"]) => session(ctx, req, sessions::Report::Stop),
        (Delete, ["Videos", "ActiveEncodings"]) => Ok(status(204)),
        (Post, ["UserPlayedItems", id]) => played(ctx, id, true),
        (Delete, ["UserPlayedItems", id]) => played(ctx, id, false),
        (Post, ["UserFavoriteItems", id]) => favourite(ctx, id, true),
        (Delete, ["UserFavoriteItems", id]) => favourite(ctx, id, false),
        _ => {
            nj_base::eventlog::log(&format!("stash: no answer for {} /{}", req.method.as_str(), req.segments.join("/")));
            Ok(status(404))
        }
    }
}

// ---- replies --------------------------------------------------------------------------------

pub(super) fn ok(v: Value) -> Reply {
    Reply { status: 200, body: serde_json::to_vec(&v).unwrap_or_default(), peer_pin: None }
}

pub(super) fn status(code: i32) -> Reply {
    Reply { status: code, body: Vec::new(), peer_pin: None }
}

pub(super) fn empty() -> Value {
    convert::query_result(Vec::new(), 0, 0)
}

/// The languages menu (`/Localization/Cultures`). Stash files carry no language, so the menu is
/// only there for the subtitle and audio preferences the settings screen shows.
fn cultures() -> Value {
    json!([
        { "Name": "English", "DisplayName": "English", "TwoLetterISOLanguageName": "en", "ThreeLetterISOLanguageName": "eng", "ThreeLetterISOLanguageNames": ["eng"] },
    ])
}

// ---- server and account ---------------------------------------------------------------------

/// The probe: is this a Stash server, which version, and has it finished its first-run setup?
///
/// A Stash with a password refuses GraphQL without a credential, so an anonymous probe that gets
/// `401` reads Stash's sign-in page instead ([`is_stash_sign_in_page`]).
fn system_info(ctx: &Ctx<'_>) -> Answer {
    let (version, set_up) = match ctx.gql(queries::SERVER_INFO, json!({})) {
        Ok(data) => (
            text(&data["version"], "version").unwrap_or("").to_string(),
            data["systemStatus"]["status"].as_str() != Some("SETUP"),
        ),
        Err(GqlError::Unauthorized) => {
            let page = ctx.client.stash_send("/login", Method::Get, &[], None).ok_or(GqlError::Transport)?;
            if !is_stash_sign_in_page(&page.body) {
                return Ok(status(404));
            }
            (String::new(), true)
        }
        Err(e) => return Err(e),
    };
    Ok(ok(json!({
        "ServerName": "Stash",
        "Version": version,
        "ProductName": super::PRODUCT,
        "Id": ctx.server_id,
        "StartupWizardCompleted": set_up,
    })))
}

/// Whether `html` is Stash's sign-in page. The page never names the product, but it loads its
/// strings from Stash's own `login/locale` script into `localeStrings`, which nothing else does.
pub(super) fn is_stash_sign_in_page(html: &[u8]) -> bool {
    let page = String::from_utf8_lossy(html);
    page.contains("login/locale") && page.contains("localeStrings")
}

/// The account as Jellyfin's `UserDto`. Stash has one account with every permission.
fn user(name: &str, server_id: &str) -> Value {
    json!({
        "Id": ids::guid(Kind::User, 1),
        "Name": if name.is_empty() { "Stash" } else { name },
        "ServerId": server_id,
        "HasPassword": true,
        "Configuration": {
            "SubtitleMode": "Default", "PlayDefaultAudioTrack": true, "EnableNextEpisodeAutoPlay": true,
        },
        "Policy": {
            "IsAdministrator": true, "EnableMediaPlayback": true, "EnableVideoPlaybackTranscoding": true,
            "EnablePlaybackRemuxing": true, "EnableSubtitleManagement": false,
        },
    })
}

fn me(ctx: &Ctx<'_>) -> Answer {
    let data = ctx.gql(queries::ACCOUNT, json!({}))?;
    let name = text(&data["configuration"]["general"], "username").unwrap_or("");
    Ok(ok(user(name, &ctx.server_id)))
}

/// Sign-in, in either of the two ways the sign-in screen offers:
///
/// * **an API key** in the password field, the username left empty (both empty is a Stash without
///   a password). The key is checked with one query before it is accepted;
/// * **a username and password**, posted to Stash's own sign-in page ([`key_for_password`]), which
///   answers with a session cookie; the cookie is traded at once for the account's API key, and
///   only the key is kept. The password is never stored.
///
/// Either way the app's stored credential is the API key, so everything after sign-in works the
/// same way.
fn authenticate(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let username = req.body["Username"].as_str().unwrap_or("").trim().to_string();
    let secret = req.body["Pw"].as_str().unwrap_or("").to_string();
    let key = if !username.is_empty() {
        match key_for_password(ctx, &username, &secret)? {
            Some(key) => key,
            None => return Ok(status(401)),
        }
    } else if secret.trim().is_empty() {
        super::NO_PASSWORD.to_string()
    } else {
        secret.trim().to_string()
    };
    let data = graphql::query(ctx.client, &key, queries::ACCOUNT, json!({}))?;
    let name = text(&data["configuration"]["general"], "username").unwrap_or("");
    Ok(ok(json!({ "User": user(name, &ctx.server_id), "AccessToken": key, "ServerId": ctx.server_id })))
}

/// The API key of the account `username`/`password` signs in to, or `None` when Stash refused
/// them. An account that never made a key gets one now, as Stash → Settings → Security would.
fn key_for_password(ctx: &Ctx<'_>, username: &str, password: &str) -> Result<Option<String>, GqlError> {
    key_for(ctx.client, username, password)
}

/// [`key_for_password`] on any client of the server: also how the security page (`stash::security`)
/// gets the key this TV goes on with after the username or password changed. **Blocking.**
pub(crate) fn key_for(client: &Client, username: &str, password: &str) -> Result<Option<String>, GqlError> {
    let form = sign_in_form(username, password);
    let headers = ["Content-Type: application/x-www-form-urlencoded", "Accept: */*"];
    let (code, cookies) = client.stash_sign_in("/login", &headers, form.as_bytes()).ok_or(GqlError::Transport)?;
    let Some(cookie) = session_cookie(&cookies) else {
        nj_base::eventlog::log(&format!("stash: the sign-in page refused the username and password (status {code})"));
        return Ok(None);
    };
    let data = graphql::query_with_cookie(client, &cookie, queries::ACCOUNT_KEY, json!({}))?;
    if let Some(key) = text(&data["configuration"]["general"], "apiKey").filter(|k| !k.is_empty()) {
        return Ok(Some(key.to_string()));
    }
    nj_base::eventlog::log("stash: the account has no API key yet; making one");
    let made = graphql::query_with_cookie(client, &cookie, queries::GENERATE_KEY, json!({}))?;
    Ok(made["generateAPIKey"].as_str().filter(|k| !k.is_empty()).map(str::to_string))
}

/// Stash's sign-in form body: `username` and `password`, form-encoded.
pub(super) fn sign_in_form(username: &str, password: &str) -> String {
    let enc = crate::catalog::urlenc_str;
    format!("username={}&password={}", enc(username), enc(password))
}

/// The `session=…` pair among the cookies a sign-in answer set: Stash's session, present only when
/// the username and password were accepted.
pub(super) fn session_cookie(cookies: &[String]) -> Option<String> {
    cookies.iter().find(|c| c.split('=').next().is_some_and(|n| n.trim() == "session")).cloned()
}

// ---- listings -------------------------------------------------------------------------------

/// What a listing request lists. (Groups, performers, studios and tags are listed as series, by
/// [`series::listing`]; a request for collections — `BoxSet` — finds none.)
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Target {
    Scenes,
    Performers,
    /// A Jellyfin type Stash has nothing of (shows, episodes, channels…).
    Nothing,
}

/// Which listing an `/Items` request is, from its `IncludeItemTypes` and `ParentId`.
pub(super) fn target(req: &Request) -> Target {
    let types = req.list("includeitemtypes");
    let parent = req.param("parentid").and_then(ids::parse);
    if let Some((Kind::Group, _)) | Some((Kind::View, ids::SCENES_VIEW)) = parent {
        return Target::Scenes;
    }
    let has = |t: &str| types.iter().any(|x| x.eq_ignore_ascii_case(t));
    if has("Movie") || has("Video") {
        Target::Scenes
    } else if has("Person") {
        Target::Performers
    } else if types.is_empty() {
        Target::Scenes
    } else {
        Target::Nothing
    }
}

/// A listing request's `StartIndex`/`Limit` as Stash's page, page size, the start to report and
/// how many rows of the answer to drop.
///
/// Stash pages by page number. A start that is not a multiple of the limit (the app's read-ahead
/// batches double in size) is read as one longer first page, and the front is dropped.
pub(super) fn paging(req: &Request) -> (i64, i64, i64, usize) {
    let start = req.int("startindex").unwrap_or(0).max(0);
    let limit = req.int("limit").unwrap_or(UNBOUNDED_LIMIT).clamp(0, UNBOUNDED_LIMIT.max(1000));
    let (page, per_page, skip) = if limit == 0 {
        (1, 0, 0)
    } else if start % limit == 0 {
        (start / limit + 1, limit, 0)
    } else {
        (1, start + limit, start as usize)
    };
    (page, per_page, start, skip)
}

/// Stash's `FindFilterType` for a listing: page, sort and search.
fn find_filter(req: &Request, target: &Target) -> (Value, i64, usize) {
    let (page, per_page, start, skip) = paging(req);
    let (sort, direction) = sort_of(req, target);
    let mut f = json!({ "page": page, "per_page": per_page, "sort": sort, "direction": direction });
    if let Some(q) = req.param("searchterm") {
        f["q"] = json!(q);
    }
    (f, start, skip)
}

/// Jellyfin's `SortBy` (first field) and `SortOrder` → Stash's sort and direction.
fn sort_of(req: &Request, target: &Target) -> (String, &'static str) {
    let first = req.list("sortby").into_iter().next().unwrap_or_default();
    let desc = req.param("sortorder").is_some_and(|o| o.eq_ignore_ascii_case("Descending"));
    let direction = if desc { "DESC" } else { "ASC" };
    // A group's scenes in running order, whatever sort the collection page asked for.
    if *target == Target::Scenes && matches!(req.param("parentid").and_then(ids::parse), Some((Kind::Group, _))) {
        return ("group_scene_number".into(), "ASC");
    }
    let name = if matches!(target, Target::Performers) { "name" } else { "title" };
    let sort = match first.as_str() {
        "Random" => format!("random_{}", random_seed()),
        "DateCreated" => "created_at".into(),
        "PremiereDate" | "ProductionYear" => "date".into(),
        "CommunityRating" | "CriticRating" => "rating".into(),
        "DatePlayed" if *target == Target::Scenes => "last_played_at".into(),
        "PlayCount" if *target == Target::Scenes => "play_count".into(),
        "Runtime" if *target == Target::Scenes => "duration".into(),
        _ => name.into(),
    };
    (sort, direction)
}

/// The seed of every random order this run asks for: the same seed for every page of a listing,
/// so a shuffled grid does not repeat or skip scenes as it scrolls.
pub(super) fn random_seed() -> u64 {
    use std::sync::OnceLock;
    static SEED: OnceLock<u64> = OnceLock::new();
    *SEED.get_or_init(|| {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(1);
        (nanos as u64 % 100_000_000).max(1)
    })
}

/// Stash's `SceneFilterType` for a listing's filters: people, tags, a group, watched state and
/// the letter strip.
fn scene_filter(ctx: &Ctx<'_>, req: &Request) -> Result<Value, GqlError> {
    let mut f = json!({});
    let performers: Vec<String> = req.list("personids").iter().filter_map(|g| ids::stash_id(g, Kind::Performer)).collect();
    if !performers.is_empty() {
        f["performers"] = json!({ "value": performers, "modifier": "INCLUDES" });
    }
    let tags = tag_ids(ctx, req)?;
    if !tags.is_empty() {
        f["tags"] = json!({ "value": tags, "modifier": "INCLUDES", "depth": 0 });
    }
    let studios = studio_ids(ctx, req)?;
    if !studios.is_empty() {
        f["studios"] = json!({ "value": studios, "modifier": "INCLUDES", "depth": 0 });
    }
    if let Some((Kind::Group, n)) = req.param("parentid").and_then(ids::parse) {
        f["groups"] = json!({ "value": [n.to_string()], "modifier": "INCLUDES" });
    }
    for flag in req.list("filters") {
        match flag.as_str() {
            "IsUnplayed" => f["play_count"] = json!({ "value": 0, "modifier": "EQUALS" }),
            "IsPlayed" => f["play_count"] = json!({ "value": 0, "modifier": "GREATER_THAN" }),
            "IsResumable" => f["resume_time"] = json!({ "value": 0, "modifier": "GREATER_THAN" }),
            _ => {}
        }
    }
    if let Some(regex) = title_regex(req) {
        f["title"] = json!({ "value": regex, "modifier": "MATCHES_REGEX" });
    }
    Ok(f)
}

/// The tags a listing is filtered by. The app's first filter menu (its *genres*, shown as *Tag*)
/// names them by id (`GenreIds`), and by name once more than one must all match (`Genres`). A name
/// that matches no tag gives the id `0`, so the listing is empty rather than unfiltered.
fn tag_ids(ctx: &Ctx<'_>, req: &Request) -> Result<Vec<String>, GqlError> {
    let mut tags: Vec<String> = req.list("genreids").iter().filter_map(|g| ids::stash_id(g, Kind::Tag)).collect();
    let names = names_in(req, "genres");
    if !names.is_empty() {
        tags.extend(named(ctx, queries::TAGS_NAMED, "findTags", "tags", &names)?);
        if tags.is_empty() {
            tags.push("0".into());
        }
    }
    Ok(tags)
}

/// The studios a listing is filtered by. The app's second filter menu (its *tags*, shown as
/// *Studio*) names them by name (`Tags`); a scene's `Tags` field carries its studio
/// (`convert::scene`), so the app's own "all of these" check reads the same names.
fn studio_ids(ctx: &Ctx<'_>, req: &Request) -> Result<Vec<String>, GqlError> {
    let names = names_in(req, "tags");
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let found = named(ctx, queries::STUDIOS_NAMED, "findStudios", "studios", &names)?;
    Ok(if found.is_empty() { vec!["0".into()] } else { found })
}

/// The `|`-separated names of a filter parameter.
fn names_in(req: &Request, key: &str) -> Vec<String> {
    req.param(key).map(|v| v.split('|').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// The letter strip's title filters: `NameStartsWith` (titles from a letter) and `NameLessThan`
/// (titles before it, to count where the letter starts). `#` stands for anything but a letter.
pub(super) fn title_regex(req: &Request) -> Option<String> {
    if let Some(l) = req.param("namestartswith").and_then(|s| s.chars().next()) {
        return Some(if l.is_ascii_alphabetic() { format!("(?i)^{}", l.to_ascii_lowercase()) } else { "(?i)^[^a-z]".into() });
    }
    let l = req.param("namelessthan").and_then(|s| s.chars().next())?.to_ascii_lowercase();
    Some(match l {
        'a' => "(?i)^[^a-z]".into(),
        'b'..='z' => format!("(?i)^([^a-z]|[a-{}])", (l as u8 - 1) as char),
        _ => "(?i)^[^a-z]".into(),
    })
}

/// The ids of the tags (or studios: `document` and the answer's `field`/`list`) with these names.
fn named(ctx: &Ctx<'_>, document: &str, field: &str, list: &str, names: &[String]) -> Result<Vec<String>, GqlError> {
    let alternatives: Vec<String> = names.iter().map(|n| regex_escape(n.trim())).collect();
    let regex = format!("(?i)^(?:{})$", alternatives.join("|"));
    let data = ctx.gql(document, json!({ "regex": regex }))?;
    Ok(data[field][list].as_array().into_iter().flatten().filter_map(|t| text(t, "id").map(str::to_string)).collect())
}

/// `s` with every character that means something in a regular expression escaped.
pub(super) fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `GET /Items`: a listing, a search, or the items named by `Ids`.
fn items(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let asked = req.list("ids");
    if !asked.is_empty() {
        return by_ids(ctx, &asked);
    }
    if let Some(parent) = req.param("parentid") {
        match ids::parse(parent) {
            Some((Kind::View, ids::MARKERS_VIEW)) => return markers::listing(ctx, req, tag_ids(ctx, req)?),
            Some((Kind::View, ids::GALLERIES_VIEW)) => return galleries::listing(ctx, req),
            Some((Kind::View, view)) => {
                if let Some(kind) = series::kind_of_view(view) {
                    return series::listing(ctx, req, kind);
                }
            }
            _ => {
                if let Some(answer) = series::children(ctx, req, parent) {
                    return answer;
                }
            }
        }
    }
    let types = req.list("includeitemtypes");
    let wants_series = types.iter().any(|t| t.eq_ignore_ascii_case("Series"));
    if req.list("filters").iter().any(|f| f == "IsFavorite") && req.param("parentid").is_none() {
        // Favourites: studios and tags as series. Scenes have no favourite in Stash.
        let rows = if wants_series { series::favourites(ctx, req.int("limit").unwrap_or(100).clamp(1, 500))? } else { Vec::new() };
        let n = rows.len() as i64;
        return Ok(ok(convert::query_result(rows, n, 0)));
    }
    if wants_series && req.param("parentid").is_none() {
        if let Some(q) = req.param("searchterm") {
            return search(ctx, req, q);
        }
        if let Some(performer) = req.list("personids").iter().find_map(|g| ids::stash_id(g, Kind::Performer)) {
            return person_page(ctx, req, &performer);
        }
    }
    let target = target(req);
    let (filter, start, skip) = find_filter(req, &target);
    let (rows, total) = match target {
        Target::Scenes => {
            let data = ctx.gql(&queries::find_scenes(), json!({ "filter": filter, "scene_filter": scene_filter(ctx, req)? }))?;
            convert_rows(&data["findScenes"], "scenes", |s| convert::scene(s, &ctx.server_id))
        }
        Target::Performers => {
            let data = ctx.gql(&queries::find_performers(), json!({ "filter": filter }))?;
            convert_rows(&data["findPerformers"], "performers", |p| convert::performer(p, &ctx.server_id))
        }
        Target::Nothing => (Vec::new(), 0),
    };
    let rows = rows.into_iter().skip(skip).collect();
    Ok(ok(convert::query_result(rows, total, start)))
}

/// A search across the library: scenes whose title matches, and the groups, studios, tags and
/// saved filters named like it, as series (performers are the people search, `/Persons`).
fn search(ctx: &Ctx<'_>, req: &Request, q: &str) -> Answer {
    let limit = req.int("limit").unwrap_or(20).clamp(1, 100);
    let data = ctx.gql(&queries::find_scenes(), json!({ "filter": { "page": 1, "per_page": limit, "q": q, "sort": "title", "direction": "ASC" } }))?;
    let (mut rows, _) = convert_rows(&data["findScenes"], "scenes", |s| convert::scene(s, &ctx.server_id));
    rows.extend(galleries::search(ctx, q, (limit / 4).max(5))?);
    rows.extend(series::search(ctx, q, (limit / 4).max(5))?);
    let n = rows.len() as i64;
    Ok(ok(convert::query_result(rows, n, 0)))
}

/// A performer's page: their own series (*Play* and *Shuffle* over all their scenes) first, then
/// their scenes.
fn person_page(ctx: &Ctx<'_>, req: &Request, performer: &str) -> Answer {
    let mut rows: Vec<Value> = performer.parse().ok()
        .map(|n| series::performer_series(ctx, n)).transpose()?.flatten().into_iter().collect();
    let limit = req.int("limit").unwrap_or(UNBOUNDED_LIMIT).clamp(1, UNBOUNDED_LIMIT);
    let data = ctx.gql(&queries::find_scenes(), json!({
        "filter": { "page": 1, "per_page": limit, "sort": "date", "direction": "DESC" },
        "scene_filter": { "performers": { "value": [performer], "modifier": "INCLUDES" } },
    }))?;
    let (scenes, total) = convert_rows(&data["findScenes"], "scenes", |s| convert::scene(s, &ctx.server_id));
    rows.extend(scenes);
    let extra = rows.len() as i64 - total.min(limit);
    Ok(ok(convert::query_result(rows, total + extra.max(0), 0)))
}

/// A Stash page (`{count, <field>: [...]}`) converted row by row, with its total.
pub(super) fn convert_rows(page: &Value, field: &str, f: impl Fn(&Value) -> Option<Value>) -> (Vec<Value>, i64) {
    let rows = page[field].as_array().into_iter().flatten().filter_map(f).collect();
    (rows, page["count"].as_i64().unwrap_or(0))
}

/// The items `Ids` names, in the order it names them, whatever kinds they are.
fn by_ids(ctx: &Ctx<'_>, asked: &[String]) -> Answer {
    let of = |kind: Kind| -> Vec<String> { asked.iter().filter_map(|g| ids::stash_id(g, kind)).collect() };
    let mut found: Vec<(String, Value)> = Vec::new();
    let scenes = of(Kind::Scene);
    if !scenes.is_empty() {
        let data = ctx.gql(&queries::find_scenes(), json!({ "ids": scenes, "filter": { "per_page": -1 } }))?;
        found.extend(rows_with_ids(&data["findScenes"]["scenes"], |s| convert::scene(s, &ctx.server_id)));
    }
    let performers = of(Kind::Performer);
    if !performers.is_empty() {
        let data = ctx.gql(&queries::find_performers(), json!({ "ids": performers, "filter": { "per_page": -1 } }))?;
        found.extend(rows_with_ids(&data["findPerformers"]["performers"], |p| convert::performer(p, &ctx.server_id)));
    }
    // Episodes, by series (a shuffle's neighbours are all of one series), then markers; series and
    // seasons one by one (a pinned item or two, never a long list).
    let mut by_series: Vec<(ids::Source, Vec<u64>)> = Vec::new();
    for (source, scene) in asked.iter().filter_map(|g| ids::episode_of(g)) {
        match by_series.iter_mut().find(|(s, _)| *s == source) {
            Some((_, list)) => list.push(scene),
            None => by_series.push((source, vec![scene])),
        }
    }
    for (source, scenes) in by_series {
        found.extend(rows_with_ids(&json!(series::episodes_by_id(ctx, source, &scenes)?), |v| Some(v.clone())));
    }
    let marker_ids: Vec<&str> = asked.iter().map(String::as_str).filter(|g| ids::marker_of(g).is_some()).collect();
    found.extend(rows_with_ids(&json!(markers::by_ids(ctx, &marker_ids)?), |v| Some(v.clone())));
    found.extend(rows_with_ids(&json!(galleries::by_ids(ctx, asked)?), |v| Some(v.clone())));
    for g in asked.iter().filter(|g| ids::series_of(g).is_some() || ids::season_of(g).is_some()) {
        let reply = series::item(ctx, g)?;
        if reply.ok() {
            if let Ok(v) = serde_json::from_slice::<Value>(&reply.body) {
                found.push((g.to_ascii_lowercase(), v));
            }
        }
    }
    let rows: Vec<Value> = asked.iter()
        .filter_map(|g| found.iter().find(|(id, _)| id.eq_ignore_ascii_case(g)).map(|(_, v)| v.clone()))
        .collect();
    let n = rows.len() as i64;
    Ok(ok(convert::query_result(rows, n, 0)))
}

/// Converted rows with their item ids.
fn rows_with_ids(list: &Value, f: impl Fn(&Value) -> Option<Value>) -> Vec<(String, Value)> {
    list.as_array().into_iter().flatten().filter_map(f)
        .filter_map(|v| Some((v["Id"].as_str()?.to_string(), v))).collect()
}

/// `GET /Items/Latest`: the newest items of a library, as a bare list.
fn latest(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let limit = req.int("limit").unwrap_or(16).clamp(1, 100);
    let filter = json!({ "page": 1, "per_page": limit, "sort": "created_at", "direction": "DESC" });
    match req.param("parentid").and_then(ids::parse) {
        Some((Kind::View, ids::MARKERS_VIEW)) => return Ok(ok(json!(markers::latest(ctx, limit)?))),
        Some((Kind::View, ids::GALLERIES_VIEW)) => return Ok(ok(json!(galleries::latest(ctx, limit)?))),
        // New groups and performers are worth a row on Home; new studios, tags and saved filters
        // are not (they are rarely what someone sits down to watch), so their rows stay empty.
        Some((Kind::View, ids::GROUPS_VIEW)) => return Ok(ok(json!(series::latest(ctx, Kind::Group, limit)?))),
        Some((Kind::View, ids::PERFORMERS_VIEW)) => return Ok(ok(json!(series::latest(ctx, Kind::Performer, limit)?))),
        Some((Kind::View, ids::STUDIOS_VIEW | ids::TAGS_VIEW | ids::SAVED_VIEW)) => return Ok(ok(json!([]))),
        _ => {}
    }
    let data = ctx.gql(&queries::find_scenes(), json!({ "filter": filter }))?;
    Ok(ok(json!(convert_rows(&data["findScenes"], "scenes", |s| convert::scene(s, &ctx.server_id)).0)))
}

/// `GET /UserItems/Resume`: scenes with a resume point, the most recently played first.
///
/// Only the *Scenes* library (or no library) has a *Continue Watching* row: a resume point belongs
/// to a scene, not to the marker, group or tag it was reached from, so those libraries' rows would
/// only repeat this one.
fn resume(ctx: &Ctx<'_>, req: &Request) -> Answer {
    if req.param("parentid").and_then(ids::parse).is_some_and(|p| p != (Kind::View, ids::SCENES_VIEW)) {
        return Ok(ok(empty()));
    }
    let limit = req.int("limit").unwrap_or(16).clamp(1, 100);
    let data = ctx.gql(&queries::find_scenes(), json!({
        "filter": { "page": 1, "per_page": limit, "sort": "last_played_at", "direction": "DESC" },
        "scene_filter": { "resume_time": { "value": 0, "modifier": "GREATER_THAN" } },
    }))?;
    let (rows, total) = convert_rows(&data["findScenes"], "scenes", |s| convert::scene(s, &ctx.server_id));
    Ok(ok(convert::query_result(rows, total, 0)))
}

/// `GET /Items/Filters{,2}`: the filter menus. The first (*Tag*) lists the tags used on scenes by
/// id; the second (*Studio*) the studios with scenes, by name. The *Markers* library filters by
/// tag only, and the series libraries (groups, performers…) and *Galleries* have no filters.
fn filters(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let view = match req.param("parentid").and_then(ids::parse) {
        Some((Kind::View, v)) => Some(v),
        _ => None,
    };
    if view.is_some_and(|v| series::kind_of_view(v).is_some() || v == ids::GALLERIES_VIEW) {
        return Ok(ok(json!({ "Genres": [], "Tags": [] })));
    }
    let data = ctx.gql(queries::SCENE_TAGS, json!({}))?;
    let tags = data["findTags"]["tags"].as_array().cloned().unwrap_or_default();
    let genres: Vec<Value> = tags.iter().filter_map(convert::genre).collect();
    let studios: Vec<String> = if view == Some(ids::MARKERS_VIEW) {
        Vec::new()
    } else {
        let data = ctx.gql(queries::SCENE_STUDIOS, json!({}))?;
        data["findStudios"]["studios"].as_array().into_iter().flatten().filter_map(|t| text(t, "name").map(str::to_string)).collect()
    };
    Ok(ok(json!({ "Genres": genres, "Tags": studios })))
}

/// `GET /Items/{id}`: one scene, performer, group or library view, in full.
fn item(ctx: &Ctx<'_>, guid: &str) -> Answer {
    let Some((kind, n)) = ids::parse(guid) else { return Ok(status(404)) };
    match kind {
        Kind::Series | Kind::Season | Kind::Episode => return series::item(ctx, guid),
        Kind::Marker => return markers::item(ctx, guid),
        Kind::Gallery => return galleries::item(ctx, guid),
        _ => {}
    }
    let id = n.to_string();
    let found = match kind {
        Kind::Scene => convert::scene(&ctx.gql(&queries::find_scene(), json!({ "id": id }))?["findScene"], &ctx.server_id),
        Kind::Performer => {
            let data = ctx.gql(&queries::find_performers(), json!({ "ids": [id], "filter": { "per_page": 1 } }))?;
            data["findPerformers"]["performers"].get(0).and_then(|p| convert::performer(p, &ctx.server_id))
        }
        Kind::View => convert::views(&ctx.server_id, true).into_iter().find(|v| v["Id"].as_str() == Some(guid)),
        _ => None,
    };
    Ok(found.map(ok).unwrap_or_else(|| status(404)))
}

/// `GET /Items/{id}/Similar`: scenes that share a performer with this one, else its studio, else a
/// tag; never the scene itself.
fn similar(ctx: &Ctx<'_>, req: &Request, guid: &str) -> Answer {
    let Some(id) = ids::scene_of(guid) else { return Ok(ok(empty())) };
    let limit = req.int("limit").unwrap_or(20).clamp(1, 50);
    let this = ctx.gql(&queries::find_scene(), json!({ "id": id }))?;
    let s = &this["findScene"];
    let list = |field: &str| -> Vec<String> {
        s[field].as_array().into_iter().flatten().filter_map(|v| text(v, "id").map(str::to_string)).collect()
    };
    let (performers, tags) = (list("performers"), list("tags"));
    let studio = s["studio"]["id"].as_str().map(str::to_string);
    let filter = if !performers.is_empty() {
        json!({ "performers": { "value": performers, "modifier": "INCLUDES" } })
    } else if let Some(studio) = studio {
        json!({ "studios": { "value": [studio], "modifier": "INCLUDES", "depth": 0 } })
    } else if !tags.is_empty() {
        json!({ "tags": { "value": tags, "modifier": "INCLUDES", "depth": 0 } })
    } else {
        return Ok(ok(empty()));
    };
    let data = ctx.gql(&queries::find_scenes(), json!({
        "filter": { "page": 1, "per_page": limit + 1, "sort": format!("random_{}", random_seed()) },
        "scene_filter": filter,
    }))?;
    let rows: Vec<Value> = data["findScenes"]["scenes"].as_array().into_iter().flatten()
        .filter(|row| row["id"].as_str() != Some(id.as_str()))
        .filter_map(|row| convert::scene(row, &ctx.server_id))
        .take(limit as usize).collect();
    let n = rows.len() as i64;
    Ok(ok(convert::query_result(rows, n, 0)))
}

/// `GET /Persons`: performers matching a search (or the favourite ones), by name.
fn persons(ctx: &Ctx<'_>, req: &Request) -> Answer {
    let limit = req.int("limit").unwrap_or(20).clamp(1, 100);
    let mut filter = json!({ "page": 1, "per_page": limit, "sort": "name", "direction": "ASC" });
    if let Some(q) = req.param("searchterm") {
        filter["q"] = json!(q);
    }
    // The Favourites page's people row asks for the favourite performers.
    let performer_filter = if req.param("isfavorite").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        json!({ "filter_favorites": true })
    } else {
        json!({})
    };
    let data = ctx.gql(&queries::find_performers(), json!({ "filter": filter, "performer_filter": performer_filter }))?;
    let (rows, total) = convert_rows(&data["findPerformers"], "performers", |p| convert::performer(p, &ctx.server_id));
    Ok(ok(convert::query_result(rows, total, 0)))
}

// ---- playback -------------------------------------------------------------------------------

/// Stash's transcode sizes, smallest first, with the bitrate each needs (bits per second).
const RESOLUTIONS: [(&str, i64); 5] = [
    ("LOW", 1_500_000),
    ("STANDARD", 3_000_000),
    ("STANDARD_HD", 6_000_000),
    ("FULL_HD", 12_000_000),
    ("FOUR_K", 40_000_000),
];

/// The transcode size for a bitrate ceiling: the largest that fits, or the original size when the
/// ceiling allows it (or there is none).
pub(super) fn resolution_for(max_bitrate: Option<i64>) -> &'static str {
    match max_bitrate {
        Some(max) if max < RESOLUTIONS[RESOLUTIONS.len() - 1].1 => {
            RESOLUTIONS.iter().rev().find(|(_, need)| *need <= max).map(|(r, _)| *r).unwrap_or("LOW")
        }
        _ => "ORIGINAL",
    }
}

/// `POST /Items/{id}/PlaybackInfo`: how to play a scene.
///
/// The route planner has already decided whether the TV can play the file itself, and says so
/// with `EnableDirectPlay`. Played directly, the source points at Stash's original stream. Not,
/// it carries a `TranscodingUrl` to one of Stash's transcodes: HLS when the app asked for HLS
/// segments (`Protocol: hls` in its profile), else progressive MP4, at the size the bitrate
/// ceiling allows.
fn playback_info(ctx: &Ctx<'_>, req: &Request, guid: &str) -> Answer {
    let Some(id) = ids::scene_of(guid) else { return Ok(status(404)) };
    let data = ctx.gql(&queries::find_scene(), json!({ "id": id }))?;
    let Some(mut source) = convert::media_source(&data["findScene"]) else {
        return Ok(ok(json!({ "MediaSources": [], "ErrorCode": "NoCompatibleStream" })));
    };
    // An episode or a marker plays its scene, under its own id: the app matches the source to the
    // item it asked about.
    source["Id"] = json!(crate::jf::ids::normalize(guid));
    let direct = req.body["EnableDirectPlay"].as_bool().unwrap_or(true);
    let wants_hls = req.body.to_string().contains("\"Protocol\":\"hls\"");
    let max_bitrate = req.body["MaxStreamingBitrate"].as_i64().filter(|b| *b > 0);
    source["SupportsDirectPlay"] = json!(direct);
    source["SupportsDirectStream"] = json!(direct);
    if !direct {
        let resolution = resolution_for(max_bitrate);
        // Stash's transcodes are H.264 video and AAC audio. The codec parameters are for the app
        // (it reads what will arrive from them); Stash ignores parameters it does not know.
        let codecs = "VideoCodec=h264&AudioCodec=aac";
        let (path, protocol, container) = if wants_hls {
            // HLS lists the whole scene from zero; the player starts on the segment it needs.
            (format!("/scene/{id}/stream.m3u8?resolution={resolution}&{codecs}"), "hls", "ts")
        } else {
            // A progressive transcode starts where playback starts (Stash's `start`, in seconds).
            let start = convert::seconds(req.body["StartTimeTicks"].as_i64().unwrap_or(0));
            let from = if start > 0.0 { format!("&start={start:.3}") } else { String::new() };
            (format!("/scene/{id}/stream.mp4?resolution={resolution}&{codecs}{from}"), "http", "mp4")
        };
        source["TranscodingUrl"] = json!(media::with_key(&path, &ctx.token));
        source["TranscodingSubProtocol"] = json!(protocol);
        source["TranscodingContainer"] = json!(container);
    }
    Ok(ok(json!({ "MediaSources": [source], "PlaySessionId": play_session_id() })))
}

/// A fresh playback handle: 32 hex digits, unique within this run.
fn play_session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{:016x}{:016x}", random_seed(), n)
}

/// `/Sessions/Playing…`: a playback report.
fn session(ctx: &Ctx<'_>, req: &Request, kind: sessions::Report) -> Answer {
    sessions::report(ctx.client, &ctx.token, kind, &req.body);
    Ok(status(204))
}

/// `/UserPlayedItems/{id}`: mark a scene watched (one more play) or unwatched (no plays, no
/// resume point).
fn played(ctx: &Ctx<'_>, guid: &str, watched: bool) -> Answer {
    let scenes: Vec<String> = match ids::scene_of(guid) {
        Some(id) => vec![id],
        // A series or a season: each of its scenes (`series::scenes_of_folder` bounds how many).
        None => match series::scenes_of_folder(ctx, guid)? {
            Some(list) => list,
            None => return Ok(status(404)),
        },
    };
    for id in &scenes {
        ctx.gql(if watched { queries::ADD_PLAY } else { queries::RESET_PLAYS }, json!({ "id": id }))?;
        if !watched {
            ctx.gql(queries::RESET_RESUME, json!({ "id": id }))?;
        }
    }
    series::forget_orders();
    Ok(ok(json!({ "Played": watched, "PlayCount": i64::from(watched), "PlaybackPositionTicks": 0 })))
}

/// `/UserFavoriteItems/{id}`: the favourite flag of a performer, a studio or a tag (on the object
/// itself or on its series). Scenes and groups have none in Stash.
fn favourite(ctx: &Ctx<'_>, guid: &str, on: bool) -> Answer {
    let source = ids::series_of(guid).or_else(|| ids::parse(guid).and_then(|(k, n)| ids::Source::of(k, n)));
    let mutation = match source {
        Some(ids::Source::Performer(_)) => queries::PERFORMER_FAVOURITE,
        Some(ids::Source::Studio(_)) => queries::STUDIO_FAVOURITE,
        Some(ids::Source::Tag(_)) => queries::TAG_FAVOURITE,
        _ => return Ok(status(404)),
    };
    let id = source.map(ids::Source::stash_id).unwrap_or_default();
    ctx.gql(mutation, json!({ "id": id, "favorite": on }))?;
    Ok(ok(json!({ "IsFavorite": on })))
}

// ---- helpers --------------------------------------------------------------------------------

/// Percent-decoding of one query value (`+` is a space, as in a form). A `%` not followed by two
/// hex digits is kept as it is.
pub(super) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (escaped, bytes[i]) {
            (Some(b), _) => {
                out.push(b);
                i += 3;
            }
            (None, b'+') => {
                out.push(b' ');
                i += 1;
            }
            (None, b) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(super) mod test_support {
    //! Request parsing for the module's tests.
    pub(in crate::stash) use super::{is_stash_sign_in_page, percent_decode, resolution_for, session_cookie, sign_in_form, target, title_regex, Request, Target};
}
