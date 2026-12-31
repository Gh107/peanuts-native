// SPDX-License-Identifier: GPL-3.0-only
//! `DM_CTL=<file>`, for driving a game step by step from a shell: the lines appended to the file (read every 100 ms) are acted on at once. Look at a
//! screen, decide, press, look again: menus whose timing moves from run to run need no blind timed script.
//!
//! - "key[+key][~hold]" presses as a step of `DM_KEYS` does (0.15 s by default)
//! - "p<n> on|off|<keys>[~hold]" drives player n's controller, for local co-op
//! - "drag <x0> <y0> <x1> <y1> [seconds=0.3]" moves one finger in a straight line between two places of the picture and lifts it
//! - "shot <path>" saves the next presented frame as a PNG, "dump" logs what each guest thread waits on
//! - "fps <n>" sets the frame rate cap, "env KEY=VALUE" a switch of the renderer at its next frame, and the renderer takes its own lines ("capture <n>",
//!   "screenshot [path]", "stats"; rt-vk-backend `diag/host/ctl.rs`)
//! - "cvarf", "cvari", "peek" and "memdump" look into the game's memory (`fps_lock/console.rs`); "#…" is ignored
//!
//! On Android the launcher sets it to <app files>/ctl.txt, and `tools/nxctl.sh` appends to that. The reader starts at the file's end, so that an earlier
//! run's lines are not played again; a file that shrank (rewritten) is read from its start.

use super::super::fps_lock::{console, dm_fps_target_set};
use super::super::native::{HostThread, sleep_us};
use super::pad::dm_pad_set_player;
use super::{Hex, PLAYERS, SCRIPTED, SeqCst, Text, connect, keys, log};
use rt_config::env_store;
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_long, c_void};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;

unsafe extern "C" {
    // crash.c
    fn crash_dump_now(why: *const c_char);
    // rt-nvn, rt-vk-backend
    fn dm_gfx_shot_at(frames: c_long, path: *const c_char);
    fn dm_gfx_ctl_env(key: *const c_char, value: *const c_char);
    /// 1: the line was its.
    fn dm_gfx_ctl(line: *const c_char) -> c_int;
}

/// The longest line, its end included.
const LINE: usize = 1099;

extern "C" fn run(path: *mut c_void) -> *mut c_void {
    // SAFETY: `start` gave it a C string that stays.
    let path = Path::new(OsStr::from_bytes(
        unsafe { CStr::from_ptr(path.cast()) }.to_bytes(),
    ));
    let end = || File::open(path)?.seek(SeekFrom::End(0));
    let mut at = end().unwrap_or(0);
    loop {
        let _ = read_on(path, &mut at);
        sleep_us(100_000);
    }
}

fn read_on(path: &Path, at: &mut u64) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    if file.seek(SeekFrom::End(0))? < *at {
        *at = 0;
    }
    file.seek(SeekFrom::Start(*at))?;
    let mut lines = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = lines.read_until(b'\n', &mut line)?;
        if line.pop() != Some(b'\n') || n > LINE {
            return Ok(()); // still being written: read it next time
        }
        *at += n as u64;
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if let Ok(line) = CString::new(line.as_slice())
            && !matches!(line.to_bytes(), b"" | [b'#', ..])
        {
            // SAFETY: a C string.
            unsafe { act(&line) };
        }
    }
}

/// The number at the start of a text, and what is after it.
unsafe fn hex(text: *const c_char) -> (u64, *const c_char) {
    let mut end = null_mut();
    // SAFETY: the caller's C string.
    (unsafe { libc::strtoull(text, &mut end, 16) }, end)
}
unsafe fn integer(text: *const c_char) -> i32 {
    // SAFETY: the caller's C string.
    unsafe { libc::strtol(text, null_mut(), 0) as i32 }
}

unsafe fn act(line: &CStr) {
    let text = line.to_bytes();
    // SAFETY: the rest of the line, a C string too.
    let from = |n: usize| unsafe { CStr::from_ptr(line.as_ptr().add(n)) };
    let after = |word: &str| text.starts_with(word.as_bytes()).then(|| from(word.len()));
    if text == b"dump" {
        // SAFETY: a literal.
        unsafe { crash_dump_now(c"DM_CTL dump".as_ptr()) };
    } else if let [b'p', n @ b'2'..=b'8', b' ', ..] = text {
        player(usize::from(n - b'1'), from(3));
    } else if let Some(path) = after("shot ") {
        // SAFETY: a C string.
        unsafe { dm_gfx_shot_at(1, path.as_ptr()) };
        log(format_args!(
            "DM_CTL: screenshot of the next frame → {}",
            Text(path.as_ptr())
        ));
    } else if let Some(rest) = after("peek ") {
        // SAFETY: C strings.
        unsafe {
            let (address, rest) = hex(rest.as_ptr());
            console::peek(address, integer(rest));
        }
    } else if let Some(rest) = after("memdump ") {
        // SAFETY: C strings.
        unsafe {
            let (address, rest) = hex(rest.as_ptr());
            let mut path = null_mut();
            let n = libc::strtoull(rest, &mut path, 0);
            while *path == b' ' as c_char {
                path = path.add(1);
            }
            console::dump(address, n, path);
        }
    } else if let Some(rest) = after("cvari ") {
        // SAFETY: C strings.
        unsafe {
            let (offset, rest) = hex(rest.as_ptr());
            console::set_integer(offset, integer(rest));
        }
    } else if let Some(rest) = after("cvarf ") {
        // SAFETY: C strings.
        unsafe {
            let (offset, rest) = hex(rest.as_ptr());
            console::set_float(offset, libc::strtof(rest, null_mut()));
        }
    } else if let Some(rest) = after("fps ") {
        // SAFETY: C strings, a literal among them.
        let cap = unsafe {
            let cap = libc::atoi(rest.as_ptr());
            dm_fps_target_set(cap, c"DM_CTL fps".as_ptr());
            cap
        };
        log(format_args!("DM_CTL: fps {cap}"));
    } else if let Some(rest) = after("env ") {
        let spaces = rest.to_bytes().iter().take_while(|c| **c == b' ').count();
        set_switch(&rest.to_bytes()[spaces..]);
    // SAFETY: a C string.
    } else if unsafe { dm_gfx_ctl(line.as_ptr()) } != 0 {
        // the renderer's
    } else if let Some(rest) = after("drag ") {
        drag(rest);
    } else {
        press(line);
    }
}

/// Online play's keys are the launcher's alone (dev.peanuts.online.OnlineEnv). The host reads some at first use, so that a line must not set them while the
/// game runs either; the log has the key alone, never its value.
fn set_switch(line: &[u8]) {
    let mut parts = line.splitn(2, |c| *c == b'=');
    let (key, value) = (parts.next().unwrap_or_default(), parts.next());
    if line.starts_with(b"PN_ONLINE") || line.starts_with(b"PN_NEXTENDO_") {
        let end = line.iter().position(|c| matches!(c, b'=' | b' '));
        log(format_args!(
            "[RED] DM_CTL: env {}: online play's keys are the launcher's, not taken",
            String::from_utf8_lossy(&line[..end.unwrap_or(line.len())])
        ));
    } else if let Some(value) = value
        && let (Ok(key), Ok(value)) = (CString::new(key), CString::new(value))
    {
        // SAFETY: C strings.
        unsafe { dm_gfx_ctl_env(key.as_ptr(), value.as_ptr()) };
    }
}

/// One finger, a step every 8 ms.
fn drag(line: &CStr) {
    let (mut x0, mut y0, mut x1, mut y1, mut s) = (0f32, 0f32, 0f32, 0f32, 0.3f32);
    // SAFETY: a C string, and room for five numbers.
    let n = unsafe {
        libc::sscanf(
            line.as_ptr(),
            c"%f %f %f %f %f".as_ptr(),
            &raw mut x0,
            &raw mut y0,
            &raw mut x1,
            &raw mut y1,
            &raw mut s,
        )
    };
    if n < 4 {
        log(format_args!(
            "[RED] DM_CTL drag wants x0 y0 x1 y1 [seconds]"
        ));
        return;
    }
    let n = ((s / 0.008) as i32).max(2);
    log(format_args!(
        "DM_CTL: drag ({x0:.3},{y0:.3}) → ({x1:.3},{y1:.3}) over {s:.2} s"
    ));
    for i in 0..=n {
        let along = |from: f32, to: f32| from + (to - from) * i as f32 / n as f32;
        keys::touch_script(Some((along(x0, x1), along(y0, y1))));
        sleep_us((s * 1e6 / n as f32) as u32);
    }
    keys::touch_script(None);
}

fn press(line: &CStr) {
    let step = keys::parse_line(line);
    log(format_args!(
        "DM_CTL: press {} (hold {:.2} s)",
        Hex(step.btn),
        step.hold
    ));
    keys::press(&step);
    sleep_us((step.hold * 1e6) as u32);
    keys::let_go(&step);
}

/// Player n + 1's controller: "on" connects one with no physical one behind it, "off" lets it go, and keys connect it and press on that player's path (a
/// physical controller on the same player writes over it).
fn player(n: usize, line: &CStr) {
    debug_assert!(n < PLAYERS);
    let (bit, shown) = (1 << n, n + 1);
    if line == c"off" {
        SCRIPTED.fetch_and(!bit, SeqCst);
        connect();
        log(format_args!("DM_CTL: player {shown} disconnected"));
        return;
    }
    if SCRIPTED.fetch_or(bit, SeqCst) & bit == 0 {
        connect();
        log(format_args!("DM_CTL: player {shown} connected (scripted)"));
    }
    if line == c"on" {
        return;
    }
    let step = keys::parse_line(line);
    log(format_args!(
        "DM_CTL: player {shown} press {} (hold {:.2} s)",
        Hex(step.btn),
        step.hold
    ));
    let n = n as c_int;
    dm_pad_set_player(n, step.btn, step.lx, step.ly, step.rx, step.ry);
    sleep_us((step.hold * 1e6) as u32);
    dm_pad_set_player(n, 0, 0, 0, 0, 0);
}

pub fn start() {
    let Some(path) = env_store::control_file() else {
        return;
    };
    if let Some(thread) = HostThread::start(run, path.as_ptr().cast_mut().cast(), 0) {
        thread.detach();
        log(format_args!(
            "DM_CTL: reading key presses and screenshot requests from {}",
            Text(path.as_ptr())
        ));
    }
}
