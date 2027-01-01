// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Live control of the replay while the game runs (`peanuts-docs/development/android/TESTING.md`, "Live control"): the host's
//! `DM_CTL` reader (`rt-horizon host_os/hid/control.rs` `run`, a thread that polls the file every 100 ms; the launcher points `DM_CTL` at
//! `<app files>/ctl.txt`) hands the replay's lines to [`dm_gfx_ctl`] here and to [`super::live`]:
//!
//! - `env KEY=VALUE`: a switch, from the next frame on; `env KEY=` clears it.
//! - `capture <n>`: the next n frames, a log line each: draws, skipped draws, render passes, full barriers, clears and copies,
//!   submissions, recording ms, GPU ms.
//! - `screenshot [path]`: the next presented game frame ([`super::screenshot`]).
//! - `stats`: log lines now: the last 60 frames' averages, the frame rate, placed memory, pipelines, the switches set live, and the
//!   images by content and by why they stay.
//!
//! Every answer is a log line starting `[vk] ctl:` (`tools/nxctl.sh` waits for them).

use super::super::cfmt::cut;
use super::live::switches_shown;
use super::replay::{gpb_gpu_ms, now_ns, passes_opened, vka_draw_stats};
use super::{lock, say, screenshot, text};
use std::ffi::{CStr, c_char, c_int};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicI64};

unsafe extern "C" {
    // vka_tex.c: full and stage-scoped barriers recorded
    static vka_n_bar: u64;
    static vka_n_sbar: u64;
    // rt-framegen
    fn nxhost_fps(out: *mut f32, n: c_int) -> c_int;
    // vka_exec.c, vka_mem.c, imgmem_plan/allocator.rs, vka_tex.c, replay_shaders.rs, vka_draw.c
    fn vka_exec_counts(ops: *mut u64, submissions: *mut u64, recording_ns: *mut u64);
    fn vka_mem_placed_bytes(peak: *mut u64) -> u64;
    fn vka_imem_stats(to: *mut c_char, n: usize);
    fn vka_tex_mem(images: *mut c_int, gpu_written: *mut u64) -> u64;
    fn vka_tex_alias_stats(to: *mut c_char, n: usize);
    fn vka_tex_cache_stats(to: *mut c_char, n: usize);
    fn vka_tex_big_stats(to: *mut c_char, n: usize);
    fn vka_tex_soft_stats(to: *mut c_char, n: usize);
    safe fn vka_tex_kind_log();
    safe fn vka_shader_imgdecl_count() -> u32;
    safe fn vka_shader_dyn_count(proven: c_int) -> u32;
    fn vka_shader_imgfloat_counts(made: *mut u32, refused: *mut u32);
    safe fn vka_draw_imgdecl_fallbacks() -> u32;
}

/// The counters at the start of a frame.
#[derive(Clone, Copy)]
struct Counters {
    frame: u64,
    at_ns: u64,
    /// Draws, skipped ones, dispatches, pipelines.
    draws: [u64; 4],
    passes: u64,
    barriers: u64,
    /// Clears and copies, submissions, recording time.
    work: [u64; 3],
}

const NONE: Counters = Counters {
    frame: 0,
    at_ns: 0,
    draws: [0; 4],
    passes: 0,
    barriers: 0,
    work: [0; 3],
};

const KEPT: usize = 128;

struct Frames {
    kept: [Counters; KEPT],
    /// The capture that runs: its first frame, 0 = none, and the one after its last.
    from: u64,
    to: u64,
}

static FRAMES: Mutex<Frames> = Mutex::new(Frames {
    kept: [NONE; KEPT],
    from: 0,
    to: 0,
});
static CAPTURE: AtomicI64 = AtomicI64::new(0);
static STATS: AtomicBool = AtomicBool::new(false);

impl Counters {
    fn now(frame: u64) -> Self {
        let mut c = Counters {
            frame,
            at_ns: now_ns(),
            passes: passes_opened(),
            ..NONE
        };
        let ([draws, skipped, dispatches, pipes], [ops, submissions, recording]) =
            (&mut c.draws, &mut c.work);
        // SAFETY: room for each; the barrier counts are the recording thread's.
        unsafe {
            vka_draw_stats(draws, skipped, dispatches, pipes);
            vka_exec_counts(ops, submissions, recording);
            let [full, scoped] = [&raw const vka_n_bar, &raw const vka_n_sbar];
            c.barriers = full.read_volatile() + scoped.read_volatile();
        }
        c
    }

    /// What came since `before`: nanoseconds, then draws, skipped, dispatches, passes, barriers, clears and copies, submissions,
    /// recording nanoseconds.
    fn since(&self, before: &Self) -> (u64, [u64; 7], u64) {
        let d = |i: usize| self.draws[i] - before.draws[i];
        let w = |i: usize| self.work[i] - before.work[i];
        let (passes, barriers) = (self.passes - before.passes, self.barriers - before.barriers);
        let counts = [d(0), d(1), d(2), passes, barriers, w(0), w(1)];
        (self.at_ns - before.at_ns, counts, w(2))
    }
}

impl Frames {
    fn at(&self, frame: u64) -> &Counters {
        &self.kept[(frame % KEPT as u64) as usize]
    }

    /// A captured frame's line, once its GPU time is in (8 frames on).
    fn captured(&self, f: u64) {
        let (a, b) = (self.at(f), self.at(f + 1));
        if a.frame != f || b.frame != f + 1 {
            return;
        }
        let (
            ns,
            [
                draws,
                skipped,
                dispatches,
                passes,
                barriers,
                ops,
                submissions,
            ],
            recording,
        ) = b.since(a);
        say!(
            "ctl: capture frame {f}: {:.2} ms, {draws} draws ({skipped} skipped), {dispatches} dispatches, {passes} render passes, {barriers} full barriers, {ops} clears / copies, {submissions} submissions; recording {:.2} ms, GPU {:.2} ms",
            ns as f64 / 1e6,
            recording as f64 / 1e6,
            gpb_gpu_ms(f)
        );
    }

    /// The statistics up to frame `f`, over as many of the last 60 frames as there are.
    fn stats(&self, f: u64) {
        let there = |n: &u64| self.at(f.wrapping_sub(*n)).frame == f.wrapping_sub(*n);
        let n = (2..=60).rev().find(there).unwrap_or(1);
        let (ns, counts, recording) = self.at(f).since(self.at(f.wrapping_sub(n)));
        let k = n as f64;
        let [
            draws,
            skipped,
            dispatches,
            passes,
            barriers,
            ops,
            submissions,
        ] = counts.map(|c| c as f64 / k);
        let times = (f.wrapping_sub(n)..f)
            .map(|f| gpb_gpu_ms(f))
            .filter(|ms| *ms >= 0.0);
        let (gpu, timed) = times.fold((0.0, 0), |(sum, n), ms| (sum + ms, n + 1));
        let gpu = if timed != 0 {
            gpu / f64::from(timed)
        } else {
            -1.0
        };
        let mut fps = [0f32; 5];
        let (mut peak, mut images, mut written) = (0, 0, 0);
        // SAFETY: room for each.
        let (placed, held) = unsafe {
            nxhost_fps(fps.as_mut_ptr(), fps.len() as c_int);
            let placed = vka_mem_placed_bytes(&mut peak);
            (placed, vka_tex_mem(&mut images, &mut written))
        };
        let mut switches = switches_shown();
        cut(&mut switches, 600);
        let mb = |bytes: u64| bytes as f64 / 1e6;
        say!(
            "ctl: stats at frame {f}, last {n} frames: {:.1} fps ({:.1} presented), {:.2} ms a frame; per frame {draws:.0} draws ({skipped:.0} skipped), {dispatches:.0} dispatches, {passes:.0} render passes, {barriers:.0} full barriers, {ops:.0} clears / copies, {submissions:.1} submissions, recording {:.2} ms, GPU {gpu:.2} ms ({timed} frames); placed memory {:.0} MB (peak {:.0}); images {:.0} MB ({images}; GPU-written {:.0} MB, from storage {:.0} MB); switches set live:{}",
            fps[0],
            fps[1],
            ns as f64 / 1e6 / k,
            recording as f64 / 1e6 / k,
            mb(placed),
            mb(peak),
            mb(held),
            mb(written),
            mb(held.wrapping_sub(written)),
            if switches.is_empty() {
                " none"
            } else {
                &switches
            }
        );
        said(vka_tex_alias_stats, 400);
        said(vka_tex_cache_stats, 700);
        say!(
            "ctl: shader images in their declared format: {} shaders, {} bindings in their own format instead",
            vka_shader_imgdecl_count(),
            vka_draw_imgdecl_fallbacks()
        );
        say!(
            "ctl: dynamic texture handles: {} shaders proven to read them from c2's tables (loaded), {} not proven (refused)",
            vka_shader_dyn_count(1),
            vka_shader_dyn_count(0)
        );
        let (mut made, mut refused) = (0, 0);
        // SAFETY: room for both.
        unsafe { vka_shader_imgfloat_counts(&mut made, &mut refused) };
        say!(
            "ctl: integer storage images read as float images: {made} compute modules made, {refused} refused (DM_VK_IMG_FLOAT)"
        );
        said(vka_imem_stats, 600);
        said(vka_tex_big_stats, 1000);
        said(vka_tex_soft_stats, 300);
        vka_tex_kind_log();
    }
}

/// A line the C side writes; [`vka_tex_big_stats`] may have none.
fn said(line: unsafe extern "C" fn(*mut c_char, usize), size: usize) {
    let mut b = vec![0; size];
    // SAFETY: room for a line of that size, a string then.
    let line = unsafe {
        line(b.as_mut_ptr(), size);
        text(b.as_ptr())
    };
    if !line.is_empty() {
        say!("ctl: {line}");
    }
}

/// `gpb_set_frame`: a frame begins.
#[unsafe(no_mangle)]
extern "C" fn vka_ctl_frame(f: u64) {
    let mut s = lock(&FRAMES);
    s.kept[(f % KEPT as u64) as usize] = Counters::now(f);
    let asked = CAPTURE.load(Relaxed);
    if asked > 0 {
        if s.from == 0 {
            (s.from, s.to) = (f, f + asked as u64);
            say!("ctl: capture of frames {f}-{} begins", s.to - 1);
        }
        CAPTURE.store(0, SeqCst);
    }
    // GPU time is in 8 frames late
    if s.from != 0 && f >= 9 && f - 9 >= s.from {
        s.captured(f - 9);
        if f - 9 + 1 >= s.to {
            say!("ctl: capture done");
            (s.from, s.to) = (0, 0);
        }
    }
    if STATS.swap(false, Relaxed) {
        s.stats(f);
    }
}

/// The control thread (`rt-horizon host_os/hid/control.rs` `run`): 1 = a line for the replay, taken.
///
/// # Safety
///
/// `line` is a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_gfx_ctl(line: *const c_char) -> c_int {
    // SAFETY: the caller's.
    let line = unsafe { CStr::from_ptr(line) };
    let after = |command: &str| {
        let rest = line.to_bytes_with_nul().strip_prefix(command.as_bytes())?;
        let rest = match rest[0] {
            0 => rest,
            b' ' => &rest[1..],
            _ => return None,
        };
        CStr::from_bytes_with_nul(rest).ok()
    };
    if let Some(count) = after("capture") {
        // SAFETY: a string.
        let n = match unsafe { libc::strtol(count.as_ptr(), null_mut(), 10) } {
            n if n <= 0 => 60,
            n => n.min(KEPT as i64 - 16),
        };
        let s = lock(&FRAMES);
        if s.from != 0 {
            say!(
                "ctl: capture: one is running (frames {}-{})",
                s.from,
                s.to - 1
            );
        } else {
            CAPTURE.store(n, SeqCst);
            say!("ctl: capture of the next {n} frames queued");
        }
        return 1;
    }
    if let Some(path) = after("screenshot") {
        let path = path.to_bytes_with_nul();
        let start = path.iter().position(|c| *c != b' ').unwrap_or(0);
        let path = CStr::from_bytes_with_nul(&path[start..]).unwrap_or_default();
        screenshot::ask(path);
        say!(
            "ctl: screenshot of the next frame queued{}{}",
            if path.is_empty() { "" } else { " → " },
            path.to_string_lossy()
        );
        return 1;
    }
    if line == c"stats" {
        STATS.store(true, SeqCst);
        return 1;
    }
    0
}
