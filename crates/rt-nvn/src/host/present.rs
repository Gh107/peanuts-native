// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nvnWindowAcquireTexture` and `nvnQueuePresentTexture`: when a frame may go on, and its present. A present only enqueues, as on
//! the console; its image comes back once it was shown and one period is over, and the acquire is what waits for that. (Games often
//! present while they hold a lock.)

use super::rate::{self, native_wait, sleep_until};
use super::submit::{Admitted, HOST_NS};
use super::syncs::gpb_last_fence;
use super::{cmd_memory, frame, guest_ns, now_ns, pools, shader_pools};
use crate::frame_stats::pn_nvn_fs_present;
use crate::record::{PnNvnImpl, implementations};
use crate::syncs::pn_nvn_sync_acquired;
use rt_config::env_store::det_clock_step;
use rt_config::log::log;
use rt_config::nvn::{PresentLag, det_clock_paced, present_lags};
use rt_ir::objects::{PnNvnSync, PnNvnTexture, PnNvnWindow};
use rt_scheduler::frame_rate::PnRatePresent;
use rt_scheduler::latency::pn_sched_latency_handed;
use rt_scheduler::present::{pn_sched_present_pace, pn_sched_window_image};
use std::ffi::{c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

unsafe extern "C" {
    // vka_present.c
    fn gpb_present(t: *const PnNvnTexture, period: f64, crop: *const c_int) -> u64;
    safe fn gpb_present_wait(ticket: u64);
    safe fn gpb_acquire_fence(presented: u64) -> u64;
    /// The present and raw screenshots flip by it.
    safe fn gpb_set_present_origin_lower_left(on: c_int);
    /// A period in whole refreshes of the panel as measured (`DM_VK_PACE_PANEL`).
    safe fn vka_panel_tick(period: u64) -> u64;
    // vka_exec.c
    safe fn gpb_set_frame(frame: u64);
    // rt-vk-backend diag/host/capture.rs (`DM_NVN_CAPTURE`)
    fn nvn_cap_present(t: *const PnNvnTexture, crop: *const c_int);
    // rt-horizon host_os/vi.rs: the crop the game last gave its layer, 0 for none; the layer's frame history
    fn dm_vi_layer_crop(crop: *mut c_int);
    safe fn dm_vi_frame_queued(frame: u64);
    // rt-horizon host_os/guest_clock.rs, ue_cvar.rs
    safe fn dm_detclock_enabled() -> c_int;
    safe fn dm_ue_cvar_tick();
    // rt-horizon host_os/fps_lock.rs
    safe fn dm_fps_lock_tick();
    safe fn dm_fps_step_fold();
    safe fn usleep(us: u32) -> c_int;
}

type Window = PnNvnWindow;

/// Since the last present: the acquires' waits for their time and for the present queue, when the first one returned (the frame's
/// start; 0: none yet) and how long it was paced. An acquire may come from another thread than the present.
pub(super) static ACQUIRE_NS: AtomicU64 = AtomicU64::new(0);
pub(super) static QUEUE_NS: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicU64 = AtomicU64::new(0);
static PACED_NS: AtomicU64 = AtomicU64::new(0);

/// `DM_DETCLOCK_PACE` (the screenshots' check): the guest's clock moves by frame, and a frame takes at least that long on the wall.
/// The frame count and the time in the game are the same in every run, and the loading thread has at least a step a frame; on a busy
/// machine frames only get slower, so the picture of "the Nth frame after the message" does not depend on the load.
fn pace_by_step() {
    static STEP: OnceLock<u64> = OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(0);
    let step = *STEP.get_or_init(|| {
        if det_clock_paced() {
            det_clock_step()
        } else {
            0
        }
    });
    if step != 0 {
        let last = LAST.load(Relaxed);
        if last != 0 {
            sleep_until(last + step);
        }
        LAST.store(now_ns(), Relaxed);
    }
}

unsafe extern "C" fn acquire(w: *mut Window, s: *mut PnNvnSync, index: *mut c_int) -> c_int {
    // The window by its address only: another thread may present to it meanwhile.
    // SAFETY: the game's objects.
    unsafe {
        let image = pn_sched_window_image((*w).order, (*w).ntex, (*w).nactive);
        let i = image.index as usize;
        index.write(i as c_int);
        (*w).order = image.order;
        let stepped = dm_detclock_enabled() != 0;
        let (at, now) = ((*w).avail[i], if stepped { guest_ns() } else { now_ns() });
        let wait = at.saturating_sub(now);
        let mut paced = 0;
        if stepped {
            pace_by_step();
        } else {
            let interval = (*w).interval;
            rate::declare_deadline(interval, rate::period(interval));
            let from = now_ns();
            if wait != 0 {
                sleep_until(at);
            }
            paced = now_ns() - from;
        }
        native_wait(|| {
            ACQUIRE_NS.fetch_add(wait, Relaxed);
            let late = if wait != 0 {
                now_ns().wrapping_sub(at)
            } else {
                0
            };
            frame::row(frame::count(), c"@late_ms", late as f64 / 1e6);
            // The present thread may be a whole round of the chain behind, with this image's last present still to do.
            let ticket = (*w).ticket[i];
            if ticket != 0 {
                let from = now_ns();
                gpb_present_wait(ticket);
                QUEUE_NS.fetch_add(now_ns() - from, Relaxed);
            }
        });
        if !s.is_null() {
            pn_nvn_sync_acquired(s, gpb_acquire_fence((*w).pfence[i]));
        }
        if STARTED.load(Relaxed) == 0 {
            PACED_NS.store(paced, Relaxed);
            STARTED.store(now_ns(), Relaxed);
        }
    }
    0
}

/// NVN 53 (Super Mario 3D World + Bowser's Fury): the queue waits for the image on the GPU, and there is no sync. The host replays in
/// the order of the submissions, so later commands come after earlier presents.
unsafe extern "C" fn queue_acquire(_: *mut c_void, w: *mut Window, index: *mut c_int) -> c_int {
    // SAFETY: the game's call.
    unsafe { acquire(w, std::ptr::null_mut(), index) }
}

/// The crop a present shows: the window's own, else the vi layer's. On the Switch both become the crop of the buffer queued to the
/// layer. Link's Awakening crops only its layer: in handheld mode it draws 1280x720 into its 1920x1080 window textures. One of the
/// layer that does not fit is said once, and the whole texture is shown.
fn crop_of(window: [i32; 4], width: i32, height: i32) -> [i32; 4] {
    if window[2] != 0 || window[3] != 0 {
        return window;
    }
    let mut layer = [0; 4];
    // SAFETY: room for it.
    unsafe { dm_vi_layer_crop(layer.as_mut_ptr()) };
    let [x, y, w, h] = layer;
    if w == 0 || h == 0 {
        return window;
    }
    if x + w > width || y + h > height {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            log(format_args!(
                "[RED] vi layer crop {x},{y} {w}x{h} does not fit the window texture {width}x{height}: the present shows the whole texture"
            ));
        }
        return window;
    }
    layer
}

/// `DM_TEST_PRESENT_LAG`: the occasional slow frame of a phone (Mario 1.2.1 then sets present interval 2, by which the pacer has to
/// hold frames), or with a run of three a hitch that moves the frame step up ("1,10;1200,30,3": 10 ms on every frame, and 30 more on
/// three in a row every 1,200).
fn lag(present: u64) {
    static LAGS: OnceLock<Vec<PresentLag>> = OnceLock::new();
    let lags = LAGS.get_or_init(|| {
        let lags = present_lags();
        for l in &lags {
            log(format_args!(
                "DM_TEST_PRESENT_LAG: every {} presents, sleep an extra {} ms ({} presents in a row)",
                l.every, l.ms, l.run
            ));
        }
        lags
    });
    let due = |l: &&PresentLag| present % u64::from(l.every) < u64::from(l.run);
    let ms: i32 = lags.iter().filter(due).map(|l| l.ms).sum();
    if ms != 0 {
        usleep((ms as u32).wrapping_mul(1000));
    }
}

unsafe extern "C" fn present(_: *mut c_void, w: *mut Window, index: c_int) {
    // SAFETY: the game's window, by its address only (`acquire`).
    let (presents, interval, origin, chain) = unsafe {
        (*w).presents += 1;
        ((*w).presents, (*w).interval, (*w).origin_ll, (*w).ntex)
    };
    if matches!(presents, 1 | 60 | 300) {
        pools::census(presents);
    }
    shader_pools::report(presents);
    dm_fps_lock_tick();
    dm_ue_cvar_tick();
    let now_shown = PnRatePresent {
        present: presents,
        frame: frame::count(),
        start: STARTED.swap(0, Relaxed),
        waited: PACED_NS.swap(0, Relaxed),
    };
    if rate::presented(&now_shown) {
        dm_fps_step_fold();
    }
    rate::configure(interval);
    lag(presents);

    let shown = usize::try_from(index)
        .ok()
        .filter(|&i| i < 4 && index < chain);
    let admitted = Admitted::enter();
    let called = now_ns();
    let mut ticket = 0;
    if let Some(i) = shown {
        // SAFETY: the game's window and its texture.
        unsafe {
            let t = (*w).tex[i];
            let crop = crop_of((*w).crop, (*t).d.width as i32, (*t).d.height as i32);
            nvn_cap_present(t, crop.as_ptr());
            gpb_set_present_origin_lower_left(origin);
            ticket = gpb_present(t, rate::period(interval) as f64 / 1e9, crop.as_ptr());
            (*w).ticket[i] = ticket;
            (*w).pfence[i] = gpb_last_fence();
        }
    }
    drop(admitted);
    HOST_NS.fetch_add(now_ns() - called, Relaxed);
    // `DM_VK_PRESENT_EARLY`: the rest of the frame limiter's wait.
    sleep_until(pn_sched_latency_handed());

    let ended = frame::read(called, interval);
    frame::end();
    cmd_memory::frame_ended();
    frame::watch();
    let frames = frame::count();
    dm_vi_frame_queued(frames);
    frame::summary(frames);
    gpb_set_frame(frames);

    let period = rate::period(interval);
    let now = if dm_detclock_enabled() != 0 {
        guest_ns()
    } else {
        now_ns()
    };
    pn_nvn_fs_present(presents, rate::vsyncs(interval), ticket);
    // The slots are whole refreshes of the panel, not sixtieths of a second on the host's clock: an AYN Thor's panel runs at 59.83 Hz,
    // and the game outran it and waited about 24 ms in an acquire every few seconds. Only when the game may go on changes; the
    // period it is told stays.
    let tick = if dm_detclock_enabled() != 0 {
        period
    } else {
        vka_panel_tick(period)
    };
    frame::paced(period, tick);
    // SAFETY: as above.
    let slot = unsafe {
        let pace = pn_sched_present_pace((*w).pace, now, tick);
        (*w).pace = pace.beat;
        if let Ok(i @ 0..4) = usize::try_from(index) {
            (*w).avail[i] = if tick != 0 { pace.slot + tick } else { 0 };
        }
        pace.slot
    };
    static SLOT: AtomicU64 = AtomicU64::new(0);
    let before = SLOT.swap(slot, Relaxed);
    if before != 0 && tick != 0 {
        frame::row(
            ended,
            c"@display_ms",
            slot.wrapping_sub(before) as f64 / 1e6,
        );
    }
    frame::judge(ended, presents);
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnWindowAcquireTexture" => acquire,
    c"nvnQueueAcquireTexture" => queue_acquire,
    c"nvnQueuePresentTexture" => present,
};
