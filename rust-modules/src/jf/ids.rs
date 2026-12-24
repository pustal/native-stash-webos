//! Jellyfin identities → the integer identities the app was built around.
//!
//! Every Jellyfin item and library is a 128-bit GUID (`36edf81507b5c8eda566778b2a316c29`, and the
//! dashed spelling of the same value inside a `TranscodingUrl`). The app keys on PMS-shaped ids:
//! `ratingKey` is a decimal string that `plex::Client::show_language_prefs` and the replay tapes
//! expect to be digits, and a library is an `i64` section key that `HomePins` PERSISTS. So the two
//! spaces are bridged here, and nowhere else.
//!
//! **The mapping is a pure function of the GUID** — the first 13 hex digits (52 bits) read as an
//! integer. Pure, so a pin written on Monday names the same library after a reboot with no table on
//! disk; 52 bits, so the value is exact in a JSON double and in an `f64` anywhere it lands. Two
//! random GUIDs in one library colliding needs ~2^26 items before it is even likely. That holds for
//! random GUIDs only: a server whose ids are structured (AIOStreams' packed ids) shares prefixes
//! constantly, and [`intern`] gives a GUID whose prefix another already holds a hashed key instead —
//! a library's id is random on both servers, so the keys that persist stay the pure prefix.
//!
//! The reverse direction needs memory: [`guid_of`] answers for every id this process has minted,
//! and every minted id came from a server answer, so a key the app holds has been seen — except a
//! key PERSISTED by an earlier run (a pin, a resume target). Those are libraries, which the
//! sections fetch re-mints at every boot, before anything can follow a pin.
//!
//! Track ids are the other trap: the app reads `sub_sid == 0` as "subtitles off" and any `id > 0`
//! as a track, while Jellyfin stream indexes start at 0 and `-1` means off. [`track_id`] /
//! [`stream_index`] are the only two places the off-by-one lives.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn table() -> &'static Mutex<HashMap<i64, String>> {
    static T: OnceLock<Mutex<HashMap<i64, String>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `36EDF815-07B5-…` and `36edf81507b5…` are one id: lower-case, dashes and braces dropped.
pub fn normalize(guid: &str) -> String {
    guid.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The integer id for a GUID, minting the reverse entry. `0` for an empty or non-hex input — the
/// app's own "absent" — never a value a real GUID maps to.
///
/// **The prefix key is taken unless another GUID already holds it.** Jellyfin's random GUIDs never
/// meet that case, so for them this is exactly the pure prefix mapping the module doc describes.
/// A server whose ids are STRUCTURED does: AIOStreams packs a type header and an IMDb/TMDB number
/// into its ids (`a1` · kind · media · a 48-bit number · season · episode), so their first 13 hex
/// digits are mostly that header and leading zeros — many different series share one, and every
/// season and episode of a show shares its show's. Reading those as one key opened one title's
/// page and artwork for another and sent focus to whichever card held the key first. Such a GUID
/// takes [`hashed_key`] instead, probing past any slot another GUID holds, so no two items in a
/// process ever share a key and the same GUID always gets the same one back.
pub fn intern(guid: &str) -> i64 {
    let norm = normalize(guid);
    if norm.len() < 13 {
        return 0;
    }
    let prefix = i64::from_str_radix(&norm[..13], 16).unwrap_or(0).max(1);
    let Ok(mut t) = table().lock() else { return prefix };
    let mut id = prefix;
    for attempt in 0..PROBES {
        match t.get(&id) {
            None => {
                t.insert(id, norm);
                return id;
            }
            Some(held) if *held == norm => return id,
            Some(_) => id = hashed_key(&norm, attempt),
        }
    }
    prefix
}

/// How many slots [`intern`] tries before giving up and answering the prefix: with 52-bit keys a
/// second probe is already a ~2^-26 event at a million items, so this bound is never reached.
const PROBES: u32 = 16;

/// A 52-bit key for `norm` that does not depend on its prefix — the first 13 hex digits of
/// `sha256("{norm}#{attempt}")` — for a GUID whose prefix key another GUID holds. Still exact in a
/// JSON double, still a pure function of the GUID (and the attempt), and never `0`.
fn hashed_key(norm: &str, attempt: u32) -> i64 {
    let digest = nj_base::sha256::sha256(format!("{norm}#{attempt}").as_bytes());
    let mut v: u64 = 0;
    for b in &digest[..7] {
        v = (v << 8) | u64::from(*b);
    }
    ((v >> 4) as i64).max(1)
}

/// [`intern`] as the decimal `ratingKey` string, `""` for an absent GUID.
pub fn rating_key(guid: &str) -> String {
    match intern(guid) {
        0 => String::new(),
        id => id.to_string(),
    }
}

/// The GUID behind an id this process minted.
pub fn guid_of(id: i64) -> Option<String> {
    table().lock().ok()?.get(&id).cloned().or_else(|| stash_guid_of(id))
}

/// The Stash item id a key was made from, for a key this process has not minted yet. Stash ids
/// carry their kind and number in the 13 digits a key is read from (`crate::stash::ids`), so the
/// key alone is enough; for any other key this is `None`.
fn stash_guid_of(id: i64) -> Option<String> {
    if !crate::stash::active() || id <= 0 {
        return None;
    }
    let head = format!("{id:013x}");
    let (kind, n) = crate::stash::ids::parse(&format!("{head}{}", crate::stash::ids::MARK))?;
    Some(crate::stash::ids::guid(kind, n))
}

/// The GUID behind a decimal `ratingKey` (or section key) string.
pub fn guid_of_key(key: &str) -> Option<String> {
    guid_of(key.trim().parse().ok()?)
}

/// Jellyfin `MediaStream.Index` (0-based) → the app's track id (`> 0` is a track).
pub fn track_id(index: i64) -> i64 {
    if index < 0 { 0 } else { index + 1 }
}

/// The app's track id → Jellyfin `AudioStreamIndex`/`SubtitleStreamIndex`; `-1` for "off".
pub fn stream_index(track_id: i64) -> i64 {
    if track_id <= 0 { -1 } else { track_id - 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mapping_is_a_pure_function_of_the_guid_and_survives_a_restart() {
        let a = intern("36edf81507b5c8eda566778b2a316c29");
        // what a second process computes, with no table
        assert_eq!(a, i64::from_str_radix("36edf81507b5c", 16).unwrap());
        assert!(a > 0 && (a as f64) as i64 == a, "exact in a double");
    }

    #[test]
    fn dashed_and_upper_case_spellings_are_the_same_item() {
        let plain = intern("36edf81507b5c8eda566778b2a316c29");
        assert_eq!(intern("36EDF815-07B5-C8ED-A566-778B2A316C29"), plain);
        assert_eq!(guid_of(plain).as_deref(), Some("36edf81507b5c8eda566778b2a316c29"));
        assert_eq!(guid_of_key(&plain.to_string()).as_deref(), Some("36edf81507b5c8eda566778b2a316c29"));
    }

    #[test]
    fn an_absent_guid_is_the_apps_absent_never_a_real_key() {
        assert_eq!(intern(""), 0);
        assert_eq!(rating_key(""), "");
        assert_eq!(intern("not-a-guid"), 0);
        // A zero-prefix GUID is NOT the app's absent: it still mints a real, round-tripping key.
        // The key is the prefix maxed to 1 on a fresh table, but slot 1 is the collision floor
        // (`.max(1)` plus every `hashed_key` probe), so another test interning into it first would
        // push this GUID to a probed key — the table is process-global across the whole test
        // binary. Assert the order-independent contract (nonzero + round-trips), not the exact 1.
        let zero_prefix = intern("0000000000000000000000000000000a");
        assert!(zero_prefix > 0, "a zero-prefix GUID is a real key, never the app's absent 0");
        assert_eq!(
            guid_of(zero_prefix).as_deref(), Some("0000000000000000000000000000000a"),
            "and it resolves back to itself",
        );
    }

    /// AIOStreams' packed ids (`a1` · kind|idtype · media · 48-bit number · season · episode) share
    /// their first 13 hex digits across shows and across one show's seasons and episodes. Each
    /// must still get its own key, the same one every time, and resolve back to itself.
    #[test]
    fn structured_ids_that_share_a_prefix_get_distinct_keys() {
        // series, IMDb, media=series: tt0903747 and tt0944947 — both "a121020000000…"
        let shows = [
            "a12102".to_owned() + "0000000dca43" + "ffffffff" + "000000",
            "a12102".to_owned() + "0000000e6b33" + "ffffffff" + "000000",
        ];
        // episodes S01E01 / S01E02 of the first show — both "a141020000000…"
        let episodes = [
            "a14102".to_owned() + "0000000dca43" + "00010001" + "000000",
            "a14102".to_owned() + "0000000dca43" + "00010002" + "000000",
        ];
        assert_eq!(shows[0][..13], shows[1][..13], "the fixture really does share a prefix");
        for group in [&shows, &episodes] {
            let a = intern(&group[0]);
            let b = intern(&group[1]);
            assert!(a > 0 && b > 0 && a != b, "two items, two keys");
            assert_eq!(intern(&group[0]), a, "the same GUID keeps its key");
            assert_eq!(intern(&group[1]), b);
            assert_eq!(guid_of(a).as_deref(), Some(group[0].as_str()));
            assert_eq!(guid_of(b).as_deref(), Some(group[1].as_str()));
            assert!((a as f64) as i64 == a && (b as f64) as i64 == b, "exact in a double");
        }
    }

    #[test]
    fn track_ids_are_shifted_so_zero_stays_off() {
        assert_eq!(track_id(0), 1);
        assert_eq!(track_id(14), 15);
        assert_eq!(track_id(-1), 0);
        for idx in [0, 1, 52] {
            assert_eq!(stream_index(track_id(idx)), idx);
        }
        assert_eq!(stream_index(0), -1);
    }
}
