// SPDX-License-Identifier: GPL-3.0-only
//! The applets the launcher draws over the game, for `front_android.rs` of rt-host: the keyboard's input box and the user selector; and the next program it starts. The host calls the launcher from the
//! thread of the game's that opened them (not attached to the VM), and that thread waits until it returns; meanwhile no input reaches the game ([`super::hold`]).

use super::super::lock;
use super::{hold, log};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;

unsafe extern "C" {
    /// `hle_thread.c`: a stop of all the game's threads does not wait for one that waits here.
    pub safe fn dm_thread_native_wait(entering: c_int);
}

/// A function of the launcher's and what it gave to be called with; an applet asks for them once.
pub struct Callback<F>(Mutex<(F, *mut c_void)>);
// SAFETY: the launcher's pointer goes back to it untouched, on any thread.
unsafe impl<F: Send> Sync for Callback<F> {}
impl<F: Copy> Callback<F> {
    pub const fn new(function: F) -> Self {
        Self(Mutex::new((function, null_mut())))
    }
    pub fn set(&self, function: F, context: *mut c_void) {
        *lock(&self.0) = (function, context);
    }
    pub fn get(&self) -> (F, *mut c_void) {
        *lock(&self.0)
    }
}

/// Shows the input box and gives 1 with the confirmed text in `out` (UTF-8, at most `room` bytes with its 0), or 0 for a cancel. The texts are UTF-8, any of them may be empty;
/// `most` 0 is no limit (the host cuts the text in UTF-16 units either way), `least` 0 accepts an empty one.
pub type PnTextInput = Option<
    unsafe extern "C" fn(
        context: *mut c_void,
        title: *const c_char,
        sub: *const c_char,
        guide: *const c_char,
        initial: *const c_char,
        most: c_int,
        least: c_int,
        out: *mut c_char,
        room: c_int,
    ) -> c_int,
>;
static TEXT_INPUT: Callback<PnTextInput> = Callback::new(None);

/// Without one the keyboard applet is cancelled.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_text_input_callback(show: PnTextInput, context: *mut c_void) {
    TEXT_INPUT.set(show, context);
    log(format_args!(
        "input: the keyboard applet goes to the launcher's input box{}",
        if show.is_some() {
            ""
        } else {
            " (none: cancel)"
        }
    ));
}

/// 1 for a text, 0 for a cancel, -1 without a launcher's box.
///
/// # Safety
/// C strings or null, and room for `room` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn android_text_input(
    title: *const c_char,
    sub: *const c_char,
    guide: *const c_char,
    initial: *const c_char,
    most: c_int,
    least: c_int,
    out: *mut c_char,
    room: c_int,
) -> c_int {
    let (Some(show), context) = TEXT_INPUT.get() else {
        return -1;
    };
    let text = |s: *const c_char| if s.is_null() { c"".as_ptr() } else { s };
    let (title, sub, guide, initial) = (text(title), text(sub), text(guide), text(initial));
    hold(true);
    // SAFETY: one of `nxhost_text_input_callback`, with the caller's texts and room.
    let ended = unsafe { show(context, title, sub, guide, initial, most, least, out, room) };
    hold(false);
    if ended > 0 && room > 0 {
        // SAFETY: the last byte of the room.
        unsafe { out.add(room as usize - 1).write(0) };
    }
    (ended > 0).into()
}

/// Shows the `n` users' names, those `offered` to pick, `preselected` marked, and gives the one picked or -1 for a cancel.
pub type PnUserSelect = Option<
    unsafe extern "C" fn(
        context: *mut c_void,
        names: *const *const c_char,
        offered: *const c_int,
        n: c_int,
        preselected: c_int,
    ) -> c_int,
>;
static USER_SELECT: Callback<PnUserSelect> = Callback::new(None);

/// Without one the host takes the preselected user.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_user_select_callback(show: PnUserSelect, context: *mut c_void) {
    USER_SELECT.set(show, context);
    log(format_args!(
        "input: the user selector goes to the launcher's picker{}",
        if show.is_some() {
            ""
        } else {
            " (none: the preselected user)"
        }
    ));
}

/// The user picked, -1 for a cancel, -2 without a launcher's picker.
///
/// # Safety
/// `n` names and marks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn android_user_select(
    names: *const *const c_char,
    offered: *const c_int,
    n: c_int,
    preselected: c_int,
) -> c_int {
    let (Some(show), context) = USER_SELECT.get() else {
        return -2;
    };
    hold(true);
    dm_thread_native_wait(1);
    // SAFETY: one of `nxhost_user_select_callback`, with the caller's lists.
    let picked = unsafe { show(context, names, offered, n, preselected) };
    dm_thread_native_wait(0);
    hold(false);
    picked
}

/// Starts another program of the application (oe::ExecuteProgram, `oe/program.rs`). Called on a plain host thread after the host stopped audio and graphics: `index` is the program's (0 to
/// 15), the parameter null and 0 for none. Nonzero: the launcher took the switch, and the process ends (`_exit(0)`); the next program reads the parameter from `DM_LAUNCH_PARAM`. 0: the
/// game goes on.
pub type PnLaunchProgram = Option<
    unsafe extern "C" fn(
        context: *mut c_void,
        index: c_int,
        parameter: *const c_void,
        n: usize,
    ) -> c_int,
>;
pub static EXEC_PROGRAM: Callback<PnLaunchProgram> = Callback::new(None);

#[unsafe(no_mangle)]
pub extern "C" fn nxhost_exec_program_callback(launch: PnLaunchProgram, context: *mut c_void) {
    EXEC_PROGRAM.set(launch, context);
}
