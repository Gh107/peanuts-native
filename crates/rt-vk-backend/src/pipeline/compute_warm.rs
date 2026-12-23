// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The compute warm-up (`DM_VK_CS_WARM`, after nx2androidX's compute_warm): a compute pipeline depends only on its shader and
//! the layout its bindings give, so every compute shader of the game's library can be made before the game first
//! dispatches it. A first dispatch otherwise made it on the frame path (45-105 ms each on Adreno by nx2androidX's count, one
//! of Ocarina of Time's 3.1 s) or was skipped until it was there, and the list has only what earlier runs met.
//!
//! One thread, `vk-cswarm`, after the list's and the preparing step, the cheapest first. Shaders known to compile long and
//! retyped variants, whose masks only a dispatch knows, are left out. So is a library with more than `max=` (256) compute
//! shaders: Monster Hunter Rise's 4096 or more ran a phone out of GPU memory in nx2androidX. On by default on Turnip, the
//! only driver it was measured on; Qualcomm's before 512.800 also holds ~6 MB outside the process per pipeline.

use super::describe::{COMPUTE, PnVkbPipelineShader};
use super::driver::log;
use super::gate::pn_vkb_long_load;
use super::make::Host;
use super::startup::{self, BUILDS};
use super::table::dispatch_ahead;
use super::threads::{start, stay_back};
use super::workers::{Dispatch, Pass, one, waiting_draws};
use super::{layouts::PnVkbLayout, prewarm::running};
use rt_pso::heavy::pn_heavy_has;
use std::thread::sleep;
use std::time::Duration;

pub fn begin(host: &'static Host) {
    let on = match host.cfg().map_or(-1, |c| c.pso.cs_warm) {
        ..0 => host.defaults().is_some_and(|d| d.cs_warm),
        set => set != 0,
    };
    if on {
        start(host, c"vk-cswarm", |host| one(|| warm_up(host)));
    }
}

fn warm_up(host: &'static Host) {
    while running() || startup::preparing() {
        sleep(Duration::from_millis(200));
    }
    let (most, least_mb, stop_ms) = host.cfg().map_or((256, 2048, 1000), |c| {
        (
            c.pso.cs_warm_max,
            c.pso.prewarm_mem_mb,
            c.pso.cs_warm_stop_ms,
        )
    });
    let Some(ask) = host.c.ahead.compute_shaders.filter(|_| most > 0) else {
        return;
    };
    let mut keys = vec![0; most as usize];
    // SAFETY: the host's function, room for that many.
    let n = unsafe { ask(keys.as_mut_ptr(), most) };
    if n > most {
        log(&format!(
            "compute warm-up: none, the library has {n} compute shaders (more than DM_VK_CS_WARM=1,max={most})"
        ));
    }
    if n <= 0 || n > most {
        return;
    }
    pn_vkb_long_load();
    let since = host.now();
    let (mut made, mut there, mut long, mut bad, mut left) = (0, 0, 0, 0, 0);
    let mut all: Vec<&PnVkbPipelineShader> = Vec::new();
    for key in &keys[..n as usize] {
        if pn_heavy_has(*key) {
            long += 1;
        } else if let Some(s) = host.c.ahead.shader(*key) {
            all.push(s);
        } else {
            bad += 1;
        }
    }
    all.sort_by_key(|s| s.cost());
    for (i, shader) in all.iter().enumerate() {
        if BUILDS.skipped() {
            break;
        }
        pause(host, least_mb / 2); // (half the list's: one thread)
        let mut stages = [None; 8];
        stages[COMPUTE] = Some(*shader);
        let Some(layout) = host.c.ahead.layout(&stages, true) else {
            bad += 1;
            continue;
        };
        let (new, ns) = make(host, shader, layout);
        if new {
            made += 1;
        } else {
            there += 1;
        }
        // The rest cost as much or more. Age of Calamity's 241 took 17 s of Turnip's one background slot, builds of 1.2-2.6 s
        // among them, of shaders the game dispatches retyped or not at all; Super Mario Odyssey's 41 take 51-103 ms each.
        if new && stop_ms != 0 && ns > u64::from(stop_ms) * 1_000_000 {
            left = all.len() - i - 1;
            break;
        }
        stay_back();
    }
    log(&format!(
        "compute warm-up: {made} of the library's {n} compute shaders made ahead in {:.1} s ({there} already there, {long} left out as long on this driver, {bad} not made, {left} left after a build past DM_VK_CS_WARM stop={stop_ms})",
        (host.now() - since) as f64 / 1e9
    ));
}

/// Waits while the app is in the background or less than `least_mb` is available.
fn pause(host: &Host, least_mb: u32) {
    host.pause(true);
    while (1..least_mb.into()).contains(&host.available_mb()) {
        sleep(Duration::from_millis(250));
        host.pause(true);
    }
}

/// Whether it was made now, and how long that took.
fn make(
    host: &'static Host,
    shader: &'static PnVkbPipelineShader,
    layout: PnVkbLayout,
) -> (bool, u64) {
    while waiting_draws() > 0 {
        sleep(Duration::from_millis(2));
        host.pause(true);
    }
    let _pass = Pass::wait(false, false, shader.key());
    let since = host.now();
    let d = Dispatch {
        shader,
        layout,
        retyped: [0; 5],
    };
    let made = dispatch_ahead(host, d, 0);
    (made, host.now() - since)
}
