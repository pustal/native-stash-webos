//! **The PIN lock**: a 4-digit PIN asked for when the app opens and when it comes back from the
//! background, so children or guests cannot open the library. Ported from Stash for webOS.
//!
//! What it is and is not: it keeps the app closed to somebody at the television. It is not
//! encryption, and the library's data is not locked by it; anyone with Developer Mode access to the
//! TV can delete the app's settings (or reinstall the app, which is also the way out for somebody
//! who forgot the PIN).
//!
//! The PIN itself is never kept. The session stores a [`PinVerifier`] (PBKDF2 over a random salt,
//! the verifier Plex Home profile PINs already used), install-wide like every preference
//! (`catalog::session::Session::app_lock`). Checking a PIN runs that key derivation, which takes a
//! noticeable fraction of a second on a television's CPU, so [`verify`] and [`save`] are blocking
//! calls for a worker thread, never for the frame.
//!
//! This module also holds the lock's in-memory state, which the loop and the keypad
//! (`screens::pin_pad`) share:
//!
//! * whether a PIN is set ([`is_set`], cached from the session, so the frame never reads a file);
//! * whether the app is locked now ([`is_locked`]): set at launch and on every trip to the
//!   background while a PIN is set, cleared by the right PIN;
//! * the wrong-PIN count and the wait after [`MAX_TRIES`] of them ([`note_wrong`], [`wait_left_ms`]),
//!   kept here rather than in the keypad so that closing and reopening it does not reset them.
//!
//! Times are milliseconds of the app's frame clock (`Tick::ms`), which the keypad passes in.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use crate::catalog::session::PinVerifier;

/// How many digits a PIN has.
pub(crate) const PIN_LENGTH: usize = 4;
/// Wrong PINs in a row before the keypad makes the viewer wait.
pub(crate) const MAX_TRIES: u32 = 5;
/// How long that wait is, in milliseconds.
pub(crate) const WAIT_MS: u32 = 30_000;

/// A PIN is set (mirrors `Session::app_lock().is_some()`).
static SET: AtomicBool = AtomicBool::new(false);
/// The app is locked until the right PIN is typed.
static LOCKED: AtomicBool = AtomicBool::new(false);

/// The wrong-PIN count and the wait it can start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tries {
    /// Wrong PINs since the last right one (or the last wait).
    wrong: u32,
    /// When the current wait started, on the frame clock; `None` when there is none.
    wait_from: Option<u32>,
}

static TRIES: Mutex<Tries> = Mutex::new(Tries { wrong: 0, wait_from: None });

fn tries() -> std::sync::MutexGuard<'static, Tries> {
    TRIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Take the saved state at launch: remember whether a PIN is set, and lock the app if one is.
pub(crate) fn restore_at_launch(set: bool) {
    SET.store(set, Ordering::Relaxed);
    LOCKED.store(set, Ordering::Relaxed);
}

/// Re-read whether a PIN is set after a sign-in replaced the session in place. It does not lock:
/// whoever just signed in is at the television.
pub(crate) fn restore(set: bool) {
    SET.store(set, Ordering::Relaxed);
    if !set {
        LOCKED.store(false, Ordering::Relaxed);
    }
}

/// A PIN is set.
pub(crate) fn is_set() -> bool {
    SET.load(Ordering::Relaxed)
}

/// The app is locked: the keypad must cover it until the right PIN is typed.
pub(crate) fn is_locked() -> bool {
    LOCKED.load(Ordering::Relaxed) && is_set()
}

/// Lock the app (nothing happens while no PIN is set). The loop calls this when the app goes to
/// the background.
pub(crate) fn lock() {
    if is_set() {
        LOCKED.store(true, Ordering::Relaxed);
    }
}

/// The right PIN was typed: unlock, and forget the wrong ones before it.
pub(crate) fn unlock() {
    LOCKED.store(false, Ordering::Relaxed);
    *tries() = Tries::default();
}

/// Count a wrong PIN typed at `now`. `true` when it was the [`MAX_TRIES`]th, which starts the wait.
pub(crate) fn note_wrong(now: u32) -> bool {
    let mut t = tries();
    t.wrong += 1;
    if t.wrong >= MAX_TRIES {
        *t = Tries { wrong: 0, wait_from: Some(now) };
        return true;
    }
    false
}

/// How much of the wait is left at `now`, in milliseconds; 0 when the keypad takes digits.
pub(crate) fn wait_left_ms(now: u32) -> u32 {
    let mut t = tries();
    let Some(from) = t.wait_from else { return 0 };
    let gone = now.wrapping_sub(from);
    if gone >= WAIT_MS {
        t.wait_from = None;
        return 0;
    }
    WAIT_MS - gone
}

/// Does `pin` match the saved PIN? `false` when none is saved. **Blocking** (PBKDF2): call it on
/// a worker thread.
pub(crate) fn verify(pin: &str) -> bool {
    crate::catalog::session::peek().app_lock().is_some_and(|lock| lock.verify(pin))
}

/// Save `pin` as the PIN, or turn the lock off with `None`. `true` when the change reached
/// storage, and only then does [`is_set`] follow it. **Blocking** (PBKDF2 and the session write):
/// call it on a worker thread.
pub(crate) fn save(pin: Option<&str>) -> bool {
    debug_assert!(pin.is_none_or(is_well_formed), "the keypad only hands over whole PINs");
    let lock = pin.map(PinVerifier::new);
    let saved = crate::catalog::session::update_with_outcome(|s| Some(s.with_app_lock(lock)))
        .is_some_and(|write| matches!(write.classify(),
            crate::catalog::session::async_persistence::CompletionOutcome::Durable(_)));
    if saved {
        SET.store(pin.is_some(), Ordering::Relaxed);
        // Whoever set or removed the PIN is at the television: the app stays open.
        LOCKED.store(false, Ordering::Relaxed);
        nj_machine::idle::invalidate();
    }
    saved
}

/// A PIN is exactly [`PIN_LENGTH`] ASCII digits.
pub(crate) fn is_well_formed(pin: &str) -> bool {
    pin.len() == PIN_LENGTH && pin.bytes().all(|b| b.is_ascii_digit())
}

/// Tests only: reset every piece of state.
#[cfg(test)]
pub(crate) fn reset_for_test() {
    SET.store(false, Ordering::Relaxed);
    LOCKED.store(false, Ordering::Relaxed);
    *tries() = Tries::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_needs_a_pin_and_the_right_pin_opens_it() {
        let _guard = nj_base::testlock::serial();
        reset_for_test();
        lock();
        assert!(!is_locked(), "no PIN, no lock");
        restore_at_launch(true);
        assert!(is_set() && is_locked(), "a PIN locks the app at launch");
        unlock();
        assert!(!is_locked());
        lock();
        assert!(is_locked(), "going to the background locks it again");
        restore(true);
        assert!(is_locked(), "a sign-in does not unlock it");
        restore(false);
        assert!(!is_locked(), "…but losing the PIN does");
        reset_for_test();
    }

    #[test]
    fn five_wrong_pins_start_a_thirty_second_wait() {
        let _guard = nj_base::testlock::serial();
        reset_for_test();
        for i in 1..MAX_TRIES {
            assert!(!note_wrong(i * 100), "try {i} only counts");
            assert_eq!(wait_left_ms(i * 100), 0);
        }
        assert!(note_wrong(1_000), "the fifth starts the wait");
        assert_eq!(wait_left_ms(1_000), WAIT_MS);
        assert_eq!(wait_left_ms(1_000 + WAIT_MS - 1), 1);
        assert_eq!(wait_left_ms(1_000 + WAIT_MS), 0, "and it ends");
        assert!(!note_wrong(50_000), "the count starts again after the wait");
        unlock();
        assert_eq!(*tries(), Tries::default(), "the right PIN forgets the wrong ones");
        reset_for_test();
    }

    #[test]
    fn the_wait_survives_the_frame_clock_wrapping() {
        let _guard = nj_base::testlock::serial();
        reset_for_test();
        let near_end = u32::MAX - 10;
        for _ in 0..MAX_TRIES {
            note_wrong(near_end);
        }
        assert_eq!(wait_left_ms(near_end.wrapping_add(20)), WAIT_MS - 20);
        reset_for_test();
    }

    #[test]
    fn a_pin_is_four_digits() {
        assert!(is_well_formed("0000") && is_well_formed("2580"));
        for bad in ["", "123", "12345", "12a4", "１２３４"] {
            assert!(!is_well_formed(bad), "{bad:?}");
        }
    }
}
