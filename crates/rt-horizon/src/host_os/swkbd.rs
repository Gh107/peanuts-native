// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_swkbd.c.
//! The software keyboard (nn::swkbd, a system applet) as the host's own input box. The SDK's MakePreset, SetInitialText and
//! GetRequired*Size run as they are: the host reads the ShowKeyboardArg they write and writes the String back as the real applet does. The
//! argument and the String are [`crate::swkbd`]'s, what the inline keyboard's calls leave for its Calc [`crate::inline_keyboard`]'s; here are
//! the input box, the game's callbacks, the inline keyboard's lock and setters, and the log.
//!
//! CloseResult 0 (OK) gives result 0, any other (cancel) 0x29F (ShowKeyboard's wrap-up, 0x3a6acc of the sdk image the host was first written
//! against). Without a window and without `DM_KBD` it is a cancel: no popup, no hang. `DM_KBD=<text>` answers with that text and no popup
//! (tests without a window, two runs in step).

use super::{Applet, Text, guest_sym, lock, on_big_stack, takeovers};
use crate::inline_keyboard::{
    PN_IKB_MAX, PnIkb, PnIkbCalc, PnIkbCall, PnIkbText, PnIkbTextCall, PnIkbTextUtf8,
    PnIkbTextUtf8Call, inline_keyboard_profile, pn_hz_ikb_appear, pn_hz_ikb_calc, pn_hz_ikb_closed,
    pn_hz_ikb_disappear, pn_hz_ikb_finalize, pn_hz_ikb_initialize, pn_hz_ikb_place,
    pn_hz_ikb_set_text, pn_hz_ikb_state, pn_hz_ikb_text,
};
use crate::swkbd::{
    PN_SWKBD_TEXT, PnSwkbdLayout, PnSwkbdRequest, pn_hz_swkbd_check, pn_hz_swkbd_dialog,
    pn_hz_swkbd_layout, pn_hz_swkbd_put, pn_hz_swkbd_request,
};
use rt_config::env_store;
use rt_config::log::{Hex, log};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{transmute, zeroed};
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::thread::sleep;
use std::time::Duration;

const OK: u32 = 0;
/// swkbd module 159, description 1: what the SDK returns when CloseResult is not 0.
const CANCELED: u32 = 0x29f;

unsafe extern "C" {
    /// `front.h`: 1 with the text in `out`, 0 for a cancel, -1 without a window.
    fn front_text_input(
        title: *const c_char,
        sub: *const c_char,
        guide: *const c_char,
        initial: *const c_char,
        max_chars: c_int,
        out: *mut c_char,
        room: c_int,
    ) -> c_int;
    /// `guest_clock.rs`, by reason: 2 is the keyboard.
    safe fn guest_clock_freeze_for(reason: c_int, on: c_int);
}

/// The least characters of the text that is asked for, -1 for none: ShowKeyboardArg's minimum. The applet keeps OK disabled until the text
/// is long enough, so the front end's box (`front_android.rs`) keeps itself up until then.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static g_swkbd_min_chars: AtomicI32 = AtomicI32::new(-1);

fn wait(ms: i32) {
    if let Ok(ms) = u64::try_from(ms) {
        sleep(Duration::from_millis(ms));
    }
}

/// What a callback of the game gets to read or write: it stays after the call, for a game that kept the pointer, and it is off the game's
/// thread, whose stack can be small. One keyboard is open at a time (the applet is modal).
struct Shared<T>(UnsafeCell<T>);
// SAFETY: used by the one keyboard that is open, through raw pointers only.
unsafe impl<T> Sync for Shared<T> {}
static DIALOG: Shared<[u64; PN_SWKBD_TEXT / 8 + 1]> =
    Shared(UnsafeCell::new([0; PN_SWKBD_TEXT / 8 + 1]));
// SAFETY: zeros are both.
static WIDE: Shared<PnIkbText> = Shared(UnsafeCell::new(unsafe { zeroed() }));
// SAFETY: as above.
static UTF8: Shared<PnIkbTextUtf8> = Shared(UnsafeCell::new(unsafe { zeroed() }));

/// Copies a C string, cut to `to` with its 0.
fn copy(to: &mut [c_char], from: &CStr) {
    let bytes = from.to_bytes();
    let n = bytes.len().min(to.len() - 1);
    for (to, c) in to.iter_mut().zip(&bytes[..n]) {
        *to = *c as c_char;
    }
    to[n] = 0;
}

/// Asks the game's text check about the text in its String, and puts the message the check left for the player into `message`.
///
/// On hardware, when the player presses OK, the applet sends the text to the application, and the SDK's ShowKeyboard calls the game's
/// callback while the keyboard stays up (SDK 18.3.5 GetInteractiveOutStorageCallback, sdk+0x3e2740): the text in the String the game gave
/// ShowKeyboard, its +8 set to the text's size for the call; the callback writes a dialog text into the text check work buffer and returns 0
/// (accepted), 1 (show the dialog, the player edits again) or 2 (ask the player to confirm); the applet closes only after an accepted text.
/// STORY OF SEASONS: Grand Bazaar decides the name in its callback: the host never called it, and every name was refused ("That name cannot be
/// used", issue 292). Here the callback gets a dialog buffer of the host's.
///
/// # Safety
/// `out` is the game's String and `arg` its ShowKeyboardArg of the SDK `layout` was read from.
unsafe fn text_check(
    out: *mut c_void,
    arg: *const u8,
    layout: PnSwkbdLayout,
    message: &mut [c_char],
) -> u32 {
    type Check = unsafe extern "C" fn(*mut c_void, *mut u64, *mut c_void) -> u32;
    type CheckWithData =
        unsafe extern "C" fn(*mut c_void, *mut u64, *mut c_void, *mut c_void) -> u32;
    // SAFETY: the caller's contract; the callback is the game's, called on the thread that called ShowKeyboard, as on hardware.
    unsafe {
        let check = pn_hz_swkbd_check(arg, layout);
        if check.callback.is_null() {
            return 0;
        }
        let dialog = DIALOG.0.get();
        dialog.write_bytes(0, 1);
        let dialog = dialog.cast::<c_void>();
        let mut length = 0;
        let size = out.byte_add(8).cast::<u64>();
        let capacity = size.read_unaligned();
        // the applet sends its whole text buffer (GetRequiredStringBufferSize, 0x7D4 bytes)
        size.write_unaligned(capacity.min(PN_SWKBD_TEXT as u64));
        let result = if check.with_data {
            let call = transmute::<*mut c_void, CheckWithData>(check.callback);
            call(dialog, &mut length, out, check.data)
        } else {
            transmute::<*mut c_void, Check>(check.callback)(dialog, &mut length, out)
        };
        size.write_unaligned(capacity);
        if result == 0 {
            log(format_args!(
                "swkbd: the game's text check accepted the text"
            ));
        }
        let (to, room) = (message.as_mut_ptr(), message.len());
        pn_hz_swkbd_dialog(arg, dialog.cast(), to, room);
        result
    }
}

/// The layout of the SDK the game ships, read off its setters, which run as they are.
fn layout() -> PnSwkbdLayout {
    static LAYOUT: OnceLock<PnSwkbdLayout> = OnceLock::new();
    *LAYOUT.get_or_init(|| {
        // SAFETY: names, and the SDK's functions of them or null.
        unsafe {
            let find = |name: &CStr| guest_sym(name.as_ptr()).cast_const().cast::<u32>();
            let mut initial = find(c"_ZN2nn5swkbd18SetInitialTextUtf8EPNS0_15ShowKeyboardArgEPKc");
            if initial.is_null() {
                initial = find(c"_ZN2nn5swkbd14SetInitialTextEPNS0_15ShowKeyboardArgEPKDs");
            }
            let l = pn_hz_swkbd_layout(
                initial,
                find(c"_ZN2nn5swkbd20SetTextCheckCallbackEPNS0_15ShowKeyboardArgEPFNS0_15TextCheckResultEPvPmPNS0_6StringEE"),
                find(c"_ZN2nn5swkbd20SetTextCheckCallbackEPNS0_15ShowKeyboardArgEPFNS0_15TextCheckResultEPvPmRKNS0_6StringES4_ES4_"),
            );
            let hex = |offset: i32| Hex(u64::from(offset as u32));
            log(format_args!(
                "swkbd: ShowKeyboardArg work buffer at +{}{}; text check {} (flag +{}, callback +{}, with user data +{} / +{})",
                hex(l.work),
                if initial.is_null() {
                    " (no SetInitialText in the SDK: the default)"
                } else {
                    ""
                },
                if l.tc_flag >= 0 {
                    "called"
                } else {
                    "not found in the SDK"
                },
                hex(l.tc_flag),
                hex(l.tc_cb),
                hex(l.tc_cb_ud),
                hex(l.tc_ud)
            ));
            l
        }
    })
}

/// The guest clock keeps running while the keyboard is up, as on the Switch: the applet blocks the calling thread and the game's other
/// threads go on in real time. d2r-mobile froze it here (monsters should not attack while the player typed), which left the threads that wait
/// on the clock spinning: Octopath Traveler 0's sound stuttered and the input box lagged on an iPhone (5,035 wakeups a second while the box
/// was up, about 1,800 otherwise). The inline keyboard still freezes it: there the host's box blocks a game that on hardware keeps running
/// and steps by real time (Monster Hunter Rise).
unsafe extern "C" fn show(out: *mut c_void, arg: *const u8) -> u32 {
    let _applet = Applet::enter(c"software keyboard");
    let layout = layout();
    // SAFETY: zeros are a request; the game's argument.
    let mut q: PnSwkbdRequest = unsafe { zeroed() };
    unsafe { pn_hz_swkbd_request(arg, layout, &mut q) };
    let mut text = [0; 1002 * 3 + 1];
    let mut message = [0; PN_SWKBD_TEXT / 2 * 3 + 1];

    let script = env_store::keyboard_text();
    if script.is_some() {
        wait(env_store::keyboard_hold_ms());
    }
    // the box comes back while the game's text check refuses the text
    loop {
        let answer = if let Some(script) = script {
            copy(&mut text, script);
            1
        } else {
            g_swkbd_min_chars.store(if q.min > 0 { q.min } else { -1 }, Relaxed);
            // on hardware the keyboard stays up with the text, the game's message over it
            let sub = if message[0] != 0 {
                &message[..]
            } else {
                &q.sub
            };
            // SAFETY: C strings, and room for the text.
            unsafe {
                front_text_input(
                    q.title.as_ptr(),
                    sub.as_ptr(),
                    q.guide.as_ptr(),
                    q.initial.as_ptr(),
                    q.max.max(0),
                    text.as_mut_ptr(),
                    text.len() as c_int,
                )
            }
        };
        g_swkbd_min_chars.store(-1, Relaxed); // for this one time only
        let shown = Text(text.as_ptr());
        let (title, initial) = (Text(q.title.as_ptr()), Text(q.initial.as_ptr()));
        let (max, min) = (q.max, q.min);
        let asked = format!("swkbd: title '{title}' initial '{initial}' limit {max} min {min} → ");
        match answer {
            1.. => log(format_args!("{asked}OK '{shown}'")),
            0 => log(format_args!("{asked}cancel")),
            _ => log(format_args!("{asked}no window, treated as cancel")),
        }
        if answer <= 0 {
            return CANCELED;
        }
        // SAFETY: the game's String and argument.
        let checked = unsafe {
            pn_hz_swkbd_put(out, arg, q.max, text.as_ptr());
            text_check(out, arg, layout, &mut message)
        };
        let told = Text(message.as_ptr());
        match checked {
            0 => break,
            2 => {
                log(format_args!(
                    "swkbd: the game's text check asks to confirm '{shown}' (\"{told}\"): taken as confirmed"
                ));
                break;
            }
            _ => {}
        }
        let next = if script.is_some() {
            "; DM_KBD cannot type another, treated as cancel"
        } else {
            ", asking again"
        };
        log(format_args!(
            "swkbd: the game's text check refused '{shown}' (result {checked}): \"{told}\"{next}"
        ));
        if script.is_some() {
            return CANCELED;
        }
        // SAFETY: a C string.
        copy(&mut q.initial, unsafe { CStr::from_ptr(text.as_ptr()) });
    }
    wait(env_store::keyboard_lag_ms());
    OK
}

// ---------- InlineKeyboard (Super Mario 3D World + Bowser's Fury) ----------
// On hardware Initialize starts a resident keyboard applet (swkbd::detail::InlineKeyboardImpl::Launch -> applet::CreateLibraryApplet); after
// that Calc collects its results every frame and calls the callbacks the game registered, Appear / Disappear / SetInputText / SetCursorPos send
// requests through applet storage, and GetImage takes the keyboard picture from shared memory. The host has no applet proxy: entering the save
// select after the character select, Initialize crashed on a null pointer in CreateLibraryApplet. Every entry that touches the applet is taken
// over here. Appear arms one request; a later Calc (on hardware the callbacks are called from Calc too) asks for the text the way ShowKeyboard
// does and hands it to the game's changed-string and enter callbacks, or calls its cancel callback (no callbacks, no input box, or the player
// cancelled). Monster Hunter Rise names the hunter, the Palico and the Palamute through it; with every Appear counted as a cancel the name box
// stayed empty for good. The constructor, GetRequiredWorkBufferSize / GetImageMemoryRequirement / GetRequiredStringBufferSize and InputText::Set
// are pure computations and keep running in the SDK.

struct Keyboards([PnIkb; PN_IKB_MAX]);
// SAFETY: the game's addresses, which every thread of it may use.
unsafe impl Send for Keyboards {}

/// Does something with the table of keyboards under its lock.
fn all<T>(f: impl FnOnce(*mut PnIkb) -> T) -> T {
    static ALL: Mutex<Keyboards> = Mutex::new(Keyboards([PnIkb::FREE; PN_IKB_MAX]));
    f(lock(&ALL).0.as_mut_ptr())
}

/// The keyboard's place, unless the table is full.
fn with(keyboard: *mut c_void, f: impl FnOnce(&mut PnIkb)) {
    // SAFETY: the table under its lock; a place is one of it.
    all(|table| unsafe {
        let i = pn_hz_ikb_place(table, keyboard);
        if let Ok(i) = usize::try_from(i) {
            f(&mut *table.add(i));
        }
    });
}

extern "C" fn inline_initialize(keyboard: *mut c_void) -> c_int {
    // SAFETY: the table under its lock.
    let place = all(|table| unsafe { pn_hz_ikb_initialize(table, keyboard) });
    log(format_args!(
        "swkbd: inline keyboard Initialize {:p} (the host starts no applet; Appear asks for the text the way ShowKeyboard does){}",
        keyboard,
        if place < 0 {
            "[RED] registration table full"
        } else {
            ""
        }
    ));
    1
}

extern "C" fn inline_finalize(keyboard: *mut c_void) {
    // SAFETY: the table under its lock.
    all(|table| unsafe { pn_hz_ikb_finalize(table, keyboard) });
}

extern "C" fn set_cancel(keyboard: *mut c_void, call: PnIkbCall) {
    with(keyboard, |k| k.cancel = call);
}
extern "C" fn set_enter(keyboard: *mut c_void, call: PnIkbTextCall) {
    with(keyboard, |k| k.enter = call);
}
extern "C" fn set_changed(keyboard: *mut c_void, call: PnIkbTextCall) {
    with(keyboard, |k| k.changed = call);
}
extern "C" fn set_enter_utf8(keyboard: *mut c_void, call: PnIkbTextUtf8Call) {
    with(keyboard, |k| k.enter_u8 = call);
}
extern "C" fn set_changed_utf8(keyboard: *mut c_void, call: PnIkbTextUtf8Call) {
    with(keyboard, |k| k.changed_u8 = call);
}
extern "C" fn set_finished(keyboard: *mut c_void, call: PnIkbCall) {
    with(keyboard, |k| k.finished = call);
}
// Calls the applet makes from Calc once Initialize and UnsetUserWordInfo have finished (Monster Hunter Rise, SDK 11); the host makes them on
// the next Calc.
extern "C" fn set_finished_initialize(keyboard: *mut c_void, call: PnIkbCall) {
    with(keyboard, |k| k.fin_init = call);
}
extern "C" fn set_released(keyboard: *mut c_void, call: PnIkbCall) {
    with(keyboard, |k| k.released = call);
}
/// Calc calls only the matching set of callbacks.
extern "C" fn set_utf8_mode(keyboard: *mut c_void, on: u32) {
    with(keyboard, |k| k.utf8_mode = c_int::from(on != 0));
}

/// AppearArg has textMaxLength at +0x20 (as libnx's SwkbdAppearArg). The delay is the profile's (`ikb_appear_delay`), or
/// `DM_SWKBD_INLINE_DELAY`; [`pn_hz_ikb_appear`] keeps it to 2 to 120 Calcs.
unsafe extern "C" fn appear(keyboard: *mut c_void, arg: *const u8) {
    let max = if arg.is_null() {
        0
    } else {
        // SAFETY: the game's argument.
        unsafe { arg.add(0x20).cast::<i32>().read_unaligned() }
    };
    let of_the_profile = inline_keyboard_profile().0.max(1);
    let delay = env_store::inline_keyboard_delay().unwrap_or(of_the_profile);
    // SAFETY: the table under its lock.
    all(|table| unsafe { pn_hz_ikb_appear(table, keyboard, max, delay) });
    log(format_args!(
        "swkbd: inline keyboard Appear {:p} (at most {max} characters) → text asked for in {delay} tick(s), 2 at least",
        keyboard
    ));
}

extern "C" fn disappear(keyboard: *mut c_void) {
    // SAFETY: the table under its lock.
    all(|table| unsafe { pn_hz_ikb_disappear(table, keyboard) });
}

/// Gives a text to the game's changed-string callback and, once it is decided, to its enter callback.
///
/// # Safety
/// `text` is a C string; the callbacks are the game's.
unsafe fn tell(c: &PnIkbCalc, text: *const c_char, decided: bool) {
    // SAFETY: one keyboard at a time writes the two; and the caller's contract.
    unsafe {
        let (wide, utf8) = (WIDE.0.get(), UTF8.0.get());
        pn_hz_ikb_text(text, c.max_len, wide, utf8);
        if c.utf8 {
            for call in [c.changed_u8, c.enter_u8.filter(|_| decided)]
                .into_iter()
                .flatten()
            {
                call(utf8);
            }
        } else {
            for call in [c.changed, c.enter.filter(|_| decided)]
                .into_iter()
                .flatten()
            {
                call(wide);
            }
        }
    }
}

/// The update of a frame: a pending Appear gets its text. Gives the keyboard's state.
unsafe extern "C" fn calc(keyboard: *mut c_void) -> c_int {
    // SAFETY: zeros are a result; the table under its lock.
    let mut c: PnIkbCalc = unsafe { zeroed() };
    all(|table| unsafe { pn_hz_ikb_calc(table, keyboard, &mut c) });
    // SAFETY: the game's callbacks, called on the thread that called Calc, as on hardware, and without the lock.
    unsafe {
        for call in [c.fin_init, c.released, c.finished].into_iter().flatten() {
            call();
        }
        if c.answer {
            tell(&c, c.start.as_ptr(), false);
        }
    }
    if !c.ask {
        // SAFETY: the table under its lock.
        return all(|table| unsafe { pn_hz_ikb_state(table, keyboard) });
    }
    let mut text = vec![0; 502 * 3 + 1];
    let mut answer = 0;
    if c.takes_text {
        if let Some(script) = env_store::keyboard_text() {
            copy(&mut text, script);
            answer = 1;
        } else {
            guest_clock_freeze_for(2, 1);
            let none = c"".as_ptr();
            let (start, to, room) = (c.start.as_ptr(), text.as_mut_ptr(), text.len() as c_int);
            // SAFETY: C strings, and room for the text.
            answer = unsafe { front_text_input(none, none, none, start, c.max_len, to, room) };
            guest_clock_freeze_for(2, 0);
        }
    }
    if answer > 0 {
        log(format_args!(
            "swkbd: inline keyboard {keyboard:p} → OK '{}'",
            Text(text.as_ptr())
        ));
    } else {
        log(format_args!(
            "swkbd: inline keyboard {keyboard:p} → {}",
            if c.takes_text {
                "cancel"
            } else {
                "no enter callback, cancel"
            }
        ));
    }
    // SAFETY: the table under its lock; the game's callbacks again.
    unsafe {
        all(|table| pn_hz_ikb_closed(table, keyboard));
        if answer > 0 {
            tell(&c, text.as_ptr(), true);
        } else if let Some(cancel) = c.cancel {
            cancel();
        }
    }
    1
}

/// UserWordInfo has the words at +0x08 and their count at +0x10. The host keeps none, only whether there are some: with the profile's
/// `ikb_word_guard` the released callback comes only after words were set.
unsafe extern "C" fn set_words(keyboard: *mut c_void, info: *const u8) -> u32 {
    // SAFETY: the game's info or null.
    let some = !info.is_null()
        && unsafe {
            let words = info.add(8).cast::<*const c_void>().read_unaligned();
            !words.is_null() && info.add(0x10).cast::<i32>().read_unaligned() > 0
        };
    with(keyboard, |k| {
        if !some && inline_keyboard_profile().1 && k.has_words != 0 {
            k.released_due = 1;
        }
        k.has_words = some.into();
    });
    OK
}

extern "C" fn unset_words(keyboard: *mut c_void) -> u32 {
    with(keyboard, |k| {
        if !inline_keyboard_profile().1 || k.has_words != 0 {
            k.has_words = 0;
            k.released_due = 1;
        }
    });
    OK
}

unsafe extern "C" fn set_text(keyboard: *mut c_void, text: *const c_void) {
    // SAFETY: the table under its lock, and the game's InputText.
    all(|table| unsafe { pn_hz_ikb_set_text(table, keyboard, text) });
}

/// The keyboard draws into a 1280 x 720 picture on hardware; Monster Hunter Rise makes three textures of this size for it (a 0 x 0 answer
/// made its texture creation return null, then a null read at main+0x7713044).
unsafe extern "C" fn window_size(_keyboard: *const c_void, width: *mut c_int, height: *mut c_int) {
    // SAFETY: the game's numbers or null.
    unsafe {
        if !width.is_null() {
            *width = 1280;
        }
        if !height.is_null() {
            *height = 720;
        }
    }
}

/// 400 of the 720 lines; the keyboard is never shown.
extern "C" fn max_height() -> c_int {
    400
}

// What the host has nothing for: the dictionaries, the appearance, the cursor, the picture and its touches.
extern "C" fn nothing() {}
extern "C" fn succeed() -> u32 {
    OK
}
extern "C" fn no() -> c_int {
    0
}

on_big_stack! {
    show_big "pn_swkbd_show_bs" show;
}

takeovers! { pn_hle_swkbd_force:
    c"_ZN2nn5swkbd12ShowKeyboardEPNS0_6StringERKNS0_15ShowKeyboardArgE" => show_big, c"software keyboard applet → host native input box (DM_KBD gives the text directly)";
    c"_ZN2nn5swkbd14InlineKeyboard10InitializeEPv" => inline_initialize, c"inline keyboard: no applet started (the host has no applet proxy), reports success";
    c"_ZN2nn5swkbd14InlineKeyboard8FinalizeEv" => inline_finalize, c"inline keyboard: no applet started, nothing to close";
    c"_ZN2nn5swkbd14InlineKeyboardD1Ev" => inline_finalize, c"inline keyboard destructor: no applet started, only clears the registration";
    c"_ZN2nn5swkbd14InlineKeyboard24SetDecidedCancelCallbackEPFvvE" => set_cancel, c"inline keyboard: records the cancel callback";
    c"_ZN2nn5swkbd14InlineKeyboard22SetMovedCursorCallbackEPFvPKNS0_14MovedCursorArgEE" => nothing, c"inline keyboard: callbacks are recorded, never called (the keyboard never confirms / edits text / moves the cursor)";
    c"_ZN2nn5swkbd14InlineKeyboard26SetMovedCursorCallbackUtf8EPFvPKNS0_18MovedCursorArgUtf8EE" => nothing, c"inline keyboard: callbacks are recorded, never called (the keyboard never confirms / edits text / moves the cursor)";
    c"_ZN2nn5swkbd14InlineKeyboard23SetDecidedEnterCallbackEPFvPKNS0_15DecidedEnterArgEE" => set_enter, c"inline keyboard: records the enter callback";
    c"_ZN2nn5swkbd14InlineKeyboard24SetChangedStringCallbackEPFvPKNS0_16ChangedStringArgEE" => set_changed, c"inline keyboard: records the changed-string callback";
    c"_ZN2nn5swkbd14InlineKeyboard27SetDecidedEnterCallbackUtf8EPFvPKNS0_19DecidedEnterArgUtf8EE" => set_enter_utf8, c"inline keyboard: records the UTF-8 enter callback";
    c"_ZN2nn5swkbd14InlineKeyboard28SetChangedStringCallbackUtf8EPFvPKNS0_20ChangedStringArgUtf8EE" => set_changed_utf8, c"inline keyboard: records the UTF-8 changed-string callback";
    c"_ZN2nn5swkbd14InlineKeyboard27SetFinishedKeyboardCallbackEPFvvE" => set_finished, c"inline keyboard: records the finished callback, called on the next Calc after Disappear";
    c"_ZN2nn5swkbd14InlineKeyboard6AppearERKNS0_9AppearArgE" => appear, c"inline keyboard appears: the next Calc asks for the text (DM_KBD or the front end's input box)";
    c"_ZN2nn5swkbd14InlineKeyboard9DisappearEv" => disappear, c"inline keyboard hidden: the finished callback follows on the next Calc";
    c"_ZN2nn5swkbd14InlineKeyboard4CalcEv" => calc, c"inline keyboard per-frame update: a pending Appear gets the text and the game's callbacks; returns the keyboard state";
    c"_ZN2nn5swkbd14InlineKeyboard29SetFinishedInitializeCallbackEPFvvE" => set_finished_initialize, c"inline keyboard: records the finished-initialize callback, called on the next Calc after Initialize";
    c"_ZN2nn5swkbd14InlineKeyboard31SetReleasedUserWordInfoCallbackEPFvvE" => set_released, c"inline keyboard: records the released-user-words callback, called on the next Calc after UnsetUserWordInfo";
    c"_ZN2nn5swkbd14InlineKeyboard15SetUserWordInfoERKNS0_12UserWordInfoE" => set_words, c"inline keyboard user words (sent through applet storage): tracks active registration, keeps none";
    c"_ZN2nn5swkbd14InlineKeyboard17UnsetUserWordInfoEv" => unset_words, c"inline keyboard user words released: the released callback follows on the next Calc (gated on prior SetUserWordInfo when ikb_word_guard is on)";
    c"_ZN2nn5swkbd14InlineKeyboard25SetCustomizedDictionariesERKNS0_23CustomizedDictionarySetE" => succeed, c"inline keyboard dictionaries (applet storage): the host keeps none";
    c"_ZN2nn5swkbd14InlineKeyboard27UnsetCustomizedDictionariesEv" => succeed, c"inline keyboard dictionaries: none kept";
    c"_ZN2nn5swkbd14InlineKeyboard13SetWindowModeENS1_10WindowModeE" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard14SetFooterAlphaEf" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard14SetKeytopAlphaEf" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard14SetKeytopScaleEf" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard18SetKeytopTranslateEff" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard15SetTouchEnabledEb" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard26SetHardwareKeyboardEnabledEb" => nothing, c"inline keyboard appearance setting (the host does not show the keyboard, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard11SetUtf8ModeEb" => set_utf8_mode, c"inline keyboard: records UTF-8 mode so Calc dispatches only the matching callback set";
    c"_ZN2nn5swkbd14InlineKeyboard26IsUsedTouchPointByKeyboardEii" => no, c"inline keyboard touch hit test: the keyboard is never shown";
    c"_ZN2nn5swkbd14InlineKeyboard12GetMaxHeightEv" => max_height, c"inline keyboard height on screen: 400 of the 720 lines (the keyboard is never shown)";
    c"_ZN2nn5swkbd14InlineKeyboard12SetInputTextERKNS0_9InputTextE" => set_text, c"inline keyboard: the text it starts from, for Appear's answer and the input box";
    c"_ZN2nn5swkbd14InlineKeyboard12SetCursorPosEi" => nothing, c"inline keyboard: set cursor (the host does not show it, ignored)";
    c"_ZN2nn5swkbd14InlineKeyboard8GetImageEPvm" => no, c"inline keyboard image: none (returns false)";
    c"_ZNK2nn5swkbd14InlineKeyboard13GetWindowSizeEPiS2_" => window_size, c"inline keyboard window size: 1280 × 720 as on hardware (no picture is ever delivered)";
}
