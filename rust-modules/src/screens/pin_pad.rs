//! **The PIN keypad**: the lock screen, and the PIN steps of Settings → PIN lock.
//!
//! One surface does every PIN entry the lock needs (`stash::pin_lock`), told which by its
//! [`PinPurpose`]:
//!
//! * **Unlock** — the lock screen the loop presents at launch and on every return from the
//!   background while a PIN is set. It covers the app and cannot be dismissed: the right PIN
//!   unlocks it, and BACK with nothing typed hands the screen back to the television (as BACK on
//!   Home does), leaving the app locked.
//! * **Set** — choose a PIN, then type it again.
//! * **Change** — the current PIN, then a new one twice.
//! * **Turn off** — the current PIN.
//!
//! Digits come from the remote's number keys or from the on-screen keypad (D-pad and OK, or the
//! Magic Remote's pointer). BACK deletes the last digit. The fourth digit submits after a short
//! beat ([`SUBMIT_DELAY_MS`]), so the last dot is seen to fill.
//!
//! Checking and saving a PIN run PBKDF2 (`stash::pin_lock::verify`/`save`), so both happen on a
//! worker thread and the keypad waits for the answer on its ticks, taking no digits meanwhile.
//! After [`pin_lock::MAX_TRIES`] wrong PINs it takes none for [`pin_lock::WAIT_MS`] and counts the
//! wait down; the count lives in `stash::pin_lock`, so closing the keypad does not reset it.
use std::ffi::CString;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::screens::registry::{AppFx, LoopReq};
use crate::stash::pin_lock::{self, PIN_LENGTH};
use crate::ui::consts::{self, Key as AppKey};
use crate::ui::label::{HAlign, Label, VAlign};
use crate::ui::theme;
use crate::ui::{Painter, Rect};
use nj_machine::machine::{Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, LogicalState, Machine, NavOp};
use nj_platform::i18n::msg;

/// How long the fourth dot shows before the PIN is submitted, in milliseconds.
const SUBMIT_DELAY_MS: u32 = 150;

/// What the keypad is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PinPurpose {
    /// The lock screen.
    Unlock,
    /// Settings: choose a first PIN.
    Set,
    /// Settings: replace the PIN (the current one first).
    Change,
    /// Settings: remove the PIN (the current one first).
    TurnOff,
}

/// The surface's argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PinPadArg {
    pub(crate) purpose: PinPurpose,
}

impl LogicalState for PinPadArg {
    fn write(&self, c: &mut Canon) {
        c.u8(self.purpose as u8);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("pin-pad {:?}", self.purpose));
    }
}

/// Which PIN is being typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The PIN that is set now.
    Current,
    /// A new PIN.
    New,
    /// The new PIN again.
    Repeat,
}

/// The line under the title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    None,
    /// "Choose 4 digits."
    Hint,
    Wrong,
    Mismatch,
    Failed,
    /// The wait after too many wrong PINs, with the seconds left.
    Wait(u32),
}

/// Work on its way back from a worker.
enum Pending {
    /// Checking the current PIN.
    Verify(Receiver<bool>),
    /// Saving the new PIN (or turning the lock off).
    Save(Receiver<bool>),
}

/// One cell of the 3 × 4 keypad, in reading order: `1`–`9`, then erase, `0` and an empty cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell {
    Digit(u8),
    Erase,
    Empty,
}

const COLUMNS: usize = 3;
const CELLS: usize = 12;

fn cell(i: usize) -> Cell {
    match i {
        0..=8 => Cell::Digit(i as u8 + 1),
        9 => Cell::Erase,
        10 => Cell::Digit(0),
        _ => Cell::Empty,
    }
}

/// The keypad's geometry on the 1920 × 1080 canvas.
const KEY_W: f32 = 132.0;
const KEY_H: f32 = 104.0;
const KEY_GAP: f32 = 20.0;
const PAD_TOP: f32 = 420.0;

fn key_rect(i: usize) -> Rect {
    let pad_w = COLUMNS as f32 * KEY_W + (COLUMNS - 1) as f32 * KEY_GAP;
    let x0 = (crate::ui::consts::SCR_W - pad_w) * 0.5;
    let (col, row) = (i % COLUMNS, i / COLUMNS);
    Rect::new(x0 + col as f32 * (KEY_W + KEY_GAP), PAD_TOP + row as f32 * (KEY_H + KEY_GAP), KEY_W, KEY_H)
}

/// The cell under the canvas point `(x, y)`, if it is a key.
fn hit(x: f32, y: f32) -> Option<usize> {
    (0..CELLS).find(|&i| cell(i) != Cell::Empty && {
        let r = key_rect(i);
        x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
    })
}

/// The cell one step from `from` in the direction `(dx, dy)`, skipping the empty cell; `from`
/// itself at the keypad's edge.
fn neighbour(from: usize, dx: isize, dy: isize) -> usize {
    let (col, row) = ((from % COLUMNS) as isize, (from / COLUMNS) as isize);
    let rows = (CELLS / COLUMNS) as isize;
    let (mut c, mut r) = (col + dx, row + dy);
    while (0..COLUMNS as isize).contains(&c) && (0..rows).contains(&r) {
        let i = (r * COLUMNS as isize + c) as usize;
        if cell(i) != Cell::Empty {
            return i;
        }
        c += dx;
        r += dy;
    }
    from
}

/// A remote number key's digit (the row of number keys, or a keyboard's keypad in the simulator).
fn digit_of(sym: u32) -> Option<u8> {
    const KP_1: u32 = 0x4000_0059;
    const KP_0: u32 = 0x4000_0062;
    match sym {
        0x30..=0x39 => Some((sym - 0x30) as u8),
        KP_1..=0x4000_0061 => Some((sym - KP_1) as u8 + 1),
        KP_0 => Some(0),
        _ => None,
    }
}

pub(crate) struct PinPadScreen {
    entry: EntryId,
    arg: PinPadArg,
    stage: Stage,
    /// The digits typed at this stage.
    typed: String,
    /// The new PIN, kept between [`Stage::New`] and [`Stage::Repeat`].
    first: String,
    notice: Notice,
    /// The focused cell.
    focus: usize,
    pending: Option<Pending>,
    /// When the fourth digit was typed, on the frame clock; the PIN is submitted
    /// [`SUBMIT_DELAY_MS`] later.
    full_at: Option<u32>,
    /// The frame clock at the last tick.
    now: u32,
    /// The keypad's work is over: it closes on the next tick.
    done: bool,
    /// The title and the line under it, rebuilt when the stage or notice changes.
    title: CString,
    line: CString,
}

impl PinPadScreen {
    pub(crate) fn new(entry: EntryId, arg: PinPadArg) -> Self {
        let stage = if arg.purpose == PinPurpose::Set { Stage::New } else { Stage::Current };
        let mut s = Self {
            entry,
            arg,
            stage,
            typed: String::new(),
            first: String::new(),
            notice: if stage == Stage::New { Notice::Hint } else { Notice::None },
            focus: 4, // the 5, in the middle
            pending: None,
            full_at: None,
            now: 0,
            done: false,
            title: CString::default(),
            line: CString::default(),
        };
        s.retext();
        s
    }

    /// Rebuild the title and the line under it.
    fn retext(&mut self) {
        let title = match (self.stage, self.arg.purpose) {
            (Stage::Current, PinPurpose::Unlock) => msg::settings_pin_lock_pad_enter(),
            (Stage::Current, _) => msg::settings_pin_lock_pad_current(),
            (Stage::New, _) => msg::settings_pin_lock_pad_new(),
            (Stage::Repeat, _) => msg::settings_pin_lock_pad_repeat(),
        };
        let line = match self.notice {
            Notice::None => String::new(),
            Notice::Hint => msg::settings_pin_lock_pad_new_hint().into(),
            Notice::Wrong => msg::settings_pin_lock_pad_wrong().into(),
            Notice::Mismatch => msg::settings_pin_lock_pad_mismatch().into(),
            Notice::Failed => msg::settings_pin_lock_pad_failed().into(),
            Notice::Wait(seconds) => msg::settings_pin_lock_pad_wait(i64::from(seconds)),
        };
        self.title = CString::new(title).unwrap_or_default();
        self.line = CString::new(line).unwrap_or_default();
    }

    /// Takes no digits now: a check or save is out, the PIN is about to be submitted, or the wait
    /// after too many wrong PINs is running.
    fn blocked(&self) -> bool {
        self.pending.is_some() || self.full_at.is_some() || matches!(self.notice, Notice::Wait(_))
    }

    fn digit(&mut self, d: u8) -> bool {
        if self.blocked() || self.typed.len() >= PIN_LENGTH {
            return false;
        }
        self.typed.push(char::from(b'0' + d));
        if self.typed.len() == PIN_LENGTH {
            self.full_at = Some(self.now);
        }
        true
    }

    fn erase(&mut self) -> bool {
        if self.pending.is_some() || self.full_at.is_some() {
            return false;
        }
        self.typed.pop().is_some()
    }

    /// Run `work` on a worker; its answer lands in [`Self::poll`].
    fn spawn(&mut self, work: impl FnOnce() -> bool + Send + 'static, save: bool) {
        let (reply, answer) = std::sync::mpsc::channel();
        let started = nj_base::task::spawn_small("pin-lock", move || {
            let _ = reply.send(work());
        });
        if started {
            self.pending = Some(if save { Pending::Save(answer) } else { Pending::Verify(answer) });
        } else {
            self.notice = Notice::Failed;
        }
    }

    /// Act on a whole PIN.
    fn submit(&mut self) {
        let pin = std::mem::take(&mut self.typed);
        self.notice = Notice::None;
        match self.stage {
            Stage::Current => self.spawn(move || pin_lock::verify(&pin), false),
            Stage::New => {
                self.first = pin;
                self.stage = Stage::Repeat;
            }
            Stage::Repeat if pin == self.first => {
                let first = self.first.clone();
                self.spawn(move || pin_lock::save(Some(&first)), true);
            }
            Stage::Repeat => {
                self.first.clear();
                self.stage = Stage::New;
                self.notice = Notice::Mismatch;
            }
        }
    }

    /// The answer to a check: go on, or count a wrong PIN.
    fn verified(&mut self, right: bool) {
        if !right {
            self.notice = if pin_lock::note_wrong(self.now) {
                Notice::Wait(pin_lock::WAIT_MS.div_ceil(1000))
            } else {
                Notice::Wrong
            };
            return;
        }
        match self.arg.purpose {
            PinPurpose::Unlock => {
                pin_lock::unlock();
                self.done = true;
            }
            PinPurpose::Change => {
                self.stage = Stage::New;
                self.notice = Notice::Hint;
            }
            PinPurpose::TurnOff => self.spawn(|| pin_lock::save(None), true),
            // Set never asks for the current PIN.
            PinPurpose::Set => self.done = true,
        }
    }

    /// The answer to a save: done, or say it failed and start the new PIN again.
    fn saved(&mut self, ok: bool) {
        if ok {
            self.done = true;
        } else {
            self.notice = Notice::Failed;
            if self.arg.purpose != PinPurpose::TurnOff {
                self.first.clear();
                self.stage = Stage::New;
            }
        }
    }

    /// The tick's work: a submit that is due, a worker's answer, the wait's countdown. `true`
    /// when anything visible changed.
    fn tick(&mut self, now: u32) -> bool {
        self.now = now;
        let mut changed = false;
        if self.full_at.is_some_and(|at| now.wrapping_sub(at) >= SUBMIT_DELAY_MS) {
            self.full_at = None;
            self.submit();
            changed = true;
        }
        if let Some(pending) = &self.pending {
            let (answer, save) = match pending {
                Pending::Verify(rx) => (rx.try_recv(), false),
                Pending::Save(rx) => (rx.try_recv(), true),
            };
            let answer = match answer {
                Ok(answer) => Some(answer),
                Err(TryRecvError::Disconnected) => Some(false),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(answer) = answer {
                self.pending = None;
                if save { self.saved(answer) } else { self.verified(answer) }
                changed = true;
            }
        }
        // The wait counts down in whole seconds, and the line follows it.
        let left = pin_lock::wait_left_ms(now);
        // A wait only stops the current PIN being typed, including one already running when the
        // keypad opened (it was closed during the wait).
        let notice = match (left, self.notice) {
            (0, Notice::Wait(_)) => Notice::None,
            (0, n) => n,
            _ if self.stage == Stage::Current => Notice::Wait(left.div_ceil(1000)),
            (_, n) => n,
        };
        if notice != self.notice {
            self.notice = notice;
            changed = true;
        }
        if changed {
            self.retext();
        }
        changed
    }

    /// BACK: delete a digit, or, with nothing typed, leave. The lock screen cannot be left; its
    /// BACK hands the screen to the television, as BACK on Home does.
    fn back<H: crate::screens::registry::AppLike>(&mut self, fx: &mut Effects<'_, H>) -> bool {
        if self.erase() {
            return true;
        }
        if self.pending.is_some() {
            return false;
        }
        if self.arg.purpose == PinPurpose::Unlock {
            fx.push(Fx::App(AppFx::Loop(LoopReq::BackAtRoot)));
        } else {
            fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
        }
        false
    }

    /// OK on (or a click of) a cell.
    fn press(&mut self, i: usize) -> bool {
        match cell(i) {
            Cell::Digit(d) => self.digit(d),
            Cell::Erase => self.erase(),
            Cell::Empty => false,
        }
    }

    fn paint(&self, p: Painter) {
        p.rrect(Rect::FULL, 0.0, 0.0, theme::SURFACE_APP);
        let w = crate::ui::consts::SCR_W;
        Label::new(self.title.as_ptr(), theme::size::TITLE, theme::TEXT_HEADING).bold().h(HAlign::Center)
            .v(VAlign::CapTop).draw(p, Rect::new(0.0, 200.0, w, 0.0));
        let line_ink = match self.notice {
            Notice::Wrong | Notice::Mismatch | Notice::Failed | Notice::Wait(_) => theme::DANGER,
            _ => theme::TEXT_SECONDARY,
        };
        Label::new(self.line.as_ptr(), theme::size::BODY, line_ink).h(HAlign::Center)
            .v(VAlign::CapTop).draw(p, Rect::new(0.0, 268.0, w, 0.0));
        // One dot per digit: filled for each one typed.
        const DOT: f32 = 26.0;
        const DOT_GAP: f32 = 34.0;
        let dots_w = PIN_LENGTH as f32 * DOT + (PIN_LENGTH - 1) as f32 * DOT_GAP;
        for i in 0..PIN_LENGTH {
            let r = Rect::new((w - dots_w) * 0.5 + i as f32 * (DOT + DOT_GAP), 330.0, DOT, DOT);
            if i < self.typed.len() {
                p.rrect(r, DOT * 0.5, DOT * 0.5, theme::TEXT_PRIMARY);
            } else {
                p.rring(r, DOT * 0.5, 2.5, theme::TEXT_SECONDARY);
            }
        }
        // The keypad, dimmed while it takes no digits.
        let pad = if self.blocked() { p.alpha(0.45) } else { p };
        const DIGITS: [&std::ffi::CStr; 10] = [c"0", c"1", c"2", c"3", c"4", c"5", c"6", c"7", c"8", c"9"];
        for i in 0..CELLS {
            let r = key_rect(i);
            // While the keypad takes no digits, its cursor is drawn but not lifted.
            let focused = i == self.focus;
            let lifted = focused && !self.blocked();
            let (face, ink) = if focused {
                (theme::ACCENT, theme::ACCENT_INK)
            } else {
                ([1.0, 1.0, 1.0, 0.08], theme::TEXT_PRIMARY)
            };
            match cell(i) {
                Cell::Empty => continue,
                Cell::Digit(d) => {
                    if lifted { pad.focus_shadow(r, 20.0, 1.0); }
                    pad.rrect(r, 20.0, 20.0, face);
                    Label::new(DIGITS[usize::from(d)].as_ptr(), theme::size::DISPLAY, ink).bold().h(HAlign::Center)
                        .draw(pad, r);
                }
                Cell::Erase => {
                    if lifted { pad.focus_shadow(r, 20.0, 1.0); }
                    pad.rrect(r, 20.0, 20.0, face);
                    let icon = 44.0;
                    crate::ui::icons::draw(pad, crate::ui::icons::Icon::Backspace,
                        Rect::new(r.x + (r.w - icon) * 0.5, r.y + (r.h - icon) * 0.5, icon, icon), ink);
                }
            }
        }
    }
}

impl<H: crate::screens::registry::AppLike> Machine<H> for PinPadScreen {
    type Ev = crate::ui::screen::ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        use crate::ui::screen::ScreenEvent;
        match ev {
            ScreenEvent::Tick(t) => {
                if self.tick(t.ms) {
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                if self.done {
                    fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                }
                Handled::Yes
            }
            ScreenEvent::Input(input) => {
                let changed = match &input.kind {
                    InputKind::Key { key, sym, wcode, edge, .. } if *edge != Edge::Up => {
                        let press = *edge == Edge::Down;
                        if let Some(d) = digit_of(*sym) {
                            press && self.digit(d)
                        } else {
                            // Directions repeat while held; OK and BACK act once per press.
                            let before = self.focus;
                            match consts::classify_input(*key, *sym, *wcode) {
                                AppKey::Up => { self.focus = neighbour(self.focus, 0, -1); self.focus != before }
                                AppKey::Down => { self.focus = neighbour(self.focus, 0, 1); self.focus != before }
                                AppKey::Left { .. } => { self.focus = neighbour(self.focus, -1, 0); self.focus != before }
                                AppKey::Right { .. } => { self.focus = neighbour(self.focus, 1, 0); self.focus != before }
                                AppKey::Ok if press => self.press(self.focus),
                                AppKey::Back if press => self.back(fx),
                                _ => false,
                            }
                        }
                    }
                    InputKind::Pointer { x, y, .. } => match hit(*x, *y) {
                        Some(i) if i != self.focus => { self.focus = i; true }
                        _ => false,
                    },
                    InputKind::Click { x, y, .. } => match hit(*x, *y) {
                        Some(i) => { self.focus = i; self.press(i); true }
                        None => false,
                    },
                    _ => false,
                };
                if changed {
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                // Modal: nothing reaches the page underneath.
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

/// No engine-focusable element: the keypad keeps its own cursor (`focus`), moved by its `step`.
impl<H: crate::screens::registry::AppLike> crate::ui::screen::Focusable<H> for PinPadScreen {
    fn groups(&self, _cx: &Cx<'_, H>, _out: &mut Vec<crate::ui::screen::GroupSpec>) {}
    fn group_of(&self, _key: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> { None }
    fn neighbour(&self, _key: FocusKey<u32>, _dir: crate::ui::screen::Dir, _cx: &Cx<'_, H>) -> crate::ui::screen::Step<u32> {
        crate::ui::screen::Step::Edge
    }
    fn place(&self, _key: &u32, _cx: &Cx<'_, H>, _at: crate::ui::screen::At) -> Option<crate::ui::screen::Placed> { None }
    fn reconcile(&self, want: FocusKey<u32>, _cx: &Cx<'_, H>) -> FocusKey<u32> { want }
    fn seat(&self, _g: GroupId, _from: crate::ui::screen::Placed, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem: 0 }
    }
}

impl LogicalState for PinPadScreen {
    fn write(&self, c: &mut Canon) {
        let notice = match self.notice {
            Notice::None => 0, Notice::Hint => 1, Notice::Wrong => 2, Notice::Mismatch => 3, Notice::Failed => 4, Notice::Wait(_) => 5,
        };
        c.u8(self.arg.purpose as u8).u8(self.stage as u8).u32(self.typed.len() as u32).u32(self.focus as u32)
            .u8(notice).bool(self.pending.is_some());
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("pin-pad {:?} {:?} typed={} focus={} notice={:?} busy={}",
            self.arg.purpose, self.stage, self.typed.len(), self.focus, self.notice, self.pending.is_some()));
    }
}

impl<H: crate::screens::registry::AppLike> crate::ui::screen::Screen<H> for PinPadScreen {
    fn name(&self) -> &'static str { "pin_pad" }
    fn state(&self) -> &dyn LogicalState { self }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<std::borrow::Cow<'_, str>> { None }
    fn prepare(&mut self, _b: &mut crate::ui::frame::Budget, _cx: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut crate::ui::screen::DrawFrame<'_, '_, H>) {
        // A surface is never part of a blur source (`person_bio`'s draw says why).
        if nj_gfx::gfx::blur_source_pass() {
            return;
        }
        self.paint(f.painter);
    }
    fn render(&self) -> crate::ui::screen::RenderStrategy { crate::ui::screen::RenderStrategy::Page }
    fn focus_source(&self) -> crate::ui::screen::FocusSource { crate::ui::screen::FocusSource::Engine }
    fn hit_source(&self) -> crate::ui::screen::HitSource { crate::ui::screen::HitSource::Engine }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(purpose: PinPurpose) -> PinPadScreen {
        PinPadScreen::new(EntryId(1), PinPadArg { purpose })
    }

    /// Type `digits` and let the submit beat pass.
    fn type_pin(s: &mut PinPadScreen, digits: &str) {
        for d in digits.bytes() {
            assert!(s.digit(d - b'0'), "digit {d} taken");
        }
        let at = s.now + SUBMIT_DELAY_MS;
        s.tick(at);
    }

    #[test]
    fn the_keypad_moves_around_its_empty_cell() {
        assert_eq!(neighbour(4, 0, -1), 1);
        assert_eq!(neighbour(1, 0, -1), 1, "the top edge holds");
        assert_eq!(neighbour(7, 0, 1), 10, "8 goes down to 0");
        assert_eq!(neighbour(10, 1, 0), 10, "nothing right of 0");
        assert_eq!(neighbour(8, 0, 1), 8, "9 has nothing below it");
        assert_eq!(neighbour(9, 1, 0), 10, "erase, then 0");
        assert_eq!(cell(10), Cell::Digit(0));
        assert_eq!(cell(11), Cell::Empty);
    }

    #[test]
    fn a_click_finds_its_key_and_the_gaps_find_nothing() {
        let r = key_rect(4);
        assert_eq!(hit(r.x + 1.0, r.y + 1.0), Some(4));
        assert_eq!(hit(r.x + r.w + KEY_GAP * 0.5, r.y + 1.0), None, "between two keys");
        let empty = key_rect(11);
        assert_eq!(hit(empty.x + 5.0, empty.y + 5.0), None, "the empty cell is no key");
    }

    #[test]
    fn number_keys_type_their_digits() {
        assert_eq!(digit_of(0x30), Some(0));
        assert_eq!(digit_of(0x39), Some(9));
        assert_eq!(digit_of(0x4000_0059), Some(1));
        assert_eq!(digit_of(0x4000_0062), Some(0));
        assert_eq!(digit_of(0x41), None);
    }

    #[test]
    fn four_digits_fill_the_pin_and_back_takes_one_away() {
        let mut s = pad(PinPurpose::Set);
        assert!(s.digit(1) && s.digit(2));
        assert!(s.erase());
        assert_eq!(s.typed, "1");
        assert!(s.digit(3) && s.digit(4) && s.digit(5));
        assert!(!s.digit(6), "no fifth digit");
        assert!(!s.erase(), "a full PIN is on its way");
        assert!(s.blocked());
    }

    #[test]
    fn setting_a_pin_asks_twice_and_a_mismatch_starts_again() {
        let mut s = pad(PinPurpose::Set);
        assert_eq!(s.stage, Stage::New);
        type_pin(&mut s, "1234");
        assert_eq!(s.stage, Stage::Repeat);
        assert_eq!(s.title.to_str().unwrap(), msg::settings_pin_lock_pad_repeat());
        type_pin(&mut s, "4321");
        assert_eq!(s.stage, Stage::New);
        assert_eq!(s.notice, Notice::Mismatch);
        assert!(s.first.is_empty(), "the mismatched PIN is forgotten");
    }

    #[test]
    fn a_wrong_pin_counts_and_the_fifth_starts_the_wait() {
        let _guard = nj_base::testlock::serial();
        pin_lock::reset_for_test();
        let mut s = pad(PinPurpose::Unlock);
        for _ in 1..pin_lock::MAX_TRIES {
            s.verified(false);
            assert_eq!(s.notice, Notice::Wrong);
        }
        s.verified(false);
        assert_eq!(s.notice, Notice::Wait(30));
        assert!(s.blocked() && !s.digit(1), "no digits during the wait");
        s.tick(s.now + pin_lock::WAIT_MS - 1500);
        assert_eq!(s.notice, Notice::Wait(2));
        s.tick(s.now + 1500);
        assert_eq!(s.notice, Notice::None);
        assert!(s.digit(1));
        pin_lock::reset_for_test();
    }

    #[test]
    fn the_right_pin_unlocks_or_goes_on_to_the_next_step() {
        let _guard = nj_base::testlock::serial();
        pin_lock::reset_for_test();
        pin_lock::restore_at_launch(true);
        let mut s = pad(PinPurpose::Unlock);
        s.verified(true);
        assert!(s.done && !pin_lock::is_locked());
        let mut s = pad(PinPurpose::Change);
        assert_eq!(s.stage, Stage::Current);
        s.verified(true);
        assert_eq!((s.stage, s.notice, s.done), (Stage::New, Notice::Hint, false));
        pin_lock::reset_for_test();
    }

    #[test]
    fn a_failed_save_says_so_and_asks_for_the_new_pin_again() {
        let mut s = pad(PinPurpose::Change);
        s.stage = Stage::Repeat;
        s.first = "1111".into();
        s.saved(false);
        assert_eq!((s.stage, s.notice, s.done), (Stage::New, Notice::Failed, false));
        s.saved(true);
        assert!(s.done);
    }
}
