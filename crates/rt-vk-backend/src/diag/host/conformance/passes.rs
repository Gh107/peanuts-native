// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Many draws: four with barriers between them in one render pass (`rg.coalesce`), and a thousand a frame for some seconds
//! (`perf.soak`).

use super::super::super::conf_power::*;
use super::super::super::conf_submit::List;
use super::super::super::conformance::rgba8;
use super::super::live::switch;
use super::super::replay::*;
use super::super::scene::{COMPRESSIBLE, RGBA8, TINT, plain};
use super::scene::*;
use super::*;
use rt_ir::*;

unsafe extern "C" {
    // vka_draw.c: render passes, full and stage-scoped barriers, and those that kept their pass
    fn vka_rp_stats(passes: *mut u64, full: *mut u64, scoped: *mut u64, kept: *mut u64);
    // vka_exec.c
    fn vka_exec_counts(ops: *mut u64, submissions: *mut u64, recording_ns: *mut u64);
}

fn pass_counts() -> [u64; 4] {
    let mut c = [0; 4];
    let [passes, full, scoped, kept] = &mut c;
    // SAFETY: room for each.
    unsafe { vka_rp_stats(passes, full, scoped, kept) };
    c
}

/// A black target of 256x256 and the white triangle's draw into it.
fn black(s: &mut Scene, ids: [c_int; 2], half: f32) -> Result<(u64, Triangle, List), String> {
    let rt = s.image(plain(RGBA8, COMPRESSIBLE, 256, 256), 0);
    let white = s
        .white(ids, half, 256.0)
        .ok_or("sampler registration failed")?;
    let list = List::default()
        .put(OP_SET_RT, target(rt))
        .put(OP_SCISSOR, ALL);
    Ok((
        rt,
        white,
        list.put(OP_CLEAR_COLOR, colour([0.0, 0.0, 0.0, 1.0])),
    ))
}

pub(super) fn coalesce(_: &mut Suite, out: &mut Outcome) -> Status {
    match four_draws(out) {
        Ok(said) => {
            out.detail = said;
            Status::Pass
        }
        Err(why) => {
            out.detail = why;
            Status::Fail
        }
    }
}

fn four_draws(out: &mut Outcome) -> Result<String, String> {
    let mut s = Scene::new(16 * MIB, c"conformance rg.coalesce")?;
    let (rt, white, mut list) = black(&mut s, [402, 7], 0.8)?;
    for i in 0..4 {
        list = s.draw(list, white);
        if i < 3 {
            let bits = 0x1fff;
            list = list.put(OP_BARRIER, PBarrier { bits, pad: 0 });
        }
    }
    let results = s.pool.at(8 * MIB);
    let list = list.put(OP_COPY_T2B, read(rt, 128, 128, results)).end();
    let before = pass_counts();
    s.queue = Some(Queue::new());
    let ok = run(&list, SECONDS_2);
    let after = pass_counts();
    let delta: [u64; 4] = std::array::from_fn(|i| after[i] - before[i]);
    let [passes, full, scoped, kept] = delta;
    let (got, want) = (word(results, 0), rgba8(TINT));
    drop(s);
    // SAFETY: a string.
    let keep = switch(c"DM_VK_BAR_KEEP").map_or(1, |v| unsafe {
        libc::strtod(v.as_ptr(), std::ptr::null_mut())
    } as c_int);
    out.passes = Some(delta);
    out.number("rp_delta", passes);
    out.number("bar_full_delta", full);
    out.number("bar_scoped_delta", scoped);
    out.number("bar_kept_delta", kept);
    out.flag("bar_keep_on", keep != 0);
    out.flag("pixel_ok", ok && got == want);
    if !ok || got != want || passes != 1 || (keep != 0 && kept != 3) {
        return Err(format!(
            "ok={} px={got:08x}(want {want:08x}) rp={passes} bar_kept={kept}(keep={keep})",
            c_int::from(ok)
        ));
    }
    Ok(format!(
        "4 draws + 3 barriers -> rp={passes} bar_full={full} bar_scoped={scoped} bar_kept={kept}"
    ))
}

const DRAWS: u32 = 1000;
const WARMUP_FRAMES: u32 = 32;
const WARMUP: u64 = 1_500_000_000;
const POWER_EVERY: u64 = 200_000_000;

fn recording_ns() -> u64 {
    let (mut ops, mut submissions, mut ns) = (0, 0, 0);
    // SAFETY: room for each.
    unsafe { vka_exec_counts(&mut ops, &mut submissions, &mut ns) };
    ns
}

/// The start of what is measured, once the warm-up is over.
struct Measured {
    at: u64,
    frames: u32,
    /// The resident memory half way.
    middle: Option<f64>,
}

pub(super) fn soak(_: &mut Suite, out: &mut Outcome) -> Status {
    match thousand_draws(out) {
        Ok((status, said)) => {
            out.detail = said;
            status
        }
        Err(why) => {
            out.detail = why;
            Status::Fail
        }
    }
}

fn thousand_draws(out: &mut Outcome) -> Result<(Status, String), String> {
    let mut s = Scene::new(16 * MIB, c"conformance perf.soak")?;
    let (_, white, list) = black(&mut s, [403, 8], 0.6)?;
    let list = (1..DRAWS).fold(s.draw(list, white), |list, _| list.put(OP_DRAW, TRIANGLE));
    let list = list.end();
    let given = |key| Some(env_number(key, 0.0)).filter(|v| *v > 0.0);
    let seconds = given("DM_CONF_SOAK_SEC").unwrap_or(3.0);
    let least = given("DM_CONF_SOAK_FRAMES").map_or(30, |n| n as u32).max(1);

    s.queue = Some(Queue::new());
    let (at_first, heat_before) = (resident(), pn_vkb_conf_temp_c());
    let mut warming = monotonic();
    let (mut frames, mut timed_out, mut rounds) = (0, false, 0);
    let (mut power, mut power_at) = (vec![], 0);
    let mut measured: Option<Measured> = None;
    // the resident memory and the recording's time at the last start; 0.0 = no warm-up was over yet
    let (mut warm, mut recording) = (0.0, 0);
    let mut sample = || power.extend(Some(pn_vkb_conf_power_w()).filter(|w| *w > 0.0));
    loop {
        gpb_set_frame(u64::from(frames) + 1);
        if !run(&list, 5_000_000_000) {
            timed_out = true;
            break;
        }
        frames += 1;
        let now = monotonic();
        let Some(m) = &mut measured else {
            if frames >= WARMUP_FRAMES && now - warming >= WARMUP {
                measured = Some(Measured {
                    at: now,
                    frames,
                    middle: None,
                });
                (recording, warm) = (recording_ns(), resident());
                sample();
                power_at = now;
            }
            continue;
        };
        if now - power_at >= POWER_EVERY {
            sample();
            power_at = now;
        }
        let elapsed = (now - m.at) as f64 / 1e9;
        if m.middle.is_none() && elapsed >= seconds * 0.5 {
            m.middle = Some(resident());
        }
        if frames - m.frames < least || elapsed < seconds {
            continue;
        }
        // The first 10,000 frames or so fill what the replay and the driver keep (15 MiB with Qualcomm's), and a fast phone is still
        // in them here: growth that stops is no leak.
        rounds += 1;
        if resident() - m.middle.unwrap_or(0.0) <= 2.0 || rounds > 8 {
            break;
        }
        measured = None;
        warming = now;
    }
    gpb_finish();
    let recorded = recording_ns();
    let (ms, count) = match &measured {
        Some(m) => ((monotonic() - m.at) as f64 / 1e6, frames - m.frames),
        None => (1.0, frames),
    };
    let (at_end, heat_after) = (resident(), pn_vkb_conf_temp_c());
    drop(s);
    let base = if warm > 0.0 { warm } else { at_first };
    let half = measured.as_ref().and_then(|m| m.middle);
    let middle = half.unwrap_or(base);
    let warmup = if warm > 0.0 { warm - at_first } else { 0.0 };
    let (plateau, slope, delta) = (middle - base, at_end - middle, at_end - base);
    let a_frame = |ns: f64| {
        if count > 0 {
            ns / f64::from(count)
        } else {
            0.0
        }
    };
    // (an empty sum of floats is -0.0)
    let watts = power.iter().fold(0.0, |sum, w| sum + w) / power.len().max(1) as f64;
    let heat_known = heat_before > 0.0 && heat_after > 0.0;
    let perf = Perf {
        fps: f64::from(count) / if ms > 0.0 { ms / 1e3 } else { 0.001 },
        cpu_ms: a_frame((recorded - recording) as f64 / 1e6),
        gpu_ms: a_frame(ms),
        watts,
        heat: if heat_known {
            heat_after - heat_before
        } else {
            0.0
        },
        resident: delta,
    };
    if measured.is_some() && count > 0 {
        out.number("frames", count);
        out.decimal("fps_avg", perf.fps, 2);
        out.decimal("cpu_frame_ms", perf.cpu_ms, 3);
        out.decimal("gpu_frame_ms", perf.gpu_ms, 3);
    }
    if !power.is_empty() {
        out.decimal("power_w_avg", watts, 3);
    }
    if heat_known {
        out.decimal("temp_delta_c", perf.heat, 2);
    }
    if base > 0.0 && at_end > 0.0 {
        out.decimal("rss_delta_mb", delta, 3);
    }
    if measured.is_some() && count > 0 {
        let half = half.is_some_and(|half| half > 0.0);
        if warm > 0.0 && at_first > 0.0 {
            out.decimal("warmup_rss_mb", warmup, 3);
        }
        if half && base > 0.0 {
            out.decimal("plateau_rss_mb", plateau, 3);
        }
        if half && at_end > 0.0 {
            out.decimal("slope_rss_mb", slope, 3);
        }
    }
    out.flag("timed_out", timed_out);
    let memory = format!(
        "warmup_rss={warmup:.2} MiB plateau_rss={plateau:.2} MiB slope_rss={slope:.2} MiB rss_delta={delta:.2} MiB"
    );
    let said = if timed_out || slope > 2.0 || delta > 12.0 {
        let stuck = c_int::from(timed_out);
        (
            Status::Fail,
            format!("frames={frames} timed_out={stuck} {memory}"),
        )
    } else {
        let Perf {
            fps,
            cpu_ms,
            gpu_ms,
            ..
        } = perf;
        (
            Status::Pass,
            format!(
                "{count} frames x {DRAWS} draws: fps={fps:.1} cpu={cpu_ms:.2} ms frame={gpu_ms:.2} ms {memory}"
            ),
        )
    };
    out.perf = Some(perf);
    Ok(said)
}
