// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_swkbd.c.
//! The inline keyboards a game keeps (`nn::swkbd::InlineKeyboard`, `host_os/swkbd.rs`): what `Appear`, `Disappear` and the other
//! calls leave for the next `Calc`, and what that `Calc` does. The lock, the setters, the per-game word guard, the box the
//! player types into, the calls into the game and the log are there too.
//!
//! On hardware a resident applet draws the keyboard and `Calc` collects its results. The host has no such applet: `Appear`
//! arms one request, and a `Calc` after it asks for the text and hands it to the game's callbacks.
//!
//! The first `Calc` after `Appear` never asks: the keyboard answers `Appear` with a changed-string callback that holds the text it
//! starts from, and is seen shown once. GRID Autosport drops that first callback, so without it the typed name was the one dropped
//! (after upstream nxnative e32990aeac, MIT).
//!
//! `Calc` returns the keyboard's state as Monster Hunter Rise reads it (main+0x6fb3e6c: an entered name is finished only when
//! 1 follows a value that is not 0): 0 until initialization has finished, 1 ready or hidden, 3 shown.

use std::ffi::{c_char, c_void};
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};

use crate::swkbd::{pn_hz_swkbd_utf8, pn_hz_swkbd_utf16};

/// The keyboards a game can have at once.
pub const PN_IKB_MAX: usize = 4;
/// The most UTF-16 units of a text.
const TEXT_UNITS: usize = 500;

/// The `Calc`s from `Appear` to the text, at least and at most.
const DELAY: (i32, i32) = (2, 120);

const READY: i32 = 1;
const SHOWN: i32 = 3;

/// The argument of the changed-string and enter callbacks, as the game reads it (Monster Hunter Rise main+0x6fb3910 and
/// main+0x6fb3afc): the text inline, then its length; the changed-string one adds three cursor positions.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnIkbText {
    pub str: [u16; 502],
    pub length: i32,
    pub dic_start: i32,
    pub dic_end: i32,
    pub cursor: i32,
}

/// The same for the UTF-8 callbacks (ChangedStringArgUtf8, DecidedEnterArgUtf8).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnIkbTextUtf8 {
    pub str: [c_char; 2004],
    pub length: i32,
    pub dic_start: i32,
    pub dic_end: i32,
    pub cursor: i32,
}

const _: () = {
    assert!(offset_of!(PnIkbText, length) == 0x3ec && offset_of!(PnIkbText, cursor) == 0x3f8);
    assert!(
        offset_of!(PnIkbTextUtf8, length) == 0x7d4 && offset_of!(PnIkbTextUtf8, cursor) == 0x7e0
    );
};

/// A callback of the game's without an argument, one with a text, and one with a text in UTF-8.
pub type PnIkbCall = Option<unsafe extern "C" fn()>;
pub type PnIkbTextCall = Option<unsafe extern "C" fn(*const PnIkbText)>;
pub type PnIkbTextUtf8Call = Option<unsafe extern "C" fn(*const PnIkbTextUtf8)>;

/// A keyboard: zeros are a free place.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnIkb {
    /// The game's object.
    pub kb: *const c_void,
    pub cancel: PnIkbCall,
    /// Called once `Initialize`, `UnsetUserWordInfo` and `Disappear` have finished, from the next `Calc`.
    pub fin_init: PnIkbCall,
    pub released: PnIkbCall,
    pub finished: PnIkbCall,
    pub enter: PnIkbTextCall,
    pub changed: PnIkbTextCall,
    pub enter_u8: PnIkbTextUtf8Call,
    pub changed_u8: PnIkbTextUtf8Call,
    /// The `Calc`s until the text is asked for, the one that asks included; 0: nothing to ask.
    pub pending: i32,
    pub fin_init_due: i32,
    pub released_due: i32,
    pub finished_due: i32,
    pub has_words: i32,
    pub utf8_mode: i32,
    /// The most characters of the text; 0: no limit of the game's.
    pub max_len: i32,
    pub state: i32,
    /// `Appear` is not answered yet.
    pub answer_due: i32,
    /// The text the keyboard starts from (`SetInputText`), up to its 0.
    pub start: [u16; 502],
}

/// What a `Calc` does: the calls that are due, in this order, then the text if it is asked for.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnIkbCalc {
    pub fin_init: PnIkbCall,
    pub released: PnIkbCall,
    pub finished: PnIkbCall,
    /// `Appear` is answered now: `start` goes to the changed-string callback. Never in the `Calc` that asks.
    pub answer: bool,
    /// Whether the request is answered now, and whether the game takes a text at all (else it is cancelled).
    pub ask: bool,
    pub takes_text: bool,
    /// The text goes to the UTF-8 callbacks, not to the others: never to both.
    pub utf8: bool,
    pub max_len: i32,
    pub cancel: PnIkbCall,
    pub enter: PnIkbTextCall,
    pub changed: PnIkbTextCall,
    pub enter_u8: PnIkbTextUtf8Call,
    pub changed_u8: PnIkbTextUtf8Call,
    /// The text the keyboard starts from, in UTF-8: for the answer and for the player's box.
    pub start: [c_char; 1504],
}

/// [`pn_hz_ikb_profile`]
static APPEAR_DELAY: AtomicI32 = AtomicI32::new(0);
static WORD_GUARD: AtomicBool = AtomicBool::new(false);

/// What the game's profile says of its inline keyboards, before the game runs: `ikb_appear_delay`, the `Calc`s from `Appear` to the
/// text, and `ikb_word_guard`, whether the released callback comes only after words were set.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_ikb_profile(appear_delay: i32, word_guard: i32) {
    APPEAR_DELAY.store(appear_delay, Relaxed);
    WORD_GUARD.store(word_guard != 0, Relaxed);
}

/// The two of [`pn_hz_ikb_profile`].
pub fn inline_keyboard_profile() -> (i32, bool) {
    (APPEAR_DELAY.load(Relaxed), WORD_GUARD.load(Relaxed))
}

impl PnIkb {
    pub const FREE: Self = Self {
        kb: std::ptr::null(),
        cancel: None,
        fin_init: None,
        released: None,
        finished: None,
        enter: None,
        changed: None,
        enter_u8: None,
        changed_u8: None,
        pending: 0,
        fin_init_due: 0,
        released_due: 0,
        finished_due: 0,
        has_words: 0,
        utf8_mode: 0,
        max_len: 0,
        state: 0,
        answer_due: 0,
        start: [0; 502],
    };

    fn calc(&mut self) -> PnIkbCalc {
        let mut calc = PnIkbCalc::NOTHING;
        if self.fin_init_due != 0 {
            if self.state == 0 {
                self.state = READY;
            }
            // without a callback it stays due: the game may set one later
            if self.fin_init.is_some() {
                self.fin_init_due = 0;
                calc.fin_init = self.fin_init;
            }
        }
        if self.released_due != 0 && self.released.is_some() {
            self.released_due = 0;
            calc.released = self.released;
        }
        if self.finished_due != 0 {
            self.finished_due = 0;
            calc.finished = self.finished;
        }
        if self.answer_due != 0 {
            self.answer_due = 0;
            calc.answer = true;
            self.text_calls(&mut calc);
        }
        if self.pending > 1 {
            self.pending -= 1;
        } else if self.pending == 1 {
            self.pending = 0;
            calc.ask = true;
            calc.takes_text = self.enter.is_some() || self.enter_u8.is_some();
            calc.cancel = self.cancel;
            self.text_calls(&mut calc);
            self.start[0] = 0;
        }
        calc
    }

    /// Whom a text goes to, and the one the keyboard starts from.
    fn text_calls(&self, calc: &mut PnIkbCalc) {
        let utf16 = self.enter.is_some() || self.changed.is_some();
        let utf8 = self.enter_u8.is_some() || self.changed_u8.is_some();
        calc.utf8 = utf8 && (self.utf8_mode != 0 || !utf16);
        calc.max_len = self.max_len;
        calc.enter = self.enter;
        calc.changed = self.changed;
        calc.enter_u8 = self.enter_u8;
        calc.changed_u8 = self.changed_u8;
        let (to, room) = (calc.start.as_mut_ptr(), calc.start.len());
        // SAFETY: both arrays are whole, and 500 units take 1500 bytes at most.
        unsafe { pn_hz_swkbd_utf8(self.start.as_ptr(), TEXT_UNITS, to, room) };
    }
}

impl PnIkbCalc {
    const NOTHING: Self = Self {
        fin_init: None,
        released: None,
        finished: None,
        answer: false,
        ask: false,
        takes_text: false,
        utf8: false,
        max_len: 0,
        cancel: None,
        enter: None,
        changed: None,
        enter_u8: None,
        changed_u8: None,
        start: [0; 1504],
    };
}

/// The place of `kb`, or a free one that is `kb`'s from now on.
fn place(all: &mut [PnIkb; PN_IKB_MAX], kb: *const c_void) -> Option<usize> {
    if let Some(i) = all.iter().position(|k| k.kb == kb) {
        return Some(i);
    }
    let i = all.iter().position(|k| k.kb.is_null())?;
    all[i].kb = kb;
    Some(i)
}

/// The place of `kb` in the table, given to it if it has none; -1 when the table is full.
///
/// # Safety
/// `all` is the table, `PN_IKB_MAX` keyboards, and nothing else uses it meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_place(all: *mut PnIkb, kb: *const c_void) -> i32 {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    place(all, kb).map_or(-1, |i| i as i32)
}

/// `Initialize`: the finished-initialize callback is due and no text is set. The place, -1 when the table is full.
///
/// # Safety
/// As [`pn_hz_ikb_place`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_initialize(all: *mut PnIkb, kb: *const c_void) -> i32 {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    let i = place(all, kb);
    if let Some(i) = i {
        all[i].fin_init_due = 1;
        all[i].start[0] = 0;
    }
    i.map_or(-1, |i| i as i32)
}

/// `SetInputText`: the text the keyboard starts from. An `InputText` holds it inline, 500 units and a 0.
///
/// # Safety
/// As [`pn_hz_ikb_place`]; `text` is null or readable up to its 0 or 500 units.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_set_text(
    all: *mut PnIkb,
    kb: *const c_void,
    text: *const c_void,
) {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    let Some(i) = place(all, kb) else { return };
    let start = &mut all[i].start;
    *start = [0; 502];
    if text.is_null() {
        return;
    }
    for (n, to) in start[..TEXT_UNITS].iter_mut().enumerate() {
        // SAFETY: the caller's contract: no unit before this one was the 0.
        *to = unsafe { text.cast::<u16>().add(n).read_unaligned() };
        if *to == 0 {
            break;
        }
    }
}

/// `Finalize` and the destructor: the keyboard's place is free again.
///
/// # Safety
/// As [`pn_hz_ikb_place`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_finalize(all: *mut PnIkb, kb: *const c_void) {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    for k in all.iter_mut().filter(|k| k.kb == kb) {
        *k = PnIkb::FREE;
    }
}

/// `Appear`: the keyboard is shown, and the `delay`th `Calc` from now, the second at the earliest, asks for a text of at most
/// `max` characters (a limit that is not 1 to 500 is none). The first answers with the text the keyboard starts from.
///
/// # Safety
/// As [`pn_hz_ikb_place`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_appear(
    all: *mut PnIkb,
    kb: *const c_void,
    max: i32,
    delay: i32,
) {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    if let Some(i) = place(all, kb) {
        all[i].pending = delay.clamp(DELAY.0, DELAY.1);
        all[i].answer_due = 1;
        all[i].state = SHOWN;
        let limited = (1..=TEXT_UNITS as i32).contains(&max);
        all[i].max_len = if limited { max } else { 0 };
    }
}

/// `Disappear`: a request not yet answered is dropped, and the next `Calc` calls the finished callback.
///
/// # Safety
/// As [`pn_hz_ikb_place`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_disappear(all: *mut PnIkb, kb: *const c_void) {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    if let Some(i) = place(all, kb) {
        all[i].pending = 0;
        all[i].answer_due = 0;
        all[i].start[0] = 0;
        all[i].finished_due = 1;
        if all[i].state != 0 {
            all[i].state = READY;
        }
    }
}

/// `Calc`: takes what is due out of the keyboard. The caller makes the calls without its lock, since the game's callbacks call the
/// keyboard again.
///
/// # Safety
/// As [`pn_hz_ikb_place`]; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_calc(all: *mut PnIkb, kb: *const c_void, out: *mut PnIkbCalc) {
    // SAFETY: the caller's contract.
    unsafe {
        let all = &mut *all.cast::<[PnIkb; PN_IKB_MAX]>();
        out.write(place(all, kb).map_or(PnIkbCalc::NOTHING, |i| all[i].calc()));
    }
}

/// The keyboard closes once its text is decided or cancelled.
///
/// # Safety
/// As [`pn_hz_ikb_place`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_closed(all: *mut PnIkb, kb: *const c_void) {
    // SAFETY: the caller's contract.
    let all = unsafe { &mut *all.cast::<[PnIkb; PN_IKB_MAX]>() };
    if let Some(k) = all.iter_mut().find(|k| k.kb == kb) {
        k.state = READY;
    }
}

/// What `Calc` returns; 0 for a keyboard with no place.
///
/// # Safety
/// `all` is the table, `PN_IKB_MAX` keyboards, and nothing writes it meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_state(all: *const PnIkb, kb: *const c_void) -> i32 {
    // SAFETY: the caller's contract.
    let all = unsafe { &*all.cast::<[PnIkb; PN_IKB_MAX]>() };
    all.iter().find(|k| k.kb == kb).map_or(0, |k| k.state)
}

/// The callbacks' arguments for a typed text of at most `max` UTF-16 units (0 or less: 500), with the cursor at its end. The
/// length and the cursor count UTF-16 units in both.
///
/// # Safety
/// `typed` ends with a 0; `text` and `utf8` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ikb_text(
    typed: *const c_char,
    max: i32,
    text: *mut PnIkbText,
    utf8: *mut PnIkbTextUtf8,
) {
    // SAFETY: the caller's contract; zeros are a text.
    unsafe {
        text.write_bytes(0, 1);
        utf8.write_bytes(0, 1);
        let (text, utf8) = (&mut *text, &mut *utf8);
        let max = usize::try_from(max).ok().filter(|m| *m > 0);
        let max = max.unwrap_or(TEXT_UNITS);
        let n = pn_hz_swkbd_utf16(typed, max, text.str.as_mut_ptr(), text.str.len());
        pn_hz_swkbd_utf8(text.str.as_ptr(), n, utf8.str.as_mut_ptr(), utf8.str.len());
        (text.length, text.cursor) = (n as i32, n as i32);
        (utf8.length, utf8.cursor) = (n as i32, n as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::ptr::without_provenance;

    unsafe extern "C" fn call() {}
    unsafe extern "C" fn on_text(_: *const PnIkbText) {}
    unsafe extern "C" fn on_utf8(_: *const PnIkbTextUtf8) {}

    fn kb(n: usize) -> *const c_void {
        without_provenance(n * 16)
    }

    struct Table([PnIkb; PN_IKB_MAX]);

    impl Table {
        fn new() -> Self {
            Self([PnIkb::FREE; PN_IKB_MAX])
        }
        fn calc(&mut self, n: usize) -> PnIkbCalc {
            let mut out = PnIkbCalc::NOTHING;
            // SAFETY: the table and the result are the test's own.
            unsafe { pn_hz_ikb_calc(self.0.as_mut_ptr(), kb(n), &mut out) };
            out
        }
        fn appear(&mut self, n: usize, max: i32, delay: i32) {
            // SAFETY: as above.
            unsafe { pn_hz_ikb_appear(self.0.as_mut_ptr(), kb(n), max, delay) };
        }
        /// The `Calc` that asks after an `Appear` with no delay of its own.
        fn asked(&mut self, n: usize) -> PnIkbCalc {
            assert!(!self.calc(n).ask);
            self.calc(n)
        }
        fn set_text(&mut self, n: usize, text: &[u16]) {
            // SAFETY: as above; the text ends with a 0 or has 500 units.
            unsafe { pn_hz_ikb_set_text(self.0.as_mut_ptr(), kb(n), text.as_ptr().cast()) };
        }
        fn state(&self, n: usize) -> i32 {
            // SAFETY: as above.
            unsafe { pn_hz_ikb_state(self.0.as_ptr(), kb(n)) }
        }
        fn at(&mut self, n: usize) -> &mut PnIkb {
            let i = place(&mut self.0, kb(n)).unwrap();
            &mut self.0[i]
        }
    }

    #[test]
    fn four_keyboards_have_a_place_until_they_are_finalized() {
        let mut t = Table::new();
        for n in 1..=4 {
            assert_eq!(place(&mut t.0, kb(n)), Some(n - 1));
        }
        assert_eq!(place(&mut t.0, kb(2)), Some(1));
        assert_eq!(place(&mut t.0, kb(5)), None);
        t.appear(5, 0, 1);
        assert!(!t.calc(5).ask && t.state(5) == 0);
        t.at(2).state = SHOWN;
        // SAFETY: the table is the test's own.
        unsafe { pn_hz_ikb_finalize(t.0.as_mut_ptr(), kb(2)) };
        assert_eq!(place(&mut t.0, kb(5)), Some(1));
        assert_eq!(t.state(5), 0);
    }

    #[test]
    fn a_request_is_answered_once_after_its_delay() {
        let mut t = Table::new();
        t.at(1).enter = Some(on_text);
        t.appear(1, 12, 3);
        assert_eq!(t.state(1), SHOWN);
        assert!(!t.calc(1).ask && !t.calc(1).ask);
        let c = t.calc(1);
        assert!(c.ask && c.takes_text && !c.utf8 && c.max_len == 12);
        assert_eq!(t.state(1), SHOWN); // until the text is decided
        // SAFETY: the table is the test's own.
        unsafe { pn_hz_ikb_closed(t.0.as_mut_ptr(), kb(1)) };
        assert_eq!(t.state(1), READY);
        assert!(!t.calc(1).ask);
    }

    fn start(c: &PnIkbCalc) -> &CStr {
        // SAFETY: the text ends with a 0.
        unsafe { CStr::from_ptr(c.start.as_ptr()) }
    }

    #[test]
    fn appear_is_answered_once_with_the_starting_text() {
        let mut t = Table::new();
        t.at(1).changed = Some(on_text);
        t.set_text(1, &[0x43, 0xe9, 0, 0x7a]);
        t.appear(1, 0, 1);
        let c = t.calc(1);
        assert!(c.answer && !c.ask && c.changed.is_some());
        assert_eq!((start(&c), t.state(1)), (c"Cé", SHOWN));
        let c = t.calc(1);
        assert!(c.ask && !c.answer);
        assert_eq!(start(&c), c"Cé"); // what the player's box starts with
        t.appear(1, 0, 3);
        let c = t.calc(1);
        assert!(c.answer);
        assert_eq!(start(&c), c""); // the text went with the keyboard
        assert!(!t.calc(1).answer);
    }

    #[test]
    fn the_starting_text_goes_with_disappear_and_initialize() {
        let mut t = Table::new();
        t.set_text(1, &[0x41; 500]);
        t.appear(1, 0, 1);
        assert_eq!(start(&t.calc(1)).count_bytes(), 500);
        // SAFETY: the table is the test's own.
        unsafe { pn_hz_ikb_disappear(t.0.as_mut_ptr(), kb(1)) };
        t.appear(1, 0, 1);
        assert_eq!(start(&t.calc(1)), c"");
        t.appear(1, 0, 1);
        // SAFETY: as above.
        unsafe { pn_hz_ikb_disappear(t.0.as_mut_ptr(), kb(1)) };
        assert!(!t.calc(1).answer); // hidden before it could answer
        t.set_text(1, &[0x41, 0]);
        // SAFETY: as above.
        assert_eq!(unsafe { pn_hz_ikb_initialize(t.0.as_mut_ptr(), kb(1)) }, 0);
        assert_eq!((t.at(1).start[0], t.at(1).fin_init_due), (0, 1));
        // SAFETY: as above; no text is an empty one.
        unsafe { pn_hz_ikb_set_text(t.0.as_mut_ptr(), kb(1), std::ptr::null()) };
        assert_eq!(t.at(1).start[0], 0);
    }

    #[test]
    fn a_limit_out_of_range_is_none() {
        let mut t = Table::new();
        for (max, kept) in [(-1, 0), (0, 0), (1, 1), (500, 500), (501, 0)] {
            t.appear(1, max, 1);
            assert_eq!(t.asked(1).max_len, kept);
        }
    }

    #[test]
    fn a_keyboard_without_an_enter_callback_takes_no_text() {
        let mut t = Table::new();
        t.at(1).cancel = Some(call);
        t.at(1).changed = Some(on_text);
        t.appear(1, 0, 1);
        let c = t.asked(1);
        assert!(c.ask && !c.takes_text && c.cancel.is_some());
    }

    #[test]
    fn disappear_drops_the_request_and_is_told_once() {
        let mut t = Table::new();
        t.at(1).finished = Some(call);
        // SAFETY: the table is the test's own.
        let hide = |t: &mut Table| unsafe { pn_hz_ikb_disappear(t.0.as_mut_ptr(), kb(1)) };
        hide(&mut t);
        assert_eq!(t.state(1), 0); // not initialized yet
        t.appear(1, 0, 1);
        hide(&mut t);
        assert_eq!(t.state(1), READY);
        let c = t.calc(1);
        assert!(!c.ask && c.finished.is_some());
        assert!(t.calc(1).finished.is_none());
    }

    #[test]
    fn a_callback_set_late_is_still_told() {
        let mut t = Table::new();
        t.at(1).fin_init_due = 1;
        t.at(1).released_due = 1;
        t.at(1).finished_due = 1;
        let c = t.calc(1);
        assert!(c.fin_init.is_none() && c.released.is_none() && c.finished.is_none());
        assert_eq!(t.state(1), READY);
        let k = t.at(1);
        k.fin_init = Some(call);
        k.released = Some(call);
        k.finished = Some(call);
        let c = t.calc(1);
        assert!(c.fin_init.is_some() && c.released.is_some());
        assert!(c.finished.is_none()); // that one is not kept
        assert!(t.calc(1).fin_init.is_none());
    }

    #[test]
    fn a_text_goes_to_one_kind_of_callback() {
        // (UTF-8 mode, UTF-16 callbacks, UTF-8 callbacks) -> UTF-8
        for (mode, utf16, utf8, want) in [
            (0, true, true, false),
            (1, true, true, true),
            (0, false, true, true),
            (1, true, false, false),
        ] {
            let mut t = Table::new();
            let k = t.at(1);
            k.utf8_mode = mode;
            k.enter = if utf16 { Some(on_text) } else { None };
            k.enter_u8 = if utf8 { Some(on_utf8) } else { None };
            t.appear(1, 0, 1);
            assert_eq!((t.calc(1).utf8, t.calc(1).utf8), (want, want));
        }
    }

    #[test]
    fn the_text_is_inline_in_both_encodings() {
        let mut a = PnIkbText {
            str: [7; 502],
            length: 0,
            dic_start: 7,
            dic_end: 7,
            cursor: 0,
        };
        let mut b = PnIkbTextUtf8 {
            str: [7; 2004],
            length: 0,
            dic_start: 7,
            dic_end: 7,
            cursor: 0,
        };
        // SAFETY: the arguments are the test's own.
        unsafe { pn_hz_ikb_text(c"Café".as_ptr(), 0, &mut a, &mut b) };
        assert_eq!(a.str[..5], [0x43, 0x61, 0x66, 0xe9, 0]);
        assert_eq!((a.length, a.dic_start, a.dic_end, a.cursor), (4, 0, 0, 4));
        assert_eq!((b.length, b.dic_start, b.dic_end, b.cursor), (4, 0, 0, 4));
        // SAFETY: the text ends with a 0.
        assert_eq!(unsafe { CStr::from_ptr(b.str.as_ptr()) }, c"Café");
        // SAFETY: as above.
        unsafe { pn_hz_ikb_text(c"Café".as_ptr(), 3, &mut a, &mut b) };
        assert_eq!((a.length, a.str[3], b.length), (3, 0, 3));
    }
}
