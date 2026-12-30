// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_sdk16.c.
//! `nn::diag`: the game's log (NN_LOG) goes into the host's, where identical lines in a row become a count (#976, [`crate::diag`]), and an abort
//! says where it came from and ends the process.

use super::offline::none_1st;
use super::{Text, die, lock, takeovers};
use crate::diag::{PnDiagRun, pn_hz_diag_flush, pn_hz_diag_line};
use rt_config::log::{Hex, log};
use std::ffi::{c_char, c_int, c_void};
use std::io::Write;
use std::sync::{Mutex, TryLockError};

unsafe extern "C" {
    safe fn now_ns() -> u64;
    /// `loader.c`: the module that holds an address, by its name, its first field; null for none. It only compares.
    fn module_of(at: *const c_void) -> *const c_char;
    /// `crash.c`: the return addresses from a frame on.
    safe fn dm_backtrace(frame: u64);
}

struct Log {
    run: PnDiagRun,
    /// The count that is pending at an exit is printed then.
    at_exit: bool,
}
static LOG: Mutex<Log> = Mutex::new(Log {
    run: PnDiagRun::new(),
    at_exit: false,
});

/// Without an allocation: the crash handler comes here too.
fn say_repeated(times: u64) {
    if times == 0 {
        return;
    }
    let mut line = [0u8; 80];
    let mut rest = &mut line[..];
    let _ = writeln!(rest, "[dm] [game] (last message repeated {times} times)");
    let left = rest.len();
    let _ = std::io::stderr().write_all(&line[..line.len() - left]);
}

/// Prints the pending count before the log ends: at an abort, a crash (`crash.c` `on_crash`), the graceful exit and exit(). `try_only`: not when
/// another thread holds the lock, for a caller that must not wait.
#[unsafe(no_mangle)]
pub extern "C" fn diag_flush_repeats(try_only: c_int) {
    let mut held = if try_only != 0 {
        match LOG.try_lock() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(held)) => held.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        }
    } else {
        lock(&LOG)
    };
    say_repeated(pn_hz_diag_flush(&mut held.run));
}

/// exit() with other threads still running.
extern "C" fn flush_at_exit() {
    diag_flush_repeats(1);
}

/// PutImpl, behind the line's LogMetaData.
unsafe extern "C" fn put(_: *const c_void, text: *const u8, n: usize) {
    if text.is_null() {
        return;
    }
    let mut log = lock(&LOG);
    // SAFETY: the game's text of `n` bytes.
    let line = unsafe { pn_hz_diag_line(&mut log.run, text, n, now_ns()) };
    if line.repeated && !log.at_exit {
        log.at_exit = true;
        // SAFETY: a function of the host's.
        unsafe { libc::atexit(flush_at_exit) };
    }
    say_repeated(line.summary);
    if line.print_len > 0 {
        // SAFETY: as above.
        let text = unsafe { std::slice::from_raw_parts(text, line.print_len) };
        let text = text.split(|c| *c == 0).next().unwrap_or_default();
        // the game's own bytes, whatever its encoding
        let _ = std::io::stderr().write_all(&[b"[dm] [game] ", text, b"\n"].concat());
    }
}

/// The call site, as module and offset, and the game's stack.
fn abort(result: u32, site: *const c_void, frame: u64) -> ! {
    // SAFETY: a module of the loader's, whose name is a C string and whose base comes right behind its 16 bytes, or null.
    let (module, base) = unsafe {
        let module = module_of(site);
        if module.is_null() {
            (c"?".as_ptr(), 0)
        } else {
            (module, module.add(16).cast::<usize>().read())
        }
    };
    diag_flush_repeats(0);
    log(format_args!(
        "game called nn::diag abort: Result {}, call site {}+{}",
        Hex(result.into()),
        Text(module),
        Hex(site.addr().wrapping_sub(base) as u64)
    ));
    dm_backtrace(frame);
    die(format_args!("game aborted"));
}

unsafe extern "C" fn aborted(result: *const u32, site: *const c_void, frame: u64) {
    // SAFETY: null or the game's Result.
    abort(unsafe { result.as_ref() }.map_or(0, |r| *r), site, frame);
}

/// An assert, a C++ exception that nothing caught (std::terminate) or an SDK check. The message's format names the failure on its own
/// ("libc++abi: terminating due to uncaught exception of type ...", Well Dweller's first boot). What it would be filled with is not: the host
/// cannot read a __va_list the guest built (its register save area holds the guest's general-purpose registers, and the pointers in it are the ones
/// libc++abi passed by value, so that the host's vsnprintf prints rubbish where %s is). VAbortImpl never returns to its caller.
unsafe extern "C" fn aborted_with_message(
    function: *const c_char,
    expression: *const c_char,
    file: *const c_char,
    line: c_int,
    result: *const u32,
    site: *const c_void,
    format: *const c_char,
    frame: u64,
) {
    let or_unknown = |text: *const c_char| Text(if text.is_null() { c"?".as_ptr() } else { text });
    log(format_args!(
        "[diag] abort at {}: {} ({}:{line}) message format {}",
        or_unknown(function),
        or_unknown(expression),
        or_unknown(file),
        or_unknown(format)
    ));
    // SAFETY: as `aborted`.
    unsafe { aborted(result, site, frame) };
}

// Each with a frame of its own for the backtrace, and the address the game called from: behind the Result, and with the message in place of the
// exception's information (x5) and of the arguments (x7), which nobody reads.
#[cfg(target_os = "android")]
std::arch::global_asm!(
    ".text",
    ".p2align 2",
    ".hidden pn_diag_abort_plain",
    ".globl pn_diag_abort_plain",
    "pn_diag_abort_plain:",
    "mov x0, xzr",
    ".hidden pn_diag_abort_result",
    ".globl pn_diag_abort_result",
    "pn_diag_abort_result:",
    "stp x29, x30, [sp, #-16]!",
    "mov x29, sp",
    "mov x1, x30",
    "mov x2, x29",
    "bl {aborted}",
    "brk #1",
    ".hidden pn_diag_abort_message",
    ".globl pn_diag_abort_message",
    "pn_diag_abort_message:",
    "stp x29, x30, [sp, #-16]!",
    "mov x29, sp",
    "mov x5, x30",
    "mov x7, x29",
    "bl {with_message}",
    "brk #1",
    aborted = sym aborted,
    with_message = sym aborted_with_message,
);
#[cfg(target_os = "android")]
unsafe extern "C" {
    fn pn_diag_abort_plain();
    fn pn_diag_abort_result();
    fn pn_diag_abort_message();
}
// A test gives both itself.
#[cfg(not(target_os = "android"))]
unsafe extern "C" fn pn_diag_abort_plain(_: usize, site: *const c_void, frame: u64) {
    // SAFETY: no Result.
    unsafe { aborted(std::ptr::null(), site, frame) };
}
#[cfg(not(target_os = "android"))]
use {aborted as pn_diag_abort_result, aborted_with_message as pn_diag_abort_message};

extern "C" fn no_frames() -> c_int {
    0
}

unsafe extern "C" fn symbol_name(name: *mut c_char, room: usize) -> u64 {
    if room == 0 {
        return 0;
    }
    // SAFETY: the game's buffer or null.
    unsafe { none_1st::<c_char, 0>(name) }.into()
}

takeovers! { pn_hle_diag_force:
    c"_ZN2nn4diag6detail7PutImplERKNS0_11LogMetaDataEPKcm" => put, c"game log → host log";
    c"_ZN2nn4diag6detail9AbortImplEv" => pn_diag_abort_plain, c"game aborted";
    c"_ZN2nn4diag6detail9AbortImplEPKNS_6ResultE" => pn_diag_abort_result, c"game aborted (with Result)";
    c"_ZN2nn4diag12GetBacktraceEPmi" => no_frames, c"backtrace; the host provides none (0 frames)";
    c"_ZN2nn4diag6detail10VAbortImplEPKcS3_S3_iPKNS_6ResultEPKNS_2os17UserExceptionInfoES3_RSt9__va_list" => pn_diag_abort_message, c"SDK abort message";
    c"_ZN2nn4diag13GetSymbolNameEPcmm" => symbol_name, c"symbol name; the host provides none (empty string)";
}
