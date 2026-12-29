//! **Settings → Image cache**: how much of the pictures the app shows is kept on the TV's storage.
//!
//! A TV has little storage, and a client that keeps every picture it was ever shown fills it (the
//! Stash for webOS web app's README tells that story). The disk tier (`nj_platform::imgcache`)
//! already keeps the least recently shown pictures out once it is full; this page is where its
//! limit is chosen — the same choices as the web app, 50 MB recommended, or none at all — where
//! what is stored is shown, and where it is cleared.
//!
//! The limit is an install-wide preference (`Session::image_cache_mb`). Choosing one saves it and
//! applies it to the cache at once (lowering it evicts there and then); the picture workers apply
//! the saved one again before each write (`app::adapters::poster::store_on_disk`), which is also how it
//! takes effect after a restart. Reading and changing the cache touch the disk, so both happen on
//! a worker and the page shows the answer when it lands.

use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use crate::ui::form::{Form, FormId, FormSection, FormTable, RowKey, RowKind};
use crate::ui::frame::Budget;
use crate::ui::route_screen::RouteLayout;
use crate::ui::screen::{DrawFrame, Enter, FocusSource, FocusTarget, HitSource, RenderStrategy, Screen, ScreenEvent};
use crate::ui::table::Row;
use crate::ui::table_screen::{Header, TableScreen};
use crate::ui::Rect;
use nj_machine::machine::{Canon, Cx, Delivery, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputEvent, InputKind,
    InstanceId, Key, LogicalState, Machine, MachineId};
use nj_platform::i18n::msg;
use nj_platform::imgcache::{DEFAULT_LIMIT_MB, LIMIT_CHOICES_MB};
use super::family::{form_activate, form_focus, form_right_target, InnerHost, SettingsPage};
use super::registry::BAND;

/// The page's name in the event log and the screen registry.
pub(crate) const NAME: &str = "image-cache";

/// The row key of *Clear image cache*; the limits take 1… in their order.
const CLEAR_KEY: u32 = 20;

/// How a limit is offered on the page: "Don't store (memory only)", "50 MB (recommended)", "100 MB".
fn limit_label(mb: u32) -> Cow<'static, str> {
    match mb {
        0 => Cow::Borrowed(msg::settings_image_cache_off()),
        mb if mb == DEFAULT_LIMIT_MB => Cow::Owned(msg::settings_image_cache_recommended(i64::from(mb))),
        mb => Cow::Owned(msg::settings_image_cache_mb(i64::from(mb))),
    }
}

/// **The limit as the Settings row shows it**: "50 MB", or "Not stored" for none.
pub(crate) fn limit_value(mb: u32) -> Cow<'static, str> {
    match mb {
        0 => Cow::Borrowed(msg::settings_image_cache_value_off()),
        mb => Cow::Owned(msg::settings_image_cache_mb(i64::from(mb))),
    }
}

/// A size as people read it: "640 KB" under a megabyte, "12.3 MB" from one up. (The unit names
/// are the same in every language the app ships.)
fn size_text(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

/// Do `work` on a worker and hand back what the cache then holds (bytes, pictures). `None` when no
/// worker could be started.
fn on_worker(work: impl FnOnce() + Send + 'static) -> Option<Receiver<(u64, u64)>> {
    let (reply, answer) = std::sync::mpsc::channel();
    nj_base::task::spawn_small("image-cache", move || {
        work();
        let _ = reply.send(nj_platform::imgcache::usage());
    })
    .then_some(answer)
}

// ── The form ───────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CacheRow {
    /// One storage limit, in MB.
    Limit(u32),
    Clear,
}

impl FormId for CacheRow {
    fn key(&self) -> RowKey {
        RowKey(match self {
            CacheRow::Limit(mb) => 1 + LIMIT_CHOICES_MB.iter().position(|m| m == mb).unwrap_or(0) as u32,
            CacheRow::Clear => CLEAR_KEY,
        })
    }
}

/// The limits, the chosen one ticked, then *Clear image cache*. `busy` dims what would start a
/// second change while one is under way.
fn cache_form(chosen: u32, busy: bool) -> Form<CacheRow, CacheRow, SettingsPage> {
    let mut limits = FormSection::new(msg::settings_image_cache_limit());
    for mb in LIMIT_CHOICES_MB {
        limits = limits.item(CacheRow::Limit(mb), RowKind::Choice, CacheRow::Limit(mb),
            Row::new(limit_label(mb)).checked(mb == chosen).dim(busy));
    }
    let clear = FormSection::new("").item(CacheRow::Clear, RowKind::Button, CacheRow::Clear,
        Row::new(msg::settings_image_cache_clear()).detail(msg::settings_image_cache_clear_detail()).dim(busy));
    Form::new().section(limits).section(clear)
}

// ── The page ───────────────────────────────────────────────────────────────────────────────

/// What the page knows of the cache's contents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Usage {
    Reading,
    Known { bytes: u64, pictures: u64 },
}

/// The line under the explanation, when something just happened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Notice {
    None,
    Cleared,
    /// The limit was applied but could not be saved for next time.
    NotSaved,
}

/// The header's copy: what is stored against the limit, what the cache does, and what just
/// happened. Pure, for the tests.
fn copy_of(usage: Usage, limit_mb: u32, notice: Notice) -> String {
    let stored = match usage {
        Usage::Reading => msg::settings_image_cache_reading().to_string(),
        Usage::Known { .. } if limit_mb == 0 => msg::settings_image_cache_usage_off().to_string(),
        Usage::Known { bytes, pictures } => msg::settings_image_cache_usage(
            &limit_value(limit_mb), pictures as i64, &size_text(bytes)),
    };
    let after = match notice {
        // With nothing kept, how the cache keeps pictures is beside the point: the usage line
        // already says what happens instead.
        Notice::None if limit_mb == 0 && matches!(usage, Usage::Known { .. }) => return stored,
        Notice::None => msg::settings_image_cache_copy(),
        Notice::Cleared => msg::settings_image_cache_cleared(),
        Notice::NotSaved => msg::settings_image_cache_not_saved(),
    };
    format!("{stored} {after}")
}

struct CacheState {
    sel: RowKey,
    chosen: u32,
    busy: bool,
}

impl LogicalState for CacheState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).u32(self.chosen).bool(self.busy);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("image-cache sel={} chosen={} busy={}", self.sel.0, self.chosen, self.busy));
    }
}

/// **Settings → Image cache**.
pub(crate) struct ImageCachePage {
    entry: EntryId,
    form: FormTable<CacheRow, CacheRow, SettingsPage>,
    state: CacheState,
    usage: Usage,
    notice: Notice,
    /// The header's copy, rebuilt with the form (a header borrows it).
    copy: String,
    /// The worker reading or changing the cache.
    work: Option<Receiver<(u64, u64)>>,
    /// Focus has been put on the chosen limit (once, on the first tick): opening on *Don't store*
    /// would put one stray OK away from emptying the cache.
    seated: bool,
}

impl ImageCachePage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let chosen = crate::catalog::session::peek().image_cache_mb();
        let mut page = Self {
            entry, form: FormTable::new(BAND),
            state: CacheState { sel: CacheRow::Limit(chosen).key(), chosen, busy: false },
            usage: Usage::Reading, notice: Notice::None, copy: String::new(),
            work: on_worker(|| {}),
            seated: false,
        };
        page.state.busy = page.work.is_some();
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(cache_form(self.state.chosen, self.state.busy), keep.as_ref());
        self.form.table.list_focused = true;
        self.copy = copy_of(self.usage, self.state.chosen, self.notice);
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::settings_image_cache_title(), &self.copy),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Choose limit `mb`: save it for next time and apply it now (on the worker, as lowering it
    /// deletes files).
    fn choose(&mut self, mb: u32) {
        let saved = crate::catalog::session::queue_update_ticket(move |current| (current.image_cache_mb != Some(mb)).then(|| {
            let mut next = current.clone();
            next.image_cache_mb = Some(mb);
            next
        }));
        self.notice = if saved.is_ok() { Notice::None } else { Notice::NotSaved };
        self.state.chosen = mb;
        self.work = on_worker(move || nj_platform::imgcache::set_limit_mb(mb));
        self.state.busy = self.work.is_some();
        self.usage = Usage::Reading;
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy {
            return;
        }
        match row {
            CacheRow::Limit(mb) if mb == self.state.chosen => return,
            CacheRow::Limit(mb) => self.choose(mb),
            CacheRow::Clear => {
                self.work = on_worker(nj_platform::imgcache::clear);
                self.state.busy = self.work.is_some();
                self.usage = Usage::Reading;
                self.notice = Notice::Cleared;
            }
        }
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
}

impl Machine<InnerHost> for ImageCachePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if !self.seated {
                    self.seated = true;
                    let focus = FocusTarget::Elem(FocusKey { entry: self.entry, elem: CacheRow::Limit(self.state.chosen).key().0 });
                    fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus }))));
                }
                if let Some(rx) = &self.work {
                    match rx.try_recv() {
                        Ok((bytes, pictures)) => {
                            self.usage = Usage::Known { bytes, pictures };
                            self.work = None;
                        }
                        // A worker that died answers nothing: show what the counters last said.
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            let s = nj_platform::imgcache::stats();
                            self.usage = Usage::Known { bytes: s.bytes, pictures: s.entries };
                            self.work = None;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    }
                    if self.work.is_none() {
                        self.state.busy = false;
                        self.rebuild();
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, .. }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    self.activate(key, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(ImageCachePage, InnerHost, view);

impl Screen<InnerHost> for ImageCachePage {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(form: &FormTable<CacheRow, CacheRow, SettingsPage>) -> Vec<u32> {
        (0..20).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
    }

    /// The page offers the web app's limits, the chosen one ticked and 50 MB marked recommended,
    /// then *Clear image cache*.
    #[test]
    fn the_limits_are_offered_with_the_chosen_one_ticked() {
        let mut form = FormTable::<CacheRow, CacheRow, SettingsPage>::new(BAND);
        form.set(cache_form(100, false), None);
        assert_eq!(keys(&form), [1, 2, 3, 4, 5, CLEAR_KEY]);
        let rows: Vec<&Row> = form.table.sections.iter().flat_map(|s| s.rows.iter()).collect();
        assert_eq!(rows.iter().filter(|r| r.checked).count(), 1);
        assert!(rows[3].checked, "100 MB");
        assert_eq!(rows[2].label, msg::settings_image_cache_recommended(50), "50 MB is the recommended one");
        assert_eq!(limit_value(0), msg::settings_image_cache_value_off());
        assert_eq!(limit_value(25), msg::settings_image_cache_mb(25));
    }

    /// The header says what is stored against the limit — or that nothing is, at 0 — and what
    /// just happened.
    #[test]
    fn the_copy_says_what_is_stored() {
        assert!(copy_of(Usage::Reading, 50, Notice::None).starts_with(msg::settings_image_cache_reading()));
        let known = copy_of(Usage::Known { bytes: 12 * 1024 * 1024 + 300 * 1024, pictures: 340 }, 50, Notice::None);
        assert!(known.contains("12.3 MB") && known.contains("50 MB") && known.contains("340"), "{known}");
        assert_eq!(copy_of(Usage::Known { bytes: 0, pictures: 0 }, 0, Notice::None), msg::settings_image_cache_usage_off(),
            "nothing kept: no word about how pictures are kept");
        assert!(copy_of(Usage::Known { bytes: 0, pictures: 0 }, 50, Notice::Cleared).ends_with(msg::settings_image_cache_cleared()));
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(640 * 1024), "640 KB");
    }

    /// Every row fits its column in every language the app ships, ticked and dimmed alike.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        let w = RouteLayout::screen().sectioned_table().w;
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for busy in [false, true] {
                let mut f = FormTable::<CacheRow, CacheRow, SettingsPage>::new(BAND);
                f.table.compact = false;
                f.set(cache_form(DEFAULT_LIMIT_MB, busy), None);
                out.extend(f.table.app_fit_failures(w, &format!("{} image cache", language.tag())));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
