//! A registered Library menu surface. Navigation owns its lifetime, phase, and input scope.
use crate::browse::{FilterDim, FilterEntry, LibraryType, SecKind, SortEntry, SrcGroup, SrcRow};
#[cfg(test)]
use crate::browse::GenreEntry;
use std::sync::Arc;
use crate::screens::registry::{AppFx, AppMsg, LibraryLike, LibraryMenuArg, LibraryMenuKind};
use crate::stores::browse::{BrowseCmd, LibraryWork, QueryEdit, SectionAddress};
use crate::stores::{StoreCmd, StoreId};
use crate::ui::frame::Budget;
use nj_machine::machine::{
    Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, Key,
    LogicalState, Machine, MachineId, NavOp,
};
use crate::ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec,
    Hover, Placed, RenderStrategy, Screen, ScreenEvent, Seat, Step, Stop,
};
use crate::ui::form::{Binding, Form, FormSection, FormTable, RowKey, RowKind};
use crate::ui::lazy::{Identity, RowSource};
use crate::appkit::source_list::{self, Level, SrcTarget, Tail};
use crate::ui::table::{Row, TableView};
use std::convert::Infallible;
#[cfg(test)]
use crate::ui::table::MENU_MAX_W;
use crate::ui::Rect;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::ffi::CString;
use crate::ui::{theme, Spring};

// The compact Library menu's existing corner geometry.
const PANEL_RADIUS: f32 = 20.0;
/// The panel's tallest; a list longer than this scrolls.
const PANEL_MAX_H: f32 = 740.0;
/// Clear of the panel's edge: beside the strip's track, above it and below it.
const STRIP_INSET: f32 = theme::space::SM;
/// The room a value list's letter strip takes at the panel's right edge.
const STRIP_BAND: f32 = super::layout::RAIL_TRACK_W + STRIP_INSET;
/// Row keys are identity slots; a strip letter's element is this plus the letter.
const STRIP_KEY: u32 = 0x0100_0000;
const ROWS_GROUP: GroupId = GroupId(0);
const STRIP_GROUP: GroupId = GroupId(1);

pub(crate) const SHAPE: [&str; 2] = [
    "LibraryMenu{arg:LibraryMenuArg,kind:u32,desired_unwatched:Option<bool>,desired_match:Option<bool>,desired_picks:[Option<[str]>;2],identities:[str],dependencies:[u8],pinned:Option<[str]>,strip:{letters:[(letter:u32,row:u32)],scroll:Spring{pos:f32,vel:f32},target:f32},rows:[{key:u32,table_index:i32}],table:TableViewMotion}",
    TableView::MOTION_SHAPE,
];

#[derive(Clone)]
enum Action {
    Edit(QueryEdit),
    /// open a value filter's submenu
    Values(FilterDim),
    /// choose a value, or drop it
    Toggle(FilterDim, String),
    /// drop every value of a filter
    All(FilterDim),
    Select(SectionAddress),
    Recheck,
}

/// A menu's rows: identity string per focusable row (the stable name focus follows across a
/// reorder), the semantic action, and no other parallel list.
type MenuForm = Form<String, Action, Infallible>;
type MenuSection = FormSection<String, Action, Infallible>;
type MenuTable = FormTable<String, Action, Infallible>;

/// What a menu wants to show now: the change-detection stamp, the declared rows (keys are assigned
/// when the draft is applied, from the menu's identity registry), and the identity to land on when
/// the focused row did not survive.
struct MenuDraft {
    stamp: Vec<u8>,
    form: MenuForm,
    selected: Option<String>,
    /// A value list's index letters, each with the table row of its first value.
    strip: Vec<(char, usize)>,
    /// A value list's marks, which change without a new draft.
    checks: Option<Checks>,
}

/// The marks of the value list on screen. A list can hold thousands of values, so checking one
/// re-marks its row ([`LibraryMenu::recheck`]) instead of drafting the list again.
struct Checks {
    dim: FilterDim,
    /// The checked values' ids, shared with the rows built on demand.
    chosen: Rc<RefCell<HashSet<String>>>,
    /// Where the marks start in the menu's stamp ([`stamp_checks`]); what is before them does not
    /// depend on them.
    stamped_at: usize,
}

/// A value row's identity in the list of `dim`.
fn value_identity(dim: FilterDim, id: &str) -> String {
    format!("{}:{id}", dim.term())
}

/// The identity of the "All" row in the list of `dim`; no value has it, whatever its id.
fn all_identity(dim: FilterDim) -> String {
    format!("all:{}", dim.term())
}

/// The end of a value list's stamp: which of its values are checked.
fn stamp_checks(stamp: &mut Stamp, chosen: &HashSet<String>) {
    let mut ids: Vec<&String> = chosen.iter().collect();
    ids.sort_unstable();
    stamp.u32(ids.len() as u32);
    for id in ids {
        stamp.str(id);
    }
}

/// The letter strip beside a long value list: its letters, the row each jumps to, and the
/// column's own scroll. Focus on it is the engine's, like any other row's.
struct ValueStrip {
    letters: Vec<(char, usize)>,
    labels: Vec<CString>,
    scroll: Spring,
    target: f32,
}

impl ValueStrip {
    fn new() -> Self {
        Self { letters: Vec::new(), labels: Vec::new(), scroll: Spring::at(0.0), target: 0.0 }
    }
    fn set(&mut self, letters: Vec<(char, usize)>) {
        // one letter is nothing to choose between
        let letters = if letters.len() > 1 { letters } else { Vec::new() };
        // a value checked in the list leaves the letters where they are
        if self.letters == letters { return; }
        self.letters = letters;
        self.labels = self.letters.iter()
            .map(|(letter, _)| CString::new(letter.to_string()).unwrap_or_default()).collect();
        self.scroll.jump(0.0);
        self.target = 0.0;
    }
    fn elem(&self, index: usize) -> u32 {
        STRIP_KEY + u32::from(self.letters[index].0)
    }
    fn index_of(&self, elem: u32) -> Option<usize> {
        (0..self.letters.len()).find(|&i| self.elem(i) == elem)
    }
    /// The letter whose run holds table row `row`; `None` above the first run.
    fn letter_of_row(&self, row: i32) -> Option<usize> {
        let row = usize::try_from(row).ok()?;
        self.letters.partition_point(|(_, start)| *start <= row).checked_sub(1)
    }
}

/// What a menu's rows are drafted from, the version [`FormTable::sync`] compares: scalars, the
/// listing's id (its query generation moves with every sort and filter change) and the server's
/// lists by identity — never the lists themselves, which a Tick would then copy and compare whole.
#[derive(PartialEq)]
enum MenuInputs {
    Listing {
        kind: LibraryMenuKind,
        desired_unwatched: Option<bool>,
        match_all: bool,
        listing: Option<crate::browse::view::ListingId>,
        library_type: LibraryType,
        unwatched: bool,
        /// each value filter's chosen ids, by [`FilterDim`]
        chosen: [Vec<String>; 2],
        sort: (usize, bool),
        sorts: Identity<Vec<SortEntry>>,
        /// each value filter's menu values, by [`FilterDim`]
        values: [Identity<Vec<FilterEntry>>; 2],
        /// The directory's sections, which name the listed library's kind (the Type menu).
        sections: u32,
    },
    /// A value list's rows and their order. Which of them are checked is not part of it
    /// ([`LibraryMenu::recheck`]).
    Values {
        dim: FilterDim,
        /// the listed library: (table epoch, server, section)
        library: Option<(u32, crate::catalog::ServerId, i64)>,
        values: Identity<Vec<FilterEntry>>,
        pinned: Vec<String>,
    },
    /// The source list's own content stamp (see [`LibraryMenu::redraft`]).
    Sources(Vec<u8>),
}

/// A selectable row. The key is a placeholder until [`number`] gives it the identity's slot.
fn choice(section: MenuSection, identity: String, action: Action, row: Row) -> MenuSection {
    section.item_keyed(identity, RowKey(0), RowKind::Choice, action, row)
}

/// Give every focusable row the key its identity owns in `identities` (an identity keeps its key
/// for the menu's life, so focus follows a row across a reorder), interning new ones.
fn number(form: MenuForm, identities: &mut Vec<String>) -> MenuForm {
    // one lookup per row, not one scan of the registry per row: a tag list is thousands long
    let mut slots: std::collections::HashMap<String, u32> =
        identities.iter().enumerate().map(|(i, id)| (id.clone(), i as u32)).collect();
    form.map(|b| {
        let key = *slots.entry(b.id.clone()).or_insert_with(|| {
            identities.push(b.id.clone());
            (identities.len() - 1) as u32
        });
        Some(Binding { key: RowKey(key), ..b })
    })
}

#[derive(Default)]
struct Stamp(Vec<u8>);

impl Stamp {
    fn tag(&mut self, value: u8) {
        self.0.push(value);
    }
    fn bool(&mut self, value: bool) {
        self.0.push(u8::from(value));
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn i64(&mut self, value: i64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn str(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.0.extend_from_slice(value.as_bytes());
    }
    fn finish(self) -> Vec<u8> {
        self.0
    }
}

fn stamp_kind(stamp: &mut Stamp, kind: Option<crate::browse::SecKind>) {
    stamp.tag(match kind {
        None => 0,
        Some(crate::browse::SecKind::Movie) => 1,
        Some(crate::browse::SecKind::Show) => 2,
        Some(crate::browse::SecKind::Other) => 3,
    });
}

fn stamp_state(stamp: &mut Stamp, state: crate::browse::SourceState) {
    stamp.tag(match state {
        crate::browse::SourceState::NotProbed => 0,
        crate::browse::SourceState::Reachable => 1,
        crate::browse::SourceState::Unauthorized => 2,
        crate::browse::SourceState::Unreachable => 3,
        crate::browse::SourceState::InsecureOnly => 4,
    });
}

fn stamp_tier(stamp: &mut Stamp, tier: Option<crate::catalog::probe::Location>) {
    stamp.tag(match tier {
        None => 0,
        Some(crate::catalog::probe::Location::Local) => 1,
        Some(crate::catalog::probe::Location::Remote) => 2,
        Some(crate::catalog::probe::Location::Relay) => 3,
    });
}

fn source_draft(
    epoch: u32,
    current: usize,
    groups: &[SrcGroup],
    sections: &[crate::browse::view::SectionView],
) -> MenuDraft {
    let kind = sections.get(current).map(|section| section.kind);
    let source_rows: Vec<SrcRow> = sections
        .iter()
        .filter(|section| Some(section.kind) == kind && section.row.pinned)
        .map(|section| section.row.clone())
        .collect();
    let source_form =
        source_list::form(Level::Browse, groups, &source_rows, Tail::Recheck);
    let mut stamp = Stamp::default();
    stamp.tag(1);
    stamp.u32(epoch);
    stamp.u32(current as u32);
    stamp_kind(&mut stamp, kind);
    for group in groups {
        stamp.tag(2);
        stamp.str(&group.name);
        stamp.str(&group.handle);
        stamp_state(&mut stamp, group.state);
        stamp_tier(&mut stamp, group.tier);
    }
    for row in &source_rows {
        stamp.tag(3);
        stamp.u32(row.src as u32);
        stamp.u32(row.section as u32);
        stamp.str(&row.title);
        stamp.str(&row.count_line);
        stamp.bool(row.pinned);
        stamp.bool(row.last_pinned);
        stamp.bool(row.current);
    }
    let slots: Vec<Option<SrcTarget>> = source_form
        .slots()
        .into_iter()
        .map(|slot| slot.map(|b| b.action))
        .collect();
    let mut selected = None;
    let mut addresses = std::collections::HashMap::new();
    for slot in &slots {
        match slot {
            Some(SrcTarget::Library(index)) => {
                // A library the directory has no address for is drawn, never focusable.
                let Some(candidate) = sections.get(*index) else {
                    continue;
                };
                let Some(sid) = candidate.sid else { continue };
                let target = SectionAddress {
                    epoch,
                    sid,
                    section: candidate.key,
                };
                stamp.tag(4);
                stamp.u32(u32::from(sid.raw()));
                stamp.i64(candidate.key);
                stamp.u32(target.epoch);
                let identity = format!("section:{}:{}", sid.raw(), candidate.key);
                if candidate.row.current {
                    selected = Some(identity.clone());
                }
                addresses.insert(*index, (identity, target));
            }
            Some(SrcTarget::Recheck) => stamp.tag(5),
            None => stamp.tag(6),
        }
    }
    let form = source_form.map(|b| match b.action {
        SrcTarget::Library(index) => addresses.remove(&index).map(|(identity, target)| Binding {
            id: identity,
            key: RowKey(0),
            kind: b.kind,
            action: Action::Select(target),
            disabled: b.disabled,
        }),
        SrcTarget::Recheck => Some(Binding {
            id: "recheck".into(),
            key: RowKey(0),
            kind: b.kind,
            action: Action::Recheck,
            disabled: b.disabled,
        }),
    });
    MenuDraft {
        stamp: stamp.finish(),
        form,
        selected,
        strip: Vec::new(),
        checks: None,
    }
}

fn sort_draft(sorts: &[SortEntry], sort_index: usize, sort_desc: bool) -> MenuDraft {
    let mut section = MenuSection::new(nj_platform::i18n::msg::browse_library_sort_by());
    let mut stamp = Stamp::default();
    stamp.tag(7);
    stamp.u32(sort_index as u32);
    stamp.bool(sort_desc);
    let mut selected = None;
    for (i, sort) in sorts.iter().enumerate() {
        let active = i == sort_index;
        if active {
            selected = Some(format!("sort:{}", sort.key));
        }
        let desc = if active {
            !sort_desc
        } else {
            sort.default_desc
        };
        let mut row = Row::new(&sort.title).checked(active);
        // The server advertises every sort's title; the client-side Plays entry is the app's own.
        if sort.key != crate::browse::PLAYS_SORT_KEY { row = row.server_label(); }
        if active {
            row = row.ticon(if sort_desc {
                crate::ui::icons::Icon::ChevronDown
            } else {
                crate::ui::icons::Icon::ChevronUp
            });
        }
        stamp.tag(8);
        stamp.str(&sort.key);
        stamp.str(&sort.title);
        stamp.bool(sort.default_desc);
        stamp.bool(desc);
        section = choice(
            section,
            format!("sort:{}", sort.key),
            Action::Edit(QueryEdit::Sort {
                key: sort.key.clone(),
                desc,
            }),
            row,
        );
    }
    MenuDraft {
        stamp: stamp.finish(),
        form: MenuForm::new().section(section),
        selected,
        strip: Vec::new(),
        checks: None,
    }
}

/// The kind of the library `listing` lists, and whether it is assorted — the section the directory
/// names at the listing's own address, so the TYPE menu offers (and names) what THAT library lists.
fn listing_kind(
    listing: crate::stores::browse::ListingView<'_>,
    directory: crate::stores::browse::DirectoryView<'_>,
) -> (SecKind, bool) {
    listing.id().and_then(|id| directory.sections().iter()
        .find(|section| section.sid == Some(id.sid) && section.key == id.section))
        .map_or((SecKind::Movie, false), |section| (section.kind, section.row.assorted))
}

/// The TYPE menu: every [`LibraryType`] the section's kind offers, the current one checked.
fn type_draft((section_kind, assorted): (SecKind, bool), current: LibraryType) -> MenuDraft {
    let mut section = MenuSection::new(nj_platform::i18n::msg::browse_library_filter_by());
    let mut selected = None;
    for &kind in LibraryType::offered(section_kind) {
        let identity = format!("type:{}", kind.code());
        if kind == current { selected = Some(identity.clone()); }
        section = choice(
            section,
            identity,
            Action::Edit(QueryEdit::LibraryType(kind)),
            Row::new(kind.menu_title(section_kind, assorted)).checked(kind == current),
        );
    }
    let mut stamp = Stamp::default();
    stamp.tag(13);
    stamp.tag(section_kind.index() as u8);
    stamp.tag(u8::from(assorted));
    stamp.u32(current.code());
    MenuDraft { stamp: stamp.finish(), form: MenuForm::new().section(section), selected, strip: Vec::new(), checks: None }
}

/// A value filter's row label and submenu title.
fn dim_label(dim: FilterDim) -> &'static str {
    match dim {
        FilterDim::Genre => nj_platform::i18n::msg::browse_library_genre(),
        FilterDim::Tag => nj_platform::i18n::msg::browse_library_tag(),
    }
}

/// A value filter's "All" row: the submenu's first row.
fn dim_label_all(dim: FilterDim) -> &'static str {
    match dim {
        FilterDim::Genre => nj_platform::i18n::msg::browse_library_all_genres(),
        FilterDim::Tag => nj_platform::i18n::msg::browse_library_all_tags(),
    }
}

/// The submenu a value filter opens, and back.
fn dim_kind(dim: FilterDim) -> LibraryMenuKind {
    match dim {
        FilterDim::Genre => LibraryMenuKind::Genre,
        FilterDim::Tag => LibraryMenuKind::Tag,
    }
}

fn kind_dim(kind: LibraryMenuKind) -> Option<FilterDim> {
    match kind {
        LibraryMenuKind::Genre => Some(FilterDim::Genre),
        LibraryMenuKind::Tag => Some(FilterDim::Tag),
        LibraryMenuKind::Sort | LibraryMenuKind::Filter | LibraryMenuKind::Sources | LibraryMenuKind::Type => None,
    }
}

/// One value filter's row in the Filter menu: its dimension, the values applied, and whether the
/// row is offered at all.
struct DimRow<'a> {
    dim: FilterDim,
    /// the first chosen value, and how many are chosen
    chosen: Option<&'a FilterEntry>,
    count: usize,
    shown: bool,
}

/// The Filter menu with the genre row alone, as the drafts' tests build it.
#[cfg(test)]
fn filter_draft(unwatched: bool, genre: Option<&GenreEntry>, genres_supported: bool) -> MenuDraft {
    filter_form(unwatched, &[DimRow { dim: FilterDim::Genre, chosen: genre, count: 1, shown: genres_supported }], None)
}

/// The Filter menu: the Unwatched switch, a row per offered value filter showing its value, then
/// whether a title must match all of a filter's values or any (`match_all`, absent where value
/// filters do not apply).
fn filter_form(unwatched: bool, dims: &[DimRow<'_>], match_all: Option<bool>) -> MenuDraft {
    let mut section = MenuSection::new(nj_platform::i18n::msg::browse_library_filter()).item_keyed(
        "unwatched".into(),
        RowKey(0),
        RowKind::Toggle,
        Action::Edit(QueryEdit::Unwatched(!unwatched)),
        Row::new(nj_platform::i18n::msg::browse_library_unwatched_only()).toggle(unwatched),
    );
    let mut stamp = Stamp::default();
    stamp.tag(9);
    stamp.bool(unwatched);
    for &DimRow { dim, chosen, count, shown } in dims {
        stamp.tag(dim.code());
        stamp.bool(shown);
        if !shown {
            continue;
        }
        let mut row = Row::new(dim_label(dim))
            .value(chosen.map_or_else(|| nj_platform::i18n::msg::browse_library_all().to_owned(),
                |entry| super::toolbar::values_label(&entry.title, count)))
            .chevron(true);
        // A chosen value is the server's title; "All" is the app's.
        if chosen.is_some() { row = row.server_value(); }
        section = choice(section, dim.term().into(), Action::Values(dim), row);
        stamp.tag(u8::from(chosen.is_some()));
        if let Some(entry) = chosen {
            stamp.str(&entry.id);
            stamp.str(&entry.title);
            stamp.u32(count as u32);
        }
    }
    stamp.tag(match match_all { None => 0, Some(false) => 1, Some(true) => 2 });
    if let Some(all) = match_all {
        section = choice(section, "match".into(), Action::Edit(QueryEdit::MatchAll(!all)),
            Row::new(nj_platform::i18n::msg::browse_library_match()).value(if all {
                nj_platform::i18n::msg::browse_library_match_all()
            } else {
                nj_platform::i18n::msg::browse_library_match_any()
            }));
    }
    MenuDraft {
        stamp: stamp.finish(),
        form: MenuForm::new().section(section),
        selected: None,
        strip: Vec::new(),
        checks: None,
    }
}

/// A value filter's rows, built on demand: a server can list hundreds of genres and thousands of
/// tags, and only the rows on screen are built ([`crate::ui::lazy`]).
struct ValueRows {
    values: Arc<Vec<FilterEntry>>,
    chosen: Rc<RefCell<HashSet<String>>>,
    /// The values standing above these rows instead, as ascending indices into `values`.
    above: Vec<usize>,
}
impl ValueRows {
    /// The value row `i` shows.
    fn index(&self, mut i: usize) -> usize {
        for &skip in &self.above {
            if i >= skip { i += 1; }
        }
        i
    }
}
impl RowSource for ValueRows {
    fn len(&self) -> usize {
        self.values.len() - self.above.len()
    }
    fn row(&self, i: usize) -> Row {
        let entry = &self.values[self.index(i)];
        Row::new(&entry.title).checked(self.chosen.borrow().contains(&entry.id)).server_label()
    }
}

#[cfg(test)]
fn genre_draft(genres: Arc<Vec<GenreEntry>>, current: Option<&GenreEntry>) -> MenuDraft {
    let chosen: Vec<String> = current.iter().map(|entry| entry.id.clone()).collect();
    dim_draft(FilterDim::Genre, genres, &[], &chosen, &chosen)
}

/// A value filter's submenu: the values chosen when it opened (`pinned`), then its "All" row, then
/// the other values in their letter order (`runs`: where each letter starts in `values`).
/// Activating a value checks or unchecks it; the list stays open, and in the order it opened in.
fn dim_draft(
    dim: FilterDim,
    values: Arc<Vec<FilterEntry>>,
    runs: &[(char, usize)],
    chosen: &[String],
    pinned: &[String],
) -> MenuDraft {
    let chosen: HashSet<String> = chosen.iter().cloned().collect();
    let is_chosen = |entry: &FilterEntry| chosen.contains(&entry.id);
    let identity = |entry: &FilterEntry| value_identity(dim, &entry.id);
    let action = |entry: &FilterEntry| Action::Toggle(dim, entry.id.clone());
    let mut above: Vec<usize> = pinned.iter()
        .filter_map(|id| values.iter().position(|entry| &entry.id == id))
        .collect();
    let mut section = MenuSection::new(dim_label(dim));
    for &i in &above {
        let entry = &values[i];
        let row = Row::new(&entry.title).checked(is_chosen(entry)).server_label();
        section = choice(section, identity(entry), action(entry), row);
    }
    let all = all_identity(dim);
    section = choice(
        section,
        all.clone(),
        Action::All(dim),
        Row::new(dim_label_all(dim)).checked(chosen.is_empty()),
    );
    let selected = above.iter().map(|&i| &values[i]).find(|entry| is_chosen(entry)).map_or(all, identity);
    above.sort_unstable();
    let mut stamp = Stamp::default();
    stamp.tag(10);
    stamp.tag(dim.code());
    stamp.u32(above.len() as u32);
    for &i in &above {
        stamp.u32(i as u32);
    }
    let head = above.len() + 1;
    let mut bindings = Vec::with_capacity(values.len());
    for (i, entry) in values.iter().enumerate() {
        stamp.tag(11);
        stamp.str(&entry.id);
        stamp.str(&entry.title);
        if above.binary_search(&i).is_ok() { continue; }
        bindings.push(Binding {
            id: identity(entry),
            key: RowKey(0),
            kind: RowKind::Choice,
            action: action(entry),
            disabled: false,
        });
    }
    // Each letter's first row among the values left below, a letter with none left out.
    let below = |index: usize| index - above.partition_point(|&skip| skip < index);
    let mut strip = Vec::with_capacity(runs.len());
    for (n, &(letter, start)) in runs.iter().enumerate() {
        let end = runs.get(n + 1).map_or(values.len(), |next| next.1);
        stamp.tag(14);
        stamp.u32(u32::from(letter));
        stamp.u32(start as u32);
        if below(end) > below(start) {
            strip.push((letter, head + below(start)));
        }
    }
    let stamped_at = stamp.0.len();
    stamp_checks(&mut stamp, &chosen);
    let chosen = Rc::new(RefCell::new(chosen));
    let rows = ValueRows { values, chosen: Rc::clone(&chosen), above };
    MenuDraft {
        stamp: stamp.finish(),
        form: MenuForm::new().section(section.rows(rows, bindings)),
        selected: Some(selected),
        strip,
        checks: Some(Checks { dim, chosen, stamped_at }),
    }
}

pub(crate) struct LibraryMenu {
    entry: EntryId,
    arg: LibraryMenuArg,
    kind: LibraryMenuKind,
    /// The rows and their table, replaced together; a row's [`RowKey`] is its identity's slot in
    /// `identities`, so focus follows a row across a reorder.
    form: MenuTable,
    identities: Vec<String>,
    stamp: Vec<u8>,
    /// What was asked for here and the listing does not show yet: an edit waits out the grid's fade.
    desired_unwatched: Option<bool>,
    desired_match: Option<bool>,
    desired_picks: [Option<Vec<String>>; 2],
    /// The values chosen when the value list on screen opened, which stand at its top until it
    /// closes; `None` outside a value list.
    pinned: Option<Vec<String>>,
    strip: ValueStrip,
    checks: Option<Checks>,
    #[cfg(test)] draft_rebuilds: usize,
}

impl LibraryMenu {
    pub(crate) fn new(entry: EntryId, arg: LibraryMenuArg) -> Self {
        Self {
            entry,
            kind: arg.kind,
            arg,
            form: MenuTable::new(crate::screens::registry::BAND),
            identities: Vec::new(),
            stamp: Vec::new(),
            desired_unwatched: None,
            desired_match: None,
            desired_picks: [None, None],
            pinned: None,
            strip: ValueStrip::new(),
            checks: None,
            #[cfg(test)] draft_rebuilds: 0,
        }
    }
    /// Hugs its rows: width is the shared menu rule ([`TableView::menu_panel_width`]), hung off the
    /// anchor's left edge and pulled back so the right edge stays inside the keep-out.
    fn frame(&self, measure: &dyn nj_machine::machine::Measure) -> Rect {
        let [x, y, _, h] = self.arg.anchor.map(f32::from_bits);
        let height = self.form.table.measured_height().clamp(120.0, PANEL_MAX_H);
        let strip = if self.strip_shown() { STRIP_BAND } else { 0.0 };
        let width = self.form.table.menu_panel_width(measure) + strip;
        Rect::new(
            x.clamp(96.0, (1920.0 - 96.0 - width).max(96.0)),
            (y + h + 16.0).clamp(96.0, 984.0 - height),
            width,
            height,
        )
    }
    /// A list the panel scrolls gets its letters.
    fn strip_shown(&self) -> bool {
        !self.strip.letters.is_empty() && self.form.table.measured_height() > PANEL_MAX_H
    }
    /// The rows' share of the panel.
    fn table_frame(&self, measure: &dyn nj_machine::machine::Measure) -> Rect {
        let mut frame = self.frame(measure);
        if self.strip_shown() { frame.w -= STRIP_BAND; }
        frame
    }
    /// The letters' band, centred in the panel's height.
    fn strip_band(&self, measure: &dyn nj_machine::machine::Measure) -> Rect {
        let frame = self.frame(measure);
        let pad = STRIP_INSET + super::layout::RAIL_CAP_PAD;
        let mut band = super::strip::band(
            frame.x + frame.w - STRIP_INSET - super::layout::RAIL_TRACK_W * 0.5,
            frame.y + pad, frame.y + frame.h - STRIP_INSET, self.strip.letters.len());
        band.y = frame.y + (frame.h - band.h) * 0.5;
        band
    }
    fn strip_index(&self, elem: u32) -> Option<usize> {
        self.strip_shown().then(|| self.strip.index_of(elem)).flatten()
    }
    /// Jump the list to letter `index`'s first value, and leave the rows remembering it.
    fn follow<H: LibraryLike>(&mut self, index: usize, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Option<u32> {
        let row = self.strip.letters.get(index)?.1;
        let height = self.frame(cx.measure).h;
        self.form.table.jump_to_row(row as i32, height);
        let key = self.form.key_at(row)?.0;
        fx.remember(ROWS_GROUP, key);
        fx.invalidate(nj_machine::present::Provenance::Input);
        Some(key)
    }
    /// Move focus back from the strip to the list's row under the highlight.
    fn leave_strip<H: LibraryLike>(&self, fx: &mut Effects<'_, H>) {
        let Some(key) = self.form.selected_key() else { return };
        fx.push(Fx::Deliver(fx.from(), Delivery::Screen(ScreenEvent::Enter(
            crate::ui::screen::Enter::Fresh { focus: crate::ui::screen::FocusTarget::Elem(
                FocusKey { entry: self.entry, elem: key.0 }) }))));
    }
    /// A value filter's chosen ids, as asked for here, else as applied.
    fn picks(&self, dim: FilterDim, listing: crate::stores::browse::ListingView<'_>) -> Vec<String> {
        self.desired_picks[dim.code() as usize].clone()
            .unwrap_or_else(|| listing.picks(dim).iter().map(|entry| entry.id.clone()).collect())
    }
    /// Ask for `ids` as a value filter's whole choice.
    fn choose<H: LibraryLike>(&mut self, dim: FilterDim, ids: Vec<String>, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        self.desired_picks[dim.code() as usize] = Some(ids.clone());
        self.redraft(cx);
        self.send(QueryEdit::pick(dim, ids), fx);
    }
    fn send<H: LibraryLike>(&self, edit: QueryEdit, fx: &mut Effects<'_, H>) {
        fx.push(Fx::Deliver(
            MachineId::Instance(self.arg.host),
            Delivery::Screen(ScreenEvent::App(AppMsg::LibraryEdit { target: self.arg.target, edit })),
        ));
    }
    /// Re-draft the rows if what they are drafted from changed ([`FormTable::sync`] against
    /// [`MenuInputs`]); `true` when they were. Called on every Tick, so the comparison is all a
    /// settled menu pays.
    fn redraft<H: LibraryLike>(&mut self, cx: &Cx<'_, H>) -> bool {
        let listing = H::listing(cx);
        let directory = H::directory(cx);
        if self.desired_unwatched == Some(listing.unwatched()) {
            self.desired_unwatched = None;
        }
        if self.desired_match == Some(listing.match_all()) {
            self.desired_match = None;
        }
        for dim in FilterDim::ALL {
            let desired = &mut self.desired_picks[dim.code() as usize];
            if desired.as_ref().is_some_and(|ids| crate::browse::same_values(listing.picks(dim), |entry| &entry.id, ids)) {
                *desired = None;
            }
        }
        let (kind, desired) = (self.kind, self.desired_unwatched);
        let match_all = self.desired_match.unwrap_or(listing.match_all());
        let chosen = FilterDim::ALL.map(|dim| self.picks(dim, listing));
        match kind_dim(kind) {
            Some(dim) if self.pinned.is_none() => {
                self.pinned = Some(chosen[dim.code() as usize].clone());
            }
            Some(_) => {}
            None => self.pinned = None,
        }
        let pinned = self.pinned.clone().unwrap_or_default();
        let draft = if kind == LibraryMenuKind::Sources {
            // The source list is short and is drafted from facts that carry no generation
            // (reachability, location tier), so it is drafted every time and its content stamp is
            // the version.
            let draft = Self::draft(kind, desired, match_all, &chosen, &pinned, listing, directory);
            self.form.sync(MenuInputs::Sources(draft.stamp.clone()), || draft)
        } else if let Some(dim) = kind_dim(kind) {
            let inputs = MenuInputs::Values {
                dim,
                library: listing.id().map(|id| (id.epoch, id.sid, id.section)),
                values: Identity(listing.values_shared(dim)),
                pinned: pinned.clone(),
            };
            self.form.sync(inputs, || Self::draft(kind, desired, match_all, &chosen, &pinned, listing, directory))
        } else {
            let inputs = MenuInputs::Listing {
                kind,
                desired_unwatched: desired,
                listing: listing.id(),
                library_type: listing.library_type(),
                unwatched: listing.unwatched(),
                match_all,
                chosen: chosen.clone(),
                sort: (listing.sort_index(), listing.sort_desc()),
                sorts: Identity(listing.sorts_shared()),
                values: FilterDim::ALL.map(|dim| Identity(listing.values_shared(dim))),
                sections: directory.sections_gen(),
            };
            self.form.sync(inputs, || Self::draft(kind, desired, match_all, &chosen, &pinned, listing, directory))
        };
        match (draft, kind_dim(kind)) {
            (Some(draft), _) => self.apply_draft(draft),
            (None, Some(dim)) => return self.recheck(&chosen[dim.code() as usize]),
            (None, None) => return false,
        }
        true
    }

    /// Mark exactly `chosen` in the value list on screen: the rows whose mark changes, and "All".
    /// `true` when any did.
    fn recheck(&mut self, chosen: &[String]) -> bool {
        let Some(Checks { dim, chosen: marks, stamped_at }) = &self.checks else { return false };
        let chosen: HashSet<String> = chosen.iter().cloned().collect();
        let before = marks.replace(chosen.clone());
        if before == chosen {
            return false;
        }
        let rows = before.symmetric_difference(&chosen)
            .map(|id| (value_identity(*dim, id), chosen.contains(id)))
            .chain(std::iter::once((all_identity(*dim), chosen.is_empty())));
        for (identity, on) in rows {
            if let Some(row) = self.form.index_of(&identity) {
                self.form.table.set_checked(row as i32, on);
            }
        }
        let mut stamp = Stamp(std::mem::take(&mut self.stamp));
        stamp.0.truncate(*stamped_at);
        stamp_checks(&mut stamp, &chosen);
        self.stamp = stamp.finish();
        true
    }

    fn apply_draft(&mut self, draft: MenuDraft) {
        if self.stamp == draft.stamp {
            return;
        }
        #[cfg(test)]
        {
            self.draft_rebuilds += 1;
        }

        let form = number(draft.form, &mut self.identities);
        // The focused row if it survives, where it stands; else the draft's own pick.
        let kept = self.form.selected_id().filter(|id| form.contains(id)).cloned();
        self.stamp = draft.stamp;
        self.form.table.compact = true;
        if kept.is_some() {
            self.form.set_sliding(form, kept.as_ref());
        } else {
            self.form.set(form, draft.selected.as_ref());
        }
        self.strip.set(draft.strip);
        self.checks = draft.checks;
    }

    fn draft(
        kind: LibraryMenuKind,
        desired_unwatched: Option<bool>,
        match_all: bool,
        chosen: &[Vec<String>; 2],
        pinned: &[String],
        listing: crate::stores::browse::ListingView<'_>,
        directory: crate::stores::browse::DirectoryView<'_>,
    ) -> MenuDraft {
        let title = match kind {
            LibraryMenuKind::Type => nj_platform::i18n::msg::browse_library_filter_by(),
            LibraryMenuKind::Sort => nj_platform::i18n::msg::browse_library_sort_by(),
            LibraryMenuKind::Filter => nj_platform::i18n::msg::browse_library_filter(),
            LibraryMenuKind::Genre => dim_label(FilterDim::Genre),
            LibraryMenuKind::Tag => dim_label(FilterDim::Tag),
            LibraryMenuKind::Sources => nj_platform::i18n::msg::browse_library_libraries(),
        };
        let mut section = MenuSection::new(title);
        match kind {
            LibraryMenuKind::Type => return type_draft(listing_kind(listing, directory), listing.library_type()),
            LibraryMenuKind::Sort => {
                return sort_draft(listing.sorts(), listing.sort_index(), listing.sort_desc());
            }
            LibraryMenuKind::Filter => {
                // Value filters apply to the primary listing only; a tag row waits for its
                // values, so a library without tags never offers one. A failed tag fetch lands as
                // an empty list (as a failed genre fetch does) and is not retried for this type:
                // the row can return after the listed type changes or the browse state resets.
                let primary = listing.library_type() == LibraryType::Primary;
                let rows = FilterDim::ALL.map(|dim| DimRow {
                    dim,
                    chosen: chosen[dim.code() as usize].first()
                        .and_then(|id| listing.values(dim).iter().find(|entry| &entry.id == id)),
                    count: chosen[dim.code() as usize].len(),
                    shown: primary && (dim == FilterDim::Genre || !listing.values(dim).is_empty()),
                });
                return filter_form(desired_unwatched.unwrap_or(listing.unwatched()), &rows, primary.then_some(match_all));
            }
            LibraryMenuKind::Genre | LibraryMenuKind::Tag => {
                let dim = kind_dim(kind).expect("a value-filter menu");
                return dim_draft(dim, listing.values_shared(dim).unwrap_or_default(),
                    listing.value_runs(dim), &chosen[dim.code() as usize], pinned);
            }
            LibraryMenuKind::Sources => {
                if let Some(current) = directory.current() {
                    let groups: Vec<SrcGroup> = directory
                        .sources()
                        .iter()
                        .map(|(_, group)| group.clone())
                        .collect();
                    return source_draft(
                        directory.epoch().unwrap_or(0),
                        current,
                        &groups,
                        directory.sections(),
                    );
                }
                section = choice(
                    section,
                    "recheck".into(),
                    Action::Recheck,
                    Row::new(nj_platform::i18n::msg::browse_library_check_shares()),
                );
            }
        }
        let mut stamp = Stamp::default();
        stamp.tag(12);
        stamp.u32(kind as u32);
        stamp.u32(listing.sort_index() as u32);
        stamp.bool(listing.unwatched());
        MenuDraft {
            stamp: stamp.finish(),
            form: MenuForm::new().section(section),
            selected: None,
            strip: Vec::new(),
            checks: None,
        }
    }
    fn activate<H: LibraryLike>(&mut self, elem: u32, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        if let Some(index) = self.strip_index(elem) {
            if self.follow(index, cx, fx).is_some() { self.leave_strip(fx); }
            return;
        }
        let Some(action) = self
            .form
            .index_of_key(RowKey(elem))
            .and_then(|i| self.form.binding_at(i))
            .map(|b| b.action.clone())
        else {
            return;
        };
        match action {
            Action::Values(dim) => {
                self.kind = dim_kind(dim);
                self.stamp.clear();
                self.redraft(cx);
            }
            Action::Toggle(dim, id) => {
                let mut ids = self.picks(dim, H::listing(cx));
                match ids.iter().position(|chosen| *chosen == id) {
                    Some(at) => { ids.remove(at); }
                    None => ids.push(id),
                }
                // One more than the library may hold: the store would refuse it.
                let others: usize = FilterDim::ALL.iter().filter(|&&other| other != dim)
                    .map(|&other| self.picks(other, H::listing(cx)).len()).sum();
                if others + ids.len() <= crate::browse::filters::MAX_PICKS {
                    self.choose(dim, ids, cx, fx);
                }
            }
            Action::All(dim) => self.choose(dim, Vec::new(), cx, fx),
            Action::Edit(edit) => {
                let stays = match &edit {
                    QueryEdit::Unwatched(desired) => { self.desired_unwatched = Some(*desired); true }
                    QueryEdit::MatchAll(desired) => { self.desired_match = Some(*desired); true }
                    _ => false,
                };
                if stays { self.redraft(cx); }
                self.send(edit, fx);
                if !stays {
                    fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                }
            }
            Action::Select(target) => {
                fx.push(Fx::Deliver(
                    MachineId::Instance(self.arg.host),
                    Delivery::Screen(ScreenEvent::App(AppMsg::LibrarySelect(target))),
                ));
                fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
            }
            Action::Recheck => fx.push(Fx::App(AppFx::Store(
                StoreId::Browse,
                StoreCmd::Browse(BrowseCmd::RecheckShares),
            ))),
        }
    }
}
impl<H: LibraryLike> Machine<H> for LibraryMenu {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::App(AppMsg::Library(crate::screens::registry::LibraryCmd::SwitchStep(step))) => {
                let key = match step % 14 {
                    3 | 8 => Key::Down, 4 | 10 | 11 => Key::Back, 9 => Key::Ok,
                    _ => return Handled::No,
                };
                // Exercise normal menu input using this frame's clock and this instance's
                // engine owner. Never mutate the table selection as a script shortcut.
                for edge in [Edge::Down, Edge::Up] {
                    fx.push(Fx::Deliver(fx.from(), Delivery::Screen(ScreenEvent::Input(
                        nj_machine::machine::InputEvent { at: cx.tick, source: nj_machine::machine::Source::Script,
                            kind: InputKind::Key { key, sym: 0, wcode: 0, edge, at_edge: false, held_ms: 0 } },
                    ))));
                }
                return Handled::Yes;
            }
            ScreenEvent::Mount | ScreenEvent::StoreChanged(..) | ScreenEvent::Enter(_) => {
                self.redraft(cx);
            }
            ScreenEvent::Tick(tick) => {
                self.redraft(cx);
                // Asked on every Tick while a value page is open, not only when it re-drafts: the
                // store answers a fetch already done or in flight for nothing, and a fetch it could
                // not start (its worker refused) must be asked again — the list it would have
                // landed is what the page's version waits on. The Filter menu asks for the tags so
                // it can offer a Tag row.
                let wanted = match self.kind {
                    LibraryMenuKind::Filter => (H::listing(cx).library_type() == LibraryType::Primary)
                        .then_some(FilterDim::Tag),
                    kind => kind_dim(kind),
                };
                if let Some(dim) = wanted {
                    fx.push(Fx::App(AppFx::Store(
                        StoreId::Browse,
                        StoreCmd::Browse(BrowseCmd::Addressed {
                            target: self.arg.target,
                            work: LibraryWork::Values(dim),
                        }),
                    )));
                }
                // On the strip the highlight's row stays where the letter put it, unmarked.
                let on_strip = cx.focus.current.and_then(|focus| self.strip_index(focus.elem));
                self.form.table.list_focused = on_strip.is_none();
                if on_strip.is_none() {
                    self.form.table.sel = cx
                        .focus
                        .current
                        .and_then(|focus| self.form.index_of_key(RowKey(focus.elem)))
                        .map_or(-1, |i| i as i32);
                }
                self.form.table.update(tick.dt(), self.frame(cx.measure).h);
                if self.strip_shown() {
                    if let Some(drive) = on_strip.or_else(|| self.strip.letter_of_row(self.form.table.sel)) {
                        let band = self.strip_band(cx.measure);
                        self.strip.target = crate::screens::library::strip::scroll_target(
                            band, self.strip.letters.len(), self.strip.scroll.pos, drive);
                    }
                    self.strip.scroll.step(self.strip.target, crate::ui::consts::K_SCROLL, tick.dt());
                }
            }
            ScreenEvent::FocusMoved { from, to, by } => {
                match self.strip_index(to.elem) {
                    // As on the grid's rail: entering the strip leaves the list where it is; a
                    // move along it (or the pointer on a letter) jumps.
                    Some(index) => {
                        self.form.table.list_focused = false;
                        if *by == crate::ui::screen::By::Pointer
                            || from.is_some_and(|key| self.strip_index(key.elem).is_some()) {
                            self.follow(index, cx, fx);
                        }
                    }
                    None => {
                        self.form.table.list_focused = true;
                        self.form.table.sel = self
                            .form
                            .index_of_key(RowKey(to.elem))
                            .map_or(-1, |i| i as i32);
                    }
                }
            }
            ScreenEvent::Activate(elem) => self.activate(*elem, cx, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(key) = cx.focus.current {
                    self.activate(key.elem, cx, fx);
                }
            }
            ScreenEvent::Input(input) => {
                if let InputKind::Key {
                    key: Key::Back,
                    edge: Edge::Down,
                    ..
                } = input.kind
                {
                    if cx.focus.current.is_some_and(|key| self.strip_index(key.elem).is_some()) {
                        self.leave_strip(fx);
                    } else if kind_dim(self.kind).is_some() {
                        self.kind = LibraryMenuKind::Filter;
                        self.stamp.clear();
                        self.redraft(cx);
                    } else {
                        fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                    }
                    return Handled::Yes;
                }
            }
            _ => {}
        }
        Handled::No
    }
}
impl<H: LibraryLike> Focusable<H> for LibraryMenu {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let strip = self.strip_shown();
        out.push(GroupSpec {
            id: ROWS_GROUP,
            kind: GroupKind::Column,
            seat: Seat::Remembered,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Stop, EdgeRule::Stop, EdgeRule::Stop,
                if strip { EdgeRule::Geometric } else { EdgeRule::Stop }],
            extent: self.table_frame(cx.measure),
            len: self.form.focusable_len(),
            elem: ElemKind::Bare,
        });
        if strip {
            out.push(GroupSpec {
                id: STRIP_GROUP,
                kind: GroupKind::Column,
                seat: Seat::Projected,
                reachable: AxisMask::HORIZONTAL,
                edge: [EdgeRule::Stop, EdgeRule::Stop, EdgeRule::Geometric, EdgeRule::Stop],
                extent: self.strip_band(cx.measure),
                len: self.strip.letters.len(),
                elem: ElemKind::Bare,
            });
        }
    }
    fn group_of(&self, elem: &u32, _: &Cx<'_, H>) -> Option<GroupId> {
        if self.strip_index(*elem).is_some() { return Some(STRIP_GROUP); }
        self.form.index_of_key(RowKey(*elem)).map(|_| ROWS_GROUP)
    }
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _: &Cx<'_, H>) -> Step<u32> {
        let delta = match dir {
            Dir::Up => -1,
            Dir::Down => 1,
            _ => return Step::Edge,
        };
        let next = match self.strip_index(key.elem) {
            Some(index) => index.checked_add_signed(delta as isize)
                .filter(|&i| i < self.strip.letters.len()).map(|i| self.strip.elem(i)),
            None => self.form.step_key(RowKey(key.elem), delta).map(|next| next.0),
        };
        next.map_or(Step::Edge, |elem| Step::Move(FocusKey { entry: self.entry, elem }))
    }
    fn place(&self, elem: &u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        if let Some(index) = self.strip_index(*elem) {
            let band = self.strip_band(cx.measure);
            let scroll = match at {
                At::Drawn => self.strip.scroll.pos,
                At::SpringTarget => crate::screens::library::strip::scroll_target(
                    band, self.strip.letters.len(), self.strip.scroll.pos, index),
            };
            let rect = crate::screens::library::strip::slot(band, scroll, index);
            return Some(Placed { rect, rest_rect: rect, clip: band, index: Some(index as u32) });
        }
        let index = self.form.index_of_key(RowKey(*elem))?;
        let frame = self.table_frame(cx.measure);
        let rect = self.form.table.row_frame(frame, index as i32)?;
        Some(Placed {
            rect,
            rest_rect: rect,
            clip: frame,
            index: Some(index as u32),
        })
    }
    fn reconcile(&self, want: FocusKey<u32>, cx: &Cx<'_, H>) -> FocusKey<u32> {
        if self.group_of(&want.elem, cx).is_some() {
            want
        } else {
            FocusKey {
                entry: self.entry,
                elem: self.form.opening_key().map_or(0, |key| key.0),
            }
        }
    }
    fn seat(&self, group: GroupId, from: Placed, _: &Cx<'_, H>) -> FocusKey<u32> {
        if group == STRIP_GROUP && !self.strip.letters.is_empty() {
            // the letter of the row the press came from
            let row = from.index.map_or(self.form.table.sel, |row| row as i32);
            let index = self.strip.letter_of_row(row).unwrap_or(0);
            return FocusKey { entry: self.entry, elem: self.strip.elem(index) };
        }
        FocusKey {
            entry: self.entry,
            elem: self.form.selected_key().map_or(0, |key| key.0),
        }
    }
}
impl<H: LibraryLike> Screen<H> for LibraryMenu {
    fn name(&self) -> &'static str {
        "library_menu"
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        None
    }
    fn prepare(&mut self, _: &mut Budget, _: &Cx<'_, H>) {}
    /// The COMPACT role — the card menu's weight, because this is the same object one page over: a
    /// chip-shaped control on a live page opening a list beside it. The page recedes (inheriting
    /// its own light through the container's field) and stays readable.
    fn scrim(&self) -> crate::ui::screen::Scrim {
        crate::ui::screen::Scrim::dim(crate::ui::theme::underlay::DIM_COMPACT)
    }
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let p = f.painter.alpha(f.page_alpha);
        let measure = f.measure;
        // The panel's own share, named for `/tmp/nativestash-cpuprof` beside the page's `lb.*`
        // phases: the frosted ground plus its rows, so a slow frame while the Sort/Filter menu is
        // up can be read as the PANEL or as the host under it rather than as one `main.ui` total.
        let field = f.underlay;
        let panel = self.frame(measure);
        let frame = self.table_frame(measure);
        let letters = self.strip_shown().then(|| self.strip_band(measure));
        let focused = f.focus.current.filter(|key| key.entry == self.entry)
            .and_then(|key| self.strip_index(key.elem));
        crate::ui::profile::phase("lb.menu", || {
            crate::ui::widgets::panel_ground(p, panel, PANEL_RADIUS, field);
            self.form.table.draw(p, frame, measure);
            if let Some(band) = letters {
                crate::screens::library::strip::draw(f, p, band, self.strip.scroll.pos, &self.strip.labels,
                    focused, self.strip.letter_of_row(self.form.table.sel));
            }
        });
        if !f.records_stops() {
            return;
        }
        // the rows on screen, at the rect `place` answers for each (`row_frame` in `frame`)
        let entry = self.entry;
        if let Some(band) = letters {
            for index in 0..self.strip.letters.len() {
                if crate::screens::library::strip::letter_alpha(band, self.strip.letters.len(), self.strip.scroll.pos, index) <= 0.5 { continue; }
                let rect = crate::screens::library::strip::slot(band, self.strip.scroll.pos, index);
                f.stop(p, Stop { key: FocusKey { entry, elem: self.strip.elem(index) }, rect,
                    rest_rect: rect, clip: band, hover: Hover::Focus, activate: Activate::Immediate });
            }
        }
        self.form.table.visible_row_frames(frame, |index, rect| {
            let Some(key) = self.form.key_at(index) else { return };
            f.stop(
                p,
                Stop {
                    key: FocusKey { entry, elem: key.0 },
                    rect,
                    rest_rect: rect,
                    clip: frame,
                    hover: Hover::Focus,
                    activate: Activate::Immediate,
                },
            );
        });
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
}
impl LogicalState for LibraryMenu {
    fn write(&self, c: &mut Canon) {
        self.arg.write(c);
        c.u32(self.kind as u32);
        c.option(self.desired_unwatched.as_ref(), |c, desired| { c.bool(*desired); });
        c.option(self.desired_match.as_ref(), |c, desired| { c.bool(*desired); });
        for picks in &self.desired_picks {
            c.option(picks.as_ref(), |c, ids| {
                c.seq(ids.len());
                for id in ids { c.str(id); }
            });
        }
        c.seq(self.identities.len());
        for identity in &self.identities {
            c.str(identity);
        }
        // The length-safe dependency encoding includes every row's data and semantic action.
        // The identity registry alone cannot distinguish a reorder or changed action payload.
        c.seq(self.stamp.len());
        for byte in &self.stamp { c.u8(*byte); }
        c.option(self.pinned.as_ref(), |c, pinned| {
            c.seq(pinned.len());
            for id in pinned { c.str(id); }
        });
        c.seq(self.strip.letters.len());
        for &(letter, row) in &self.strip.letters { c.u32(u32::from(letter)).u32(row as u32); }
        c.f32(self.strip.scroll.pos).f32(self.strip.scroll.vel).f32(self.strip.target);
        // Each focusable row as (key, table index), in layout order.
        c.seq(self.form.focusable_len());
        for index in 0..self.form.table.n_rows() as usize {
            if let Some(key) = self.form.key_at(index) {
                c.u32(key.0).u32(index as u32);
            }
        }
        self.form.table.write_motion(c);
    }
    fn probe(&self, out: &mut String) {
        out.push_str("library_menu");
    }
}

#[cfg(test)]
#[path = "review_actions_tests.rs"]
mod review_actions_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::{SecKind, SourceState};
    use crate::catalog::ServerId;
    use crate::ui::fixture::FixtureMeasure;
    use nj_machine::machine::{FocusRead, Host, InputOwner, PressRead, Tick};
    use crate::ui::screen::ScreenArg;

    /// A draft as a table lays it out — the drawn sections, and every focusable row as
    /// `(identity, action, table index)` — so a test reads WHAT the menu shows and binds without
    /// reaching into the form's internals.
    struct Laid {
        stamp: Vec<u8>,
        sections: Vec<crate::ui::table::Section>,
        rows: Vec<(String, Action, i32)>,
        /// The table index the menu would seat: the draft's own pick, else the first row.
        selected: i32,
    }
    fn lay(draft: MenuDraft) -> Laid {
        let mut identities = Vec::new();
        let mut laid = MenuTable::new(crate::screens::registry::BAND);
        laid.set(number(draft.form, &mut identities), None);
        let rows = (0..laid.table.n_rows() as usize)
            .filter_map(|i| {
                let b = laid.binding_at(i)?;
                Some((b.id.clone(), b.action.clone(), i as i32))
            })
            .collect();
        let selected = draft.selected.and_then(|id| laid.index_of(&id)).map_or(0, |i| i as i32);
        let mut sections = std::mem::take(&mut laid.table.sections);
        // the rows built on demand, built here through the same source the table draws them
        // from, so a test reads (and fits) every row
        for sec in &mut sections {
            if let Some(tail) = sec.tail.take() {
                sec.rows.extend((0..tail.len()).map(|i| tail.row(i)));
            }
        }
        Laid { stamp: draft.stamp, sections, rows, selected }
    }

    #[derive(Clone)]
    struct Arg;
    impl LogicalState for Arg {
        fn write(&self, _: &mut Canon) {}
        fn probe(&self, _: &mut String) {}
    }
    impl ScreenArg for Arg {
        fn chrome(&self) -> nj_machine::machine::Chrome {
            nj_machine::machine::Chrome::None
        }
        fn id(&self) -> nj_machine::machine::ScreenId {
            nj_machine::machine::ScreenId(1)
        }
        fn title(&self) -> Option<&str> {
            None
        }
        fn same_instance(&self, _: &Self) -> bool {
            true
        }
    }
    struct HostFixture;
    #[derive(Clone, Copy)]
    struct Views<'a> {
        listing: crate::stores::browse::ListingView<'a>,
        directory: crate::stores::browse::DirectoryView<'a>,
        hubs: crate::stores::browse::HubsView<'a>,
    }
    impl Host for HostFixture {
        type Arg = Arg;
        type Fx = AppFx;
        type Msg = AppMsg;
        type Elem = u32;
        type Views<'a> = Views<'a>;
        type Init = Arg;
        type Memory = crate::screens::registry::PageMemory;
    }
    impl LibraryLike for HostFixture {
        fn listing<'a>(cx: &Cx<'a, Self>) -> crate::stores::browse::ListingView<'a> {
            cx.views.listing
        }
        fn directory<'a>(cx: &Cx<'a, Self>) -> crate::stores::browse::DirectoryView<'a> {
            cx.views.directory
        }
        fn section_hubs<'a>(cx: &Cx<'a, Self>) -> crate::stores::browse::HubsView<'a> {
            cx.views.hubs
        }
    }

    fn with_cx<R>(test: impl FnOnce(&Cx<'_, HostFixture>) -> R) -> R {
        with_listing(crate::browse::view::ListingSnapshot::fixture(ServerId::from_raw(1), Vec::new()), test)
    }
    fn with_listing<R>(listing: crate::browse::view::ListingSnapshot, test: impl FnOnce(&Cx<'_, HostFixture>) -> R) -> R {
        let directory = crate::stores::browse::DirectorySnapshot::default();
        let hubs = crate::stores::browse::HubsSnapshot::empty_for_test();
        let measure = FixtureMeasure;
        test(&Cx {
            views: Views {
                listing: listing.view(),
                directory: directory.view(),
                hubs: hubs.view(),
            },
            tick: Tick::default(),
            measure: &measure,
            focus: FocusRead { current: None , ..Default::default() },
            press: PressRead::default(),
            owner: InputOwner::Entry(EntryId(7)),
        })
    }

    #[test]
    fn sort_refresh_updates_icon_and_the_next_action_direction() {
        let sorts = vec![SortEntry {
            desc_key: String::new(),
            key: "titleSort".into(),
            title: "Title".into(),
            default_desc: false,
        }];
        let up = lay(sort_draft(&sorts, 0, false));
        assert_eq!(
            up.sections[0].rows[0].ticon,
            Some(crate::ui::icons::Icon::ChevronUp)
        );
        assert!(matches!(
            up.rows[0].1,
            Action::Edit(QueryEdit::Sort { desc: true, .. })
        ));

        let down = lay(sort_draft(&sorts, 0, true));
        assert_eq!(
            down.sections[0].rows[0].ticon,
            Some(crate::ui::icons::Icon::ChevronDown)
        );
        assert!(matches!(
            down.rows[0].1,
            Action::Edit(QueryEdit::Sort { desc: false, .. })
        ));
        assert_ne!(up.stamp, down.stamp);
    }

    fn state_hash(menu: &LibraryMenu) -> u64 {
        let mut c = Canon::new();
        menu.write(&mut c);
        c.finish()
    }

    #[test]
    fn canonical_menu_state_distinguishes_actions_and_row_order_with_the_same_identity_registry() {
        let mut menu = LibraryMenu::new(EntryId(7), LibraryMenuArg {
            host: nj_machine::machine::InstanceId(8),
            target: SectionAddress { epoch: 11, sid: ServerId::from_raw(1), section: 7 },
            kind: LibraryMenuKind::Sort, anchor: [0; 4],
        });
        let mut sorts = vec![
            SortEntry { key: "titleSort".into(), desc_key: String::new(), title: "Title".into(), default_desc: false },
            SortEntry { key: "addedAt".into(), desc_key: String::new(), title: "Added".into(), default_desc: true },
        ];
        menu.apply_draft(sort_draft(&sorts, 0, false));
        let identities = menu.identities.clone();
        let ascending = state_hash(&menu);
        menu.apply_draft(sort_draft(&sorts, 0, true));
        assert_eq!(menu.identities, identities);
        assert_ne!(state_hash(&menu), ascending, "the next sort action now requests the opposite direction");
        menu.apply_draft(sort_draft(&sorts, 0, false));
        assert_eq!(state_hash(&menu), ascending);
        sorts.reverse();
        menu.apply_draft(sort_draft(&sorts, 1, false));
        assert_eq!(menu.identities, identities);
        assert_ne!(state_hash(&menu), ascending, "directional navigation now sees a different row order");
    }

    #[test]
    fn genre_refresh_updates_labels_marks_and_selected_row() {
        let genres = vec![
            GenreEntry {
                id: "7".into(),
                title: "Drama".into(),
            },
            GenreEntry {
                id: "9".into(),
                title: "Comedy".into(),
            },
        ];
        let draft = lay(genre_draft(genres.clone().into(), Some(&genres[1])));
        assert_eq!(draft.sections[0].rows[0].label, "Comedy");
        assert!(draft.sections[0].rows[0].checked);
        assert_eq!(draft.sections[0].rows[1].label, "All Tags");
        assert!(!draft.sections[0].rows[1].checked);
        assert_eq!(draft.sections[0].rows[2].label, "Drama");
        assert_eq!(draft.selected, 0);

        let changed = lay(genre_draft(genres.clone().into(), Some(&genres[0])));
        assert_ne!(draft.stamp, changed.stamp);
        assert!(changed.sections[0].rows[0].checked && changed.sections[0].rows[0].label == "Drama");
        assert!(!changed.sections[0].rows[2].checked);
    }

    #[test]
    fn tv_type_menu_checks_and_commits_each_granularity() {
        let types = [LibraryType::Primary, LibraryType::Seasons, LibraryType::Episodes, LibraryType::Collections];
        for (selected, current) in types.into_iter().enumerate() {
            let draft = lay(type_draft((SecKind::Show, false), current));
            assert_eq!(draft.selected, selected as i32);
            assert_eq!(draft.sections[0].rows.iter().map(|row| row.label.as_str()).collect::<Vec<_>>(),
                ["Collections", "Parts", "Scenes", "Collections"]);
            for (index, row) in draft.sections[0].rows.iter().enumerate() {
                assert_eq!(row.checked, index == selected);
            }
            assert!(matches!(draft.rows[selected].1, Action::Edit(QueryEdit::LibraryType(kind)) if kind == current));
        }
        assert_ne!(type_draft((SecKind::Show, false), LibraryType::Primary).stamp,
            lay(type_draft((SecKind::Show, false), LibraryType::Episodes)).stamp);
    }

    #[test]
    fn movie_type_menu_offers_movies_and_collections() {
        for (selected, current) in [LibraryType::Primary, LibraryType::Collections].into_iter().enumerate() {
            let draft = lay(type_draft((SecKind::Movie, false), current));
            assert_eq!(draft.selected, selected as i32);
            assert_eq!(draft.sections[0].rows.iter().map(|row| row.label.as_str()).collect::<Vec<_>>(),
                ["Scenes", "Collections"]);
            assert!(matches!(draft.rows[selected].1, Action::Edit(QueryEdit::LibraryType(kind)) if kind == current));
        }
        // The same checked row names a different menu in the other kind of library.
        assert_ne!(type_draft((SecKind::Movie, false), LibraryType::Collections).stamp,
            lay(type_draft((SecKind::Show, false), LibraryType::Collections)).stamp);
    }

    #[test]
    fn an_assorted_library_names_its_own_listing_all() {
        let draft = lay(type_draft((SecKind::Movie, true), LibraryType::Primary));
        assert_eq!(draft.sections[0].rows.iter().map(|row| row.label.as_str()).collect::<Vec<_>>(),
            ["All", "Collections"]);
        assert_eq!(draft.selected, 0);
        assert_ne!(type_draft((SecKind::Movie, true), LibraryType::Primary).stamp,
            lay(type_draft((SecKind::Movie, false), LibraryType::Primary)).stamp);
    }

    #[test]
    fn filter_refresh_updates_genre_value_and_unwatched_action() {
        let drama = GenreEntry {
            id: "7".into(),
            title: "Drama".into(),
        };
        let all = lay(filter_draft(false, None, true));
        assert_eq!(all.sections[0].rows[1].value.as_deref(), Some("All"));
        assert!(matches!(
            all.rows[0].1,
            Action::Edit(QueryEdit::Unwatched(true))
        ));

        let filtered = lay(filter_draft(true, Some(&drama), true));
        assert_eq!(filtered.sections[0].rows[1].value.as_deref(), Some("Drama"));
        assert!(filtered.sections[0].rows[0].toggle == Some(true));
        assert!(matches!(
            filtered.rows[0].1,
            Action::Edit(QueryEdit::Unwatched(false))
        ));
        assert_ne!(all.stamp, filtered.stamp);
    }

    fn source_sections() -> (Vec<SrcGroup>, Vec<crate::browse::view::SectionView>) {
        let groups = vec![
            SrcGroup {
                name: "Own NAS".into(),
                handle: String::new(),
                state: SourceState::Reachable,
                tier: None,
            },
            SrcGroup {
                name: "Friend NAS".into(),
                handle: "friend".into(),
                state: SourceState::Reachable,
                tier: None,
            },
        ];
        let sections = vec![
            crate::browse::view::SectionView {
                sid: Some(ServerId::from_raw(1)),
                key: 7,
                kind: SecKind::Movie,
                row: SrcRow { assorted: false,
                    src: 0,
                    section: 0,
                    title: "Movies".into(),
                    count_line: "26 films".into(),
                    pinned: true,
                    last_pinned: false,
                    current: true,
                },
            },
            crate::browse::view::SectionView {
                sid: Some(ServerId::from_raw(2)),
                key: 7,
                kind: SecKind::Movie,
                row: SrcRow { assorted: false,
                    src: 1,
                    section: 1,
                    title: "Shared Movies".into(),
                    count_line: "4 films".into(),
                    pinned: true,
                    last_pinned: false,
                    current: false,
                },
            },
        ];
        (groups, sections)
    }

    #[test]
    fn sources_keep_server_identity_and_align_recheck_after_separator() {
        // with_cx retains the same explicit directory shape a Bridge captures from its owner.
        let _guard = nj_base::testlock::serial();
        let (groups, sections) = source_sections();
        let draft = lay(source_draft(11, 0, &groups, &sections));
        assert_eq!(draft.sections.len(), 2);
        assert_eq!(draft.sections[1].header, "Friend NAS");
        assert_eq!(draft.sections[1].accessory, "friend");
        assert!(draft.sections[1].rows[1].sep);
        assert_eq!(
            draft.rows[2].2, 3,
            "recheck follows the separator in TableView coordinates"
        );
        match &draft.rows[0].1 {
            Action::Select(target) => assert_eq!(target.sid, ServerId::from_raw(1)),
            _ => panic!("first source row is not selectable"),
        }
        match &draft.rows[1].1 {
            Action::Select(target) => assert_eq!(target.sid, ServerId::from_raw(2)),
            _ => panic!("second source row is not selectable"),
        }
        assert!(matches!(draft.rows[2].1, Action::Recheck));

        let mut menu = LibraryMenu::new(
            EntryId(7),
            LibraryMenuArg {
                host: nj_machine::machine::InstanceId(8),
                target: SectionAddress {
                    epoch: 11,
                    sid: ServerId::from_raw(1),
                    section: 7,
                },
                kind: LibraryMenuKind::Sources,
                anchor: [0; 4],
            },
        );
        menu.apply_draft(source_draft(11, 0, &groups, &sections));
        let recheck = menu.form.key_at(3).expect("recheck is bound").0;
        let placed = with_cx(|cx|
            <LibraryMenu as Focusable<HostFixture>>::place(&menu, &recheck, cx, At::Drawn)
                .expect("recheck remains placed after the separator"));
        assert_eq!(placed.index, Some(3));
        let mut output = Vec::new();
        let mut present = nj_machine::present::Present::new();
        let mut fx = Effects::new(
            &mut output,
            nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(8)),
            &mut present,
        );
        with_cx(|cx| menu.activate(recheck, cx, &mut fx));
        assert!(output.iter().any(|effect| matches!(
            &effect.fx,
            Fx::App(AppFx::Store(
                StoreId::Browse,
                StoreCmd::Browse(BrowseCmd::RecheckShares)
            ))
        )));
    }

    #[test]
    fn sources_rebuild_on_metadata_without_changing_stable_row_identities() {
        let (groups, sections) = source_sections();
        let before = lay(source_draft(11, 0, &groups, &sections));
        let mut changed_groups = groups.clone();
        changed_groups[1].state = SourceState::Unreachable;
        let mut changed_sections = sections.clone();
        changed_sections[1].row.count_line = "5 films".into();
        changed_sections[1].row.current = true;
        let after = lay(source_draft(11, 1, &changed_groups, &changed_sections));

        assert_ne!(before.stamp, after.stamp);
        assert!(after.sections[1].dim);
        assert_eq!(
            before.rows.iter().map(|r| &r.0).collect::<Vec<_>>(),
            after.rows.iter().map(|r| &r.0).collect::<Vec<_>>()
        );
        assert_eq!(after.selected, 1);
        assert_eq!(after.sections[1].rows[0].detail, "5 films");
    }

    #[test]
    fn source_stamp_is_length_safe_for_colons_and_pipes_in_display_text() {
        let (mut groups, sections) = source_sections();
        groups[0].name = "A:B".into();
        groups[0].handle = "C".into();
        let first = lay(source_draft(11, 0, &groups, &sections));
        groups[0].name = "A".into();
        groups[0].handle = "B:C".into();
        let second = lay(source_draft(11, 0, &groups, &sections));
        assert_ne!(first.stamp, second.stamp);

        groups[0].name = "A|B".into();
        let third = lay(source_draft(11, 0, &groups, &sections));
        groups[0].name = "A".into();
        groups[0].handle = "B:C|A|B".into();
        let fourth = lay(source_draft(11, 0, &groups, &sections));
        assert_ne!(third.stamp, fourth.stamp);
    }

    #[test]
    fn metadata_refresh_preserves_focus_by_stable_element_key() {
        let (groups, sections) = source_sections();
        let mut menu = LibraryMenu::new(
            EntryId(7),
            LibraryMenuArg {
                host: nj_machine::machine::InstanceId(8),
                target: SectionAddress {
                    epoch: 11,
                    sid: ServerId::from_raw(1),
                    section: 7,
                },
                kind: LibraryMenuKind::Sources,
                anchor: [0; 4],
            },
        );
        menu.apply_draft(source_draft(11, 0, &groups, &sections));
        let focused_key = menu.form.key_at(1).expect("second source row").0;
        menu.form.table.sel = 1;
        let quiet = source_draft(11, 0, &groups, &sections);
        menu.apply_draft(quiet);
        assert_eq!(
            menu.form.table.sel, 1,
            "identical refresh does not reset TableView selection"
        );

        let mut shifted = sections.clone();
        shifted.insert(
            1,
            crate::browse::view::SectionView {
                sid: Some(ServerId::from_raw(1)),
                key: 8,
                kind: SecKind::Movie,
                row: SrcRow { assorted: false,
                    src: 0,
                    section: 1,
                    title: "More Movies".into(),
                    count_line: "1 film".into(),
                    pinned: true,
                    last_pinned: false,
                    current: false,
                },
            },
        );
        shifted[2].row.section = 2;
        menu.apply_draft(source_draft(11, 0, &groups, &shifted));
        assert_eq!(
            menu.form.index_of_key(RowKey(focused_key)),
            Some(2)
        );
        assert_eq!(
            menu.form.table.sel, 2,
            "metadata/shape refresh preserves the focused source key"
        );
    }

    include!("menu_contract_tests.rs");

    /// **Every TYPE row fits the popover, in every shipped language** — movie and TV sections
    /// alike, Collections included, with the section header. Measured with the device's
    /// whole-pixel advances at the shared menu cap (`MENU_MAX_W`) and at the width the hugged
    /// popover actually gets.
    #[test]
    fn every_type_row_fits_the_popover_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let measure = nj_base::fontcov::advances::ShippedMeasure;
        let mut out = Vec::new();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for kind in [SecKind::Movie, SecKind::Show] {
                let draft = lay(type_draft((kind, false), LibraryType::Collections));
                let mut table = TableView::new();
                table.set_sections(draft.sections, draft.selected, false);
                out.extend(table.menu_cap_failure(&measure, &format!("{} {kind:?}", language.tag())));
                out.extend(table.app_fit_failures(MENU_MAX_W, &format!("{} {kind:?}", language.tag())));
                out.extend(table.app_fit_failures_hugged(&format!("{} {kind:?}", language.tag())));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }

    /// **The Sort, Filter and Genre popovers' app text fits the popover, in every shipped language**
    /// — through the real drafts, with server sort/genre titles marked and exempt. Sort covers the
    /// client-side Plays entry (app text); Filter covers both the "All" value and a chosen genre.
    #[test]
    fn every_sort_filter_and_genre_row_fits_the_popover_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let sorts = vec![
            SortEntry { key: "titleSort".into(), desc_key: String::new(), title: "Title".into(), default_desc: false },
            SortEntry { key: crate::browse::PLAYS_SORT_KEY.into(), desc_key: String::new(),
                title: nj_platform::i18n::msg::browse_library_plays().into(), default_desc: true },
        ];
        let genres = vec![GenreEntry { id: "1".into(), title: "Drama".into() }];
        let measure = nj_base::fontcov::advances::ShippedMeasure;
        let mut out = Vec::new();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let drafts = [
                ("sort asc", lay(sort_draft(&sorts, 1, false))),
                ("sort desc", lay(sort_draft(&sorts, 0, true))),
                ("filter all", lay(filter_draft(false, None, true))),
                ("filter genre", lay(filter_draft(true, Some(&genres[0]), true))),
                ("filter no genres", lay(filter_draft(false, None, false))),
                ("genre all", lay(genre_draft(genres.clone().into(), None))),
                ("genre one", lay(genre_draft(genres.clone().into(), Some(&genres[0])))),
            ];
            for (name, draft) in drafts {
                let mut table = TableView::new();
                table.set_sections(draft.sections, draft.selected, false);
                out.extend(table.menu_cap_failure(&measure, &format!("{tag} {name}")));
                out.extend(table.app_fit_failures(MENU_MAX_W, &format!("{tag} {name}")));
                out.extend(table.app_fit_failures_hugged(&format!("{tag} {name}")));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }

    /// **The Tag submenu is the genre submenu's shape over tags**: its own "All Tags" row and
    /// identities, the chosen tag checked and seated, and a tag row applying `QueryEdit::Tag`.
    #[test]
    fn tag_submenu_lists_all_tags_then_each_tag_checked_by_name() {
        let tags = vec![
            FilterEntry { id: "4K".into(), title: "4K".into() },
            FilterEntry { id: "Marvel".into(), title: "Marvel".into() },
        ];
        let draft = lay(dim_draft(FilterDim::Tag, tags.clone().into(), &[], &[tags[1].id.clone()], &["Marvel".into()]));
        assert_eq!(draft.sections[0].header, "Studio");
        // the chosen tag stands first and is not repeated below
        assert!(draft.sections[0].rows[0].checked && draft.sections[0].rows[0].label == "Marvel");
        assert!(!draft.sections[0].rows[1].checked && draft.sections[0].rows[1].label == "All Studios");
        assert_eq!(draft.sections[0].rows.len(), 3);
        assert_eq!(draft.selected, 0);
        let ids: Vec<_> = draft.rows.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ids, ["tag:Marvel", "all:tag", "tag:4K"]);
        assert!(matches!(&draft.rows[1].1, Action::All(FilterDim::Tag)));
        assert!(matches!(&draft.rows[2].1, Action::Toggle(FilterDim::Tag, id) if id == "4K"));

        let all = lay(dim_draft(FilterDim::Tag, tags.clone().into(), &[], &[], &[]));
        assert!(all.sections[0].rows[0].checked && all.sections[0].rows[0].label == "All Studios");
        assert_eq!(all.selected, 0);
        assert_ne!(all.stamp, draft.stamp);
        let genres = lay(dim_draft(FilterDim::Genre, tags.clone().into(), &[], &[], &[]));
        assert_ne!(genres.stamp, all.stamp, "the same values under another dimension are another menu");
    }

    /// A list of `n` tags, `per` to a letter, already in letter order, as the store publishes it.
    fn lettered(n: usize, per: usize) -> (Vec<FilterEntry>, Vec<(char, usize)>) {
        let letter = |i: usize| char::from(b'A' + (i / per).min(25) as u8);
        let values = (0..n).map(|i| {
            let title = format!("{}{i:05}", letter(i));
            FilterEntry { id: title.clone(), title }
        }).collect();
        let runs = (0..n.div_ceil(per)).map(|run| (letter(run * per), run * per)).collect();
        (values, runs)
    }

    fn tag_menu() -> LibraryMenu {
        LibraryMenu::new(EntryId(7), menu_arg(LibraryMenuKind::Tag, [0; 4]))
    }

    fn step(menu: &mut LibraryMenu, event: ScreenEvent<HostFixture>, focus: Option<u32>) -> Vec<Fx<HostFixture>> {
        let mut output = Vec::new();
        let mut present = nj_machine::present::Present::new();
        let entry = menu.entry;
        with_cx(|cx| {
            let cx = Cx { focus: FocusRead { current: focus.map(|elem| FocusKey { entry, elem }), ..Default::default() }, ..*cx };
            menu.step(&event, &cx, &mut Effects::new(&mut output,
                MachineId::Instance(nj_machine::machine::InstanceId(8)), &mut present));
        });
        output.into_iter().map(|effect| effect.fx).collect()
    }

    fn move_to(menu: &mut LibraryMenu, from: u32, to: u32) -> Vec<Fx<HostFixture>> {
        let entry = menu.entry;
        step(menu, ScreenEvent::FocusMoved { from: Some(FocusKey { entry, elem: from }),
            to: FocusKey { entry, elem: to }, by: crate::ui::screen::By::Dir }, Some(from))
    }

    /// The strip beside a long list: RIGHT enters at the focused row's letter without moving the
    /// list, a move along it jumps to the letter's first value, and the rows remember that row.
    #[test]
    fn a_long_tag_list_has_a_letter_strip_that_jumps_to_each_letter() {
        let _guard = nj_base::testlock::serial();
        let (values, runs) = lettered(5500, 250);
        let mut menu = tag_menu();
        menu.apply_draft(dim_draft(FilterDim::Tag, values.into(), &runs, &[], &[]));
        assert!(menu.strip_shown());
        assert_eq!(menu.strip.letters.len(), 22);
        assert_eq!(menu.strip.letters[0], ('A', 1), "All Tags stands above the first letter");
        assert_eq!(menu.strip.letters[2], ('C', 501));
        let row = |menu: &LibraryMenu, i: usize| menu.form.key_at(i).unwrap().0;
        let from = row(&menu, 600);
        with_cx(|cx| {
            let mut groups = Vec::new();
            <LibraryMenu as Focusable<HostFixture>>::groups(&menu, cx, &mut groups);
            assert_eq!(groups.len(), 2);
            let strip = groups[1].extent;
            let rows = groups[0].extent;
            assert!(strip.x >= rows.x + rows.w, "the letters stand right of the rows");
            let placed = <LibraryMenu as Focusable<HostFixture>>::place(&menu, &from, cx, At::Drawn).unwrap();
            let seated = <LibraryMenu as Focusable<HostFixture>>::seat(&menu, STRIP_GROUP, placed, cx);
            assert_eq!(seated.elem, menu.strip.elem(2), "enters on the row's own letter");
        });
        menu.form.table.sel = 600;
        let c = menu.strip.elem(2);
        assert!(move_to(&mut menu, from, c).is_empty(), "entering the strip moves nothing");
        assert_eq!(menu.form.table.sel, 600);
        let d = menu.strip.elem(3);
        let effects = move_to(&mut menu, c, d);
        assert_eq!(menu.form.table.sel, 751, "D's first value");
        let first = row(&menu, 751);
        assert!(effects.iter().any(|fx| matches!(fx, Fx::Remember { group, elem } if *group == ROWS_GROUP && *elem == first)),
            "LEFT returns to that row");
        with_cx(|cx| {
            let frame = menu.table_frame(cx.measure);
            let placed = <LibraryMenu as Focusable<HostFixture>>::place(&menu, &first, cx, At::Drawn).unwrap();
            assert!(placed.rect.y >= frame.y && placed.rect.y + placed.rect.h <= frame.y + frame.h, "{placed:?}");
            assert!(matches!(<LibraryMenu as Focusable<HostFixture>>::neighbour(&menu,
                FocusKey { entry: menu.entry, elem: d }, Dir::Down, cx), Step::Move(key) if key.elem == menu.strip.elem(4)));
        });
        // OK on the letter, and BACK from the strip, put focus on the list again.
        for event in [ScreenEvent::Activate(d), ScreenEvent::Input(nj_machine::machine::InputEvent {
            at: Tick::default(), source: nj_machine::machine::Source::Script,
            kind: InputKind::Key { key: Key::Back, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false, held_ms: 0 } })] {
            let effects = step(&mut menu, event, Some(d));
            assert!(effects.iter().any(|fx| matches!(fx, Fx::Deliver(_, Delivery::Screen(ScreenEvent::Enter(
                crate::ui::screen::Enter::Fresh { focus: crate::ui::screen::FocusTarget::Elem(key) }))) if key.elem == first)));
            assert!(!effects.iter().any(|fx| matches!(fx, Fx::Nav(_))), "the menu stays open");
        }
    }

    #[test]
    fn a_short_list_and_a_one_letter_list_have_no_strip() {
        let _guard = nj_base::testlock::serial();
        for (n, per) in [(8, 2), (300, 300)] {
            let (values, runs) = lettered(n, per);
            let mut menu = tag_menu();
            menu.apply_draft(dim_draft(FilterDim::Tag, values.into(), &runs, &[], &[]));
            assert!(!menu.strip_shown(), "{n} values, {per} to a letter");
        }
    }

    /// The chosen value leads the list and leaves its own letter's run; a letter it emptied goes.
    #[test]
    fn the_chosen_value_stands_above_the_letters() {
        let (values, runs) = lettered(61, 30);
        for (chosen, expected) in [(0usize, vec![('A', 2), ('B', 31), ('C', 61)]), (60, vec![('A', 2), ('B', 32)])] {
            let current = values[chosen].clone();
            let draft = dim_draft(FilterDim::Tag, values.clone().into(), &runs, &[current.id.clone()], &[current.id.clone()]);
            assert_eq!(draft.strip, expected, "chosen {chosen}");
            let laid = lay(draft);
            let labels: Vec<_> = laid.sections[0].rows.iter().map(|row| row.label.clone()).collect();
            assert_eq!(labels[0], current.title);
            assert_eq!(labels[1], "All Studios");
            assert_eq!(labels.len(), 62);
            assert_eq!(labels.iter().filter(|label| **label == current.title).count(), 1);
            assert_eq!(laid.selected, 0);
        }
    }

    /// Nothing moves while the list is open: a different applied value keeps the rows' order.
    #[test]
    fn a_change_of_value_while_the_list_is_open_keeps_the_order() {
        let (values, runs) = lettered(40, 10);
        let pinned = [values[5].id.clone()];
        let open = lay(dim_draft(FilterDim::Tag, values.clone().into(), &runs, &[values[5].id.clone()], &pinned));
        let changed = lay(dim_draft(FilterDim::Tag, values.clone().into(), &runs, &[values[9].id.clone()], &pinned));
        let ids = |laid: &Laid| laid.rows.iter().map(|row| row.0.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&open), ids(&changed));
    }

    /// **The Filter menu offers a Tag row only where tags can apply**, after the Genre row, with
    /// "All" or the chosen tag as its value; it opens the Tag submenu.
    #[test]
    fn filter_menu_offers_a_tag_row_beside_genre_only_when_shown() {
        let drama = FilterEntry { id: "7".into(), title: "Drama".into() };
        let marvel = FilterEntry { id: "Marvel".into(), title: "Marvel".into() };
        fn rows<'a>(drama: &'a FilterEntry, tag: Option<&'a FilterEntry>, shown: bool) -> [DimRow<'a>; 2] {
            [
                DimRow { dim: FilterDim::Genre, chosen: Some(drama), count: 1, shown: true },
                DimRow { dim: FilterDim::Tag, chosen: tag, count: 1, shown },
            ]
        }
        let hidden = lay(filter_form(false, &rows(&drama, None, false), None));
        let ids: Vec<_> = hidden.rows.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ids, ["unwatched", "genre"], "no tags, no Tag row");

        let all = lay(filter_form(false, &rows(&drama, None, true), None));
        let ids: Vec<_> = all.rows.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ids, ["unwatched", "genre", "tag"]);
        assert_eq!(all.sections[0].rows[2].label, "Studio");
        assert_eq!(all.sections[0].rows[2].value.as_deref(), Some("All"));
        assert!(matches!(all.rows[2].1, Action::Values(FilterDim::Tag)));
        assert!(matches!(all.rows[1].1, Action::Values(FilterDim::Genre)));

        let chosen = lay(filter_form(false, &rows(&drama, Some(&marvel), true), None));
        assert_eq!(chosen.sections[0].rows[2].value.as_deref(), Some("Marvel"));
        assert_ne!(all.stamp, chosen.stamp);
        assert_ne!(all.stamp, hidden.stamp);
    }

    #[test]
    fn the_match_row_names_its_mode_and_offers_the_other() {
        let any = lay(filter_form(false, &[], Some(false)));
        assert_eq!((any.sections[0].rows[1].label.as_str(), any.sections[0].rows[1].value.as_deref()), ("Match", Some("Any")));
        assert!(matches!(any.rows[1].1, Action::Edit(QueryEdit::MatchAll(true))));
        let all = lay(filter_form(false, &[], Some(true)));
        assert_eq!(all.sections[0].rows[1].value.as_deref(), Some("All"));
        assert!(matches!(all.rows[1].1, Action::Edit(QueryEdit::MatchAll(false))));
        assert_ne!(any.stamp, all.stamp);
    }

    /// A mark changes in place: the list is not drafted again and its layout and width stand, yet
    /// every row, and the state the recorder reads, is what a fresh draft would give.
    #[test]
    fn checking_a_value_re_marks_its_row_and_drafts_nothing() {
        let (mut values, _) = lettered(61, 30);
        values[7] = FilterEntry { id: "all".into(), title: values[7].title.clone() };
        let snapshot = crate::browse::view::ListingSnapshot::fixture(ServerId::from_raw(1), Vec::new())
            .with_values(FilterDim::Tag, values.clone());
        let mut menu = tag_menu();
        let pinned = [values[5].id.clone()];
        menu.pinned = Some(pinned.to_vec());
        menu.desired_picks[FilterDim::Tag.code() as usize] = Some(pinned.to_vec());
        with_listing(snapshot.clone(), |cx| { menu.redraft(cx); });
        let layout = menu.form.table.layout_rev();
        let mut chosen = pinned.to_vec();
        // below the pinned one, the pinned one itself, a value called "all", then none
        for (query, id) in [&values[40].id, &values[5].id, &values[7].id, &values[40].id, &values[7].id].into_iter().enumerate() {
            match chosen.iter().position(|c| c == id) { Some(at) => { chosen.remove(at); } None => chosen.push(id.clone()) }
            // the row was on screen, so the table holds it built
            let row = menu.form.index_of(&value_identity(FilterDim::Tag, id)).unwrap() as i32;
            let _ = menu.form.table.rows_at(row).checked;
            menu.desired_picks[FilterDim::Tag.code() as usize] = Some(chosen.clone());
            // the grid's own answer to an earlier check arrives under a new query
            with_listing(snapshot.clone().with_query(10 + query as u32), |cx| { assert!(menu.redraft(cx)); });

            let fresh = dim_draft(FilterDim::Tag, values.clone().into(), &[], &chosen, &pinned);
            assert_eq!(menu.stamp, fresh.stamp, "after {chosen:?}");
            let mut table = MenuTable::new(crate::screens::registry::BAND);
            table.set(number(fresh.form, &mut Vec::new()), None);
            for row in 0..table.table.n_rows() {
                let (now, wanted) = (menu.form.table.rows_at(row), table.table.rows_at(row));
                assert_eq!((&now.label, now.checked), (&wanted.label, wanted.checked), "row {row} after {chosen:?}");
            }
        }
        assert!(chosen.is_empty());
        assert_eq!(menu.draft_rebuilds, 1);
        assert_eq!(menu.form.table.layout_rev(), layout, "nothing is laid out or measured again");
    }

    /// Checking values one after another asks for all of them each time, before the listing has
    /// answered the first, and leaves the list open with its rows in place.
    #[test]
    fn values_checked_in_a_row_add_up_and_keep_the_list_open() {
        let genres: Vec<FilterEntry> = ["a", "b", "c"].map(|id| FilterEntry { id: id.into(), title: id.into() }).to_vec();
        let listing = crate::browse::view::ListingSnapshot::fixture(ServerId::from_raw(1), Vec::new())
            .with_values(FilterDim::Genre, genres);
        with_listing(listing, |cx| {
            let mut menu = tag_menu();
            menu.kind = LibraryMenuKind::Genre;
            menu.redraft(cx);
            let ids = |menu: &LibraryMenu| (0..menu.form.table.n_rows() as usize)
                .filter_map(|i| menu.form.binding_at(i).map(|b| b.id.clone())).collect::<Vec<_>>();
            let order = ids(&menu);
            let mut asked = Vec::new();
            for id in ["genre:a", "genre:c", "genre:a", "all:genre"] {
                let row = (0..order.len()).find(|&i| menu.form.binding_at(i).is_some_and(|b| b.id == id)).unwrap();
                let key = menu.form.key_at(row).unwrap().0;
                let mut out = Vec::new();
                let mut present = nj_machine::present::Present::new();
                menu.activate(key, cx, &mut Effects::new(&mut out, MachineId::Instance(nj_machine::machine::InstanceId(1)), &mut present));
                for effect in out {
                    match effect.fx {
                        Fx::Deliver(_, Delivery::Screen(ScreenEvent::App(AppMsg::LibraryEdit { edit: QueryEdit::Genre(ids), .. }))) => asked.push(ids),
                        Fx::Nav(_) => panic!("the list closed"),
                        _ => {}
                    }
                }
                assert_eq!(ids(&menu), order, "rows stay where they are");
            }
            assert_eq!(asked, [vec!["a".to_string()], vec!["a".into(), "c".into()], vec!["c".into()], vec![]]);
        });
    }

    /// The Tag row and submenu's app text fits the popover in every shipped language; tag titles
    /// are the server's and exempt.
    #[test]
    fn every_tag_row_fits_the_popover_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let drama = FilterEntry { id: "1".into(), title: "Drama".into() };
        let tags = vec![FilterEntry { id: "4K".into(), title: "4K".into() }];
        let measure = nj_base::fontcov::advances::ShippedMeasure;
        let mut out = Vec::new();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let tag = language.tag();
            let filter = |genre: Option<&FilterEntry>, chosen: Option<&FilterEntry>| filter_form(true, &[
                DimRow { dim: FilterDim::Genre, chosen: genre, count: 1, shown: true },
                DimRow { dim: FilterDim::Tag, chosen, count: 3, shown: true },
            ], Some(chosen.is_some()));
            let drafts = [
                ("filter tag all", lay(filter(None, None))),
                ("filter tag one", lay(filter(Some(&drama), Some(&tags[0])))),
                ("tag all", lay(dim_draft(FilterDim::Tag, tags.clone().into(), &[], &[], &[]))),
                ("tag one", lay(dim_draft(FilterDim::Tag, tags.clone().into(), &[], &[tags[0].id.clone()], &["4K".into()]))),
            ];
            for (name, draft) in drafts {
                let mut table = TableView::new();
                table.set_sections(draft.sections, draft.selected, false);
                out.extend(table.menu_cap_failure(&measure, &format!("{tag} {name}")));
                out.extend(table.app_fit_failures(MENU_MAX_W, &format!("{tag} {name}")));
                out.extend(table.app_fit_failures_hugged(&format!("{tag} {name}")));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
