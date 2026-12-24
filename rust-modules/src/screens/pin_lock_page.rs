//! **PIN lock**, a page of the Settings stack: set a PIN, change it, or turn the lock off.
//!
//! The page itself only offers the choices. Each one opens the PIN keypad (`screens::pin_pad`,
//! asked for through `LoopReq::PinPad`, which the loop presents over Settings), and the keypad
//! does the asking, checking and saving (`stash::pin_lock`). The page follows the result on its
//! ticks: it reads whether a PIN is set ([`pin_lock::is_set`], an atomic) and rebuilds its rows
//! when that changes.
use std::borrow::Cow;
use crate::stash::pin_lock;
use crate::ui::form::{Form, FormId, FormSection, FormTable, RowKey, RowKind};
use crate::ui::frame::Budget;
use crate::ui::route_screen::RouteLayout;
use crate::ui::screen::{DrawFrame, Enter, FocusSource, FocusTarget, HitSource, RenderStrategy, Screen, ScreenEvent};
use crate::ui::table::Row;
use crate::ui::table_screen::{Header, TableScreen};
use crate::ui::Rect;
use nj_machine::machine::{Canon, Cx, Delivery, Effects, EntryId, FocusKey, Fx, GroupId, Handled,
    InputEvent, InputKind, InstanceId, Key, LogicalState, Machine, MachineId};
use nj_platform::i18n::msg;
use super::family::{form_activate, form_focus, form_right_target, InnerHost, SettingsPage};
use super::registry::{AppFx, LoopReq, PinPadArg, PinPurpose, BAND};

/// The page's heartbeat word.
pub(crate) const NAME: &str = "pin-lock";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowId { Set, Change, TurnOff }

impl FormId for RowId {
    fn key(&self) -> RowKey {
        RowKey(match self { RowId::Set => 0, RowId::Change => 1, RowId::TurnOff => 2 })
    }
}

impl RowId {
    /// What the keypad is opened for.
    fn purpose(self) -> PinPurpose {
        match self {
            RowId::Set => PinPurpose::Set,
            RowId::Change => PinPurpose::Change,
            RowId::TurnOff => PinPurpose::TurnOff,
        }
    }
}

/// The rows: *Set a PIN* while there is none, else *Change PIN* and *Turn off*.
fn lock_form(set: bool) -> Form<RowId, RowId, SettingsPage> {
    let section = FormSection::new("")
        .item_if(!set, RowId::Set, RowKind::Button, RowId::Set,
            Row::new(msg::settings_pin_lock_set()).detail(msg::settings_pin_lock_set_detail()))
        .item_if(set, RowId::Change, RowKind::Button, RowId::Change,
            Row::new(msg::settings_pin_lock_change()).detail(msg::settings_pin_lock_change_detail()))
        .item_if(set, RowId::TurnOff, RowKind::Button, RowId::TurnOff,
            Row::new(msg::settings_pin_lock_turn_off()).detail(msg::settings_pin_lock_turn_off_detail()));
    Form::new().section(section)
}

/// The page's text, under its title.
fn copy_of(set: bool) -> &'static str {
    if set { msg::settings_pin_lock_copy_on() } else { msg::settings_pin_lock_copy_off() }
}

struct State {
    /// The focused row's key — an identity, not a position.
    sel: RowKey,
    /// A PIN is set, as the rows show it.
    set: bool,
}

impl LogicalState for State {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.set);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("pin-lock sel={} set={}", self.sel.0, self.set));
    }
}

pub(crate) struct PinLockPage {
    entry: EntryId,
    form: FormTable<RowId, RowId, SettingsPage>,
    state: State,
}

impl PinLockPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry,
            form: FormTable::new(BAND),
            state: State { sel: RowId::Set.key(), set: pin_lock::is_set() },
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied();
        self.form.table.compact = false;
        self.form.set(lock_form(self.state.set), keep.as_ref());
        self.form.table.list_focused = true;
        if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
            self.state.sel = key;
        }
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()),
            msg::settings_pin_lock_title(), copy_of(self.state.set)), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    /// Open the keypad for the row's step; the loop presents it over Settings.
    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(id) = form_activate(&self.form, key, fx) else { return };
        fx.push(Fx::App(AppFx::Loop(LoopReq::PinPad(PinPadArg { purpose: id.purpose() }))));
    }
}

impl Machine<InnerHost> for PinLockPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                fx.push(Fx::Deliver(
                    MachineId::Instance(InstanceId(0)),
                    Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                        focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                    })),
                ));
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                // The keypad set or removed the PIN: show the rows that now apply, focused on the
                // first of them.
                let set = pin_lock::is_set();
                if set != self.state.set {
                    self.state.set = set;
                    self.rebuild();
                    fx.push(Fx::Deliver(
                        MachineId::Instance(InstanceId(0)),
                        Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                            focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                        })),
                    ));
                    fx.invalidate(nj_machine::present::Provenance::Input);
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

crate::focusable_via_view!(PinLockPage, InnerHost, view);

impl Screen<InnerHost> for PinLockPage {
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

    #[test]
    fn the_rows_follow_whether_a_pin_is_set() {
        let keys = |set: bool| -> Vec<u32> {
            let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
            form.set(lock_form(set), None);
            (0..3).filter_map(|i| form.key_at(i)).map(|k| k.0).collect()
        };
        assert_eq!(keys(false), [RowId::Set.key().0]);
        assert_eq!(keys(true), [RowId::Change.key().0, RowId::TurnOff.key().0]);
        assert_eq!(RowId::TurnOff.purpose(), PinPurpose::TurnOff);
    }

    /// Every row of the page fits its column in every language the app ships.
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for set in [false, true] {
                let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(lock_form(set), None);
                out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} pin lock", language.tag())));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }
}
