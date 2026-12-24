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
//!
//! # Series, seasons and episodes
//!
//! Anything that holds scenes — a group, a performer, a studio, a tag, a saved filter — can be
//! shown as a **series** ([`Source`]), so its page has the app's Play, Shuffle and episode list,
//! and its scenes play one after another. Those ids pack more than one Stash id into the 12
//! digits ([`series_guid`], [`season_guid`], [`episode_guid`]):
//!
//! ```text
//!   series   7  000000  s ssss         s ssss = the source: its kind (1 digit) and id (5 digits)
//!   season   8  sssss s  nnnnnn        nnnnnn = the season's number
//!   episode  9  sssss s  cccccc        cccccc = the scene's id
//!   marker   6  cccccc  mmmmmm         a scene's id and the marker's
//! ```
//!
//! A source id or a scene id too large for its digits (over a million, or sixteen million) has no
//! such id; the object is then simply not offered that way (see each function).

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
    /// A scene marker; the number packs the scene and the marker ([`marker_guid`]).
    Marker = 6,
    /// A [`Source`] shown as a series ([`series_guid`]).
    Series = 7,
    /// One season (a run of [`SEASON_SIZE`] scenes) of a series ([`season_guid`]).
    Season = 8,
    /// A scene as an episode of a series ([`episode_guid`]).
    Episode = 9,
    /// A saved filter (only ever inside a [`Source`]).
    SavedFilter = 0xb,
    /// A gallery (`stash::galleries`).
    Gallery = 0xc,
    /// One image of a gallery.
    Image = 0xd,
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
            7 => Self::Series,
            8 => Self::Season,
            9 => Self::Episode,
            0xb => Self::SavedFilter,
            0xc => Self::Gallery,
            0xd => Self::Image,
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
/// The *Studios* library's view number.
pub(crate) const STUDIOS_VIEW: u64 = 3;
/// The *Tags* library's view number.
pub(crate) const TAGS_VIEW: u64 = 4;
/// The *Performers* library's view number.
pub(crate) const PERFORMERS_VIEW: u64 = 5;
/// The *Markers* library's view number.
pub(crate) const MARKERS_VIEW: u64 = 6;
/// The *Saved filters* library's view number.
pub(crate) const SAVED_VIEW: u64 = 7;
/// The *Galleries* library's view number.
pub(crate) const GALLERIES_VIEW: u64 = 8;

/// How many scenes one season of a series holds. A long series (a tag on thousands of scenes) is
/// cut into seasons of this many, so no screen ever loads more than this at once.
pub(crate) const SEASON_SIZE: u64 = 100;

/// Something that holds scenes and is shown as a series: its kind and Stash id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    Group(u64),
    Performer(u64),
    Studio(u64),
    Tag(u64),
    SavedFilter(u64),
}

/// The largest source id a series id can carry (5 hex digits).
const MAX_SOURCE: u64 = 0xf_ffff;
/// The largest scene id (or season number) an episode (or season) id can carry (6 hex digits).
const MAX_SCENE: u64 = 0xff_ffff;

impl Source {
    /// The source's kind and Stash id.
    pub(crate) fn parts(self) -> (Kind, u64) {
        match self {
            Self::Group(n) => (Kind::Group, n),
            Self::Performer(n) => (Kind::Performer, n),
            Self::Studio(n) => (Kind::Studio, n),
            Self::Tag(n) => (Kind::Tag, n),
            Self::SavedFilter(n) => (Kind::SavedFilter, n),
        }
    }

    /// The source of `kind` with id `n`, for the kinds that hold scenes.
    pub(crate) fn of(kind: Kind, n: u64) -> Option<Self> {
        Some(match kind {
            Kind::Group => Self::Group(n),
            Kind::Performer => Self::Performer(n),
            Kind::Studio => Self::Studio(n),
            Kind::Tag => Self::Tag(n),
            Kind::SavedFilter => Self::SavedFilter(n),
            _ => return None,
        })
    }

    /// The source as six hex digits' worth (its kind, then its id), or `None` when the id is too
    /// large to pack.
    fn packed(self) -> Option<u64> {
        let (kind, n) = self.parts();
        (n <= MAX_SOURCE).then(|| (u64::from(kind as u32) << 20) | n)
    }

    fn unpacked(v: u64) -> Option<Self> {
        Self::of(Kind::from_digit((v >> 20) as u32 & 0xf)?, v & MAX_SOURCE)
    }

    /// The Stash id string of the source itself (`"42"`).
    pub(crate) fn stash_id(self) -> String {
        self.parts().1.to_string()
    }
}

/// The series id of `source`, or `None` when its id is too large to pack.
pub(crate) fn series_guid(source: Source) -> Option<String> {
    Some(guid(Kind::Series, source.packed()?))
}

/// The id of season `number` (1, 2, …) of `source`'s series.
pub(crate) fn season_guid(source: Source, number: u64) -> Option<String> {
    (number <= MAX_SCENE).then_some(())?;
    Some(guid(Kind::Season, (source.packed()? << 24) | number))
}

/// The id of scene `scene` as an episode of `source`'s series, or `None` when either id is too
/// large to pack (the scene is then offered as itself, outside the series).
pub(crate) fn episode_guid(source: Source, scene: u64) -> Option<String> {
    (scene <= MAX_SCENE).then_some(())?;
    Some(guid(Kind::Episode, (source.packed()? << 24) | scene))
}

/// The id of marker `marker` of scene `scene`, or `None` when either is too large to pack.
pub(crate) fn marker_guid(scene: u64, marker: u64) -> Option<String> {
    (scene <= MAX_SCENE && marker <= MAX_SCENE).then(|| guid(Kind::Marker, (scene << 24) | marker))
}

/// The source a series id names.
pub(crate) fn series_of(g: &str) -> Option<Source> {
    match parse(g)? {
        (Kind::Series, n) => Source::unpacked(n),
        _ => None,
    }
}

/// The source and number a season id names.
pub(crate) fn season_of(g: &str) -> Option<(Source, u64)> {
    match parse(g)? {
        (Kind::Season, n) => Some((Source::unpacked(n >> 24)?, n & MAX_SCENE)),
        _ => None,
    }
}

/// The source and scene an episode id names.
pub(crate) fn episode_of(g: &str) -> Option<(Source, u64)> {
    match parse(g)? {
        (Kind::Episode, n) => Some((Source::unpacked(n >> 24)?, n & MAX_SCENE)),
        _ => None,
    }
}

/// The scene and marker a marker id names.
pub(crate) fn marker_of(g: &str) -> Option<(u64, u64)> {
    match parse(g)? {
        (Kind::Marker, n) => Some((n >> 24, n & MAX_SCENE)),
        _ => None,
    }
}

/// The Stash scene an item id plays, whichever way it shows the scene: as itself, as an episode
/// of a series, or as one of its markers.
pub(crate) fn scene_of(g: &str) -> Option<String> {
    match parse(g)? {
        (Kind::Scene, n) => Some(n.to_string()),
        (Kind::Episode, _) => episode_of(g).map(|(_, scene)| scene.to_string()),
        (Kind::Marker, _) => marker_of(g).map(|(scene, _)| scene.to_string()),
        _ => None,
    }
}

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
    fn series_season_and_episode_ids_round_trip_and_name_their_scene() {
        let source = Source::Tag(0x1234);
        let series = series_guid(source).unwrap();
        assert_eq!(series_of(&series), Some(source));
        let season = season_guid(source, 3).unwrap();
        assert_eq!(season_of(&season), Some((source, 3)));
        let episode = episode_guid(source, 77).unwrap();
        assert_eq!(episode_of(&episode), Some((source, 77)));
        assert_eq!(scene_of(&episode).as_deref(), Some("77"), "an episode plays its scene");
        assert_eq!(scene_of(&guid(Kind::Scene, 77)).as_deref(), Some("77"));
        let marker = marker_guid(77, 5).unwrap();
        assert_eq!(marker_of(&marker), Some((77, 5)));
        assert_eq!(scene_of(&marker).as_deref(), Some("77"), "a marker plays its scene");
        assert_eq!(series_of(&episode), None, "an episode is not a series");
    }

    #[test]
    fn each_source_kind_gets_its_own_series_and_app_key() {
        let keys: Vec<i64> = [Source::Group(1), Source::Performer(1), Source::Studio(1), Source::Tag(1), Source::SavedFilter(1)]
            .into_iter().map(|s| crate::jf::ids::intern(&series_guid(s).unwrap())).collect();
        let mut unique = keys.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), keys.len());
        let a = crate::jf::ids::intern(&episode_guid(Source::Tag(1), 9).unwrap());
        let b = crate::jf::ids::intern(&episode_guid(Source::Studio(1), 9).unwrap());
        assert_ne!(a, b, "one scene in two series is two episodes");
    }

    #[test]
    fn ids_too_large_to_pack_have_no_series_form() {
        assert_eq!(series_guid(Source::Tag(MAX_SOURCE + 1)), None);
        assert_eq!(episode_guid(Source::Tag(1), MAX_SCENE + 1), None);
        assert_eq!(marker_guid(MAX_SCENE + 1, 1), None);
        assert!(series_guid(Source::Tag(MAX_SOURCE)).is_some());
    }

    #[test]
    fn a_server_number_is_stable_and_fits() {
        let a = server_number("http://192.168.1.20:9999");
        assert_eq!(a, server_number("HTTP://192.168.1.20:9999"));
        assert_ne!(a, server_number("http://192.168.1.21:9999"));
        assert!(a <= MAX_NUMBER);
    }
}
