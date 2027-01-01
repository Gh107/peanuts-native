// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame boundary, and the readings of a frame that [`crate::frame_stats`] logs. Only the host's own steps at a frame's end
//! (the guest's clock, the cheats, the memory limit) reach the game.

use super::present::{ACQUIRE_NS, QUEUE_NS};
use super::rate::{self, dm_thermal_now, gpb_gpu_ms};
use super::submit::{ALL_CPU_NS, CPU_NS, HOST_NS, WALL_NS, thread_cpu_ns};
use super::{calls_counted, now_ns};
use crate::frame_stats::*;
use crate::slots::*;
use crate::syncs::g_sync_ns;
use rt_config::log::log;
use rt_config::nvn::*;
use rt_memory::dirty::{pn_mem_dirty_mp_fail, pn_mem_dirty_mp_stats, pn_mem_dirty_stats};
use std::ffi::{CStr, c_char, c_int};
use std::ptr::null;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{LazyLock, Mutex, Once, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

unsafe extern "C" {
    // main.c: when the process started, on the clock of `now_ns`
    static g_t0_ns: u64;
    // vka_exec.c, vka_tex.c, vka_present.c, rt-vk-backend diag/host/perf, replay_pipelines.rs
    fn gpb_stats(passes: *mut u64, draws: *mut u64);
    fn gpb_pkg_stats(uploads: *mut u64, reuploads: *mut u64);
    fn gpb_create_stats(libraries: *mut u64, pipelines: *mut u64);
    fn gpb_create_ns(libraries: *mut u64, pipelines: *mut u64);
    fn gpb_hybrid_stats(draws: *mut u64, made: *mut u64, none: *mut u64);
    safe fn gpb_upload_bytes() -> u64;
    safe fn gpb_upload_ns_take() -> u64;
    safe fn gpb_drawable_ns_take() -> u64;
    safe fn gpb_cpu_tex_count() -> u32;
    safe fn gpb_presented_time(ticket: u64) -> f64;
    safe fn gpb_has_window() -> c_int;
    safe fn gpb_fps_target() -> c_int;
    fn gpb_frame_extra(frame: u64, to: *mut c_char, n: usize);
    fn gpb_gpu_extra(frame: u64, to: *mut c_char, n: usize);
    fn gpb_pso_line(to: *mut c_char, n: usize);
    fn nvn_tex_follow_counts(counts: *mut u64);
    safe fn vka_tex_follow_line(frame: u64);
    /// The panel's period, what the pacer ticks on, and the times on screen in refreshes.
    fn vka_panel_line(frame: u64, times: *const f64, n: u32, nominal: u64, tick: u64);
    // host_os/fs.rs, hle_thread.c, rt-horizon host_os/fps_lock.rs, rt-horizon host_os/hid.rs, host_os/cheats.rs
    fn dm_fs_time(open: *mut u64, read: *mut u64, bytes: *mut u64);
    fn dm_guest_wait_take(
        all: *mut u64,
        longest: *mut u64,
        slept: *mut u64,
        native: *mut u64,
        what: *mut c_char,
        n: usize,
    ) -> c_int;
    safe fn nxhost_fps_limit_get() -> c_int;
    safe fn dm_keys_stop();
    /// The Atmosphère cheat files: enabled cheats apply once a presented frame; the idle thread of about 60 Hz only covers gaps.
    safe fn dm_cheats_present();
    /// rt-horizon host_os/guest_clock.rs: `DM_DETCLOCK` moves the guest's clock by a step.
    safe fn dm_guest_frame_tick();
    // plat_android.c, libc
    safe fn plat_footprint_bytes() -> i64;
    fn getrusage(who: c_int, usage: *mut Usage) -> c_int;
    safe fn pthread_self() -> usize;
    safe fn _exit(code: c_int) -> !;
}

/// `struct rusage`. A `timeval` is seconds, then microseconds (the upper half of the word is padding on Apple's).
#[repr(C)]
#[derive(Default)]
struct Usage {
    user: [i64; 2],
    system: [i64; 2],
    before: [i64; 4],
    minor_faults: i64,
    major_faults: i64,
    after: [i64; 8],
}

impl Usage {
    fn cpu_ns(&self) -> u64 {
        let us = |[s, us]: [i64; 2]| s * 1_000_000 + i64::from(us as i32);
        (us(self.user) + us(self.system)) as u64 * 1000
    }
}

/// The frames presented so far.
pub(super) static FRAMES: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(super) fn count() -> u64 {
    FRAMES.load(Relaxed)
}

/// `nn::vi::GetLatestFrameNumber`, and the replay's frame of a capture.
#[unsafe(no_mangle)]
extern "C" fn dm_nvn_frame_count() -> u64 {
    count()
}

/// A row of `DM_NVN_TSV` and `DM_SLOWFRAME`.
pub(super) fn row(frame: u64, name: &'static CStr, value: f64) {
    static SET_UP: Once = Once::new();
    SET_UP.call_once(|| pn_nvn_fs_setup(slow_frames_told()));
    // SAFETY: a constant.
    unsafe { pn_nvn_fs_row(frame, name.as_ptr(), value) };
}

/// Two counts a function of the replay gives.
fn pair(read: unsafe extern "C" fn(*mut u64, *mut u64)) -> (u64, u64) {
    let (mut a, mut b) = (0, 0);
    // SAFETY: room for both.
    unsafe { read(&mut a, &mut b) };
    (a, b)
}

/// Seconds since the process started, of a time of [`now_ns`].
fn since_start(at: u64) -> u64 {
    // SAFETY: set before the game runs.
    at - unsafe { g_t0_ns }
}

/// The last present: when it was called and returned, and the replay's passes and draws then. 0: none yet.
struct Last {
    called: AtomicU64,
    returned: AtomicU64,
    passes: AtomicU64,
    draws: AtomicU64,
}
static LAST: Last = Last {
    called: AtomicU64::new(0),
    returned: AtomicU64::new(0),
    passes: AtomicU64::new(0),
    draws: AtomicU64::new(0),
};

/// `DM_MARK_DRAWS`, to read off the log how long a scene takes to come: a level's first 3D frame (Donkey Kong Bananza's title has 63
/// draws, its loading screen 6 to 9, the first level 5,500 and more). The count is the replay's, which can lag the presents and then
/// have several frames' draws at one present (a title frame showed 1,417): so 5 frames in a row, of which the first is named.
struct Mark {
    draws: i64,
    run: u32,
    first: (u64, f64, SystemTime),
}

fn mark(frame: u64, draws: u64) {
    static MARK: LazyLock<Mutex<Mark>> = LazyLock::new(|| {
        Mutex::new(Mark {
            draws: marked_draws(),
            run: 0,
            first: (0, 0.0, UNIX_EPOCH),
        })
    });
    let mut m = MARK.lock().unwrap_or_else(PoisonError::into_inner);
    if m.draws <= 0 {
        return;
    }
    if draws < m.draws as u64 {
        m.run = 0;
        return;
    }
    if m.run == 0 {
        let at = since_start(now_ns()) as f64 / 1e9;
        m.first = (frame, at, SystemTime::now());
    }
    m.run += 1;
    if m.run != 5 {
        return;
    }
    let (first, at, wall) = m.first;
    let wall = wall.duration_since(UNIX_EPOCH).unwrap_or_default();
    log(format_args!(
        "[mark] frame {first}: {draws} draws (DM_MARK_DRAWS {}, 5 frames in a row), {at:.2} s from process start, wall clock {}.{:03}",
        m.draws,
        wall.as_secs(),
        wall.subsec_millis()
    ));
    m.draws = 0;
    if mark_ends_keys() {
        dm_keys_stop();
    }
}

extern "C" fn long_frame(what: *const c_char) {
    // SAFETY: the line of `pn_nvn_fs_gpu`.
    let what = unsafe { CStr::from_ptr(what) };
    log(format_args!("[longframe] {}", what.to_string_lossy()));
}

/// What the frame that ends with this present took. `called` is when the game presented, `interval` the one it set. Gives the frame.
pub(super) fn read(called: u64, interval: c_int) -> u64 {
    let frame = count();
    let (passes, draws) = pair(gpb_stats);
    let drawn = LAST.draws.load(Relaxed);
    if drawn != 0 {
        mark(frame, draws - drawn);
    }
    // SAFETY: the slots were filled before the game ran.
    if unsafe { !nvn_real[0].is_null() || !nvn_real[1].is_null() } {
        // Every function but the submit records.
        // SAFETY: as many counters as names, raised atomically.
        unsafe {
            let ticks = (&raw mut nvn_prof_ticks).cast();
            let names = nvn_names.as_ptr().cast();
            pn_nvn_fs_prof(
                frame,
                ticks,
                names,
                PN_NVN_NAMES,
                rate::timebase().ns_per_tick(),
            );
        }
    }
    let before = LAST.called.load(Relaxed);
    if before != 0 {
        readings(frame, called, before, interval, (passes, draws));
    } else {
        HOST_NS.store(0, Relaxed);
    }
    ACQUIRE_NS.store(0, Relaxed);
    QUEUE_NS.store(0, Relaxed);
    if frame >= 8 {
        // The GPU is through with it by now.
        static TOLD: OnceLock<bool> = OnceLock::new();
        let told = *TOLD.get_or_init(long_frames_told);
        let ended = frame - 8;
        let note = told.then_some(long_frame as unsafe extern "C" fn(*const c_char));
        // SAFETY: the replay writes a C string.
        unsafe { pn_nvn_fs_gpu(ended, gpb_gpu_ms(ended), gpb_gpu_extra, note) };
    }
    LAST.called.store(called, Relaxed);
    LAST.passes.store(passes, Relaxed);
    LAST.draws.store(draws, Relaxed);
    frame
}

fn readings(frame: u64, called: u64, before: u64, interval: c_int, (passes, draws): (u64, u64)) {
    let mut usage = Usage::default();
    let (mut hybrid, mut none) = (0, 0);
    let mut follow = [0; PN_NVN_FS_FOLLOW];
    let [mut protects, mut protected_pages, mut protect_time] = [0; 3];
    let [mut open_time, mut read_time, mut read_bytes] = [0; 3];
    let [mut waits, mut longest_wait, mut sleeps, mut services] = [0; 4];
    let (mut what, mut replay) = ([0 as c_char; 96], [0 as c_char; 700]);
    // SAFETY: room for all of it.
    let waited = unsafe {
        getrusage(0, &mut usage);
        pn_mem_dirty_mp_stats(&mut protects, &mut protected_pages, &mut protect_time);
        gpb_hybrid_stats(&mut hybrid, &mut none, &mut none);
        nvn_tex_follow_counts(follow.as_mut_ptr());
        dm_fs_time(&mut open_time, &mut read_time, &mut read_bytes);
        gpb_frame_extra(frame, replay.as_mut_ptr(), replay.len());
        let [all, longest] = [&mut waits, &mut longest_wait];
        let (what, n) = (what.as_mut_ptr(), what.len());
        dm_guest_wait_take(all, longest, &mut sleeps, &mut services, what, n) != 0
    };
    let (uploads, reuploads) = pair(gpb_pkg_stats);
    let (libraries, pipelines) = pair(gpb_create_stats);
    let (library_time, pipeline_time) = pair(gpb_create_ns);
    let readings = PnNvnFrame {
        frame,
        called: since_start(called),
        now: since_start(now_ns()),
        took: called - before,
        worked: called - LAST.returned.load(Relaxed),
        submit: HOST_NS.swap(0, SeqCst),
        sync: g_sync_ns.swap(0, SeqCst),
        acquire: ACQUIRE_NS.load(Relaxed),
        queue: QUEUE_NS.load(Relaxed),
        submit_wall: WALL_NS.swap(0, SeqCst),
        submit_cpu: CPU_NS.swap(0, SeqCst),
        upload: gpb_upload_ns_take(),
        drawable: gpb_drawable_ns_take(),
        interval: rate::vsyncs(interval),
        passes: passes - LAST.passes.load(Relaxed),
        draws: draws - LAST.draws.load(Relaxed),
        thread: pthread_self() as u64,
        thread_cpu: thread_cpu_ns(),
        process_cpu: usage.cpu_ns(),
        major_faults: usage.major_faults as u64,
        minor_faults: usage.minor_faults as u64,
        write_faults: pair(pn_mem_dirty_stats).0,
        protects,
        protected_pages,
        protect_time,
        uploads,
        reuploads,
        upload_bytes: gpb_upload_bytes(),
        libraries,
        pipelines,
        library_time,
        pipeline_time,
        hybrid,
        follow,
        open_time,
        read_time,
        read_bytes,
        waits,
        longest_wait,
        waited_for: if waited { what.as_ptr() } else { null() },
        sleeps,
        services,
        replay: replay.as_ptr(),
    };
    // SAFETY: the readings and their C strings.
    unsafe { pn_nvn_fs_frame(&readings) };
}

/// The frame is over: its calls, and the next one's number.
pub(super) fn end() {
    static OPENED: Once = Once::new();
    OPENED.call_once(|| {
        let (listed, with_calls, path) = frame_table();
        // SAFETY: null or a C string.
        unsafe { pn_nvn_fs_open(listed, with_calls, path.map_or(null(), CStr::as_ptr)) };
    });
    let frame = count();
    if calls_counted() {
        // SAFETY: as many slots as names; the thunks raise the counts atomically.
        unsafe {
            let counts = (&raw mut nvn_slot).cast();
            let step = size_of::<PnNvnSlot>();
            pn_nvn_fs_calls(frame, counts, step, nvn_names.as_ptr().cast(), PN_NVN_NAMES);
        }
    } else if frame == 0 {
        log(format_args!(
            "[nvn] call counts off (DM_NVN_TSV_CALLS=1 turns them on)"
        ));
    }
    FRAMES.store(frame + 1, Relaxed);
}

/// What the host does at every frame's end.
pub(super) fn watch() {
    // `DM_MEM_CAP_GB`: a run that takes too much memory ends itself.
    let frame = count();
    if frame % 300 == 0
        && let Ok(bytes) = u64::try_from(plat_footprint_bytes())
    {
        static CAP: OnceLock<i64> = OnceLock::new();
        let (cap, mb) = (*CAP.get_or_init(memory_cap_gb), bytes >> 20);
        if cap > 0 && mb > cap as u64 * 1024 {
            log(format_args!(
                "[RED] memory watchdog: resident {mb} MB over the limit of {cap} GB (frame {frame}), exiting"
            ));
            _exit(86);
        }
    }
    dm_guest_frame_tick();
    dm_cheats_present();
}

/// The acquire pacer's period, and the one it used at the last present (`vka_panel_tick`).
static NOMINAL: AtomicU64 = AtomicU64::new(0);
static TICK: AtomicU64 = AtomicU64::new(0);

pub(super) fn paced(nominal: u64, tick: u64) {
    NOMINAL.store(nominal, Relaxed);
    TICK.store(tick, Relaxed);
}

/// The lines of a window of 300 frames.
pub(super) fn summary(frame: u64) {
    if !pn_nvn_fs_due(frame) {
        return;
    }
    pn_nvn_fs_timings(frame);
    let mut line = [0u8; 1024];
    // SAFETY: room for the line.
    unsafe { gpb_pso_line(line.as_mut_ptr().cast(), line.len()) };
    let line = CStr::from_bytes_until_nul(&line).unwrap_or_default();
    log(format_args!(
        "[nvn] pipelines up to frame {frame}: {}",
        line.to_string_lossy()
    ));
    let bytes = plat_footprint_bytes();
    let host = PnNvnFrameHost {
        target: gpb_fps_target(),
        limit: nxhost_fps_limit_get(),
        memory: if bytes >= 0 {
            bytes as f64 / 1_048_576.0
        } else {
            -1.0
        },
        brightness: -1.0,
        thermal: dm_thermal_now(),
    };
    let mut times = [0.0; 300];
    // SAFETY: room for the window's times.
    unsafe {
        let n = pn_nvn_fs_shown(frame, &host, times.as_mut_ptr());
        let (nominal, tick) = (NOMINAL.load(Relaxed), TICK.load(Relaxed));
        vka_panel_line(frame, times.as_ptr(), n, nominal, tick);
    }
    pn_nvn_fs_submits(frame, ALL_CPU_NS.load(SeqCst), pair(gpb_stats).1);
    let (uploads, reuploads) = pair(gpb_pkg_stats);
    let (faults, prepared) = pair(pn_mem_dirty_stats);
    let alive = gpb_cpu_tex_count();
    let (mut failed, mut error) = (0, 0);
    // SAFETY: room for both.
    unsafe { pn_mem_dirty_mp_fail(&mut failed, &mut error) };
    // The Vulkan replay keeps no count of the writes beside a texture and of the ones missed.
    log(format_args!(
        "[nvn] packaged textures: first uploads {uploads}, re-uploads on pool content change {reuploads}, writes beside a texture only (not re-uploaded) 0; write-protection faults {faults}, pages unprotected before host writes {prepared}; missed 0 (cumulative); CPU-written textures alive {alive}; mprotect failures {failed} (last errno {error})"
    ));
    vka_tex_follow_line(frame);
}

/// The frames whose times are in by now: 8 presents back.
pub(super) fn judge(frame: u64, presents: u64) {
    if presents > 9 {
        let n = presents - 8;
        let at = |present| gpb_presented_time(pn_nvn_fs_ticket(present));
        let (shown, before) = (at(n), at(n - 1));
        // SAFETY: set before the game runs.
        let start = unsafe { g_t0_ns } as f64 / 1e6;
        pn_nvn_fs_on_screen(
            frame.wrapping_sub(8),
            n,
            shown,
            before,
            gpb_fps_target(),
            start,
        );
    }
    if frame >= 8 {
        pn_nvn_fs_judge(frame - 8, gpb_has_window() != 0, gpb_fps_target());
    }
    LAST.returned.store(now_ns(), Relaxed);
}
