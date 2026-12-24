//! Stash ids ⇄ the item ids the app keys on.
//!
//! Stash numbers each kind of object on its own (scene 4, performer 4 and tag 4 are three different
//! things), while the app expects one 128-bit id per item, written as 32 hex digits, and derives its
//! integer keys from their first 13 digits (`jf::ids::intern`). So an id here is
//!
//! ```text
//!   k  nnnnnnnnnnnn  5ca1ab1e00000000000
//!   │  │             └─ 19 digits that mark the id as one of ours
//!   │  └─ the Stash id, 12 hex digits
//!   └─ the kind (one hex digit, see [`Kind`])
//! ```
//!
//! The kind and the number fill the 13 digits the app turns into a key, so every Stash object gets
//! its own key, and the same key on every boot (a pinned library or a resume target stays valid).
//! The mapping is a pure function both ways: nothing is stored.

/// The 19 hex digits after the kind and number: marks an id as a Stash one.
pub(crate) const MARK: &str = "5ca1ab1e00000000000";

/// What a Stash id names. The value is the id's first hex digit, so it must never change once
/// ids have been stored (pins, resume targets).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Scene = 1,
    Performer = 2,
    Studio = 3,
    Tag = 4,
    Group = 5,
    Marker = 6,
    /// A library view; the number says which ([`SCENES_VIEW`], [`GROUPS_VIEW`]).
    View = 0xa,
    /// The signed-in user. Stash has one account, so the number is always 1.
    User = 0xe,
    /// The server itself; the number is derived from its address ([`server_number`]).
    Server = 0xf,
}

impl Kind {
    fn from_digit(d: u32) -> Option<Self> {
        Some(match d {
            1 => Self::Scene,
            2 => Self::Performer,
            3 => Self::Studio,
            4 => Self::Tag,
            5 => Self::Group,
            6 => Self::Marker,
            0xa => Self::View,
            0xe => Self::User,
            0xf => Self::Server,
            _ => return None,
        })
    }
}

/// The *Scenes* library's view number.
pub(crate) const SCENES_VIEW: u64 = 1;
/// The *Groups* library's view number.
pub(crate) const GROUPS_VIEW: u64 = 2;

/// The largest number an id can carry (12 hex digits).
const MAX_NUMBER: u64 = 0xffff_ffff_ffff;

/// The item id for Stash object `number` of `kind`. Numbers too large for 12 hex digits (Stash
/// ids are database row numbers, so in practice never) are clamped rather than wrapped, so two
/// objects can never be confused by an overflow; such an object simply cannot be opened.
pub(crate) fn guid(kind: Kind, number: u64) -> String {
    format!("{:x}{:012x}{MARK}", kind as u32, number.min(MAX_NUMBER))
}

/// The item id for a Stash id string (`"42"`). `None` when the string is not a number.
pub(crate) fn guid_of_str(kind: Kind, stash_id: &str) -> Option<String> {
    stash_id.trim().parse::<u64>().ok().map(|n| guid(kind, n))
}

/// What an item id names: its kind and Stash number. `None` for an id that is not one of ours.
/// Accepts the dashed and upper-case spellings of the same id, as Jellyfin ids may be written.
pub(crate) fn parse(guid: &str) -> Option<(Kind, u64)> {
    let norm: String = guid.chars().filter(char::is_ascii_hexdigit).map(|c| c.to_ascii_lowercase()).collect();
    if norm.len() != 32 || !norm.ends_with(MARK) {
        return None;
    }
    let kind = Kind::from_digit(u32::from_str_radix(&norm[..1], 16).ok()?)?;
    let number = u64::from_str_radix(&norm[1..13], 16).ok()?;
    Some((kind, number))
}

/// The Stash id string of an item id of `kind`, as GraphQL takes it (`"42"`).
pub(crate) fn stash_id(guid: &str, kind: Kind) -> Option<String> {
    match parse(guid)? {
        (k, n) if k == kind => Some(n.to_string()),
        _ => None,
    }
}

/// A stable number for a server, from its address: the server's own id in `PublicSystemInfo`.
/// Stash has no server id of its own, and one address is one server for this app's purposes.
pub(crate) fn server_number(address: &str) -> u64 {
    // FNV-1a, 64 bits, folded into the 12 hex digits an id carries. Not cryptographic: it only has
    // to be stable and to spread different addresses apart.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in address.to_ascii_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    (h ^ (h >> 48)) & MAX_NUMBER
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_round_trips_and_carries_its_kind() {
        let g = guid(Kind::Scene, 4);
        assert_eq!(g, "10000000000045ca1ab1e00000000000");
        assert_eq!(g.len(), 32);
        assert_eq!(parse(&g), Some((Kind::Scene, 4)));
        assert_eq!(stash_id(&g, Kind::Scene).as_deref(), Some("4"));
        assert_eq!(stash_id(&g, Kind::Performer), None, "a scene id is not a performer id");
    }

    #[test]
    fn the_same_number_of_two_kinds_gives_two_app_keys() {
        let scene = crate::jf::ids::intern(&guid(Kind::Scene, 7));
        let tag = crate::jf::ids::intern(&guid(Kind::Tag, 7));
        assert_ne!(scene, tag);
        assert_eq!(scene, crate::jf::ids::intern(&guid(Kind::Scene, 7)), "the same object keeps its key");
    }

    #[test]
    fn foreign_and_malformed_ids_are_not_ours() {
        assert_eq!(parse("36edf81507b5c8eda566778b2a316c29"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("1000000000004"), None);
        assert_eq!(guid_of_str(Kind::Scene, "x"), None);
    }

    #[test]
    fn dashed_and_upper_case_spellings_are_the_same_id() {
        let g = guid(Kind::Group, 0x2a);
        let dashed = format!("{}-{}-{}-{}-{}", &g[..8], &g[8..12], &g[12..16], &g[16..20], &g[20..]).to_ascii_uppercase();
        assert_eq!(parse(&dashed), Some((Kind::Group, 0x2a)));
    }

    #[test]
    fn a_server_number_is_stable_and_fits() {
        let a = server_number("http://192.168.1.20:9999");
        assert_eq!(a, server_number("HTTP://192.168.1.20:9999"));
        assert_ne!(a, server_number("http://192.168.1.21:9999"));
        assert!(a <= MAX_NUMBER);
    }
}
