// SPDX-License-Identifier: GPL-3.0-only
//! The lines of `DM_CTL` that look into the game's memory and change it, for trying a value while the game runs.

use super::super::module::modules;
use super::{Text, dm_guest_write_prepare, general, log, path, read_into, read_pointer};
use rt_config::log::Hex;
use std::ffi::{c_char, c_int};
use std::io::Write;

/// The TAutoConsoleVariable at main + `offset` holds at +0x10 the pointer to its value, the game thread's copy, then the render thread's; both are set.
fn set_variable(line: &str, offset: u64, bits: u32, shown: std::fmt::Arguments) {
    for m in modules().iter().filter(|m| m.name() == c"main") {
        let place = (m.base as u64).wrapping_add(offset).wrapping_add(0x10);
        let Some(value) = read_pointer(place) else {
            log(format_args!(
                "DM_CTL: {line} main+{}: no value pointer yet",
                Hex(offset)
            ));
            return;
        };
        for copy in [value, value + 4] {
            dm_guest_write_prepare(copy as usize, 4);
            // SAFETY: the variable's value, by the player's word.
            unsafe { (copy as *mut u32).write_volatile(bits) };
        }
        log(format_args!(
            "DM_CTL: {line} main+{} = {shown} (both copies at {})",
            Hex(offset),
            Hex(value)
        ));
    }
}

/// "cvarf <main offset> <value>": an Unreal console variable.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_cvar_f32(offset: u64, value: f32) {
    let shown = general(value);
    set_variable("cvarf", offset, value.to_bits(), format_args!("{shown}"));
}

/// "cvari <main offset> <value>": the same for an int one.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_cvar_i32(offset: u64, value: i32) {
    set_variable("cvari", offset, value as u32, format_args!("{value}"));
}

/// "peek <guest address> <count>": that many floats (and their bits), at most 64.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ctl_peek(address: u64, n: c_int) {
    for i in (0..n.min(64)).step_by(4) {
        let at = address.wrapping_add(4 * i as u64);
        let mut held = [0u32; 4];
        // SAFETY: room for them.
        if unsafe { read_into(at, held.as_mut_ptr().cast(), 4 * (n - i).min(4) as usize) } == 0 {
            log(format_args!("DM_CTL: peek {}: not readable", Hex(at)));
            return;
        }
        let [a, b, c, d] = held.map(|w| general(f32::from_bits(w)));
        let [e, f, g, h] = held;
        log(format_args!(
            "DM_CTL: peek {}: {a} {b} {c} {d} ({e:08x} {f:08x} {g:08x} {h:08x})",
            Hex(at)
        ));
    }
}

/// "memdump <guest address> <bytes> <path>": the game's memory to a file, up to the first page that cannot be read.
///
/// # Safety
/// `file` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_ctl_memdump(address: u64, n: u64, file: *const c_char) {
    const CHUNK: usize = 1 << 16;
    let shown = Text(file);
    // SAFETY: the caller's contract.
    let Ok(mut out) = std::fs::File::create(unsafe { path(file) }) else {
        log(format_args!("[RED] DM_CTL: memdump: cannot open {shown}"));
        return;
    };
    let (mut done, mut held) = (0, vec![0u8; CHUNK]);
    while done < n {
        let now = (n - done).min(CHUNK as u64) as usize;
        // SAFETY: room for them.
        if unsafe { read_into(address + done, held.as_mut_ptr().cast(), now) } == 0 {
            break;
        }
        let _ = out.write_all(&held[..now]);
        done += now as u64;
    }
    log(format_args!(
        "DM_CTL: memdump {}: {done} of {n} bytes → {shown}",
        Hex(address)
    ));
}
