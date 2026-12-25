//! **The Stash backend.** Native Stash talks to a [Stash](https://github.com/stashapp/stash) server.
//!
//! # How it fits in
//!
//! This application began as Native Jelly, a Jellyfin client, and almost everything above the
//! network layer (the stores, the screens, the route planner and the player) speaks in Jellyfin's
//! terms: `BaseItemDto` rows, `/Items` queries, `PlaybackInfo` negotiations and `/Sessions` reports.
//! All of that reaches the network through one door, `catalog::Client::jf_send`, and the media
//! (artwork, streams, subtitles) through two more, `jf_file_get` and `fetch_built_outcome`.
//!
//! This module sits behind those doors. [`gateway::answer`] takes each Jellyfin request the app
//! makes, answers it from Stash's GraphQL API, and hands back the JSON a Jellyfin server would have
//! sent; [`media`] rewrites artwork and stream paths to Stash's own URLs. It is an adapter in the
//! classic sense: the code above it is unchanged and keeps its tests, and Stash is only spoken here.
//!
//! How Stash's concepts appear to the rest of the app:
//!
//! | Stash          | Seen above the door as                                        |
//! | -------------- | ------------------------------------------------------------- |
//! | scene          | a `Movie` in the *Scenes* library (`CollectionType: movies`)    |
//! | scene marker   | a `Movie` in the *Markers* library, starting at its moment, and |
//! |                | a chapter (`Chapters`) of its scene                            |
//! | group, performer, studio, tag, saved filter | a `Series` in its own library        |
//! |                | (`tvshows`); its scenes are the `Episode`s, cut into `Season`s  |
//! |                | ([`series`]), so its page has Play, Shuffle and Next           |
//! | performer      | also a `Person` (cast), with biography, birth date and country |
//! | tag, studio    | the item's `Genres` and `Tags`: the two filter menus           |
//! | resume time    | `UserData.PlaybackPositionTicks`                              |
//! | play count     | `UserData.PlayCount` / `Played`                               |
//!
//! # Modules
//!
//! * [`ids`]: Stash's per-type integer ids ⇄ the 32-hex-digit item ids the app keys on.
//! * [`graphql`]: the GraphQL transport (one POST to `/graphql`, the `ApiKey` header).
//! * [`queries`]: the GraphQL documents, in one place.
//! * [`convert`]: Stash objects → Jellyfin-shaped JSON.
//! * [`gateway`]: the request router and its handlers.
//! * [`series`]: groups, performers, studios, tags and saved filters as series.
//! * [`saved`]: saved filters, translated from the shape Stash's web UI stores them in.
//! * [`markers`]: the *Markers* library.
//! * [`media`]: artwork and stream paths.
//! * [`sessions`]: playback reports → Stash's resume point and play count.
//!
//! # Signing in
//!
//! The credential is Stash's **API key** (Stash → Settings → Security → API Key), sent as the
//! `ApiKey` header on API requests and as the `apikey` query parameter on media URLs, the two ways
//! Stash accepts it. A username and password are traded once for the account's key
//! ([`gateway`]'s sign-in: Stash's own sign-in page answers with a session cookie, which reads the
//! key); the password is never kept. A Stash without a password needs none: the sign-in stores
//! [`NO_PASSWORD`] instead, and nothing is sent.
//!
//! Over plain `http://` the key and the cookie are credentials like any other
//! (`http::carries_credential`): they are only sent to a server the person agreed to reach
//! without encryption, as a Jellyfin sign-in is.
pub(crate) mod convert;
pub(crate) mod config;
pub(crate) mod edit;
pub(crate) mod galleries;
pub(crate) mod gateway;
pub(crate) mod graphql;
pub(crate) mod ids;
pub(crate) mod media;
pub(crate) mod markers;
pub(crate) mod pin_lock;
pub(crate) mod queries;
pub(crate) mod saved;
pub(crate) mod scrape;
pub(crate) mod security;
pub(crate) mod packages;
pub(crate) mod plugins;
pub(crate) mod server;
pub(crate) mod stash_box;
pub(crate) mod task_options;
pub(crate) mod series;
pub(crate) mod tasks;
pub(crate) mod sessions;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod live_tests;

use std::sync::atomic::{AtomicBool, Ordering};

/// The token stored for a Stash server that has no password. It is never sent: requests made with
/// it carry no credential at all ([`credential`]).
pub(crate) const NO_PASSWORD: &str = "stash-no-password";

/// The product name the gateway reports for a Stash server (`PublicSystemInfo.ProductName`).
pub(crate) const PRODUCT: &str = "Stash";

/// Whether the Stash backend answers the app's requests.
///
/// On in every build of the app. The host test suite inherited from Native Jelly drives the
/// Jellyfin client against recorded Jellyfin answers, so there it starts off, and the Stash tests
/// switch it on for themselves ([`set_active_for_test`]).
static ACTIVE: AtomicBool = AtomicBool::new(cfg!(not(test)));

/// Is the Stash backend answering requests (see [`ACTIVE`])?
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Turn the Stash backend on or off for a test. Tests that use it hold `nj_base::testlock::serial`.
#[cfg(test)]
pub(crate) fn set_active_for_test(on: bool) {
    ACTIVE.store(on, Ordering::Relaxed);
}

/// The API key to send for `token`, or `None` for a server without a password.
pub(crate) fn credential(token: &str) -> Option<&str> {
    let token = token.trim();
    (!token.is_empty() && token != NO_PASSWORD).then_some(token)
}
