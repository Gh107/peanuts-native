// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the HAL says of the driver (`hal.probe`), what it chose for it (`hal.adaptive`), and the stall watchdog (`hal.watchdog`).

use super::super::super::conf_submit::List;
use super::super::replay::*;
use super::super::scene::{COMPRESSIBLE, RGBA8, plain};
use super::super::vk::*;
use super::scene::*;
use super::*;
use rt_gpu_hal::PnThermalLevel::{Cool, Critical, Hot, Warm};
use rt_gpu_hal::adaptive::*;
use rt_gpu_hal::timeline_wait::pn_hal_timeline_timeout_answer;
use rt_ir::{OP_SCISSOR, OP_SET_RT};
use std::ptr::null;
use std::time::Duration;

/// `vka_hal_info_t`, as far as this reads it.
#[repr(C)]
struct Info {
    backend: c_int,
    strategy: c_int,
    quirks: u32,
    bcn: [c_int; 2],
    flow: u32,
    multiplier: u32,
    prefers: [c_int; 4],
    ready: c_int,
    bcn_mask: u8,
    tier: u8,
    texture_mb: u32,
    staging_mb: u32,
    workers: u32,
    worker_mb: u32,
}

unsafe extern "C" {
    // vka_hal.c
    fn vka_hal_get() -> *const Info;
    safe fn vka_hal_device_tier() -> u8;
    safe fn vka_hal_bcn_native() -> c_int;
    // vka_dev.c
    safe fn vka_fence_last() -> u64;
    safe fn vka_wait_done(fence: u64, ns: u64) -> c_int;
    safe fn vka_wd_test_config(threshold_ms: u64, period_ms: u64);
    safe fn vka_wd_test_stall(call: c_int, ms: u32);
    safe fn vka_wd_dumps() -> u64;
    fn vka_wd_last(call: *mut c_int) -> u64;
    fn vka_wd_crumb(out: *mut [u32; 4]) -> c_int;
    fn vka_gpu_stuck(result: i32, what: *const c_char);
}

pub(super) fn probe(s: &mut Suite, out: &mut Outcome) -> Status {
    if s.profile.1 != 0 {
        let why = json_text(&s.profile.0, "error").unwrap_or_default();
        out.detail = format!("hal.probe error ({}): {}", s.profile.1, cut_to(why, 160));
        return Status::Fail;
    }
    let [backend, memory] = ["selected_backend", "memory_strategy"]
        .map(|key| cut_to(json_text(&s.profile.0, key).unwrap_or_default(), 64));
    out.detail = format!(
        "backend={backend} memory_strategy={memory} (before the device's own memory probes: hal.adaptive has the one in use)"
    );
    Status::Pass
}

/// One format of each BC family (`NVNformat`), with its bit in the HAL's mask as the driver has it.
pub(super) const FAMILIES: [(c_int, u8); 7] = [
    (0x42, 0x01),
    (0x43, 0x02),
    (0x44, 0x04),
    (0x49, 0x08),
    (0x4b, 0x10),
    (0x50, 0x20),
    (0x4d, 0x40),
];

pub(super) fn adaptive(s: &mut Suite, out: &mut Outcome) -> Status {
    // SAFETY: the HAL's answer, which stays, or null.
    let Some(hal) = (unsafe { vka_hal_get().as_ref() }).filter(|hal| hal.ready != 0) else {
        out.detail = "vka_hal_get() not initialized after vka_init()".into();
        return Status::Fail;
    };
    match adapted(s, hal) {
        Ok(said) => {
            out.path = "native".into();
            out.detail = said;
            Status::Pass
        }
        Err(why) => {
            out.detail = why;
            Status::Fail
        }
    }
}

fn adapted(s: &Suite, hal: &Info) -> Result<String, String> {
    let tier = vka_hal_device_tier();
    let empty = [hal.texture_mb, hal.staging_mb, hal.workers, hal.worker_mb].contains(&0);
    if tier != hal.tier || tier > 2 || empty {
        return Err(format!(
            "invalid HAL tier/budgets: tier={tier}/{} tex={} stg={} workers={} pmem={}",
            hal.tier, hal.texture_mb, hal.staging_mb, hal.workers, hal.worker_mb
        ));
    }
    let mask = vka_hal_bcn_mask();
    let (fallback, native) = (vka_hal_bcn_fallback(), vka_hal_bcn_native());
    if mask != hal.bcn_mask
        || (s.force_bcn_fallback && mask != 0)
        || (fallback != 0) != (mask != 0x7f)
        || (native != 0) != (mask != 0)
    {
        return Err(format!(
            "bcn_mask mismatch: mask=0x{mask:02x} info=0x{:02x} force_fb={} fb={fallback} nat={native}",
            hal.bcn_mask,
            c_int::from(s.force_bcn_fallback)
        ));
    }
    for (format, bit) in FAMILIES {
        let expected = c_int::from(mask & bit == 0);
        if vka_hal_bcn_needs_fallback(format) != expected {
            return Err(format!(
                "per-format BCn mismatch: nvn=0x{format:02x} mask=0x{mask:02x} expect_fb={expected}"
            ));
        }
    }
    if vka_hal_bcn_needs_fallback(RGBA8) != 0 {
        return Err("non-BCn format flagged for BCn fallback".into());
    }

    let base = if hal.flow != 0 { hal.flow } else { 60 }.min(100);
    let mut state = adapt_init(base);
    let mut step = |temperature, status, available, frame| {
        let sample = PnAdaptiveSample {
            temp_c_tenths: temperature,
            android_thermal_status: status,
            avail_ram_mb: available,
            total_ram_mb: 8000,
            frame_ms_tenths: frame,
            target_frame_ms_tenths: 166,
            psi_some_x100: 0,
            psi_full_x100: 0,
            major_faults_per_s: 0,
        };
        adapt_step(&mut state, &sample)
    };
    let level = |a: &PnAdaptiveAdvice| (a.thermal_level as u32, a.mem_pressure as u32);
    let paused = |a: &PnAdaptiveAdvice| c_int::from(a.pause_lsfg);

    let cool = step(420, 0, 3500, 166);
    if cool.thermal_level != Cool
        || cool.mem_pressure != PnMemPressure::Normal
        || cool.pause_lsfg
        || cool.lsfg_flow_pct != base
        || cool.staging_burst_pct != 100
    {
        let (heat, memory) = level(&cool);
        return Err(format!(
            "adapt step1 cool failed: th={heat} mem={memory} pause={} flow={} stg={}",
            paused(&cool),
            cool.lsfg_flow_pct,
            cool.staging_burst_pct
        ));
    }
    let warm = step(660, 1, 3500, 166);
    if warm.thermal_level != Warm || warm.lsfg_flow_pct >= base || warm.staging_burst_pct > 75 {
        return Err(format!(
            "adapt step2 warm failed: th={} flow={}(base={base}) stg={}",
            level(&warm).0,
            warm.lsfg_flow_pct,
            warm.staging_burst_pct
        ));
    }
    // (an 8 GB phone: tight under 1280 MiB, critical under 800)
    let hot = step(760, 3, 1000, 200);
    if hot.thermal_level != Hot
        || hot.mem_pressure != PnMemPressure::Tight
        || hot.lsfg_flow_pct >= warm.lsfg_flow_pct
        || hot.cache_trim_level < 1
    {
        let (heat, memory) = level(&hot);
        return Err(format!(
            "adapt step3 hot+tight failed: th={heat} mem={memory} flow={}(warm={}) trim={}",
            hot.lsfg_flow_pct, warm.lsfg_flow_pct, hot.cache_trim_level
        ));
    }
    let critical = step(860, 4, 300, 250);
    if critical.thermal_level != Critical
        || critical.mem_pressure != PnMemPressure::Critical
        || !critical.pause_lsfg
        || critical.gpu_floor_cap_pct != 0
    {
        let (heat, memory) = level(&critical);
        return Err(format!(
            "adapt step4 critical failed: th={heat} mem={memory} pause={} cap={}",
            paused(&critical),
            critical.gpu_floor_cap_pct
        ));
    }
    // 82.5 C is above 85.0 - 4.0: a single tick cannot drop critical
    let held = step(825, 0, 2000, 166);
    if held.thermal_level != Critical {
        return Err(format!(
            "adapt step5 hysteresis hold failed: th={} (expected critical)",
            level(&held).0
        ));
    }
    // three cool ticks step down from it
    let [_, _, down] = [(); 3].map(|()| step(420, 0, 4000, 166));
    if down.thermal_level == Critical || down.mem_pressure == PnMemPressure::Critical {
        let (heat, memory) = level(&down);
        return Err(format!(
            "adapt step6 cooldown failed: th={heat} mem={memory}"
        ));
    }
    let tier = ["low", "mid", "high"][usize::from(tier)];
    // SAFETY: the replay's device and its functions of these names, or null.
    let timeout = unsafe {
        let [create, destroy] =
            [c"vkCreateSemaphore", c"vkDestroySemaphore"].map(|name| vka_fn(name.as_ptr()));
        pn_hal_timeline_timeout_answer(vka_replay_device().device, create, destroy)
    };
    Ok(format!(
        "memory={} tier={tier} bcn_mask=0x{mask:02x} quirks={} tex_cache={}MB staging={}MB workers={} flow={}->{}->{}->pause(ok) timeline_timeout={timeout}",
        memory_name(),
        Hex(hal.quirks.into()),
        hal.texture_mb,
        hal.staging_mb,
        hal.workers,
        cool.lsfg_flow_pct,
        warm.lsfg_flow_pct,
        hot.lsfg_flow_pct
    ))
}

const THRESHOLD: u64 = 300;
const PERIOD: u64 = 50;
const STALL: u64 = 800;
/// `VKA_WD_*`.
const NONE: c_int = 0;
const SUBMIT: c_int = 1;
const WAIT_FENCES: c_int = 2;
const WAIT_SEMAPHORES: c_int = 3;
const GUEST_WAIT: c_int = 8;

/// Waits for a dump after so many.
fn dumped(since: u64, ms: u64) -> bool {
    for _ in 0..ms / 10 {
        if vka_wd_dumps() != since {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    vka_wd_dumps() != since
}

/// `hal.watchdog`: the stall watchdog (`vka_dev.c`, `DM_VK_WATCHDOG`) at a test threshold of 300 ms, checked every 50 ms. For each
/// blocking call kind this runner can reach, a one-shot stall of 800 ms is put into the next such call (inside the stamped call, as a
/// driver's would be), the call is made, and the dump must name that kind with an age within the threshold plus two check periods
/// (the scale of the exit check: 5 s and 1 s give a dump by 7 s). Reached here: a replay submission (`vkQueueSubmit`), the completion
/// thread's timeline wait (`vkWaitSemaphores`), a fence wait (`vkWaitForFences`) and a game thread's wait for a GPU fence
/// (`gpb_wait`). The stall goes into the next call of that kind on whatever thread makes it, and the dump names the oldest stamp: a
/// check that the call is named, not of which thread. Acquire, present and pipeline creation (no swapchain here) go through the same
/// wrappers.
pub(super) fn watchdog(_: &mut Suite, out: &mut Outcome) -> Status {
    vka_wd_test_config(THRESHOLD, PERIOD);
    // the checker, in 500 ms slices while it was off, picks up the period
    std::thread::sleep(Duration::from_millis(600));
    let device = vka_replay_device().device;
    let signalled = FenceInfo {
        flags: 1,
        ..Default::default()
    };
    let mut fence = 0;
    // SAFETY: a complete description.
    if unsafe { vkCreateFence(device, &signalled, null(), &mut fence) } != 0 {
        fence = 0;
    }
    let queue = Queue::new();
    let (mut named, mut latest, mut bad) = (0, 0, String::new());
    let limit = THRESHOLD + 2 * PERIOD + 50;
    for (call, name) in [
        (SUBMIT, "vkQueueSubmit"),
        (WAIT_SEMAPHORES, "vkWaitSemaphores"),
        (WAIT_FENCES, "vkWaitForFences"),
        (GUEST_WAIT, "guest fence wait"),
    ] {
        let before = vka_wd_dumps();
        if call != GUEST_WAIT {
            vka_wd_test_stall(call, STALL as u32);
        }
        let got = match call {
            // An empty submission: its vkQueueSubmit (on the replay thread, or this one inline), or the completion thread's timeline
            // wait for it, takes the stall. This thread looks for the dump before it waits for the fence itself, so its own wait is
            // no stall of the same age.
            SUBMIT | WAIT_SEMAPHORES => {
                let list = List::default().end();
                let done = submit(&list);
                let got = dumped(before, STALL + 2000);
                gpb_wait(done, 5_000_000_000);
                got
            }
            // a wait for the next fence, not submitted yet: a real stall of this thread (no injection)
            GUEST_WAIT => {
                vka_wait_done(vka_fence_last() + 1, STALL * 1_000_000);
                dumped(before, 500)
            }
            // on a signalled fence, from this thread
            _ => {
                if fence == 0 {
                    bad = "no fence".into();
                    break;
                }
                // SAFETY: the fence above.
                unsafe { vkWaitForFences(device, 1, &fence, 1, 1_000_000_000) };
                dumped(before, 500)
            }
        };
        let mut last = 0;
        // SAFETY: room for the call.
        let age = unsafe { vka_wd_last(&mut last) };
        if !got || last != call {
            if bad.is_empty() {
                let why = if got {
                    "a dump named another call"
                } else {
                    "no dump"
                };
                bad = format!("{name}: {why}");
            }
            vka_wd_test_stall(NONE, 0);
            continue;
        }
        named += 1;
        latest = latest.max(age);
        if age > limit && bad.is_empty() {
            bad = format!("{name} named at {age} ms (limit {limit})");
        }
        // the stalled call returns before the next case
        std::thread::sleep(Duration::from_millis(STALL + 100));
    }
    vka_wd_test_stall(NONE, 0); // (a case that broke off leaves no stall armed)
    let mut crumb = [0; 4];
    let mut crumb_ok = false;
    if bad.is_empty() {
        match breadcrumb(&mut crumb) {
            Ok(()) => crumb_ok = true,
            Err(why) => bad = why,
        }
    }
    if crumb_ok && device_loss_asked() {
        // The exit check of a lost device: declared for real (the replay submits nothing more), with the host kept running so the
        // report is written. The log's "GPU hang: the last pass the GPU finished (breadcrumb)" line must name the pass in this
        // scenario's detail.
        // SAFETY: the process's controls, or null; a string.
        unsafe {
            if let Some(live) = vka_rt_live().as_ref() {
                live.hang_exit
                    .store(false, std::sync::atomic::Ordering::Release);
            }
            vka_gpu_stuck(
                DEVICE_LOST,
                c"an injected device loss (testlab devlost)".as_ptr(),
            );
        }
        bad = format!(
            "injected device loss after frame {} pass {}",
            crumb[0], crumb[1]
        );
    }
    drop(queue);
    if fence != 0 {
        // SAFETY: its own, signalled all along.
        unsafe { vkDestroyFence(device, fence, null()) };
    }
    vka_wd_test_config(0, 0);
    out.number("wd_named", named);
    out.number("wd_max_age_ms", latest);
    out.flag("wd_crumb_ok", crumb_ok);
    if !bad.is_empty() {
        out.detail = format!("{named} of 4 named, {}", cut_to(bad, 160));
        return Status::Fail;
    }
    out.detail = format!(
        "4 of 4 blocking call kinds named, the latest at {latest} ms (threshold {THRESHOLD} ms, check period {PERIOD} ms); breadcrumb frame {} pass {}",
        crumb[0], crumb[1]
    );
    Status::Pass
}

/// One draw pass, waited for; the record the GPU wrote after it must name that pass (the frame and the replay's pass serial).
fn breadcrumb(crumb: &mut [u32; 4]) -> Result<(), String> {
    let mut s = Scene::new(8 * MIB, c"conformance hal.watchdog")?;
    let rt = s.image(plain(RGBA8, COMPRESSIBLE, 64, 64), 0);
    let white = s
        .white([409, 11], 0.8, 64.0)
        .ok_or("breadcrumb draw not recorded")?;
    let list = List::default()
        .put(OP_SET_RT, target(rt))
        .put(OP_SCISSOR, ALL);
    let list = s.draw(list, white).end();
    let done = run(&list, 3_000_000_000);
    let want = [vka_frame() as u32, passes_opened() as u32];
    // SAFETY: room for the record.
    let there = unsafe { vka_wd_crumb(crumb) } != 0;
    let right = there && crumb[..2] == want;
    if !done {
        return Err("breadcrumb draw did not finish".into());
    }
    if !right {
        return Err(format!(
            "breadcrumb frame {} pass {}, want frame {} pass {}",
            crumb[0], crumb[1], want[0], want[1]
        ));
    }
    Ok(())
}
