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
//! hashes; native-endian 64-bit words.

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

fn words(b: &[u8]) -> impl Iterator<Item = u64> + '_ {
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

fn bytes(ws: &[u64]) -> Vec<u8> {
    ws.iter().flat_map(|w| w.to_ne_bytes()).collect()
}

#[cfg(unix)]
fn put(f: &File, b: &[u8], off: u64) {
    use std::os::unix::fs::FileExt;
    let _ = f.write_at(b, off);
}
#[cfg(windows)]
fn put(f: &File, b: &[u8], off: u64) {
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
/// The threads given up (bit per slot), the limit (ms; 0: never) and how many were given up.
static GONE: AtomicU32 = AtomicU32::new(0);
static STUCK_MS: AtomicU64 = AtomicU64::new(0);
static SLOW: AtomicU32 = AtomicU32::new(0);
const GIVEN_UP: u64 = u64::MAX;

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

fn open_rw(p: &str) -> Option<File> {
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
        line = Some(format!(
            "preparing shaders: the last run ended inside {added} program(s) (killed while compiling: the phone ran out of memory?): left out of this step, compiled when the game draws with them ({} left out in all)",
            list.len()
        ));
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
    if h != 0 {
        PROGRAM[k].store(h, Ordering::Relaxed);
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
    if since == 0 || limit == 0 || now_ns().saturating_sub(since) < limit.saturating_mul(1_000_000)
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
