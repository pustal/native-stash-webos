//! Detail hero policy: dynamic action controls, people credits, playback facts and their exact
//! width/priority rules. Painting orchestration stays in [`super::DetailScreen`]; the decisions
//! here are explicit-value helpers so host tests need no global focus state.
//!
//! Control selection and geometry take explicit `Detail`/`HeroSet` values. The playback-facts
//! helpers also consult cached application policy and the text renderer; they are not all pure
//! host-only functions. The screen owns the metadata identity and supplies the current item.
//!
//! These helpers are orchestrated by the completed screen's direct `Focusable`/`Screen` impls;
//! they do not own an independent focus cursor or screen lifetime.
//!
//! # The `ElemKey` numbering convention this package establishes (spec §13's own instruction:
//! "reserve a range so the next package can pick a disjoint one")
//!
//! Hero controls occupy the `u32` elem range **`[0, HERO_ELEM_RANGE_END)` = `[0, 64)`**. Every
//! constant below is an IDENTITY, not a POSITION — `ELEM_MARK_WATCHED`/`ELEM_MARK_UNWATCHED` are
//! two DIFFERENT ids for the two faces one control wears, never both present at once, which is
//! what lets [`DetailScreen::reconcile`](super::DetailScreen) carry the focus across a press that
//! flips the toggle (see that impl's doc — the engine calls `reconcile` with whatever key focus
//! currently holds, every frame, so identity-as-elem plus a membership test reproduces
//! the legacy `hero_col` correction without a second cursor). Section helpers use disjoint LOCAL
//! slot ranges starting at [`HERO_ELEM_RANGE_END`]; `DetailScreen` projects repeated items to stable
//! engine identities instead of exposing those positional slots as focus keys.
use std::ffi::{CStr, CString};
use std::os::raw::c_int;

use crate::metadata::{Detail, Episode, Extra};
use crate::ui::label::HAlign;
use nj_machine::machine::{GroupId, Measure};
use crate::ui::text_view::TextView;
use crate::ui::widgets::{CircleButton, PosterMark};
use crate::ui::{theme, Painter, Rect};

/// The hero's whole `u32` elem namespace. A later Detail package's own range must start here.
pub(crate) const HERO_ELEM_RANGE_END: u32 = 64;

pub(crate) const ELEM_PLAY: u32 = 0;
pub(crate) const ELEM_RESTART: u32 = 1;
pub(crate) const ELEM_ALT: u32 = 2;
pub(crate) const ELEM_MARK_WATCHED: u32 = 3;
pub(crate) const ELEM_MARK_UNWATCHED: u32 = 4;
pub(crate) const ELEM_TRAILER: u32 = 5;
pub(crate) const ELEM_VERSION: u32 = 6;
pub(crate) const ELEM_TRACKS: u32 = 7;
pub(crate) const ELEM_PLAYLIST: u32 = 8;
pub(crate) const ELEM_FAVOURITE: u32 = 9;
pub(crate) const ELEM_SHUFFLE: u32 = 10;
pub(crate) const ELEM_SHOW: u32 = 11;
pub(crate) const ELEM_EDIT: u32 = 12;
/// Every control the row can hold at once: Play, Restart, Shuffle, Playlist, Trailer, Version,
/// Tracks, Alt, the watched toggle, Favourite, Go to Show and Edit.
pub(crate) const MAX_CONTROLS: usize = 12;
/// The discs that unfurl to a verb, in [`disc_verb`]'s slot order: Restart, Trailer, the watched
/// toggle, Shuffle.
pub(crate) const DISC_SLOTS: usize = 4;

/// The hero's one focus group. Local to this screen — nothing outside `screens::detail` ever names
/// it — so, like `screens::profiles`'s `ROSTER_GROUP`/`FOOTER_GROUP`, any small integer would do;
/// `0` matches this family's own convention of seating group `GroupId(0)` as a screen's primary
/// group.
pub(crate) const HERO_GROUP: GroupId = GroupId(0);

/// The Play/Resume pill's minimum width — a pathologically short label still gets a pill.
const PW: f32 = 168.0;

/// The row's inter-control air and its disc diameter — the SHARED control-family numbers
/// (`ui::widgets::CTRL_GAP`/`StatusOverlay::CTRL_H`), not a second copy of them.
const CGAP: f32 = crate::ui::widgets::CTRL_GAP;
pub(crate) const CD: f32 = crate::ui::widgets::StatusOverlay::CTRL_H;
const PEOPLE_MAX_LINES: usize = 2;
const PEOPLE_CAST: usize = 3;
const PEOPLE_LABEL_INK: [f32; 4] = theme::TEXT_TERTIARY;
const FACTS_SEP_PAD: f32 = theme::space::SM;
const FACTS_R: f32 = crate::ui::consts::SCR_W
    - crate::ui::consts::MARGIN_X
    - crate::ui::detail_layout::PEOPLE_W
    - theme::space::SM;

/// Duplicated from `widgets::Button`'s own PRIVATE `BTN_ICON_RATIO`/`BTN_ICON_GAP` (1.15, 12.0):
/// those two constants are `widgets.rs`-internal, and this module may not reach past that file's
/// `pub`/`pub(crate)` surface (the layer rule: a screen names `ui/`'s public surface, never its
/// internals). `BTN_PILL_AIR` IS `pub(crate)` and is reused directly rather than copied.
///
/// A drift here is COSMETIC, not a hit-test miss: whatever width this formula computes is fed to
/// BOTH [`Focusable::place`](super::DetailScreen) and `draw`'s `Button::new(label, sz, rect)` (which
/// only ever fills the rect it is given — see `widgets::Button::new`'s doc), so the two paths can
/// disagree with the REAL widget's own preferred width, never with EACH OTHER.
const HERO_ICON_RATIO: f32 = 1.15;
const HERO_ICON_GAP: f32 = 12.0;

pub(crate) fn alt_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_also_available_c() }
pub(crate) fn version_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_version_c() }
pub(crate) fn show_label() -> &'static CStr { nj_platform::i18n::msg::browse_menu_go_show_c() }
pub(crate) fn tracks_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_tracks_c() }

fn mark_watched_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_mark_watched_c() }
fn mark_unwatched_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_mark_unwatched_c() }
fn mark_show_watched_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_mark_show_watched_c() }
fn mark_show_unwatched_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_mark_show_unwatched_c() }
fn play_from_start_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_play_start_c() }
fn trailer_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_trailer_c() }
fn shuffle_label() -> &'static CStr { nj_platform::i18n::msg::browse_detail_shuffle_c() }

/// A control in the hero action row, named rather than numbered — ported verbatim from
/// `ui/detail.rs::HeroCtl`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HeroCtl {
    /// the Play/Resume pill — always present, always first
    Play,
    /// the ↺ disc, present only while there is a resume point for it to ignore
    Restart,
    /// the Shuffle disc, present only on a series: its episodes in a random order
    Shuffle,
    /// the Trailer disc, present only while the loaded item has a playable extra
    Trailer,
    /// the *Version* pill, present only while the item has more than one version
    Version,
    /// the *Audio & Subtitles* pill, present only while the leaf has a track choice to make
    /// (`Detail::has_track_choice`)
    Tracks,
    AddToPlaylist,
    /// the *Also available* pill, present only while a second pinned source holds this item
    Alt,
    /// the ✓ face of the watched TOGGLE — worn while the item is not watched (part-watched
    /// included)
    MarkWatched,
    /// the − face of that same toggle — worn once the item IS watched
    MarkUnwatched,
    /// the ☆ disc that marks the item a Jellyfin favourite, or ★ that unmarks it — present once the
    /// item's mark has been read ([`HeroSet::favourite`]). A plain disc: it unfurls no verb.
    Favourite,
    /// the *Go to Show* pill, present only on an episode's own page: the way up to the series and
    /// its other seasons and episodes (#106)
    GoToShow,
    /// the pencil disc that opens a Stash scene's editor (`screens::stash_edit`), present only on a
    /// Stash scene's page ([`HeroSet::edit`]). A plain disc, the row's last: it unfurls no verb.
    Edit,
}

impl HeroCtl {
    /// This control's fixed `u32` identity (never its position — see the module doc).
    pub(crate) const fn elem(self) -> u32 {
        match self {
            HeroCtl::Play => ELEM_PLAY,
            HeroCtl::Restart => ELEM_RESTART,
            HeroCtl::Shuffle => ELEM_SHUFFLE,
            HeroCtl::Trailer => ELEM_TRAILER,
            HeroCtl::Version => ELEM_VERSION,
            HeroCtl::Tracks => ELEM_TRACKS,
            HeroCtl::AddToPlaylist => ELEM_PLAYLIST,
            HeroCtl::Alt => ELEM_ALT,
            HeroCtl::MarkWatched => ELEM_MARK_WATCHED,
            HeroCtl::MarkUnwatched => ELEM_MARK_UNWATCHED,
            HeroCtl::Favourite => ELEM_FAVOURITE,
            HeroCtl::GoToShow => ELEM_SHOW,
            HeroCtl::Edit => ELEM_EDIT,
        }
    }
    /// The inverse of [`elem`](Self::elem) — `None` for any `u32` outside the identities
    /// above, which is every elem a NON-hero group can mint (the completed sections use
    /// their own disjoint range, per the module doc).
    pub(crate) fn of_elem(e: u32) -> Option<Self> {
        match e {
            ELEM_PLAY => Some(HeroCtl::Play),
            ELEM_RESTART => Some(HeroCtl::Restart),
            ELEM_SHUFFLE => Some(HeroCtl::Shuffle),
            ELEM_TRAILER => Some(HeroCtl::Trailer),
            ELEM_VERSION => Some(HeroCtl::Version),
            ELEM_TRACKS => Some(HeroCtl::Tracks),
            ELEM_PLAYLIST => Some(HeroCtl::AddToPlaylist),
            ELEM_ALT => Some(HeroCtl::Alt),
            ELEM_MARK_WATCHED => Some(HeroCtl::MarkWatched),
            ELEM_MARK_UNWATCHED => Some(HeroCtl::MarkUnwatched),
            ELEM_FAVOURITE => Some(HeroCtl::Favourite),
            ELEM_SHOW => Some(HeroCtl::GoToShow),
            ELEM_EDIT => Some(HeroCtl::Edit),
            _ => None,
        }
    }
    /// Is `self` the watched toggle, wearing either face?
    pub(crate) fn is_watch(self) -> bool {
        matches!(self, HeroCtl::MarkWatched | HeroCtl::MarkUnwatched)
    }
}

/// The controls offered by the loaded item and the state of its watched toggle.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct HeroSet {
    pub(crate) restart: bool,
    pub(crate) shuffle: bool,
    pub(crate) trailer: bool,
    pub(crate) version: bool,
    /// the *Audio & Subtitles* pill
    pub(crate) tracks: bool,
    pub(crate) playlist: bool,
    /// the *Go to Show* pill: an episode whose show is known
    pub(crate) show: bool,
    pub(crate) alt: bool,
    pub(crate) mark: PosterMark,
    /// the Favourite disc, after the watched toggle: a Jellyfin item whose mark has been read
    pub(crate) favourite: bool,
    /// the Edit disc, last: a Stash scene (`stash::edit::editable_scene_of_key`)
    pub(crate) edit: bool,
}

/// The row's controls, in drawn order, for a given set. A fixed array plus a live count avoids per-frame allocation.
pub(crate) fn hero_ctls(set: HeroSet) -> ([HeroCtl; MAX_CONTROLS], usize) {
    let mut v = [HeroCtl::Play; MAX_CONTROLS];
    let mut n = 1;
    if set.restart {
        v[n] = HeroCtl::Restart;
        n += 1;
    }
    if set.shuffle {
        v[n] = HeroCtl::Shuffle;
        n += 1;
    }
    if set.playlist {
        v[n] = HeroCtl::AddToPlaylist;
        n += 1;
    }
    if set.show {
        v[n] = HeroCtl::GoToShow;
        n += 1;
    }
    if set.trailer {
        v[n] = HeroCtl::Trailer;
        n += 1;
    }
    if set.version {
        v[n] = HeroCtl::Version;
        n += 1;
    }
    if set.tracks {
        v[n] = HeroCtl::Tracks;
        n += 1;
    }
    if set.alt {
        v[n] = HeroCtl::Alt;
        n += 1;
    }
    v[n] = if set.mark == PosterMark::Watched {
        HeroCtl::MarkUnwatched
    } else {
        HeroCtl::MarkWatched
    };
    n += 1;
    if set.favourite {
        v[n] = HeroCtl::Favourite;
        n += 1;
    }
    if set.edit {
        v[n] = HeroCtl::Edit;
        n += 1;
    }
    (v, n)
}

/// Whether `ctl` may hold — or be enumerated as holding — focus right now, given whether
/// full-trailer mode owns the screen. The ONE predicate [`visible_ctls`] (group extent) and
/// `DetailScreen::reconcile`/`valid` (focus legitimacy) all gate on, so the row cannot offer a
/// control the mode has taken away — the exact class of bug this predicate replaced (two
/// independent "what's visible" checks that had silently drifted apart).
///
/// **Play survives as the ANCHOR, not as a reachable control.** Full-trailer mode fades the whole
/// row out together (`DetailScreen::draw_buttons` draws every control from [`hero_ctls`]
/// regardless of this predicate — see its own doc — and lets the caller's `chrome`/`preview_chrome`
/// alpha carry the fade; `screens::detail::trailer` puts the trailer's transport up instead) — but
/// the engine still needs somewhere legitimate for the focus to stand while the mode is up, and an
/// EMPTY hero group would push it into the sections below, scrolling the page out from under a
/// trailer nobody asked to leave. Keys never reach the row anyway: the mode answers them itself,
/// before the engine.
pub(crate) fn focusable(ctl: HeroCtl, full_trailer: bool) -> bool {
    !full_trailer || ctl == HeroCtl::Play
}

/// [`hero_ctls`], filtered through [`focusable`] for full-trailer mode's FOCUS/hit-testing extent
/// only — the transient UI state where the row narrows to its Play anchor alone and everything
/// else (Restart/Trailer/Alt/the watch toggle) stops being reachable the instant `full_trailer()`
/// flips. **This is not what gets drawn.** `DetailScreen::draw_buttons` draws every control
/// [`hero_ctls`] returns, full_trailer or not, so the row fades out together with the rest of the
/// chrome instead of four pills hard-cutting a frame ahead of the one that fades (2026-09-17
/// fix — a control losing its focus must not also lose its paint on the same frame). Deliberately
/// NOT a flag on [`HeroSet`]: that struct describes what the ITEM offers, not a screen's transient
/// presentation mode. Every call site that enumerates the row for focus/hit-testing extent must go
/// through this rather than `hero_ctls` directly, or the two can disagree about which controls
/// exist right now.
pub(crate) fn visible_ctls(set: HeroSet, full_trailer: bool) -> ([HeroCtl; MAX_CONTROLS], usize) {
    let (all, n) = hero_ctls(set);
    if !full_trailer {
        return (all, n);
    }
    let mut v = [HeroCtl::Play; MAX_CONTROLS];
    let mut count = 0;
    for &c in &all[..n] {
        if focusable(c, full_trailer) {
            v[count] = c;
            count += 1;
        }
    }
    (v, count)
}

/// The control at index `i` in `set`, or `None` for an index the set does not have.
pub(crate) fn ctl_at(set: HeroSet, i: usize) -> Option<HeroCtl> {
    let (v, n) = hero_ctls(set);
    (i < n).then(|| v[i])
}

/// Where `ctl` sits in `set`, or `None` when the set does not include it.
pub(crate) fn index_of(set: HeroSet, ctl: HeroCtl) -> Option<usize> {
    let (v, n) = hero_ctls(set);
    v[..n].iter().position(|&c| c == ctl)
}

/// Where the watched toggle sits in `set` — always present, so `Some` for every set the row can
/// be in. Keyed on the control's JOB rather than either of its two faces, which is what lets
/// [`DetailScreen::reconcile`](super::DetailScreen) carry the focus across a press that flips it.
pub(crate) fn watch_index(set: HeroSet) -> Option<usize> {
    let (v, n) = hero_ctls(set);
    v[..n].iter().position(|&c| c.is_watch())
}

/// Has this show been started AT ALL? PMS puts `S1E1 off=0` on deck for a show nobody has
/// touched, so "there is something on deck" is not the same question as "this show is underway" —
/// ported verbatim from `ui/detail.rs::show_started`.
pub(crate) fn show_started(d: &Detail) -> bool {
    d.on_deck.as_ref().map(|e| e.resume_ms > 0).unwrap_or(false)
        || d.seasons.iter().any(|s| s.viewed_leaf_count > 0)
}

/// The episode a show's hero is ABOUT — the server's on-deck episode, once the show has actually
/// been started. `None` means the hero presents the SERIES instead (finished, or never opened).
/// Ported verbatim from `ui/detail.rs::hero_episode`.
pub(crate) fn hero_episode(d: &Detail) -> Option<&Episode> {
    let ep = d.on_deck.as_ref()?;
    show_started(d).then_some(ep)
}

/// The resume position (ns) the hero's Play control would ACTUALLY apply. Ported verbatim from
/// `ui/detail.rs::hero_resume_ns`.
pub(crate) fn hero_resume_ns(d: &Detail) -> i64 {
    if d.is_show {
        hero_episode(d)
            .map(|e| crate::metadata::resume_ns(e.resume_ms, e.dur_ms))
            .unwrap_or(0)
    } else {
        crate::metadata::resume_ns(d.resume_ms, d.dur_ms)
    }
}

/// Does the page offer Shuffle? Every series: the server draws its order (`route::draw_shuffle`).
pub(crate) fn offers_shuffle(d: &Detail) -> bool {
    d.is_show
}

/// Does the page offer *Go to Show*? An episode's own page, once its show is known: the page shows
/// one episode, so without it there was no way up to the series and its other episodes (#106).
pub(crate) fn offers_show(d: &Detail) -> bool {
    d.kind == "episode" && !d.show_rk.is_empty()
}

/// Is there a resume point for the restart disc to ignore?
pub(crate) fn has_restart(resume_ns: i64) -> bool {
    resume_ns > 0
}

/// The loaded item's watch state, in the app's one watch-state vocabulary. Ported verbatim from
/// `ui/detail.rs::hero_watch_state`.
pub(crate) fn hero_watch_state(
    is_show: bool,
    show_started: bool,
    watched: bool,
    resume_ns: i64,
) -> PosterMark {
    let mid_run = is_show && show_started && !watched;
    if resume_ns > 0 || mid_run {
        PosterMark::InProgress
    } else if watched {
        PosterMark::Watched
    } else {
        PosterMark::None
    }
}

/// [`hero_watch_state`] for `d`. Ported verbatim from `ui/detail.rs::hero_mark`.
pub(crate) fn hero_mark(d: &Detail) -> PosterMark {
    hero_watch_state(d.is_show, show_started(d), d.watched, hero_resume_ns(d))
}

/// Does the toggle's subject differ from the one the rest of the hero is about — true exactly
/// while the hero is showing an on-deck EPISODE. Ported verbatim from
/// `ui/detail.rs::watch_names_show`.
pub(crate) fn watch_names_show(d: &Detail) -> bool {
    hero_episode(d).is_some()
}

/// A disc's slot (`[restart, trailer, watch, shuffle]`) and the verb it unfurls to, or `None` for the PILLS.
pub(crate) fn disc_verb(ctl: HeroCtl, name_show: bool) -> Option<(usize, &'static CStr)> {
    match (ctl, name_show) {
        (HeroCtl::Restart, _) => Some((0, play_from_start_label())),
        (HeroCtl::Trailer, _) => Some((1, trailer_label())),
        (HeroCtl::Shuffle, _) => Some((3, shuffle_label())),
        (HeroCtl::MarkWatched, false) => Some((2, mark_watched_label())),
        (HeroCtl::MarkWatched, true) => Some((2, mark_show_watched_label())),
        (HeroCtl::MarkUnwatched, false) => Some((2, mark_unwatched_label())),
        (HeroCtl::MarkUnwatched, true) => Some((2, mark_show_unwatched_label())),
        _ => None,
    }
}

/// The Trailer disc's play fields — extra identity and HUD title, always from start.
/// `None` when the loaded item has no playable trailer (no button, no-op activate).
pub(crate) fn trailer_play(d: &Detail) -> Option<(&Extra, &str)> {
    let extra = d.trailer().filter(|e| e.playable())?;
    Some((extra, extra.hud_title(d.title.as_str())))
}

/// The Play pill's label — the word the press will actually perform.
pub(crate) fn hero_pill_label(has_restart: bool) -> &'static CStr {
    if has_restart {
        nj_platform::i18n::msg::browse_detail_resume_c()
    } else {
        nj_platform::i18n::msg::browse_detail_play_c()
    }
}

/// `widgets::Button::pill_w_full`, reproduced over [`Measure`] rather than `nj_gfx::text` directly
/// — see [`HERO_ICON_RATIO`]'s doc for why the icon-box constants are duplicated, and
/// `screens::login::status_action_rect`'s own doc for the general pattern (host-test-safe geometry
/// shared by `Focusable::place` and `draw`).
fn pill_w(measure: &dyn Measure, label: &CStr, sz: i32, icon: bool, trailing: bool) -> f32 {
    let (isz, gap) = if icon {
        (sz as f32 * HERO_ICON_RATIO, HERO_ICON_GAP)
    } else {
        (0.0, 0.0)
    };
    let (tsz, tgap) = if trailing {
        (sz as f32 * HERO_ICON_RATIO, HERO_ICON_GAP)
    } else {
        (0.0, 0.0)
    };
    isz + gap + measure.width(label, sz, true) + tgap + tsz + crate::ui::widgets::BTN_PILL_AIR
}

pub(crate) fn hero_pill_w(measure: &dyn Measure, has_restart: bool) -> f32 {
    pill_w(
        measure,
        hero_pill_label(has_restart),
        theme::size::BODY,
        true,
        false,
    )
    .max(PW)
}

pub(crate) fn alt_pill_w(measure: &dyn Measure) -> f32 {
    pill_w(measure, alt_label(), theme::size::BODY, false, true)
}

pub(crate) fn version_pill_w(measure: &dyn Measure) -> f32 {
    pill_w(measure, version_label(), theme::size::BODY, false, true)
}

pub(crate) fn tracks_pill_w(measure: &dyn Measure) -> f32 {
    pill_w(measure, tracks_label(), theme::size::BODY, false, true)
}

/// Every measured width the row's accumulation needs, as one value — ported verbatim from
/// `ui/detail.rs::HeroWidths`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeroWidths {
    pub(crate) pill: f32,
    pub(crate) version: f32,
    pub(crate) tracks: f32,
    pub(crate) playlist: f32,
    pub(crate) show: f32,
    pub(crate) alt: f32,
    /// one width per disc slot ([`DISC_SLOTS`]), in [`disc_verb`]'s slot order, each already unfurled
    pub(crate) disc: [f32; DISC_SLOTS],
}

/// The accumulation itself, PURE: the drawn frame of control `i` in `set`, given both pills'
/// measured widths. Ported verbatim from `ui/detail.rs::hero_btn_rect_at`.
pub(crate) fn hero_btn_rect_at(set: HeroSet, i: usize, y: f32, cw: HeroWidths) -> Rect {
    let (v, n) = hero_ctls(set);
    let mut x = crate::ui::consts::MARGIN_X;
    let mut w = cw.pill;
    for (k, c) in v[..n].iter().enumerate() {
        w = match c {
            HeroCtl::Play => cw.pill,
            HeroCtl::Version => cw.version,
            HeroCtl::Tracks => cw.tracks,
            HeroCtl::AddToPlaylist => cw.playlist,
            HeroCtl::GoToShow => cw.show,
            HeroCtl::Alt => cw.alt,
            HeroCtl::Restart => cw.disc[0],
            HeroCtl::Trailer => cw.disc[1],
            HeroCtl::MarkWatched | HeroCtl::MarkUnwatched => cw.disc[2],
            HeroCtl::Favourite | HeroCtl::Edit => CD,
            HeroCtl::Shuffle => cw.disc[3],
        };
        if k >= i {
            break;
        }
        x += w + CGAP;
    }
    Rect::new(x, y, w, CD)
}

/// Every disc's drawn width right now, given the row's set, both pills' widths, each disc's
/// unfurl `e` (0..1) and each verb's measured width.
///
/// The widest verb must fit wholly before the People column as a single extra, and the last
/// control of the trial layout must still sit at or before [`FACTS_R`] — otherwise every disc
/// remains a circle. Every disc can unfurl at once (on a resumable series: Restart + Shuffle +
/// Watch), so a pair-wide budget is not enough: extras that each fit alone can still push the last
/// control across the People column.
fn disc_caps(
    set: HeroSet,
    closed: HeroWidths,
    unfurl: [f32; DISC_SLOTS],
    label_w: [f32; DISC_SLOTS],
) -> [f32; DISC_SLOTS] {
    let (_, n) = hero_ctls(set);
    let last = hero_btn_rect_at(set, n - 1, 0.0, closed);
    let budget = CircleButton::label_budget(CD, FACTS_R - (last.x + last.w));
    if label_w.iter().copied().fold(0.0f32, f32::max) > budget {
        return [CD; DISC_SLOTS];
    }
    let open: [f32; DISC_SLOTS] = std::array::from_fn(|i| CircleButton::cap_w(CD, unfurl[i], label_w[i]));
    let last_open = hero_btn_rect_at(
        set,
        n.saturating_sub(1),
        0.0,
        HeroWidths { disc: open, ..closed },
    );
    if last_open.x + last_open.w > FACTS_R + 0.01 {
        return [CD; DISC_SLOTS];
    }
    open
}

#[cfg(test)]
pub(super) fn disc_caps_at(
    set: HeroSet,
    pill: f32,
    alt: f32,
    version: f32,
    unfurl: [f32; DISC_SLOTS],
    labels: [f32; DISC_SLOTS],
) -> [f32; DISC_SLOTS] {
    let closed = HeroWidths { pill, alt, version, tracks: 0.0, playlist: CD, show: CD, disc: [CD; DISC_SLOTS] };
    disc_caps(set, closed, unfurl, labels)
}

/// The live widths, combining [`hero_pill_w`]/[`alt_pill_w`]/[`disc_caps`] — the one function
/// `DetailScreen`'s `Focusable` queries and `draw` both call, so they can never drift (mirrors
/// `ui/detail.rs::hero_widths`, over `Measure` instead of `nj_gfx::text` directly).
pub(crate) fn hero_widths(
    measure: &dyn Measure,
    set: HeroSet,
    has_restart: bool,
    unfurl: [f32; DISC_SLOTS],
    named_show: bool,
) -> HeroWidths {
    let mut widths = HeroWidths {
        pill: hero_pill_w(measure, has_restart),
        version: version_pill_w(measure),
        tracks: tracks_pill_w(measure),
        playlist: CD,
        show: CD,
        alt: alt_pill_w(measure),
        disc: [CD; DISC_SLOTS],
    };
    let (controls, n) = hero_ctls(set);
    if set.playlist {
        let label = nj_platform::i18n::msg::jellyfin_playlist_add_c();
        let full = pill_w(measure, label, theme::size::BODY, true, false);
        let last = hero_btn_rect_at(set, n - 1, 0.0, widths);
        if last.x + last.w + full - CD <= FACTS_R {
            widths.playlist = full;
        }
    }
    if set.show {
        // Wide while the row has room, a disc once it has not — as the playlist pill does.
        let full = pill_w(measure, show_label(), theme::size::BODY, true, false);
        let last = hero_btn_rect_at(set, n - 1, 0.0, widths);
        if last.x + last.w + full - CD <= FACTS_R {
            widths.show = full;
        }
    }
    let mut labels = [0.0; DISC_SLOTS];
    for &ctl in &controls[..n] {
        if let Some((slot, label)) = disc_verb(ctl, named_show) {
            labels[slot] = measure.width(label, theme::size::BODY, true);
        }
    }
    widths.disc = disc_caps(set, widths, unfurl, labels);
    widths
}

/// Whether `set`'s row has room for the Favourite disc at its end: with every disc closed and
/// the playlist pill compacted if it must be, the disc still ends at or before [`FACTS_R`]. A
/// row with Version, Audio & Subtitles and Also available can be too long for it, and then goes
/// without, rather than running into the People column.
pub(crate) fn favourite_fits(measure: &dyn Measure, set: HeroSet, named_show: bool) -> bool {
    let set = HeroSet { favourite: true, ..set };
    let widths = hero_widths(measure, set, set.restart, [0.0; DISC_SLOTS], named_show);
    let last = hero_btn_rect_at(set, hero_ctls(set).1 - 1, 0.0, widths);
    last.x + last.w <= FACTS_R + 0.01
}

pub(crate) fn hero_credit(d: &Detail) -> Option<(&'static str, Vec<&str>)> {
    if d.is_show {
        let names: Vec<&str> = d
            .crew
            .iter()
            .filter(|credit| credit.role.contains("Writer"))
            .map(|credit| credit.tag.as_str())
            .collect();
        return (!names.is_empty()).then_some((nj_platform::i18n::msg::browse_detail_created_by(), names));
    }
    let names: Vec<&str> = d.directors.iter().map(String::as_str).collect();
    (!names.is_empty()).then_some((nj_platform::i18n::msg::browse_detail_directed_by(), names))
}

pub(crate) fn has_people(d: &Detail) -> bool {
    !d.cast.is_empty() || hero_credit(d).is_some()
}

pub(crate) fn draw_people(p: Painter, d: &Detail, button_y: f32, measure: &dyn Measure) {
    use crate::ui::detail_layout::PEOPLE_W;
    let x = crate::ui::consts::SCR_W - crate::ui::consts::MARGIN_X - PEOPLE_W;
    let mut bottom = button_y + CD;
    if !d.cast.is_empty() {
        let names: Vec<&str> = d
            .cast
            .iter()
            .take(PEOPLE_CAST)
            .map(|credit| credit.tag.as_str())
            .collect();
        bottom -= people_line(p, nj_platform::i18n::msg::browse_detail_starring(), &names, x, bottom, measure);
    }
    if let Some((label, names)) = hero_credit(d) {
        people_line(p, label, &names, x, bottom, measure);
    }
}

fn people_line(p: Painter, label: &str, names: &[&str], x: f32, bottom: f32, measure: &dyn Measure) -> f32 {
    use crate::ui::detail_layout::{PEOPLE_INK, PEOPLE_LEAD, PEOPLE_W};
    let names = names
        .iter()
        .map(|name| name.replace(' ', "\u{a0}"))
        .collect::<Vec<_>>()
        .join(", ");
    let view = TextView::new(&names, theme::size::CAPTION, PEOPLE_INK).with_measure(measure)
        .leading(PEOPLE_LEAD)
        .max_lines(PEOPLE_MAX_LINES)
        .h(HAlign::Right)
        .lead_quiet(label, PEOPLE_LABEL_INK);
    let h = view.measure_h(PEOPLE_W);
    view.draw(p, Rect::new(x, bottom - h, PEOPLE_W, 0.0));
    h
}

fn hero_facts(d: &Detail) -> (String, Option<String>) {
    if let Some(ep) = hero_episode(d) {
        let runtime = (ep.dur_ms >= 60_000).then(|| crate::ui::fmt::dur_long(ep.dur_ms));
        return (crate::ui::fmt::pretty_date(&ep.aired, 0), runtime);
    }
    let date = crate::ui::fmt::pretty_date(&d.aired, d.year);
    if d.is_show {
        let seasons = d.seasons.len();
        if seasons == 0 {
            return (date, None);
        }
        let episodes: i64 = d.seasons.iter().map(|season| season.leaf_count).sum();
        let seasons = nj_platform::i18n::msg::browse_detail_seasons(seasons as i64);
        let extent = if episodes > 0 {
            nj_platform::i18n::msg::browse_detail_extent(&nj_platform::i18n::msg::browse_detail_episodes(episodes), &seasons)
        } else { seasons };
        return (date, Some(extent));
    }
    (
        date,
        (d.dur_ms >= 60_000).then(|| crate::ui::fmt::dur_long(d.dur_ms)),
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PlayNote {
    Quiet,
    Soft,
    Warn,
}

fn play_note(
    preview: crate::route::Preview,
    hdr: bool,
    subscription: crate::catalog::serverinfo::Subscription,
) -> PlayNote {
    let converts = preview == crate::route::Preview::Converts;
    let no_pass = subscription == crate::catalog::serverinfo::Subscription::No;
    if converts && no_pass && hdr {
        PlayNote::Warn
    } else if converts && no_pass {
        PlayNote::Soft
    } else {
        PlayNote::Quiet
    }
}

fn item_subscription(d: &Detail) -> crate::catalog::serverinfo::Subscription {
    crate::catalog::serverinfo::subscription_of(d.sid)
}

const FACTS_GLYPH_D: f32 = theme::size::CAPTION as f32;
fn converts_on_server_c() -> &'static CStr { nj_platform::i18n::msg::browse_detail_converts_c() }

#[derive(Clone, Copy)]
enum Bit {
    Word(&'static CStr, [f32; 4], c_int),
    Sep(f32),
    Glyph,
    Air(f32),
    Capsule,
}

const FACTS_BITS: usize = 8;

fn play_mode_bits(d: &Detail, after: bool) -> ([Bit; FACTS_BITS], usize) {
    let mut bits = [Bit::Air(0.0); FACTS_BITS];
    let mut n = 0;
    // A Stash gallery opens in the image viewer: nothing about it plays or converts.
    if crate::stash::galleries::is_gallery_key(&d.rk) {
        return (bits, 0);
    }
    let Some(preview) = crate::route::playback_preview(d) else {
        return (bits, 0);
    };
    let mut push = |bit: Bit| {
        bits[n] = bit;
        n += 1;
    };
    if after {
        push(Bit::Sep(theme::space::MD));
    }
    match play_note(preview, d.hdr, item_subscription(d)) {
        PlayNote::Quiet => push(Bit::Word(
            match preview {
                crate::route::Preview::DirectPlay => nj_platform::i18n::msg::browse_detail_direct_play_c(),
                crate::route::Preview::Remux => nj_platform::i18n::msg::browse_detail_direct_stream_c(),
                crate::route::Preview::Converts => converts_on_server_c(),
            },
            crate::ui::detail_layout::FACTS_INK,
            0,
        )),
        PlayNote::Soft => {
            push(Bit::Word(converts_on_server_c(), crate::ui::detail_layout::FACTS_INK, 0));
            push(Bit::Sep(theme::space::SM));
            push(Bit::Word(
                nj_platform::i18n::msg::browse_detail_hardware_needs_c(),
                theme::TEXT_SECONDARY,
                0,
            ));
            push(Bit::Air(theme::space::SM));
            push(Bit::Capsule);
        }
        PlayNote::Warn => {
            push(Bit::Glyph);
            push(Bit::Air(theme::space::SM));
            push(Bit::Word(c"HDR \u{2192} SDR", theme::TEXT_SECONDARY, 1));
            push(Bit::Sep(theme::space::SM));
            push(Bit::Word(nj_platform::i18n::msg::browse_detail_tonemap_needs_c(), theme::TEXT_SECONDARY, 0));
            push(Bit::Air(theme::space::SM));
            push(Bit::Capsule);
        }
    }
    (bits, n)
}

fn bit_w(bit: Bit, measure: &dyn nj_machine::machine::Measure) -> f32 {
    match bit {
        Bit::Word(text, _, bold) => measure.width(text, theme::size::CAPTION, bold != 0),
        Bit::Sep(gap) => 2.0 * gap + measure.width(c"\u{b7}", theme::size::CAPTION, false),
        Bit::Glyph => FACTS_GLYPH_D,
        Bit::Air(gap) => gap,
        Bit::Capsule => crate::ui::widgets::pass_capsule_w(measure),
    }
}

fn play_mode_w(d: &Detail, after: bool, measure: &dyn nj_machine::machine::Measure) -> f32 {
    let (bits, n) = play_mode_bits(d, after);
    bits[..n].iter().copied().map(|b| bit_w(b, measure)).sum()
}

fn draw_play_mode(
    p: Painter,
    d: &Detail,
    x: f32,
    y: f32,
    after: bool,
    measure: &dyn nj_machine::machine::Measure,
) -> f32 {
    let (top, baseline) = nj_gfx::text::text_cap_band(theme::size::CAPTION, 0);
    let cy = y + (top + baseline) * 0.5;
    let (bits, n) = play_mode_bits(d, after);
    let mut bx = x;
    for bit in &bits[..n] {
        match *bit {
            Bit::Word(text, color, bold) => {
                bx += p.text(text.as_ptr(), bx, y, theme::size::CAPTION, color, 0, bold);
            }
            Bit::Sep(gap) => {
                p.text(
                    c"\u{b7}".as_ptr(),
                    bx + gap,
                    y,
                    theme::size::CAPTION,
                    theme::TEXT_SEPARATOR,
                    0,
                    0,
                );
                bx += bit_w(*bit, measure);
            }
            Bit::Glyph => {
                crate::ui::icons::draw(
                    p,
                    crate::ui::icons::Icon::Alert,
                    Rect::new(bx, cy - FACTS_GLYPH_D * 0.5, FACTS_GLYPH_D, FACTS_GLYPH_D),
                    theme::TEXT_SECONDARY,
                );
                bx += FACTS_GLYPH_D;
            }
            Bit::Air(gap) => bx += gap,
            Bit::Capsule => bx += crate::ui::widgets::pass_capsule(p, bx, cy, false, measure),
        }
    }
    bx - x
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FactsFit {
    extent: bool,
    elide: bool,
}

// Not `ui::fit::two_runs`: this is a drop cascade (extent, then elide) over several
// runs, not one primary/secondary pair.
fn facts_fit(budget: f32, mut width: impl FnMut(FactsFit) -> f32) -> FactsFit {
    let mut fit = FactsFit {
        extent: true,
        elide: false,
    };
    if width(fit) <= budget {
        return fit;
    }
    fit.extent = false;
    fit.elide = width(fit) > budget;
    fit
}

fn facts_flow(
    parts: &[&str],
    mut run: impl FnMut(&str, f32, c_int, [f32; 4]) -> f32,
    mode: impl FnOnce(f32, bool) -> f32,
) -> f32 {
    fn separator(run: &mut impl FnMut(&str, f32, c_int, [f32; 4]) -> f32, dx: f32) -> f32 {
        2.0 * FACTS_SEP_PAD
            + run(
                "\u{b7}",
                dx + FACTS_SEP_PAD,
                theme::size::CAPTION,
                theme::TEXT_SEPARATOR,
            )
    }
    let mut dx = 0.0;
    let mut any = false;
    for part in parts.iter().filter(|part| !part.is_empty()) {
        if any {
            dx += separator(&mut run, dx);
        }
        dx += run(part, dx, theme::size::CAPTION, crate::ui::detail_layout::FACTS_INK);
        any = true;
    }
    let mode_w = mode(dx, any);
    dx += mode_w;
    dx
}

pub(crate) fn draw_facts(p: Painter, d: &Detail, y: f32, measure: &dyn nj_machine::machine::Measure) {
    let (date, extent) = hero_facts(d);
    let extent = extent.as_deref().unwrap_or("");
    let width = |fit: FactsFit| {
        facts_flow(
            &[date.as_str(), if fit.extent { extent } else { "" }],
            |text, _, size, _| measure.width_str(text, size, false),
            |_, after| play_mode_w(d, after, measure),
        )
    };
    let fit = facts_fit(
        FACTS_R - crate::ui::consts::MARGIN_X,
        width,
    );
    let elided;
    let date = if fit.elide {
        let budget = (FACTS_R - crate::ui::consts::MARGIN_X - play_mode_w(d, true, measure)).max(0.0);
        elided = nj_gfx::text::elide_by(&date, budget, false, |t| {
            measure.width_str(t, theme::size::CAPTION, false)
        });
        elided.as_str()
    } else {
        date.as_str()
    };
    facts_flow(
        &[date, if fit.extent { extent } else { "" }],
        |text, dx, size, color| {
            CString::new(text)
                .ok()
                .map(|text| {
                    p.text(
                        text.as_ptr(),
                        crate::ui::consts::MARGIN_X + dx,
                        y,
                        size,
                        color,
                        0,
                        0,
                    )
                })
                .unwrap_or(0.0)
        },
        |dx, after| draw_play_mode(p, d, crate::ui::consts::MARGIN_X + dx, y, after, measure),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // TEST ONLY: this module's few call sites still read/write metadata as free functions, a
    // shape written for the old crate-global statics. A thread-confined store (same pattern as
    // `screens::detail::tests`'s `TEST_METADATA`) gives them a real, per-owner `MetadataStore`
    // without threading one through every helper here.
    thread_local! {
        static TEST_METADATA: std::cell::UnsafeCell<crate::stores::metadata::MetadataStore> =
            std::cell::UnsafeCell::new(crate::stores::metadata::MetadataStore::default());
    }

    fn test_store() -> &'static mut crate::stores::metadata::MetadataStore {
        TEST_METADATA.with(|cell| unsafe { &mut *cell.get() })
    }

    fn set(restart: bool, alt: bool, mark: PosterMark) -> HeroSet {
        set_full(restart, alt, mark, false)
    }

    fn set_full(restart: bool, alt: bool, mark: PosterMark, trailer: bool) -> HeroSet {
        set_fav(restart, alt, mark, trailer, false)
    }

    fn set_fav(restart: bool, alt: bool, mark: PosterMark, trailer: bool, favourite: bool) -> HeroSet {
        HeroSet { edit: false,
            restart,
            shuffle: false,
            trailer,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt,
            mark,
            favourite,
        }
    }

    /// **The row offers exactly ONE watched toggle, never both faces at once** — the property
    /// `ui/detail.rs`'s own module doc calls out by name ("this row briefly drew the two faces
    /// side by side for a part-watched item, and that was wrong").
    #[test]
    fn the_row_offers_exactly_one_watched_toggle() {
        for mark in [
            PosterMark::None,
            PosterMark::InProgress,
            PosterMark::Watched,
        ] {
            for restart in [false, true] {
                for alt in [false, true] {
                    for trailer in [false, true] {
                        let s = set_full(restart, alt, mark, trailer);
                        let (v, n) = hero_ctls(s);
                        let watch_ctls: Vec<_> = v[..n].iter().filter(|c| c.is_watch()).collect();
                        assert_eq!(watch_ctls.len(), 1, "set={s:?}");
                    }
                }
            }
        }
    }

    /// **Full-trailer mode always narrows the row's FOCUS/pointer extent to exactly `[Play]`,
    /// whatever the item's own facts offer** — swept over every `HeroSet` this row can take. The
    /// property that keeps the mode's focus anchor single and legitimate. Drawing is the OPPOSITE:
    /// `DetailScreen::draw_buttons` always paints the full `hero_ctls` row, full-trailer or not
    /// (2026-09-17 fix — the row fades out together with the rest of the chrome instead of four
    /// pills hard-cutting a frame ahead of Play), so this also pins that the two predicates
    /// genuinely diverge whenever the set has more than Play alone.
    #[test]
    fn full_trailer_mode_collapses_focus_to_play_only_but_leaves_drawing_alone() {
        for mark in [
            PosterMark::None,
            PosterMark::InProgress,
            PosterMark::Watched,
        ] {
            for restart in [false, true] {
                for alt in [false, true] {
                    for trailer in [false, true] {
                        let s = set_full(restart, alt, mark, trailer);
                        let (v, n) = visible_ctls(s, true);
                        assert_eq!(n, 1, "set={s:?}");
                        assert_eq!(v[0], HeroCtl::Play, "set={s:?}");
                        // And the non-full-trailer path must be byte-identical to `hero_ctls` —
                        // `visible_ctls` is a strict narrowing, never a second row model.
                        assert_eq!(visible_ctls(s, false), hero_ctls(s), "set={s:?}");
                        // Drawing does not narrow with `visible_ctls` — `draw_buttons` iterates
                        // `hero_ctls` directly — so drawing always sees strictly more than
                        // full-trailer mode makes focusable/pointer-reachable: the watch toggle
                        // alone (unconditional in `hero_ctls`) already outnumbers the `[Play]`
                        // focus set, before `restart`/`alt`/`trailer` add anything further.
                        let (_, drawn) = hero_ctls(s);
                        assert!(
                            drawn > n,
                            "set={s:?}: drawing must stay decoupled from the focus narrowing"
                        );
                    }
                }
            }
        }
    }

    /// Each of the row's discs writes its OWN verb: the restart disc always unfurls "Play from
    /// Start"; the watch toggle's verb depends on which face it wears AND on whether the hero is
    /// naming an episode's SHOW rather than the episode itself.
    #[test]
    fn each_watch_disc_writes_its_own_verb() {
        assert_eq!(
            disc_verb(HeroCtl::Restart, false),
            Some((0, play_from_start_label()))
        );
        assert_eq!(
            disc_verb(HeroCtl::Restart, true),
            Some((0, play_from_start_label()))
        );
        assert_eq!(
            disc_verb(HeroCtl::MarkWatched, false),
            Some((2, mark_watched_label()))
        );
        assert_eq!(
            disc_verb(HeroCtl::MarkWatched, true),
            Some((2, mark_show_watched_label()))
        );
        assert_eq!(
            disc_verb(HeroCtl::MarkUnwatched, false),
            Some((2, mark_unwatched_label()))
        );
        assert_eq!(
            disc_verb(HeroCtl::MarkUnwatched, true),
            Some((2, mark_show_unwatched_label()))
        );
        assert_eq!(
            disc_verb(HeroCtl::Trailer, false),
            Some((1, trailer_label()))
        );
        assert_eq!(disc_verb(HeroCtl::Trailer, true), Some((1, trailer_label())));
        assert_eq!(
            disc_verb(HeroCtl::Play, false),
            None,
            "a pill has nothing to unfurl"
        );
        assert_eq!(disc_verb(HeroCtl::Alt, false), None);
    }

    /// The watched toggle is carried by its JOB, not by either face — `watch_index` must answer
    /// `Some` for a set wearing EITHER face, at the SAME index.
    #[test]
    fn the_watch_toggle_is_found_by_its_job_whichever_face_it_wears() {
        let unwatched = set(false, false, PosterMark::None);
        let watched = set(false, false, PosterMark::Watched);
        let i_unwatched = watch_index(unwatched).expect("always present");
        let i_watched = watch_index(watched).expect("always present");
        assert_eq!(
            i_unwatched, i_watched,
            "the toggle sits at the row's tail in both sets"
        );
        assert_eq!(ctl_at(unwatched, i_unwatched), Some(HeroCtl::MarkWatched));
        assert_eq!(ctl_at(watched, i_watched), Some(HeroCtl::MarkUnwatched));
    }

    /// A finished-then-restarted item reads `InProgress`, never `Watched` — the viewer is
    /// part-way through a re-watch, and "not watched" is the honest state for the toggle to read.
    #[test]
    fn a_restarted_finished_item_reads_in_progress_not_watched() {
        // `watched=true` but a live resume point beats it.
        assert_eq!(
            hero_watch_state(false, false, true, 4_000_000_000),
            PosterMark::InProgress
        );
    }

    /// A show mid-run (started, not finished) reads `InProgress` even with no resume point of its
    /// own — `mid_run` is `is_show && show_started && !watched`.
    #[test]
    fn a_show_mid_run_reads_in_progress_with_no_resume_point_of_its_own() {
        assert_eq!(
            hero_watch_state(true, true, false, 0),
            PosterMark::InProgress
        );
        assert_eq!(
            hero_watch_state(true, true, true, 0),
            PosterMark::Watched,
            "…but a FINISHED show is simply watched"
        );
        assert_eq!(
            hero_watch_state(true, false, false, 0),
            PosterMark::None,
            "an unstarted show is simply unstarted"
        );
    }

    /// **`hero_col`'s reconciliation, restated as identity-membership**: a restart control that
    /// vanishes from the set (a resume point was just consumed) is no longer found by
    /// `index_of`, which is exactly the signal `DetailScreen::reconcile` uses to know the focus
    /// must move off it.
    #[test]
    fn restart_disc_tracks_the_resume_the_play_would_actually_apply() {
        assert!(!has_restart(0), "no resume point, no restart disc");
        assert!(has_restart(1), "any positive resume position offers one");
        let with = set(true, false, PosterMark::None);
        let without = set(false, false, PosterMark::None);
        assert_eq!(index_of(with, HeroCtl::Restart), Some(1));
        assert_eq!(
            index_of(without, HeroCtl::Restart),
            None,
            "the disc that a completed restart just consumed is gone from the new set"
        );
    }

    /// The row's ACCUMULATED x positions never overlap and advance strictly left to right, at
    /// every set size the row can take (the property the pointer hit-test and the draw both rely
    /// on agreeing about).
    #[test]
    fn the_row_s_controls_never_overlap_at_any_set_size() {
        let cw = HeroWidths {
            pill: 200.0,
            version: 0.0,
            tracks: 0.0,
            playlist: CD, show: CD,
            alt: 260.0,
            disc: [CD; DISC_SLOTS],
        };
        for restart in [false, true] {
            for alt in [false, true] {
                for trailer in [false, true] {
                    for mark in [PosterMark::None, PosterMark::Watched] {
                        let s = set_full(restart, alt, mark, trailer);
                        let (_, n) = hero_ctls(s);
                        let mut prev_right = f32::MIN;
                        for i in 0..n {
                            let r = hero_btn_rect_at(s, i, 0.0, cw);
                            assert!(r.x >= prev_right, "set={s:?} i={i} rect={r:?}");
                            prev_right = r.x + r.w;
                        }
                    }
                }
            }
        }
    }

    /// `ctl_at`/`index_of` are exact inverses over every index the set actually has.
    #[test]
    fn ctl_at_and_index_of_round_trip() {
        for restart in [false, true] {
            for alt in [false, true] {
                for trailer in [false, true] {
                    for mark in [
                        PosterMark::None,
                        PosterMark::InProgress,
                        PosterMark::Watched,
                    ] {
                        let s = set_full(restart, alt, mark, trailer);
                        let (_, n) = hero_ctls(s);
                        for i in 0..n {
                            let ctl = ctl_at(s, i).unwrap();
                            assert_eq!(index_of(s, ctl), Some(i));
                        }
                        assert_eq!(
                            ctl_at(s, n),
                            None,
                            "one past the end is None, never a panic"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_two_spellings_of_the_conversion_notice_are_the_same_bytes() {
        assert_eq!(
            converts_on_server_c().to_str().unwrap(),
            crate::ui::fmt::converts_on_server()
        );
    }

    #[test]
    fn how_it_plays_resolves_the_full_docs_truth_table() {
        use crate::catalog::serverinfo::Subscription::{No, Unknown, Yes};
        use crate::route::Preview::{Converts, DirectPlay, Remux};
        for preview in [DirectPlay, Remux, Converts] {
            for hdr in [false, true] {
                for subscription in [Unknown, No, Yes] {
                    let expected = match (preview, hdr, subscription) {
                        (Converts, true, No) => PlayNote::Warn,
                        (Converts, false, No) => PlayNote::Soft,
                        _ => PlayNote::Quiet,
                    };
                    assert_eq!(play_note(preview, hdr, subscription), expected);
                }
            }
        }
    }

    #[test]
    fn the_pass_note_judges_the_items_own_server_not_the_browsed_one() {
        let _guard = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        let own = crate::catalog::register_for_test("own", "127.0.0.1", 1, "t", "c1");
        let shared = crate::catalog::register_for_test("shared", "127.0.0.2", 2, "t", "c2");
        crate::catalog::serverinfo::store_for_test(
            own,
            crate::catalog::serverinfo::Subscription::Yes,
            "1",
        );
        crate::catalog::serverinfo::store_for_test(
            shared,
            crate::catalog::serverinfo::Subscription::No,
            "1",
        );
        let borrowed = Detail {
            sid: shared,
            ..Default::default()
        };
        let ours = Detail {
            sid: own,
            ..Default::default()
        };
        assert_eq!(
            item_subscription(&borrowed),
            crate::catalog::serverinfo::Subscription::No
        );
        assert_eq!(
            item_subscription(&ours),
            crate::catalog::serverinfo::Subscription::Yes
        );
        crate::catalog::reset_servers_for_test();
    }

    #[test]
    fn an_item_on_your_own_server_gets_no_source_run_at_all() {
        #[derive(Debug, PartialEq)]
        enum Event {
            Run(String),
            Mode,
        }
        let events = std::cell::RefCell::new(Vec::new());
        facts_flow(
            &["13 Jun 2024", "1 hr 57 min"],
            |text, _, _, _| {
                events.borrow_mut().push(Event::Run(text.into()));
                text.len() as f32
            },
            |_, _| {
                events.borrow_mut().push(Event::Mode);
                5.0
            },
        );
        assert_eq!(events.into_inner().last(), Some(&Event::Mode));
    }

    #[test]
    fn the_crew_credit_names_the_right_job_for_the_kind_of_item() {
        fn credit(name: &str, role: &str) -> crate::metadata::Cast {
            crate::metadata::Cast {
                tag: name.into(),
                role: role.into(),
                thumb: String::new(),
                id: 0,
                tag_key: String::new(),
            }
        }
        let movie = Detail {
            directors: vec!["Jane Doe".into()],
            ..Default::default()
        };
        assert_eq!(hero_credit(&movie), Some(("Directed by", vec!["Jane Doe"])));
        let show = Detail {
            is_show: true,
            crew: vec![
                credit("Pilot Director", "Director"),
                credit("Kerry Ehrin", "Writer"),
            ],
            ..Default::default()
        };
        assert_eq!(
            hero_credit(&show),
            Some(("Created by", vec!["Kerry Ehrin"]))
        );
    }

    #[test]
    fn restart_and_the_watch_tail_are_independent() {
        let set = HeroSet { edit: false,
            restart: true,
            shuffle: false,
            trailer: false,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: false,
            mark: PosterMark::Watched,
            favourite: false,
        };
        let (controls, n) = hero_ctls(set);
        assert_eq!(
            &controls[..n],
            &[HeroCtl::Play, HeroCtl::Restart, HeroCtl::MarkUnwatched]
        );
    }

    #[test]
    fn the_actions_row_grows_an_also_available_control_only_for_a_second_source() {
        let without = HeroSet { edit: false,
            restart: false,
            shuffle: false,
            trailer: false,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: false,
            mark: PosterMark::None,
            favourite: false,
        };
        let with = HeroSet {
            alt: true,
            ..without
        };
        assert!(index_of(without, HeroCtl::Alt).is_none());
        assert!(index_of(with, HeroCtl::Alt).is_some());
    }

    #[test]
    /// The row carries no track INFORMATION control (that lives in the About footer's Languages
    /// column), and its one track control — the *Audio & Subtitles* pill — appears only while the
    /// item offers a track choice.
    fn the_hero_row_carries_no_track_information_disc() {
        for alt in [false, true] {
            for trailer in [false, true] {
                for tracks in [false, true] {
                    let set = HeroSet { edit: false,
                        restart: true,
                        shuffle: false,
                        trailer,
                        version: false,
                        tracks,
                        playlist: false, show: false,
                        alt,
                        mark: PosterMark::InProgress,
                        favourite: false,
                    };
                    let (controls, n) = hero_ctls(set);
                    assert!(controls[..n].iter().all(|ctl| matches!(
                        ctl,
                        HeroCtl::Play
                            | HeroCtl::Restart
                            | HeroCtl::Trailer
                            | HeroCtl::Tracks
                            | HeroCtl::Alt
                            | HeroCtl::MarkWatched
                            | HeroCtl::MarkUnwatched
                    )));
                    assert_eq!(controls[..n].contains(&HeroCtl::Tracks), tracks);
                }
            }
        }
    }

    #[test]
    fn a_shows_hero_is_about_the_servers_on_deck_episode_or_the_series() {
        let mut d = Detail {
            is_show: true,
            seasons: vec![crate::metadata::Season {
                rk: "s1".into(),
                index: 1,
                title: "Season 1".into(),
                leaf_count: 3,
                viewed_leaf_count: 0,
            }],
            on_deck: Some(Episode {
                rk: "e1".into(),
                resume_ms: 0,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(
            hero_episode(&d).is_none(),
            "an untouched show is about the series"
        );
        d.seasons[0].viewed_leaf_count = 1;
        assert_eq!(hero_episode(&d).map(|ep| ep.rk.as_str()), Some("e1"));
    }

    #[test]
    fn the_watch_state_resolver_answers_leaf_and_container_by_their_own_rules() {
        assert_eq!(hero_watch_state(false, false, false, 0), PosterMark::None);
        assert_eq!(hero_watch_state(false, false, true, 0), PosterMark::Watched);
        assert_eq!(
            hero_watch_state(true, true, false, 0),
            PosterMark::InProgress
        );
        assert_eq!(hero_watch_state(true, true, true, 0), PosterMark::Watched);
    }

    #[test]
    fn the_optimistic_flip_settles_a_leaf_at_once_and_a_container_a_round_trip_late() {
        let _guard = nj_base::testlock::serial();
        let sid = crate::catalog::ServerId::UNSET;
        crate::metadata::set_current_for_test(test_store().state_mut(), Some(Detail {
            sid,
            rk: "movie".into(),
            resume_ms: 1_800_000,
            dur_ms: 7_200_000,
            ..Default::default()
        }));
        assert!(test_store().run(
            crate::stores::metadata::MetadataCmd::SetWatchedLocal { sid, rk: "movie".into(), on: true }
        ));
        let movie = test_store().view().current().unwrap();
        assert_eq!(hero_mark(movie), PosterMark::Watched);
        assert_eq!(
            movie.resume_ms, 0,
            "a leaf's restart disc disappears immediately"
        );

        crate::metadata::set_current_for_test(test_store().state_mut(), Some(Detail {
            sid,
            rk: "show".into(),
            is_show: true,
            seasons: vec![crate::metadata::Season {
                rk: "s1".into(),
                index: 1,
                title: "Season 1".into(),
                leaf_count: 2,
                viewed_leaf_count: 1,
            }],
            on_deck: Some(Episode {
                resume_ms: 600_000,
                dur_ms: 2_700_000,
                ..Default::default()
            }),
            ..Default::default()
        }));
        assert!(test_store().run(
            crate::stores::metadata::MetadataCmd::SetWatchedLocal { sid, rk: "show".into(), on: true }
        ));
        assert_eq!(
            hero_mark(test_store().view().current().unwrap()),
            PosterMark::InProgress,
            "container progress remains server evidence until the re-read lands"
        );
        crate::metadata::set_current_for_test(test_store().state_mut(), Some(Detail {
            sid,
            rk: "show".into(),
            is_show: true,
            watched: true,
            ..Default::default()
        }));
        assert_eq!(
            hero_mark(test_store().view().current().unwrap()),
            PosterMark::Watched
        );
        crate::metadata::set_current_for_test(test_store().state_mut(), None);
    }

    #[test]
    fn hero_indices_mean_different_actions_in_the_two_control_sets() {
        let compact = HeroSet { edit: false,
            restart: false,
            shuffle: false,
            trailer: false,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: false,
            mark: PosterMark::None,
            favourite: false,
        };
        let wide = HeroSet { edit: false,
            restart: true,
            shuffle: false,
            trailer: false,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: true,
            mark: PosterMark::None,
            favourite: false,
        };
        assert_eq!(ctl_at(compact, 1), Some(HeroCtl::MarkWatched));
        assert_eq!(ctl_at(wide, 1), Some(HeroCtl::Restart));
        assert_eq!(ctl_at(wide, 2), Some(HeroCtl::Alt));
    }

    #[test]
    fn the_actions_row_accumulates_around_a_variable_width_control() {
        let set = HeroSet { edit: false,
            restart: true,
            shuffle: false,
            trailer: false,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: true,
            mark: PosterMark::None,
            favourite: true,
        };
        let widths = HeroWidths {
            pill: 210.0,
            version: 0.0,
            tracks: 0.0,
            playlist: CD, show: CD,
            alt: 300.0,
            disc: [90.0, 120.0, 120.0, 120.0],
        };
        let (controls, n) = hero_ctls(set);
        for i in 1..n {
            let previous = hero_btn_rect_at(set, i - 1, 0.0, widths);
            let current = hero_btn_rect_at(set, i, 0.0, widths);
            assert_eq!(
                current.x,
                previous.x + previous.w + CGAP,
                "{:?}",
                controls[i]
            );
        }
    }

    #[test]
    fn an_unfurling_disc_never_crosses_the_people_column() {
        let (mut opened, mut shuffled) = (false, false);
        for restart in [false, true] {
            for alt in [false, true] {
                for trailer in [false, true] {
                    for mark in [
                        PosterMark::None,
                        PosterMark::InProgress,
                        PosterMark::Watched,
                    ] {
                        for (favourite, shuffle) in [(false, false), (false, true), (true, false), (true, true)] {
                            let set = HeroSet { shuffle, ..set_fav(restart, alt, mark, trailer, favourite) };
                            let (_, n) = hero_ctls(set);
                            for labels in [
                                [10.0, 12.0, 12.0, 14.0],
                                [201.0, 80.0, 316.0, 120.0],
                                [400.0, 400.0, 400.0, 400.0],
                                [900.0, 40.0, 40.0, 40.0],
                            ] {
                                for e in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
                                    for unfurl in [
                                        [e, 0.0, 1.0 - e, 0.0],
                                        [1.0 - e, 0.0, e, 0.0],
                                        [e, e, 0.0, 0.0],
                                        [0.0, e, e, 0.0],
                                        [0.0, 0.0, e, 1.0 - e],
                                        [1.0 - e, 0.0, 0.0, e],
                                    ] {
                                        let disc = disc_caps_at(set, PW + 62.0, 340.0, 0.0, unfurl, labels);
                                        let last = hero_btn_rect_at(
                                            set,
                                            n - 1,
                                            0.0,
                                            HeroWidths {
                                                pill: PW + 62.0,
                                                version: 0.0,
                                                tracks: 0.0,
                                                playlist: CD, show: CD,
                                                alt: 340.0,
                                                disc,
                                            },
                                        );
                                        assert!(last.x + last.w <= FACTS_R + 0.01);
                                        opened |= disc.iter().any(|width| *width > CD);
                                        shuffled |= shuffle && disc[3] > CD;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(opened, "the sweep must exercise a real open capsule");
        assert!(shuffled, "the sweep must open the Shuffle capsule");
    }

    #[test]
    fn the_real_verbs_all_fit_the_widest_row() {
        let measure = crate::ui::fixture::FixtureMeasure;
        let wide = HeroSet { edit: false,
            restart: true,
            shuffle: false,
            trailer: true,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: true,
            mark: PosterMark::Watched,
            favourite: true,
        };
        let caps = hero_widths(&measure, wide, wide.restart, [1.0; DISC_SLOTS], true).disc;
        let (_, n) = hero_ctls(wide);
        let last = hero_btn_rect_at(
            wide,
            n - 1,
            0.0,
            HeroWidths {
                pill: hero_pill_w(&measure, true),
                version: 0.0,
                tracks: 0.0,
                playlist: CD, show: CD,
                alt: alt_pill_w(&measure),
                disc: caps,
            },
        );
        assert!(
            last.x + last.w <= FACTS_R + 0.01,
            "the 6-control row collapses rather than crossing People"
        );

        let roomy = HeroSet { edit: false,
            restart: false,
            shuffle: false,
            trailer: true,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: false,
            mark: PosterMark::Watched,
            favourite: false,
        };
        let caps = hero_widths(&measure, roomy, roomy.restart, [1.0; DISC_SLOTS], false).disc;
        assert!(caps[1] > CD, "Trailer unfurls when the row has room");
        assert!(caps[2] > CD, "Watch unfurls when the row has room");
    }

    #[test]
    fn the_playlist_label_fits_the_normal_movie_row_and_compacts_under_pressure() {
        let set = HeroSet { tracks: true, playlist: true, ..Default::default() };
        let widths = hero_widths(&crate::ui::fixture::FixtureMeasure, set, false, [0.0; DISC_SLOTS], false);
        let index = index_of(set, HeroCtl::AddToPlaylist).unwrap();
        assert!(hero_btn_rect_at(set, index, 0.0, widths).w > CD);
        assert_eq!(HeroCtl::of_elem(ELEM_PLAYLIST), Some(HeroCtl::AddToPlaylist));
        let widths = hero_widths(&HugeMeasure, set, false, [0.0; DISC_SLOTS], false);
        assert_eq!(hero_btn_rect_at(set, index, 0.0, widths).w, CD);
    }

    struct HugeMeasure;
    impl Measure for HugeMeasure {
        fn width(&self, _text: &CStr, _size: i32, _bold: bool) -> f32 {
            10_000.0
        }
        fn cap_h(&self, size: i32) -> f32 {
            size as f32
        }
        fn line_h(&self, size: i32) -> f32 {
            size as f32
        }
    }

    #[test]
    fn a_verb_that_does_not_fit_is_dropped_whole() {
        let set = HeroSet { edit: false,
            restart: true,
            shuffle: false,
            trailer: true,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: true,
            mark: PosterMark::Watched,
            favourite: false,
        };
        assert_eq!(hero_widths(&HugeMeasure, set, set.restart, [1.0; DISC_SLOTS], true).disc, [CD; DISC_SLOTS]);
    }

    #[test]
    fn the_unfurled_verbs_are_the_menus_own() {
        assert_eq!(
            disc_verb(HeroCtl::Restart, false)
                .unwrap()
                .1
                .to_str()
                .unwrap(),
            "Play from Start"
        );
        assert_eq!(
            disc_verb(HeroCtl::MarkWatched, false)
                .unwrap()
                .1
                .to_str()
                .unwrap(),
            "Mark as Watched"
        );
        assert_eq!(
            disc_verb(HeroCtl::MarkUnwatched, true)
                .unwrap()
                .1
                .to_str()
                .unwrap(),
            "Mark Collection as Unwatched"
        );
    }

    #[test]
    fn the_widest_action_row_clears_the_people_column() {
        let set = HeroSet { edit: false,
            restart: true,
            shuffle: false,
            trailer: true,
            version: false,
            tracks: false,
            playlist: false, show: false,
            alt: true,
            mark: PosterMark::InProgress,
            favourite: true,
        };
        let (_, n) = hero_ctls(set);
        let last = hero_btn_rect_at(
            set,
            n - 1,
            0.0,
            HeroWidths {
                pill: PW + 62.0,
                version: 0.0,
                tracks: 0.0,
                playlist: CD, show: CD,
                alt: 340.0,
                disc: [CD; DISC_SLOTS],
            },
        );
        assert!(last.x + last.w < FACTS_R);
    }

    /// The Favourite disc is offered only where it has room ([`favourite_fits`]), so it never
    /// pushes a row across the People column: swept over every set the row can take — each
    /// optional control on or off, every watch state, every disc open — with the real labels.
    /// A few sets with Version, Audio & Subtitles AND Also available cross it without the disc
    /// already; the sweep holds the disc to not making any row worse.
    #[test]
    fn the_favourite_disc_never_pushes_a_row_across_the_people_column() {
        let measure = crate::ui::fixture::FixtureMeasure;
        let (mut offered, mut withheld) = (0, 0);
        for bits in 0..(1u32 << 7) {
            for mark in [PosterMark::None, PosterMark::InProgress, PosterMark::Watched] {
                let on = |b: u32| bits & (1 << b) != 0;
                let base = HeroSet { edit: false, restart: on(0), trailer: on(1), version: on(2), tracks: on(3), playlist: on(4), show: false,
                    alt: on(5), shuffle: on(6), mark, favourite: false };
                for named_show in [false, true] {
                    let end = |set: HeroSet, unfurl: [f32; DISC_SLOTS]| {
                        let widths = hero_widths(&measure, set, set.restart, unfurl, named_show);
                        let last = hero_btn_rect_at(set, hero_ctls(set).1 - 1, 0.0, widths);
                        last.x + last.w
                    };
                    let set = HeroSet { favourite: favourite_fits(&measure, base, named_show), ..base };
                    if set.favourite { offered += 1 } else { withheld += 1 }
                    for unfurl in [[0.0; DISC_SLOTS], [1.0; DISC_SLOTS]] {
                        if end(base, unfurl) <= FACTS_R + 0.01 || set.favourite {
                            assert!(end(set, unfurl) <= FACTS_R + 0.01, "set={set:?} ends at {}", end(set, unfurl));
                        }
                    }
                }
            }
        }
        assert!(offered > withheld && withheld > 0, "offered {offered}, withheld {withheld}");
        let movie = HeroSet { restart: true, playlist: true, tracks: true, mark: PosterMark::InProgress,
            ..Default::default() };
        assert!(favourite_fits(&measure, movie, false), "an ordinary Jellyfin movie gets the disc");
    }

    /// The Favourite disc is the row's last control, a plain disc with an identity of its own.
    #[test]
    fn the_favourite_disc_follows_the_watched_toggle() {
        let set = set_fav(true, false, PosterMark::Watched, false, true);
        let (controls, n) = hero_ctls(set);
        assert_eq!(&controls[..n], &[HeroCtl::Play, HeroCtl::Restart, HeroCtl::MarkUnwatched, HeroCtl::Favourite]);
        assert_eq!(HeroCtl::of_elem(ELEM_FAVOURITE), Some(HeroCtl::Favourite));
        assert_eq!(HeroCtl::Favourite.elem(), ELEM_FAVOURITE);
        assert_eq!(disc_verb(HeroCtl::Favourite, false), None, "no verb to unfurl");
        assert_eq!(watch_index(set), Some(2));
        assert_eq!(index_of(set_fav(true, false, PosterMark::Watched, false, false), HeroCtl::Favourite), None);
        let full = HeroSet { edit: true, restart: true, shuffle: true, trailer: true, version: true, tracks: true, playlist: true, show: true, alt: true,
            mark: PosterMark::None, favourite: true };
        assert_eq!(hero_ctls(full).1, MAX_CONTROLS, "the fullest row fills the array");
    }

    /// A Stash scene's Edit disc is the row's last control, a plain disc with an identity of its
    /// own, and only there when asked for.
    #[test]
    fn the_edit_disc_closes_the_row() {
        let set = HeroSet { edit: true, mark: PosterMark::Watched, ..HeroSet::default() };
        let (controls, n) = hero_ctls(set);
        assert_eq!(&controls[..n], &[HeroCtl::Play, HeroCtl::MarkUnwatched, HeroCtl::Edit]);
        assert_eq!(HeroCtl::of_elem(ELEM_EDIT), Some(HeroCtl::Edit));
        assert_eq!(disc_verb(HeroCtl::Edit, false), None, "no verb to unfurl");
        assert!(!hero_ctls(HeroSet::default()).0[..hero_ctls(HeroSet::default()).1].contains(&HeroCtl::Edit));
    }

    /// Issue #106: an episode's page had no way up to its series. The pill is offered on an
    /// episode that knows its show, follows Play, and never on anything else.
    #[test]
    fn an_episode_page_offers_go_to_show() {
        let mut d = Detail::default();
        d.kind = "episode".into();
        assert!(!offers_show(&d), "an episode with no known show has nowhere to go");
        d.show_rk = "show-1".into();
        assert!(offers_show(&d));
        for kind in ["movie", "show", "season"] {
            d.kind = kind.into();
            assert!(!offers_show(&d), "{kind}");
        }
        let set = HeroSet { show: true, ..HeroSet::default() };
        let (controls, n) = hero_ctls(set);
        assert_eq!(&controls[..n], &[HeroCtl::Play, HeroCtl::GoToShow, HeroCtl::MarkWatched], "after Play, before the watched toggle");
        assert_eq!(HeroCtl::of_elem(ELEM_SHOW), Some(HeroCtl::GoToShow));
        assert_eq!(HeroCtl::GoToShow.elem(), ELEM_SHOW);
        assert_eq!(disc_verb(HeroCtl::GoToShow, false), None, "a pill, not a disc");
    }

    /// The pill is labelled while the row has room and compacts to a disc when it has not, so it
    /// can never run into the People column.
    #[test]
    fn the_go_to_show_pill_compacts_under_pressure() {
        let set = HeroSet { show: true, tracks: true, ..Default::default() };
        let index = index_of(set, HeroCtl::GoToShow).unwrap();
        let widths = hero_widths(&crate::ui::fixture::FixtureMeasure, set, false, [0.0; DISC_SLOTS], false);
        assert!(hero_btn_rect_at(set, index, 0.0, widths).w > CD, "a normal row gets the labelled pill");
        let widths = hero_widths(&HugeMeasure, set, false, [0.0; DISC_SLOTS], false);
        assert_eq!(hero_btn_rect_at(set, index, 0.0, widths).w, CD, "a crowded row gets a disc");
    }

    #[test]
    fn trailer_false_matches_today_s_four_control_sets() {
        let set = set(true, true, PosterMark::None);
        let (controls, n) = hero_ctls(set);
        assert_eq!(
            &controls[..n],
            &[
                HeroCtl::Play,
                HeroCtl::Restart,
                HeroCtl::Alt,
                HeroCtl::MarkWatched
            ]
        );
    }

    #[test]
    fn trailer_true_inserts_between_restart_and_alt() {
        let set = set_full(true, true, PosterMark::None, true);
        let (controls, n) = hero_ctls(set);
        assert_eq!(
            &controls[..n],
            &[
                HeroCtl::Play,
                HeroCtl::Restart,
                HeroCtl::Trailer,
                HeroCtl::Alt,
                HeroCtl::MarkWatched
            ]
        );
    }

    #[test]
    fn growing_a_trailer_disc_keeps_watch_identity() {
        let before = set(false, false, PosterMark::None);
        let after = set_full(false, false, PosterMark::None, true);
        assert_eq!(index_of(before, HeroCtl::Play), Some(0));
        assert_eq!(index_of(after, HeroCtl::Play), Some(0));
        assert_eq!(index_of(before, HeroCtl::Trailer), None);
        assert_eq!(index_of(after, HeroCtl::Trailer), Some(1));
        let watch = index_of(after, HeroCtl::MarkWatched).unwrap();
        assert_eq!(watch, index_of(before, HeroCtl::MarkWatched).unwrap() + 1);
        assert_eq!(ctl_at(after, watch).unwrap().elem(), ELEM_MARK_WATCHED);
    }

    #[test]
    fn losing_the_trailer_disc_drops_its_identity() {
        let with = set_full(true, false, PosterMark::None, true);
        let without = set(true, false, PosterMark::None);
        assert_eq!(index_of(with, HeroCtl::Trailer), Some(2));
        assert_eq!(index_of(without, HeroCtl::Trailer), None);
    }

    fn trailer_extra(rk: &str, part: &str, title: &str) -> Extra {
        Extra {
            rk: rk.into(),
            part: part.into(),
            title: title.into(),
            vcodec: "h264".into(),
            acodec: "aac".into(),
            subtype: "trailer".into(),
            extra_type: 1,
            dur_ms: 120_000,
            bitrate: 2_500,
            thumb: String::new(),
        }
    }

    #[test]
    fn trailer_play_uses_the_extra_not_the_parent_or_on_deck() {
        let extra = trailer_extra("9", "/library/parts/trailer", "Official Trailer");
        let movie = Detail {
            rk: "m".into(),
            title: "Movie".into(),
            part: "/library/parts/movie".into(),
            extras: vec![extra.clone()],
            ..Default::default()
        };
        let (got, title) = trailer_play(&movie).unwrap();
        assert_eq!(got.rk, "9");
        assert_eq!(got.part, "/library/parts/trailer");
        assert_eq!(title, "Official Trailer");
        assert_ne!(got.part, movie.part);

        let show = Detail {
            is_show: true,
            title: "Show".into(),
            on_deck: Some(Episode {
                rk: "ep".into(),
                part: "/library/parts/ep".into(),
                ..Default::default()
            }),
            extras: vec![extra],
            ..Default::default()
        };
        let (got, title) = trailer_play(&show).unwrap();
        assert_eq!(got.rk, "9");
        assert_eq!(got.part, "/library/parts/trailer");
        assert_eq!(title, "Official Trailer");
        assert_ne!(got.rk, show.on_deck.as_ref().unwrap().rk);
        assert!(trailer_play(&Detail::default()).is_none());
        assert!(
            trailer_play(&Detail {
                extras: vec![trailer_extra("", "/p", "T")],
                ..Default::default()
            })
            .is_none(),
            "a part without rk is not playable"
        );
        assert!(
            trailer_play(&Detail {
                extras: vec![trailer_extra("9", "", "T")],
                ..Default::default()
            })
            .is_none(),
            "an rk without part is not playable"
        );
        let untitled = Detail {
            title: "Parent".into(),
            extras: vec![trailer_extra("9", "/p", "")],
            ..Default::default()
        };
        assert_eq!(trailer_play(&untitled).unwrap().1, "Parent");
    }

    #[test]
    fn the_trailer_unfurl_spring_reports_while_opening_and_is_quiet_at_rest() {
        let _g = nj_base::testlock::serial();
        nj_machine::idle::reset_for_test();
        let mut springs = [crate::ui::Spring::at(0.0); 3];
        for spring in springs.iter_mut() {
            spring.step(0.0, crate::ui::widgets::K_DISC_UNFURL, 1.0 / 60.0);
            assert!(
                spring.pos.abs() < 0.01 && spring.vel.abs() < 0.01,
                "a trailer=false set must not keep springs moving"
            );
        }

        nj_machine::idle::note_present(10_000);
        nj_machine::idle::frame_begin(1.0 / 60.0);
        nj_machine::idle::note_spring(0.0, 0.0, 0.0);
        assert!(
            !nj_machine::idle::should_present(10_016),
            "a trailer=false set must not keep the present gate awake"
        );

        nj_machine::idle::frame_begin(1.0 / 60.0);
        springs[1].step(1.0, crate::ui::widgets::K_DISC_UNFURL, 1.0 / 60.0);
        assert!(
            nj_machine::idle::should_present(10_032),
            "opening the trailer disc reports motion"
        );
        assert!(springs[1].pos > 0.01 || springs[1].vel.abs() > 0.01);

        for _ in 0..240 {
            nj_machine::idle::frame_begin(1.0 / 60.0);
            springs[1].step(1.0, crate::ui::widgets::K_DISC_UNFURL, 1.0 / 60.0);
        }
        assert!(
            (springs[1].pos - 1.0).abs() < 0.01 && springs[1].vel.abs() < 0.01,
            "the third unfurl spring settles"
        );
        nj_machine::idle::frame_begin(1.0 / 60.0);
        nj_machine::idle::note_spring(1.0, 1.0, 0.0);
        let _ = nj_machine::idle::should_present(19_000);
        nj_machine::idle::note_present(20_000);
        nj_machine::idle::frame_begin(1.0 / 60.0);
        nj_machine::idle::note_spring(1.0, 1.0, 0.0);
        assert!(
            !nj_machine::idle::should_present(20_016),
            "the third unfurl spring is quiet at rest"
        );
    }
}
