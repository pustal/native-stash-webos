//! Playback reports (`/Sessions/Playing`, `…/Progress`, `…/Stopped`) → Stash's resume point, watch
//! time and play count.
//!
//! The rules are the ones the other Stash TV clients follow (Stash for webOS among them):
//!
//! * Nothing is written until 5 seconds have been watched.
//! * The resume point is saved when playback pauses, at most every 30 seconds while it plays, and
//!   when it stops.
//! * Stopping within the last 30 seconds clears the resume point: the scene was finished.
//! * The play count goes up once per viewing, once Stash's *Minimum play percent* (Settings →
//!   Interface) of the scene has been watched.
//!
//! "Watched" is time actually spent playing, measured between reports from the position the
//! player reports; a seek is not watching.
use super::{graphql, ids, queries};
use crate::catalog::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Watched seconds before anything is written.
const MIN_WATCHED_S: f64 = 5.0;
/// How often the resume point is saved while playing.
const SAVE_EVERY: Duration = Duration::from_secs(30);
/// Stopping this close to the end clears the resume point.
const END_ZONE_S: f64 = 30.0;
/// A position step larger than the time since the last report by more than this is a seek.
const SEEK_SLACK_S: f64 = 5.0;

/// Which report arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Report {
    Start,
    Progress,
    Stop,
}

/// One playback in progress, keyed by its `PlaySessionId`.
#[derive(Debug)]
struct Viewing {
    /// The scene's length in seconds (0 when Stash does not know it).
    duration: f64,
    /// *Minimum play percent* when the viewing began.
    min_play_percent: f64,
    position: f64,
    paused: bool,
    at: Instant,
    /// Seconds watched in this viewing.
    watched: f64,
    /// Watched seconds already sent to Stash as `playDuration`.
    sent: f64,
    saved_at: Option<Instant>,
    counted: bool,
}

/// What a viewing should write after a report: pure, so the rules above are testable without a
/// server. `now` is the report's arrival.
#[derive(Debug, Default, PartialEq)]
struct Writes {
    /// Save this resume point (seconds) with this much new watch time.
    save: Option<(f64, f64)>,
    /// Clear the resume point (the scene was finished).
    clear_resume: bool,
    /// Count one play.
    add_play: bool,
}

impl Viewing {
    /// Take a report: the player's position and pause state at `now`.
    fn report(&mut self, kind: Report, position: f64, paused: bool, now: Instant) -> Writes {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        let step = position - self.position;
        // Only time spent playing counts, and a jump bigger than the time that passed is a seek.
        if !self.paused && step > 0.0 && step <= elapsed + SEEK_SLACK_S {
            self.watched += step;
        }
        let was_paused = self.paused;
        self.position = position;
        self.paused = paused;
        self.at = now;

        let mut w = Writes::default();
        if self.watched < MIN_WATCHED_S {
            return w;
        }
        let finished = self.duration > 0.0 && position >= self.duration - END_ZONE_S;
        let due = self.saved_at.is_none_or(|t| now.saturating_duration_since(t) >= SAVE_EVERY);
        let pause_began = paused && !was_paused;
        if kind == Report::Stop && finished {
            w.clear_resume = true;
        } else if kind == Report::Stop || pause_began || due {
            w.save = Some((position, self.watched - self.sent));
        }
        if w.save.is_some() || w.clear_resume {
            self.sent = self.watched;
            self.saved_at = Some(now);
        }
        let percent = if self.duration > 0.0 { self.watched / self.duration * 100.0 } else { 0.0 };
        if !self.counted && self.duration > 0.0 && percent >= self.min_play_percent {
            self.counted = true;
            w.add_play = true;
        }
        w
    }
}

fn table() -> &'static Mutex<HashMap<String, Viewing>> {
    static T: OnceLock<Mutex<HashMap<String, Viewing>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

/// Stash's *Minimum play percent* (web UI settings), read once per process. 0 when Stash has none
/// set, which is Stash's own default: a play counts as soon as anything is watched.
fn min_play_percent(client: &Client, token: &str) -> f64 {
    static CACHED: OnceLock<f64> = OnceLock::new();
    if let Some(v) = CACHED.get() {
        return *v;
    }
    match graphql::query(client, token, queries::ACCOUNT, json!({})) {
        Ok(data) => {
            let v = data["configuration"]["ui"]["minimumPlayPercent"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0);
            *CACHED.get_or_init(|| v)
        }
        Err(_) => 0.0,
    }
}

/// Take one playback report (the JSON body the player sends) and write what it calls for.
/// Answers whether the report was taken; a write that fails is logged and does not fail playback.
pub(crate) fn report(client: &Client, token: &str, kind: Report, body: &Value) -> bool {
    let Some(scene) = body["ItemId"].as_str().and_then(|g| ids::stash_id(g, ids::Kind::Scene)) else { return false };
    let session = body["PlaySessionId"].as_str().filter(|s| !s.is_empty()).map(str::to_string)
        .unwrap_or_else(|| format!("scene-{scene}"));
    let position = super::convert::seconds(body["PositionTicks"].as_i64().unwrap_or(0));
    let paused = body["IsPaused"].as_bool().unwrap_or(false);
    let now = Instant::now();

    // A new viewing reads the scene's length and the play-percent setting first, outside the lock:
    // those are network calls, and another playback's reports must not wait on them.
    let known = table().lock().map(|t| t.contains_key(&session)).unwrap_or(false);
    let fresh = (!known).then(|| Viewing {
        duration: scene_duration(client, token, &scene).unwrap_or(0.0),
        min_play_percent: min_play_percent(client, token),
        position, paused, at: now, watched: 0.0, sent: 0.0, saved_at: None, counted: false,
    });

    let writes = {
        let Ok(mut t) = table().lock() else { return false };
        if let Some(v) = fresh {
            t.entry(session.clone()).or_insert(v);
            if kind == Report::Start {
                return true;
            }
        }
        let Some(v) = t.get_mut(&session) else { return false };
        let w = v.report(kind, position, paused, now);
        if kind == Report::Stop {
            t.remove(&session);
        }
        w
    };
    write(client, token, &scene, &writes);
    true
}

/// The writes a report called for, sent to Stash.
fn write(client: &Client, token: &str, scene: &str, w: &Writes) {
    let run = |doc: &str, vars: Value, what: &str| {
        if let Err(e) = graphql::query(client, token, doc, vars) {
            nj_base::eventlog::log(&format!("stash: could not {what} for scene {scene}: {e:?}"));
        }
    };
    if let Some((resume, duration)) = w.save {
        run(queries::SAVE_ACTIVITY, json!({ "id": scene, "resume": resume, "duration": duration.max(0.0) }), "save the resume point");
    }
    if w.clear_resume {
        run(queries::RESET_RESUME, json!({ "id": scene }), "clear the resume point");
    }
    if w.add_play {
        run(queries::ADD_PLAY, json!({ "id": scene }), "count a play");
    }
}

/// A scene's length in seconds.
fn scene_duration(client: &Client, token: &str, scene: &str) -> Option<f64> {
    let data = graphql::query(client, token, &queries::find_scene(), json!({ "id": scene })).ok()?;
    super::convert::scene_duration(&data["findScene"])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewing(duration: f64, min: f64, t0: Instant) -> Viewing {
        Viewing {
            duration, min_play_percent: min, position: 0.0, paused: false, at: t0,
            watched: 0.0, sent: 0.0, saved_at: None, counted: false,
        }
    }

    #[test]
    fn nothing_is_written_before_five_seconds_are_watched() {
        let t0 = Instant::now();
        let mut v = viewing(600.0, 50.0, t0);
        assert_eq!(v.report(Report::Progress, 4.0, false, t0 + Duration::from_secs(4)), Writes::default());
        assert_eq!(v.report(Report::Stop, 4.5, false, t0 + Duration::from_millis(4500)), Writes::default());
    }

    #[test]
    fn the_resume_point_is_saved_at_most_every_thirty_seconds_and_on_pause() {
        let t0 = Instant::now();
        let mut v = viewing(600.0, 50.0, t0);
        let w = v.report(Report::Progress, 10.0, false, t0 + Duration::from_secs(10));
        assert_eq!(w.save, Some((10.0, 10.0)), "the first save once five seconds are in");
        let w = v.report(Report::Progress, 20.0, false, t0 + Duration::from_secs(20));
        assert_eq!(w.save, None, "not again within thirty seconds");
        let w = v.report(Report::Progress, 25.0, true, t0 + Duration::from_secs(25));
        assert_eq!(w.save, Some((25.0, 15.0)), "a pause saves, with only the new watch time");
    }

    #[test]
    fn a_seek_is_not_watching() {
        let t0 = Instant::now();
        let mut v = viewing(600.0, 50.0, t0);
        v.report(Report::Progress, 10.0, false, t0 + Duration::from_secs(10));
        v.report(Report::Progress, 300.0, false, t0 + Duration::from_secs(12));
        assert!((v.watched - 10.0).abs() < 1e-9, "the jump to 300 s is a seek: {}", v.watched);
    }

    #[test]
    fn stopping_near_the_end_clears_the_resume_point() {
        let t0 = Instant::now();
        let mut v = viewing(100.0, 50.0, t0);
        v.report(Report::Progress, 80.0, false, t0 + Duration::from_secs(80));
        let w = v.report(Report::Stop, 90.0, false, t0 + Duration::from_secs(90));
        assert!(w.clear_resume && w.save.is_none(), "{w:?}");
    }

    #[test]
    fn a_play_counts_once_after_the_minimum_percent() {
        let t0 = Instant::now();
        let mut v = viewing(100.0, 40.0, t0);
        assert!(!v.report(Report::Progress, 30.0, false, t0 + Duration::from_secs(30)).add_play);
        assert!(v.report(Report::Progress, 45.0, false, t0 + Duration::from_secs(45)).add_play);
        assert!(!v.report(Report::Progress, 60.0, false, t0 + Duration::from_secs(60)).add_play, "once per viewing");
    }
}
