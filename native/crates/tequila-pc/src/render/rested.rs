//! Pictures the engine drew into once and has not touched for long go back to the card when its memory runs short.
//!
//! The engine makes the pictures it only needs within a frame in one stretch of addresses, where they lie over one another
//! ([`crate::system::memory::in_pool`]). Here each has memory of its own, from its first use to the end of the session: what a street, an effect or a
//! resolution needed once stays for good. Such a picture is taken away after [`REST`] frames of play in which nobody asked for it; its slots show
//! nothing then. Who draws into it again gets a new one, and the slots show that ([`super::views::Views::born`]). One that came back rests twice as
//! long before it goes again.
//!
//! After FarelX's tequila#161, from Prosecco 6.5.0 (GPL-3.0-or-later), made anew for the texture books of 0.8.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::fast::Map;

/// Frames of play a picture rests before it may go: eight seconds at 30 a second.
pub(super) const REST: u64 = 240;
/// A smaller one is not worth it.
pub(super) const LEAST: u64 = 1 << 20;
/// So often it is looked whether one may go.
const EVERY: u64 = 30;
/// So much goes at one look, and when memory is short.
const AT_ONCE: [u64; 2] = [128 << 20, 256 << 20];
/// Texture numbers share this many marks. (Two with one mark: the one nobody wants stays as long as the other.)
const MARKS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    /// From 85 % of the card's room on.
    Short,
    Always,
}

impl Mode {
    /// `LARP_COLD_TARGETS`: `1` when memory runs short, `always`, `0` never.
    fn named(word: Option<&str>) -> Self {
        match word.map(|w| w.trim().to_ascii_lowercase()).as_deref() {
            Some("1" | "on" | "auto" | "true" | "yes") => Mode::Short,
            Some("always") => Mode::Always,
            _ => Mode::Off,
        }
    }

    pub(super) fn now() -> Self {
        static MODE: OnceLock<Mode> = OnceLock::new();
        *MODE.get_or_init(|| Mode::named(std::env::var("LARP_COLD_TARGETS").ok().as_deref()))
    }
}

/// How much may go now, with `used` bytes of `room`; none: nothing need go.
pub(super) fn may_go(mode: Mode, used: u64, room: u64, short: bool) -> Option<u64> {
    let over = used.saturating_sub(room / 100 * 85);
    match mode {
        Mode::Off => None,
        Mode::Always => Some(AT_ONCE[1]),
        Mode::Short if room == 0 || over == 0 && !short => None,
        Mode::Short => Some(over.clamp(LEAST, AT_ONCE[usize::from(short)])),
    }
}

/// When each picture was last asked for.
pub(super) struct Idle {
    pub(super) mode: Mode,
    /// Frames of play so far. (Not of menus and loading screens: nothing of the world is asked for there.)
    played: AtomicU64,
    marks: Box<[AtomicU64]>,
    /// Pictures that went, by their object: whether it is gone now, and how often it came back.
    went: Mutex<Map<usize, (bool, u32)>>,
    pub(super) gone: AtomicU64,
    pub(super) gone_bytes: AtomicU64,
    pub(super) back: AtomicU64,
}

impl Idle {
    pub(super) fn new(mode: Mode) -> Self {
        Self {
            mode,
            played: AtomicU64::new(1),
            marks: if mode == Mode::Off { Box::default() } else { (0..MARKS).map(|_| AtomicU64::new(1)).collect() },
            went: Mutex::default(),
            gone: AtomicU64::new(0),
            gone_bytes: AtomicU64::new(0),
            back: AtomicU64::new(0),
        }
    }

    /// Somebody asked for picture `id`. (Every draw does, on many threads: it is written once a frame.)
    #[inline]
    pub(super) fn asked(&self, id: u32) {
        if let Some(mark) = self.marks.get(id as usize % MARKS) {
            let now = self.played.load(Relaxed);
            if mark.load(Relaxed) != now {
                mark.store(now, Relaxed);
            }
        }
    }

    /// A frame ended. Whether it is time to look.
    pub(super) fn frame(&self, play: bool) -> bool {
        play && (self.played.fetch_add(1, Relaxed) + 1).is_multiple_of(EVERY) && self.mode != Mode::Off
    }

    /// The object's picture `id` has rested for long enough.
    pub(super) fn rested(&self, object: usize, id: u32) -> bool {
        let Some(mark) = self.marks.get(id as usize % MARKS) else { return false };
        let back = self.went().get(&object).map_or(0, |&(_, n)| n);
        self.played.load(Relaxed).saturating_sub(mark.load(Relaxed)) >= REST << back.min(4)
    }

    pub(super) fn takes(&self, object: usize, bytes: u64) {
        self.went().entry(object).or_insert((false, 0)).0 = true;
        self.gone.fetch_add(1, Relaxed);
        self.gone_bytes.fetch_add(bytes, Relaxed);
    }

    /// A picture was made for the object.
    pub(super) fn made(&self, object: usize, id: u32) {
        self.asked(id);
        if self.mode != Mode::Off && let Some(of) = self.went().get_mut(&object) && std::mem::take(&mut of.0) {
            of.1 += 1;
            self.back.fetch_add(1, Relaxed);
        }
    }

    /// The engine gave the object up.
    pub(super) fn forget(&self, object: usize) {
        if self.mode != Mode::Off {
            self.went().remove(&object);
        }
    }

    fn went(&self) -> std::sync::MutexGuard<'_, Map<usize, (bool, u32)>> {
        self.went.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_off_unless_asked_for_and_goes_by_the_cards_memory() {
        assert_eq!([None, Some(""), Some("0"), Some("off"), Some("what")].map(Mode::named), [Mode::Off; 5]);
        assert_eq!([Some("1"), Some(" AUTO "), Some("always")].map(Mode::named), [Mode::Short, Mode::Short, Mode::Always]);
        const G: u64 = 1 << 30;
        assert_eq!(may_go(Mode::Off, 6 * G, 5 * G, true), None);
        assert_eq!((may_go(Mode::Short, 4 * G, 5 * G, false), may_go(Mode::Short, 4 * G, 0, true)), (None, None));
        assert_eq!(may_go(Mode::Short, 5 * G, 5 * G, false), Some(AT_ONCE[0]));
        assert_eq!(may_go(Mode::Short, 5 * G, 5 * G, true), Some(AT_ONCE[1]));
        assert_eq!(may_go(Mode::Short, 4 * G, 5 * G, true), Some(LEAST));
        assert_eq!(may_go(Mode::Always, 0, 5 * G, false), Some(AT_ONCE[1]));
    }

    #[test]
    fn only_frames_of_play_count_and_one_that_came_back_rests_longer() {
        let idle = Idle::new(Mode::Short);
        idle.asked(7);
        assert!((0..10 * REST).all(|_| !idle.frame(false)) && !idle.rested(0x10, 7));
        let looks = (0..REST - 1).filter(|_| idle.frame(true)).count() as u64;
        assert!(looks == REST / EVERY || looks == REST / EVERY - 1);
        assert!(!idle.rested(0x10, 7));
        idle.frame(true);
        assert!(idle.rested(0x10, 7));
        idle.asked(7);
        assert!(!idle.rested(0x10, 7));
        idle.takes(0x10, 5);
        idle.made(0x10, 8);
        idle.made(0x10, 8);
        assert_eq!(idle.back.load(Relaxed), 1, "once gone, once back");
        (0..REST).for_each(|_| _ = idle.frame(true));
        assert!(!idle.rested(0x10, 8) && idle.rested(0x20, 8));
        (0..REST).for_each(|_| _ = idle.frame(true));
        assert!(idle.rested(0x10, 8));
        idle.forget(0x10);
        assert!(idle.went().is_empty());
        // Off, it keeps nothing.
        let off = Idle::new(Mode::Off);
        off.asked(7);
        assert!((0..2 * REST).all(|_| !off.frame(true)) && !off.rested(0x10, 7) && off.marks.is_empty());
    }
}
