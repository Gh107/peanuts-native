// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! GPU time budget across starts. A draw whose pixel shader keeps the GPU on one job past the kernel's watchdog ends the
//! device (Super Mario Odyssey's loading frames on a Mali-G57 with its stock driver: one shader's 7x7x7 cell noise, too
//! expensive in that driver's code). When the device is lost, the GPU's last breadcrumb names the last pass it finished;
//! the pixel shaders of the pass after it are written to the guard's file (`guard.rs`) as hang keys. From the next start
//! on, a draw with such a shader is cut into scissor tiles, each its own pass and so its own GPU job; a key that hangs
//! again gets four times the tiles. Nothing here names a game or a driver.

use crate::guard::{GUARD, GuardState, save, set_line};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Hang keys kept per GPU and driver build.
pub const PN_BUDGET_MAX_HANGS: usize = 32;
/// Tiles for a key's first hang, and the most.
pub const PN_BUDGET_FIRST_TILES: u32 = 4;
pub const PN_BUDGET_MAX_TILES: u32 = 1024;
/// Draws remembered for the hang report (the GPU can be a whole submission of 1,000+ draws behind the recording).
const RING: usize = 8192;

pub fn clamp_tiles(t: u32) -> u32 {
    t.clamp(PN_BUDGET_FIRST_TILES, PN_BUDGET_MAX_TILES)
}

/// The pass that hung: the first noted pass after `last_done` (low 32 bits of the pass serial, as the breadcrumb holds
/// it); its pixel shaders, each once, in the order drawn.
pub fn hang_keys(noted: &[(u64, u64)], last_done: u32) -> Vec<u64> {
    let after = |p: u64| (p as u32).wrapping_sub(last_done);
    let Some(first) = noted
        .iter()
        .map(|&(p, _)| after(p))
        .filter(|d| (1..1 << 31).contains(d))
        .min()
    else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for &(p, k) in noted {
        if after(p) == first && k != 0 && !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

/// Records a hang of `keys`: a new key gets the first tiling, a known one four times its tiles (down to a pixel a tile
/// for a 32x32 target in five hangs: one key needed 1/343 of its work per job to pass).
pub fn record(s: &mut GuardState, keys: &[u64]) {
    for &k in keys {
        if let Some(h) = s.hangs.iter_mut().find(|h| h.0 == k) {
            h.1 = clamp_tiles(h.1.saturating_mul(4));
        } else if s.hangs.len() < PN_BUDGET_MAX_HANGS {
            s.hangs.push((k, PN_BUDGET_FIRST_TILES));
        }
    }
}

static ON: AtomicBool = AtomicBool::new(false);
static ANY: AtomicBool = AtomicBool::new(false);
static PASS: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];
static KEY: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];
static HEAD: AtomicUsize = AtomicUsize::new(0);

/// Retire the previous device's breadcrumbs before opening another guard.
pub(crate) fn close() {
    ANY.store(false, Ordering::Relaxed);
    if ON.swap(false, Ordering::Relaxed) {
        for pass in &PASS {
            pass.store(0, Ordering::Relaxed);
        }
        HEAD.store(0, Ordering::Relaxed);
    }
}

/// The guard opened with this state: notes run from now on, and tiles are looked up when it has hang keys.
pub(crate) fn loaded(s: &GuardState) {
    ON.store(true, Ordering::Relaxed);
    ANY.store(!s.hangs.is_empty(), Ordering::Relaxed);
}

/// Notes a draw: its pass serial and its pixel shader's key. Nothing while the guard is closed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_budget_note(pass: u64, ps_key: u64) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let i = HEAD.fetch_add(1, Ordering::Relaxed) % RING;
    KEY[i].store(ps_key, Ordering::Relaxed);
    PASS[i].store(pass, Ordering::Release);
}

/// The device was lost with `last_done` the breadcrumb's pass: the next pass's pixel shaders become hang keys in the
/// guard's file. Returns true when it recorded any, its log line in `pn_guard_line`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_budget_hang(last_done: u32) -> bool {
    let Ok(mut g) = GUARD.lock() else {
        return false;
    };
    let Some(l) = g.as_mut() else { return false };
    let noted: Vec<(u64, u64)> = (0..RING)
        .map(|i| {
            (
                PASS[i].load(Ordering::Acquire),
                KEY[i].load(Ordering::Relaxed),
            )
        })
        .filter(|e| e.0 != 0)
        .collect();
    let keys = hang_keys(&noted, last_done);
    if keys.is_empty() {
        return false;
    }
    record(&mut l.state, &keys);
    save(&l.path, &l.state);
    let list: Vec<String> = keys.iter().map(|k| format!("{k:016x}")).collect();
    set_line(&format!(
        "budget: the GPU hung in the pass after {last_done}; pixel shader(s) {} are drawn in tiles from the next start",
        list.join(", ")
    ))
}

/// Tiles to cut a draw with this pixel shader into: 0 = draw it whole.
#[unsafe(no_mangle)]
pub extern "C" fn pn_budget_tiles(ps_key: u64) -> u32 {
    if !ANY.load(Ordering::Relaxed) {
        return 0;
    }
    GUARD
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref()
                .and_then(|l| l.active_hangs.iter().find(|h| h.0 == ps_key).map(|h| h.1))
        })
        .unwrap_or(0)
}
