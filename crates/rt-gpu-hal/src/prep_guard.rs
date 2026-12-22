// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The preparing step's guard (`vka_pso.c` `pp_prepare`). One program's compile in the driver can take the process from
//! 1 GB to 8 GB in seconds (Super Mario Odyssey's program 5641 on 12 GB Adreno 740 phones), and nothing in the process
//! can end a compile once it has started: the low-memory killer ends the game first, and the next start resumes at the
//! same program. So before a thread compiles a program it writes the program's hash in its slot of a small file
//! (`<parts cache>.inflight`) and clears the slot when the compile is done. A slot still set at the next start is a
//! program the last run was in when it ended: it goes into a list of programs the step leaves out (`<parts cache>.skip`,
//! per driver as the parts cache is), and the step goes on without it (the game compiles it at its first draw).
//!
//! A compile can also hang in the driver without taking memory (Hogwarts Legacy on PanVK stayed at program 8,616 of
//! 20,773 overnight), and Play anyway waits for the threads to finish their programs. So the step's wait asks
//! [`pn_prep_gone`] about each thread: one that has been inside the same program for longer than
//! `DM_VK_PSO_PREP_STUCK_S` is given up: the program goes into `.skip` at once, the step goes on without the thread
//! (it is detached, and when the driver returns it ends without touching the step), and Play anyway starts the game.
//!
//! The files keep the layout the C guard wrote: `.inflight` = magic, then one hash per slot; `.skip` = magic, count,
//! hashes; native-endian 64-bit words. The pipelines made outside the step have a guard of their own, `compile_guard.rs`.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The step's threads at most (`PP_MAXT`).
pub const PN_PREP_SLOTS: usize = 8;
/// Programs left out at most (more would hide a step that fails for another reason).
pub const PN_PREP_SKIP_MAX: usize = 256;
const MAGIC: u64 = 0x3147_5050_5350_4e50;
const INFLIGHT_BYTES: usize = 8 * (1 + PN_PREP_SLOTS);

pub(crate) fn words(b: &[u8]) -> impl Iterator<Item = u64> + '_ {
    b.chunks_exact(8)
        .map(|c| u64::from_ne_bytes(c.try_into().unwrap_or([0; 8])))
}

/// Adds the slots still set in an `.inflight` file's bytes to `list` (each once, at most `PN_PREP_SKIP_MAX`); returns
/// how many were new. A file of another kind or a short one holds nothing.
pub fn absorb(inflight: &[u8], list: &mut Vec<u64>) -> usize {
    let mut w = words(inflight);
    if inflight.len() < INFLIGHT_BYTES || w.next() != Some(MAGIC) {
        return 0;
    }
    let mut added = 0;
    for h in w.take(PN_PREP_SLOTS) {
        if h != 0 && !list.contains(&h) && list.len() < PN_PREP_SKIP_MAX {
            list.push(h);
            added += 1;
        }
    }
    added
}

/// Reads a `.skip` file's bytes: its hashes, or none for a file of another kind.
pub fn read_skip(b: &[u8]) -> Vec<u64> {
    let mut w = words(b);
    if w.next() != Some(MAGIC) {
        return Vec::new();
    }
    let n = w.next().unwrap_or(0).min(PN_PREP_SKIP_MAX as u64) as usize;
    w.take(n).collect()
}

pub(crate) fn bytes(ws: &[u64]) -> Vec<u8> {
    ws.iter().flat_map(|w| w.to_ne_bytes()).collect()
}

#[cfg(unix)]
pub(crate) fn put(f: &File, b: &[u8], off: u64) {
    use std::os::unix::fs::FileExt;
    let _ = f.write_at(b, off);
}
#[cfg(windows)]
pub(crate) fn put(f: &File, b: &[u8], off: u64) {
    use std::os::windows::fs::FileExt;
    let _ = f.seek_write(b, off);
}

static INFLIGHT: Mutex<Option<File>> = Mutex::new(None);
static SKIP: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static ANY_SKIP: AtomicBool = AtomicBool::new(false);
static SKIP_PATH: Mutex<Option<String>> = Mutex::new(None);
/// When each thread entered its program (ns since the first call, +1; 0: in none; [`GIVEN_UP`]: given up while in it)
/// and which program. The checker and the thread hand a slot over through `SINCE` alone: the checker gives a thread
/// up only by swapping the time it read for `GIVEN_UP`, the thread leaves its program by swapping in 0.
static SINCE: [AtomicU64; PN_PREP_SLOTS] = [const { AtomicU64::new(0) }; PN_PREP_SLOTS];
static PROGRAM: [AtomicU64; PN_PREP_SLOTS] = [const { AtomicU64::new(0) }; PN_PREP_SLOTS];
/// Which thread it is, for the compile lock.
static THREAD: [AtomicU32; PN_PREP_SLOTS] = [const { AtomicU32::new(0) }; PN_PREP_SLOTS];
/// The threads given up (bit per slot), the limit (ms; 0: never) and how many were given up.
static GONE: AtomicU32 = AtomicU32::new(0);
static STUCK_MS: AtomicU64 = AtomicU64::new(0);
static SLOW: AtomicU32 = AtomicU32::new(0);
const GIVEN_UP: u64 = u64::MAX;
/// In `SINCE`: the thread waits for its turn in the driver (`compile_lock.rs`), its time stands still.
const WAITING: u64 = u64::MAX - 1;
thread_local! {
    /// The slot whose program this thread is in.
    #[allow(
        clippy::missing_const_for_thread_local,
        reason = "it is const; the lint misreads the pthread key expansion Android gets"
    )]
    static ME: Cell<Option<usize>> = const { Cell::new(None) };
}

fn now_ns() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

/// Writes the programs left out; false when the file could not be opened.
fn write_skip(path: &str, list: &[u64]) -> bool {
    let mut out = vec![MAGIC, list.len() as u64];
    out.extend_from_slice(list);
    let Some(o) = open_rw(path) else {
        return false;
    };
    let _ = o.set_len(0);
    put(&o, &bytes(&out), 0);
    true
}

pub(crate) fn open_rw(p: &str) -> Option<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p).ok()
}

/// Opens the guard beside the parts cache `base` (`on` = `DM_VK_PSO_PREP_GUARD`): reads the programs left out, adds those
/// the last run ended inside, and clears the slots; `stuck_ms` (`DM_VK_PSO_PREP_STUCK_S` in ms, 0: never) is how long
/// a thread may stay in one program before [`pn_prep_gone`] gives it up. Returns true when the last run ended inside
/// any, its log line in `pn_guard_line`.
///
/// # Safety
/// `base` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prep_open(base: *const c_char, on: bool, stuck_ms: u64) -> bool {
    STUCK_MS.store(stuck_ms, Ordering::Relaxed);
    GONE.store(0, Ordering::Relaxed);
    SLOW.store(0, Ordering::Relaxed);
    for s in &SINCE {
        s.store(0, Ordering::Relaxed);
    }
    if let Ok(mut p) = SKIP_PATH.lock() {
        *p = None;
    }
    if !on || base.is_null() {
        return false;
    }
    // SAFETY: NUL-terminated per contract.
    let base = unsafe { CStr::from_ptr(base) }
        .to_string_lossy()
        .into_owned();
    let skip_path = format!("{base}.skip");
    if let Ok(mut p) = SKIP_PATH.lock() {
        *p = Some(skip_path.clone());
    }
    let mut list = read_skip(&std::fs::read(&skip_path).unwrap_or_default());
    let Some(mut f) = open_rw(&format!("{base}.inflight")) else {
        set_skip(list);
        return false;
    };
    let mut cur = Vec::new();
    let _ = (&mut f).take(INFLIGHT_BYTES as u64).read_to_end(&mut cur);
    let added = absorb(&cur, &mut list);
    let mut line = None;
    if added > 0 {
        line = Some(ended_line(added, list.len()));
        write_skip(&skip_path, &list);
    }
    let mut clean = vec![0u64; 1 + PN_PREP_SLOTS];
    clean[0] = MAGIC;
    put(&f, &bytes(&clean), 0);
    set_skip(list);
    if let Ok(mut g) = INFLIGHT.lock() {
        *g = Some(f);
    }
    line.is_some_and(|l| crate::guard::set_line(&l))
}

fn set_skip(list: Vec<u64>) {
    ANY_SKIP.store(!list.is_empty(), Ordering::Relaxed);
    if let Ok(mut s) = SKIP.lock() {
        *s = list;
    }
}

/// Thread `me` is inside program `h` (0: inside none). A thread given up while inside its program
/// ([`pn_prep_gone`]) stays given up: it ends there.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prep_slot(me: c_int, h: u64) {
    if !(0..PN_PREP_SLOTS as c_int).contains(&me) {
        return;
    }
    let k = me as usize;
    ME.set((h != 0).then_some(k));
    if h != 0 {
        PROGRAM[k].store(h, Ordering::Relaxed);
        THREAD[k].store(crate::compile_guard::thread(), Ordering::Relaxed);
        SINCE[k].store(now_ns(), Ordering::Release);
    } else if SINCE[k].swap(0, Ordering::AcqRel) == GIVEN_UP {
        GONE.fetch_or(1 << k, Ordering::AcqRel);
    }
    if let Ok(g) = INFLIGHT.lock()
        && let Some(f) = g.as_ref()
    {
        put(f, &h.to_ne_bytes(), 8 * (1 + me as u64));
    }
}

/// Runs `turn`, which waits for this thread's turn in the driver. The wait is no part of the time its program takes: a
/// healthy program behind others would be given up just as it begins.
pub(crate) fn waiting<T>(turn: impl FnOnce() -> T) -> T {
    let Some(since) = ME.get().map(|k| &SINCE[k]) else {
        return turn();
    };
    let began = since.load(Ordering::Acquire);
    let now = now_ns();
    // (a thread given up already stays so)
    let stopped = began != GIVEN_UP
        && since
            .compare_exchange(began, WAITING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
    let r = turn();
    if stopped {
        since.store(now_ns() - now.saturating_sub(began), Ordering::Release);
    }
    r
}

/// Whether the step goes on without thread `me`: it was given up before, or it has been inside one program for longer
/// than the limit, and is given up now: the program goes into the programs left out (and, with the guard's files open,
/// `.skip`, so the next start leaves it out too) and the log says so.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prep_gone(me: c_int) -> bool {
    if !(0..PN_PREP_SLOTS as c_int).contains(&me) {
        return false;
    }
    let (k, bit) = (me as usize, 1u32 << me);
    if GONE.load(Ordering::Acquire) & bit != 0 {
        return true;
    }
    let (since, limit) = (
        SINCE[k].load(Ordering::Acquire),
        STUCK_MS.load(Ordering::Relaxed),
    );
    if since == GIVEN_UP {
        return true;
    }
    if since == 0 || since == WAITING || limit == 0 || now_ns().saturating_sub(since) < limit.saturating_mul(1_000_000)
    {
        return false;
    }
    // the program it is in now (read before the hand-over: the thread does not move on while SINCE holds its time)
    let h = PROGRAM[k].load(Ordering::Acquire);
    if SINCE[k]
        .compare_exchange(since, GIVEN_UP, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false; // it left its program meanwhile
    }
    GONE.fetch_or(bit, Ordering::AcqRel);
    crate::compile_lock::give_up(THREAD[k].load(Ordering::Relaxed));
    let n = SLOW.fetch_add(1, Ordering::Relaxed) + 1;
    let mut kept = false;
    if let Ok(mut s) = SKIP.lock() {
        if !s.contains(&h) && s.len() < PN_PREP_SKIP_MAX {
            s.push(h);
        }
        ANY_SKIP.store(true, Ordering::Relaxed);
        if let Ok(p) = SKIP_PATH.lock()
            && let Some(path) = p.as_deref()
            && s.contains(&h)
        {
            kept = write_skip(path, &s);
        }
    }
    use std::io::Write as _;
    let _ = writeln!(
        std::io::stderr(),
        "[dm] preparing shaders: program {h:016x} has been compiling for over {} s on thread {me}: left out{}, the step goes on without it ({n} skipped: the driver too slow)",
        limit / 1000,
        if kept {
            " (this start and the next)"
        } else {
            " (this start)"
        }
    );
    true
}

/// Whether any thread was given up (its shader modules may still be in use).
#[unsafe(no_mangle)]
pub extern "C" fn pn_prep_gone_any() -> bool {
    GONE.load(Ordering::Acquire) != 0
}

/// The preparing step's threads: `configured` (`DM_VK_PSO_PREP_THREADS`), capped by the phone's available memory when
/// the switch was not set (`explicit`): 1 under 4 GB, 2 under 8 GB, else 3; then 1 to `max`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prep_threads(
    configured: c_int,
    explicit: bool,
    avail_mb: u32,
    max: c_int,
) -> c_int {
    let mut n = configured;
    if !explicit {
        let cap = match avail_mb {
            1..4096 => 1,
            4096..8192 => 2,
            _ => 3,
        };
        n = n.min(cap);
    }
    n.clamp(1, max.max(1))
}

/// Whether the step leaves program `h` out (a run ended inside it).
#[unsafe(no_mangle)]
pub extern "C" fn pn_prep_skip(h: u64) -> bool {
    ANY_SKIP.load(Ordering::Relaxed) && SKIP.lock().is_ok_and(|s| s.contains(&h))
}

fn ended_line(added: usize, total: usize) -> String {
    format!(
        "preparing shaders: the last run ended inside {added} program(s) (ended while compiling: low memory or driver crash?): left out of this step, compiled when the game draws with them ({total} left out in all)"
    )
}

/// Default maximum pipelines prewarmed on startup.
#[cfg(test)]
pub(crate) const PN_PREWARM_CAP_DEFAULT: u32 = 8192;
/// Bounded maximum pipelines prewarmed on tight-RAM devices (`< 6 GiB`).
pub(crate) const PN_PREWARM_CAP_LOW_MEM: u32 = 4096;
/// Devices strictly below this total RAM (MiB) are treated as tight-RAM for startup prewarm.
pub(crate) const PN_PREWARM_TIGHT_RAM_MB: u64 = 6144;
/// Minimum `MemAvailable` percentage of total RAM required to continue startup prewarm.
pub(crate) const PN_PREWARM_MIN_AVAIL_PCT: u64 = 25;

/// Bounds the startup prewarm cap on tight-RAM devices (`< 6 GiB`) unless explicitly overridden.
pub fn prewarm_cap_for_ram(configured: u32, explicit: bool, total_ram_mb: u64) -> u32 {
    if !explicit && total_ram_mb > 0 && total_ram_mb < PN_PREWARM_TIGHT_RAM_MB {
        configured.min(PN_PREWARM_CAP_LOW_MEM)
    } else {
        configured
    }
}

/// Disables background pipeline prefetch (`0`) on tight-RAM devices (`< 6 GiB`) unless overridden.
pub fn prewarm_prefetch_mode_for_ram(configured: i32, explicit: bool, total_ram_mb: u64) -> i32 {
    if !explicit && total_ram_mb > 0 && total_ram_mb < PN_PREWARM_TIGHT_RAM_MB {
        0
    } else {
        configured
    }
}

/// Returns `true` when startup prewarm should stop because `MemAvailable` dropped below either
/// `min_avail_mb` or 25% of `total_ram_mb`. Unknown readings (`avail_mb == 0`) never trigger a stop.
pub fn prewarm_should_stop(avail_mb: u64, total_ram_mb: u64, min_avail_mb: u64) -> bool {
    if avail_mb == 0 {
        return false;
    }
    if min_avail_mb > 0 && avail_mb < min_avail_mb {
        return true;
    }
    total_ram_mb > 0 && avail_mb.saturating_mul(100) < total_ram_mb.saturating_mul(PN_PREWARM_MIN_AVAIL_PCT)
}

/// Action bitflags returned by [`pn_prep_budget_step`] for `pp_prepare()`.
pub const PN_PREP_ACT_CONTINUE: u32 = 0;
pub const PN_PREP_ACT_DROP_MODS: u32 = 1 << 0;
pub const PN_PREP_ACT_PURGE_HEAP: u32 = 1 << 1;
pub const PN_PREP_ACT_FLUSH_SHARD: u32 = 1 << 2;
pub const PN_PREP_ACT_RECYCLE_WORKER: u32 = 1 << 3;
pub const PN_PREP_ACT_THROTTLE_WAIT: u32 = 1 << 4;
pub const PN_PREP_ACT_STOP: u32 = 1 << 5;

const PN_PREP_HYST_MB: u64 = 256;
const PN_PREP_PURGE_EVERY: u32 = 128;
const PN_PREP_RECYCLE_DEFAULT: u32 = 512;
const PN_PREP_RECYCLE_PANVK: u32 = 256;
const PN_PREP_SHARD_MAX_PROGS: u32 = 512;
const PN_PREP_SHARD_MAX_BYTES: u64 = 64 * 1024 * 1024;
const PN_PREP_DEFAULT_MAX_RSS_DELTA_MB: u64 = 2560;
const PN_PREP_SKIPPED_FLOOR_MB: u64 = 2560;
/// Cap on the automatic 25% `total_ram_mb` stop floor so large-RAM devices keep preparing shaders.
pub(crate) const PN_PREP_MAX_AUTO_FLOOR_MB: u64 = 1536;

/// Inputs sampled during `pp_prepare()` for memory-budgeted throttling and recycling.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPrepBudgetInput {
    pub avail_mb: u64,
    pub total_ram_mb: u64,
    pub rss_anon_mb: u64,
    pub baseline_rss_mb: u64,
    pub shard_bytes: u64,
    pub min_avail_mb: u64,
    pub done_since_purge: u32,
    pub done_since_recycle: u32,
    pub done_in_shard: u32,
    pub configured_threads: i32,
    pub current_target_threads: i32,
    pub explicit_threads: u8,
    pub is_panvk: u8,
    pub skipped: u8,
    pub pad: u8,
}

/// Decision returned by [`prep_budget_step`] and [`pn_prep_budget_step`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPrepBudgetDecision {
    pub target_threads: i32,
    pub actions: u32,
    pub stop_floor_mb: u32,
    pub max_rss_delta_mb: u32,
}

/// Computes thread target and maintenance actions for `pp_prepare()` under current memory usage.
pub fn prep_budget_step(input: &PnPrepBudgetInput) -> PnPrepBudgetDecision {
    let rss_delta = input.rss_anon_mb.saturating_sub(input.baseline_rss_mb);
    let max_rss_delta_mb = if input.total_ram_mb > 0 {
        (input.total_ram_mb / 3).clamp(1, PN_PREP_DEFAULT_MAX_RSS_DELTA_MB)
    } else {
        PN_PREP_DEFAULT_MAX_RSS_DELTA_MB
    };
    let mut stop_floor_mb = input.min_avail_mb.max(if input.total_ram_mb > 0 {
        (input.total_ram_mb / 4).min(PN_PREP_MAX_AUTO_FLOOR_MB)
    } else {
        0
    });
    if input.skipped != 0 {
        stop_floor_mb = stop_floor_mb.max(PN_PREP_SKIPPED_FLOOR_MB);
    }

    let recycle_every = if input.is_panvk != 0 {
        PN_PREP_RECYCLE_PANVK
    } else {
        PN_PREP_RECYCLE_DEFAULT
    };

    let cfg_cap = if input.configured_threads > 0 {
        input.configured_threads.clamp(1, 8)
    } else {
        3
    };

    let hard_avail_low = input.avail_mb > 0 && input.avail_mb < stop_floor_mb;
    let soft_rss_limit = (max_rss_delta_mb * 3) / 4;
    let rss_hard = input.rss_anon_mb > 0 && rss_delta >= max_rss_delta_mb;
    let rss_soft = input.rss_anon_mb > 0 && rss_delta >= soft_rss_limit;

    let mut target_threads = if input.explicit_threads != 0
        && rss_delta < soft_rss_limit
        && (input.avail_mb == 0 || input.avail_mb >= stop_floor_mb)
    {
        input.configured_threads.clamp(1, 8)
    } else if input.is_panvk != 0 {
        let base = if input.avail_mb >= 6144 && rss_delta < 1024 {
            2
        } else {
            1
        };
        base.min(cfg_cap)
    } else {
        let raw_cap = if (input.avail_mb > 0 && input.avail_mb < 4096) || rss_delta >= 1800 {
            1
        } else if (input.avail_mb > 0 && input.avail_mb < 6144) || rss_delta >= 1200 {
            2
        } else {
            3
        };
        let mut cap = raw_cap;
        if input.current_target_threads > 0 && !hard_avail_low && !rss_hard {
            let cur = input.current_target_threads;
            if cur <= 1 && cap > 1 {
                let avail_ok = input.avail_mb == 0 || input.avail_mb >= 4096 + PN_PREP_HYST_MB;
                let rss_ok = rss_delta < 1800 - PN_PREP_HYST_MB;
                if !(avail_ok && rss_ok) {
                    cap = 1;
                }
            }
            if cur <= 2 && cap > 2 {
                let avail_ok = input.avail_mb == 0 || input.avail_mb >= 6144 + PN_PREP_HYST_MB;
                let rss_ok = rss_delta < 1200 - PN_PREP_HYST_MB;
                if !(avail_ok && rss_ok) {
                    cap = 2;
                }
            }
        }
        cap.min(cfg_cap)
    };

    let mut actions = PN_PREP_ACT_CONTINUE;
    if hard_avail_low {
        target_threads = 0;
        actions |= PN_PREP_ACT_STOP
            | PN_PREP_ACT_FLUSH_SHARD
            | PN_PREP_ACT_PURGE_HEAP
            | PN_PREP_ACT_DROP_MODS;
    } else if rss_hard {
        target_threads = 0;
        actions |= PN_PREP_ACT_FLUSH_SHARD
            | PN_PREP_ACT_PURGE_HEAP
            | PN_PREP_ACT_DROP_MODS
            | PN_PREP_ACT_RECYCLE_WORKER
            | PN_PREP_ACT_THROTTLE_WAIT;
    } else if rss_soft {
        target_threads = target_threads.min(1);
        actions |= PN_PREP_ACT_FLUSH_SHARD | PN_PREP_ACT_PURGE_HEAP | PN_PREP_ACT_DROP_MODS;
    }

    if input.done_since_purge >= PN_PREP_PURGE_EVERY {
        actions |= PN_PREP_ACT_PURGE_HEAP;
    }
    if input.done_since_recycle >= recycle_every {
        actions |= PN_PREP_ACT_RECYCLE_WORKER;
    }
    if input.done_in_shard >= PN_PREP_SHARD_MAX_PROGS || input.shard_bytes >= PN_PREP_SHARD_MAX_BYTES
    {
        actions |= PN_PREP_ACT_FLUSH_SHARD;
    }

    PnPrepBudgetDecision {
        target_threads,
        actions,
        stop_floor_mb: stop_floor_mb.min(u32::MAX as u64) as u32,
        max_rss_delta_mb: max_rss_delta_mb.min(u32::MAX as u64) as u32,
    }
}

/// C ABI of [`prep_budget_step`]. Returns a safe default decision on a null pointer or panic.
///
/// # Safety
/// `in_ptr` must be null or point to a valid, aligned `PnPrepBudgetInput`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prep_budget_step(
    in_ptr: *const PnPrepBudgetInput,
) -> PnPrepBudgetDecision {
    let fallback = PnPrepBudgetDecision {
        target_threads: 1,
        actions: PN_PREP_ACT_CONTINUE,
        stop_floor_mb: 1024,
        max_rss_delta_mb: PN_PREP_DEFAULT_MAX_RSS_DELTA_MB as u32,
    };
    if in_ptr.is_null() {
        return fallback;
    }
    // SAFETY: Caller guarantees a valid, aligned pointer when non-null.
    let inp = unsafe { *in_ptr };
    std::panic::catch_unwind(|| prep_budget_step(&inp)).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::{
        PN_PREP_ACT_CONTINUE, PN_PREP_ACT_DROP_MODS, PN_PREP_ACT_FLUSH_SHARD,
        PN_PREP_ACT_PURGE_HEAP, PN_PREP_ACT_RECYCLE_WORKER, PN_PREP_ACT_STOP,
        PN_PREP_ACT_THROTTLE_WAIT, PN_PREWARM_CAP_DEFAULT, PN_PREWARM_CAP_LOW_MEM,
        PN_PREWARM_TIGHT_RAM_MB, PnPrepBudgetInput, ended_line, pn_prep_budget_step,
        prep_budget_step, prewarm_cap_for_ram, prewarm_prefetch_mode_for_ram, prewarm_should_stop,
    };

    #[test]
    fn ended_line_does_not_claim_out_of_memory() {
        let msg = ended_line(1, 2);
        assert!(msg.contains("ended inside 1 program(s)"));
        assert!(msg.contains("low memory or driver crash?"));
        assert!(!msg.to_ascii_lowercase().contains("out of memory"));
    }

    #[test]
    fn prewarm_cap_bounds_tight_ram_unless_explicit() {
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, false, 4096), PN_PREWARM_CAP_LOW_MEM);
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, false, PN_PREWARM_TIGHT_RAM_MB - 1), PN_PREWARM_CAP_LOW_MEM);
        assert_eq!(prewarm_cap_for_ram(2048, false, 4096), 2048);
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, false, PN_PREWARM_TIGHT_RAM_MB), PN_PREWARM_CAP_DEFAULT);
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, false, 8192), PN_PREWARM_CAP_DEFAULT);
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, false, 12288), PN_PREWARM_CAP_DEFAULT);
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, false, 0), PN_PREWARM_CAP_DEFAULT);
        assert_eq!(prewarm_cap_for_ram(PN_PREWARM_CAP_DEFAULT, true, 4096), PN_PREWARM_CAP_DEFAULT);
    }

    #[test]
    fn prewarm_prefetch_mode_disables_on_tight_ram_unless_explicit() {
        assert_eq!(prewarm_prefetch_mode_for_ram(1, false, 4096), 0);
        assert_eq!(prewarm_prefetch_mode_for_ram(2, false, 5120), 0);
        assert_eq!(prewarm_prefetch_mode_for_ram(1, false, 6144), 1);
        assert_eq!(prewarm_prefetch_mode_for_ram(1, false, 8192), 1);
        assert_eq!(prewarm_prefetch_mode_for_ram(1, false, 12288), 1);
        assert_eq!(prewarm_prefetch_mode_for_ram(1, true, 4096), 1);
        assert_eq!(prewarm_prefetch_mode_for_ram(1, false, 0), 1);
    }

    #[test]
    fn prewarm_stop_checks_25pct_and_floor() {
        assert!(!prewarm_should_stop(0, 6000, 1024));
        assert!(prewarm_should_stop(1499, 6000, 0));
        assert!(!prewarm_should_stop(1500, 6000, 0));
        assert!(prewarm_should_stop(999, 4000, 1024));
        assert!(prewarm_should_stop(1000, 4000, 1024));
        assert!(!prewarm_should_stop(1024, 4000, 1024));
        assert!(prewarm_should_stop(2047, 8192, 0));
        assert!(!prewarm_should_stop(2048, 8192, 0));
        assert!(!prewarm_should_stop(3072, 12288, 0));
    }

    #[test]
    fn budget_all_zero_proc_is_safe_default() {
        let inp = PnPrepBudgetInput::default();
        let d = prep_budget_step(&inp);
        assert_eq!(d.target_threads, 3);
        assert_eq!(d.actions, PN_PREP_ACT_CONTINUE);
        assert_eq!(d.stop_floor_mb, 0);
        assert_eq!(d.max_rss_delta_mb, 2560);
        // SAFETY: null pointer returns the safe fallback decision.
        let null_d = unsafe { pn_prep_budget_step(core::ptr::null()) };
        assert_eq!(null_d.target_threads, 1);
        assert_eq!(null_d.actions, PN_PREP_ACT_CONTINUE);
        assert_eq!(null_d.stop_floor_mb, 1024);
        assert_eq!(null_d.max_rss_delta_mb, 2560);
    }

    #[test]
    fn budget_hysteresis_prevents_flapping() {
        let base = PnPrepBudgetInput {
            avail_mb: 8192,
            total_ram_mb: 12288,
            baseline_rss_mb: 1000,
            configured_threads: 3,
            ..Default::default()
        };
        // Oscillating around 1200 MiB while currently at 2 threads stays at 2 until below 944.
        let stay2 = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 2150,
            current_target_threads: 2,
            ..base
        });
        assert_eq!(stay2.target_threads, 2);
        let up3 = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 1943,
            current_target_threads: 2,
            ..base
        });
        assert_eq!(up3.target_threads, 3);

        // Oscillating around 1800 MiB while currently at 1 thread stays at 1 until below 1544.
        let stay1 = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 2750,
            current_target_threads: 1,
            ..base
        });
        assert_eq!(stay1.target_threads, 1);
        let up2 = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 2543,
            current_target_threads: 1,
            ..base
        });
        assert_eq!(up2.target_threads, 2);
    }

    #[test]
    fn budget_panvk_cap_and_recycle_interval() {
        let base = PnPrepBudgetInput {
            avail_mb: 6144,
            total_ram_mb: 12288,
            rss_anon_mb: 1500,
            baseline_rss_mb: 1000,
            configured_threads: 4,
            is_panvk: 1,
            ..Default::default()
        };
        let d2 = prep_budget_step(&base);
        assert_eq!(d2.target_threads, 2);
        assert_eq!(d2.actions & PN_PREP_ACT_RECYCLE_WORKER, 0);

        let d1_avail = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 6143,
            ..base
        });
        assert_eq!(d1_avail.target_threads, 1);

        let d1_rss = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 2024,
            ..base
        });
        assert_eq!(d1_rss.target_threads, 1);

        let rec = prep_budget_step(&PnPrepBudgetInput {
            done_since_recycle: 256,
            ..base
        });
        assert_ne!(rec.actions & PN_PREP_ACT_RECYCLE_WORKER, 0);
    }

    #[test]
    fn budget_post_skip_raises_floor_to_2560() {
        let d = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 2500,
            total_ram_mb: 8192,
            min_avail_mb: 1024,
            skipped: 1,
            ..Default::default()
        });
        assert_eq!(d.stop_floor_mb, 2560);
        assert_eq!(d.target_threads, 0);
        assert_ne!(d.actions & PN_PREP_ACT_STOP, 0);
    }

    #[test]
    fn budget_explicit_threads_respect_hard_pressure() {
        let base = PnPrepBudgetInput {
            avail_mb: 8192,
            total_ram_mb: 12288,
            baseline_rss_mb: 500,
            configured_threads: 6,
            explicit_threads: 1,
            ..Default::default()
        };
        let ok = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 1500,
            ..base
        });
        assert_eq!(ok.target_threads, 6);
        assert_eq!(ok.actions, PN_PREP_ACT_CONTINUE);

        let soft = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 500 + 1920,
            ..base
        });
        assert_eq!(soft.target_threads, 1);
        assert_eq!(
            soft.actions,
            PN_PREP_ACT_FLUSH_SHARD | PN_PREP_ACT_PURGE_HEAP | PN_PREP_ACT_DROP_MODS
        );

        let hard = prep_budget_step(&PnPrepBudgetInput {
            rss_anon_mb: 500 + 2560,
            ..base
        });
        assert_eq!(hard.target_threads, 0);
        assert_eq!(
            hard.actions,
            PN_PREP_ACT_FLUSH_SHARD
                | PN_PREP_ACT_PURGE_HEAP
                | PN_PREP_ACT_DROP_MODS
                | PN_PREP_ACT_RECYCLE_WORKER
                | PN_PREP_ACT_THROTTLE_WAIT
        );
    }

    #[test]
    fn budget_shard_and_periodic_thresholds() {
        let base = PnPrepBudgetInput {
            avail_mb: 8192,
            total_ram_mb: 12288,
            ..Default::default()
        };
        assert_ne!(
            prep_budget_step(&PnPrepBudgetInput {
                done_since_purge: 128,
                ..base
            })
            .actions
                & PN_PREP_ACT_PURGE_HEAP,
            0
        );
        assert_ne!(
            prep_budget_step(&PnPrepBudgetInput {
                done_since_recycle: 512,
                ..base
            })
            .actions
                & PN_PREP_ACT_RECYCLE_WORKER,
            0
        );
        assert_ne!(
            prep_budget_step(&PnPrepBudgetInput {
                done_in_shard: 512,
                ..base
            })
            .actions
                & PN_PREP_ACT_FLUSH_SHARD,
            0
        );
        assert_ne!(
            prep_budget_step(&PnPrepBudgetInput {
                shard_bytes: 64 * 1024 * 1024,
                ..base
            })
            .actions
                & PN_PREP_ACT_FLUSH_SHARD,
            0
        );
    }

    #[test]
    fn budget_stop_floor_and_rss_below_baseline() {
        let stop = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 1500,
            total_ram_mb: 8192,
            min_avail_mb: 1024,
            ..Default::default()
        });
        assert_eq!(stop.stop_floor_mb, 1536);
        assert_eq!(stop.target_threads, 0);
        assert_eq!(
            stop.actions,
            PN_PREP_ACT_STOP
                | PN_PREP_ACT_FLUSH_SHARD
                | PN_PREP_ACT_PURGE_HEAP
                | PN_PREP_ACT_DROP_MODS
        );

        let ram_12gb = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 2048,
            total_ram_mb: 11272,
            ..Default::default()
        });
        assert_eq!(ram_12gb.stop_floor_mb, 1536);
        assert_eq!(ram_12gb.actions & PN_PREP_ACT_STOP, 0);

        let ram_4gb = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 1024,
            total_ram_mb: 4096,
            ..Default::default()
        });
        assert_eq!(ram_4gb.stop_floor_mb, 1024);

        let explicit_floor = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 2000,
            total_ram_mb: 11272,
            min_avail_mb: 2048,
            ..Default::default()
        });
        assert_eq!(explicit_floor.stop_floor_mb, 2048);
        assert_ne!(explicit_floor.actions & PN_PREP_ACT_STOP, 0);

        let below_base = prep_budget_step(&PnPrepBudgetInput {
            avail_mb: 8192,
            total_ram_mb: 12288,
            rss_anon_mb: 400,
            baseline_rss_mb: 1200,
            configured_threads: 3,
            ..Default::default()
        });
        assert_eq!(below_base.target_threads, 3);
        assert_eq!(below_base.actions, PN_PREP_ACT_CONTINUE);

        let tiny_ram = prep_budget_step(&PnPrepBudgetInput {
            total_ram_mb: 2,
            ..Default::default()
        });
        assert_eq!(tiny_ram.max_rss_delta_mb, 1);
    }
}
