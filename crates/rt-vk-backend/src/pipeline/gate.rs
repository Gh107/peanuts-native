// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The background compiles' gate: those a draw waits for first, the ones made ahead after them, as many at once as the
//! memory and the memory maps allow ([`rt_pso::pso_gate`]), a shader known to compile long alone. Before it a mutex let one
//! at a time through on Turnip, in whatever order the threads reached it: in Ocarina of Time's market 431 pipelines that
//! draws waited for queued behind 751 of the prewarm's.
//!
//! And the list of the pipelines being made ([`rt_pso::builds`]) with what is said of it.

use super::cache::pn_vkb_cache_path;
use super::compile::pn_compile_lock_slots;
use super::driver::log;
use super::make::host;
use super::startup;
use super::workers::waiting_draws;
use rt_pso::builds;
use rt_pso::compile_guard::say;
use rt_pso::heavy::{pn_heavy_add, pn_heavy_load};
use rt_pso::pso_gate::*;
use std::ffi::{CStr, c_char, c_int};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What the gate goes by, looked at again after [`FRESH`].
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbGateNow {
    /// `MemAvailable` in MiB, the process's memory maps and how many it may have.
    pub available_mb: u64,
    pub maps: c_int,
    pub maps_most: c_int,
    /// `DM_VK_PSO_SLOTS` (live), below 0: not set; whether the player set it.
    pub slots: c_int,
    pub set: bool,
    /// The driver's default is one at a time.
    pub single: bool,
}

/// The replay's side of the gate, constant for the process.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbGateHost {
    pub look: Option<unsafe extern "C" fn(now: *mut PnVkbGateNow)>,
    /// Returns when background work may go on; `ahead`: of work done ahead of the frames.
    pub pause: Option<unsafe extern "C" fn(ahead: bool)>,
}

impl PnVkbGateHost {
    /// The process's memory maps and how many it may have, looked at now; zeros: not known.
    pub fn maps(&self) -> (c_int, c_int) {
        let mut now = PnVkbGateNow::default();
        if let Some(look) = self.look {
            // SAFETY: the host's function, and a place for its answer.
            unsafe { look(&mut now) };
        }
        (now.maps, now.maps_most)
    }
}

/// How long what [`PnVkbGateHost::look`] said holds: it reads `/proc/self/maps`, which takes milliseconds.
const FRESH: Duration = Duration::from_millis(500);
/// How often a waiting thread looks by itself: memory freed elsewhere makes room without anyone leaving.
const LOOK: Duration = Duration::from_millis(250);
/// [`pn_vkb_gate_enter`]'s answer to a caller that gave up.
const ABORTED: c_int = -2;

#[derive(Default)]
struct Gate {
    state: Mutex<PnPsoGateState>,
    left: Condvar,
    slots: AtomicI32,
    looked: Mutex<Option<Instant>>,
    /// Time waited, for the frame's compiles and for those made ahead.
    waited: [AtomicU64; 2],
}

static GATE: LazyLock<Gate> = LazyLock::new(|| Gate {
    slots: AtomicI32::new(1),
    ..Gate::default()
});

/// How many threads of one kind wait.
fn waiting(s: &mut PnPsoGateState, frame: bool, long: bool) -> &mut i32 {
    match (frame, long) {
        (true, true) => &mut s.frame_heavy_wait,
        (true, false) => &mut s.frame_wait,
        (false, true) => &mut s.spec_heavy_wait,
        (false, false) => &mut s.spec_wait,
    }
}

/// # Safety
/// `p` points to an `_Atomic int` that lives as long as the process.
unsafe fn count(p: *const c_int) -> c_int {
    // SAFETY: per contract.
    unsafe { AtomicI32::from_ptr(p.cast_mut()) }.load(SeqCst)
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, PnPsoGateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Compiles at once. The thread that finds the numbers stale looks again, the others go on with the old ones.
    fn slots(&self, look: impl FnOnce() -> PnVkbGateNow) -> c_int {
        static SAID: AtomicU32 = AtomicU32::new(0);
        let first = match self.looked.try_lock() {
            Ok(mut at) if at.is_none_or(|t| t.elapsed() >= FRESH) => {
                at.replace(Instant::now()).is_none()
            }
            _ => return self.slots.load(SeqCst),
        };
        let now = look();
        pn_compile_lock_slots(now.slots); // (2 or more: the driver's compiler is no longer held either)
        let cap = if now.slots < 0 {
            pn_pso_gate_cap_default(now.single)
        } else {
            now.slots
        };
        let (maps, most) = (now.maps, now.maps_most);
        let n = pn_pso_gate_slots(now.available_mb, maps.into(), most.into(), cap);
        let was = self.slots.swap(n, SeqCst);
        if (n != was || first) && SAID.fetch_add(1, Relaxed) < 32 {
            log(&format!(
                "background pipeline compiles: {n} at once (was {was}): MemAvailable {} MiB, memory maps {maps} of {most} (DM_VK_PSO_SLOTS at most {cap}{})",
                now.available_mb,
                if now.set || !now.single {
                    ""
                } else {
                    ", 1 by default"
                }
            ));
        }
        n
    }

    /// Waits for a slot. `held`: draws wait for pipelines, so one made ahead stays back; `aborted`: the caller gave up,
    /// None then. `pause` is called without the lock.
    fn enter(
        &self,
        (frame, long): (bool, bool),
        look: impl Fn() -> PnVkbGateNow,
        held: impl Fn() -> bool,
        aborted: impl Fn() -> bool,
        pause: impl Fn(),
    ) -> Option<()> {
        let mut since = None;
        loop {
            let slots = self.slots(&look);
            let mut s = self.lock();
            let mut others = *s;
            if since.is_some() {
                *waiting(&mut others, frame, long) -= 1;
            }
            let gone = aborted();
            if !frame && held() {
                others.frame_wait += 1;
            }
            // SAFETY: a state of this thread's own.
            if gone || unsafe { pn_pso_gate_may_enter(&others, slots, frame, long) } {
                if let Some(t) = since {
                    *waiting(&mut s, frame, long) -= 1;
                    if !gone {
                        let t: Instant = t;
                        self.waited[usize::from(!frame)]
                            .fetch_add(t.elapsed().as_nanos() as u64, Relaxed);
                    }
                }
                if gone {
                    return None;
                }
                s.busy += 1;
                s.heavy_busy += i32::from(long);
                return Some(());
            }
            if since.is_none() {
                since = Some(Instant::now());
                *waiting(&mut s, frame, long) += 1;
            }
            drop(self.left.wait_timeout(s, LOOK));
            pause();
        }
    }

    fn leave(&self, long: bool) {
        let mut s = self.lock();
        s.busy -= 1;
        s.heavy_busy -= i32::from(long);
        drop(s);
        self.left.notify_all();
    }
}

/// Lets a background compile through: `frame` one a draw waits for, `long` one whose shader is known to take long. The
/// token for [`pn_vkb_gate_leave`]; -1: before there is a device; -2: `abort` (null, or an `_Atomic int`) was set
/// meanwhile.
///
/// # Safety
/// `abort` is null or an `_Atomic int`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gate_enter(frame: bool, long: bool, abort: *const c_int) -> c_int {
    let Some(host) = host() else { return -1 };
    let of = host.c.gate;
    // SAFETY: per contract, here and below.
    let aborted = || unsafe { !abort.is_null() && count(abort) != 0 };
    let held = || waiting_draws() > 0 && !startup::counting();
    let pause = |ahead| {
        if abort.is_null() {
            host.pause(ahead);
        }
    };
    let look = || {
        let mut now = PnVkbGateNow::default();
        if let Some(f) = of.look {
            // SAFETY: as above.
            unsafe { f(&mut now) };
        }
        now
    };
    for _ in 0..100 {
        if frame || !held() || aborted() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
        pause(true);
    }
    match GATE.enter((frame, long), look, held, aborted, || pause(false)) {
        Some(()) => long.into(),
        None => ABORTED,
    }
}

/// `token` below 0: nothing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_gate_leave(token: c_int) {
    if token >= 0 {
        GATE.leave(token != 0);
    }
}

/// Waits while the pipeline of shader `key` must not be made beside one that is ([`builds::hold`]); the time waited, ns.
/// Any long build holds only a thread without a slot (`token` below 0): the slots follow the memory already, and else each
/// of them waited for any compile of a second, which most of a whole scene's on Turnip take.
pub fn pn_vkb_gate_hold(token: c_int, key: u64) -> u64 {
    if !builds::hold(key, token < 0) {
        return 0;
    }
    let since = Instant::now();
    while builds::hold(key, token < 0) {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(host) = host() {
            host.pause(false);
        }
    }
    since.elapsed().as_nanos() as u64
}

/// Compiles at once now, and the time (ns) the frame's compiles and those made ahead waited so far.
///
/// # Safety
/// All three are writable.
pub unsafe fn pn_vkb_gate_waits(slots: *mut c_int, frame: *mut u64, ahead: *mut u64) {
    // SAFETY: per contract.
    unsafe {
        *slots = GATE.slots.load(Relaxed);
        *frame = GATE.waited[0].load(Relaxed);
        *ahead = GATE.waited[1].load(Relaxed);
    }
}

/// The driver is about to make `what`, a pipeline of the pre-rasterization (or compute) shader `vs` and the pixel shader
/// `fs` (0: none). The token for [`pn_vkb_build_end`].
///
/// # Safety
/// `what` is a string literal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_build_begin(what: *const c_char, vs: u64, fs: u64) -> c_int {
    // SAFETY: per contract.
    let what = unsafe { CStr::from_ptr(what) };
    builds::begin(what, [vs, fs]).map_or(-1, |i| i as c_int)
}

/// It is made. A shader whose pipeline took long is remembered beside the pipeline cache's file.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_build_end(token: c_int) {
    built(usize::try_from(token).ok());
}

/// [`pn_vkb_build_end`] for a token of [`builds::begin`].
pub(super) fn built(token: Option<usize>) {
    let Some((b, key)) = builds::end(token) else {
        return;
    };
    let path = pn_vkb_cache_path();
    // SAFETY: the cache's own string.
    let kept = unsafe {
        pn_heavy_add(path, key);
        *path != 0
    };
    log(&format!(
        "long compile: {} of shader {key:016x} took {:.1} s: remembered ({}), compiles hold for such shaders",
        b.what.to_string_lossy(),
        b.ns as f64 / 1e9,
        if kept {
            "in the pipeline cache's .heavy file"
        } else {
            "this run only"
        }
    ));
}

/// Reads the shaders earlier runs found long on this driver, once there is a cache file.
pub fn pn_vkb_long_load() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    let path = pn_vkb_cache_path();
    // SAFETY: the cache's own string.
    unsafe {
        if *path == 0 || ONCE.swap(true, SeqCst) {
            return;
        }
        let n = pn_heavy_load(path);
        if n >= 0 {
            log(&format!(
                "long compiles: {n} shaders of earlier runs on this driver ({}.heavy): prewarm makes them one at a time (VKPG_HEAVY_MS)",
                CStr::from_ptr(path).to_string_lossy()
            ));
        }
    }
}

/// Names the pipelines being made in the watchdog's dump (`crash.c`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_builds_dump() {
    let mut any = false;
    for b in builds::now() {
        any = true;
        say(&format!(
            "[vk] {} being made by thread {} for {:.1} s: shaders {:016x} {:016x}",
            b.what.to_string_lossy(),
            b.thread,
            b.ns as f64 / 1e9,
            b.shaders[0],
            b.shaders[1]
        ));
    }
    if !any {
        say("[vk] no pipeline being made");
    }
}

/// The same in the log, with each thread's name: which compiles run while the memory maps climb (`DM_VK_MAPS_HIST`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_builds_log() {
    let mut any = false;
    for b in builds::now() {
        any = true;
        let name = std::fs::read_to_string(format!("/proc/self/task/{}/comm", b.thread));
        log(&format!(
            "  being made now: {} by thread {} '{}' for {:.1} s (shaders {:016x} {:016x})",
            b.what.to_string_lossy(),
            b.thread,
            name.as_deref().map_or("?", str::trim_end),
            b.ns as f64 / 1e9,
            b.shaders[0],
            b.shaders[1]
        ));
    }
    if !any {
        log("  being made now: no pipeline");
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A slot of the process's gate, without a device.
    pub fn taken() -> c_int {
        let r = GATE.enter((true, false), roomy, || false, || false, || {});
        assert!(r.is_some() && busy() == 1);
        0
    }

    pub fn busy() -> i32 {
        GATE.lock().busy
    }

    fn roomy() -> PnVkbGateNow {
        PnVkbGateNow {
            available_mb: 8192,
            maps: 100,
            maps_most: 65530,
            slots: 2,
            set: true,
            single: false,
        }
    }

    fn soon(what: impl Fn() -> bool) {
        let t = Instant::now();
        while !what() {
            assert!(t.elapsed() < Duration::from_secs(10), "never came");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn many_threads_never_pass_the_slots_and_long_ones_are_alone() {
        let gate = Gate::default();
        let (inside, alone) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for me in 0..12 {
                let (gate, inside, alone) = (&gate, &inside, &alone);
                s.spawn(move || {
                    for i in 0..20 {
                        let (frame, long) = (me % 3 == 0, (me + i) % 7 == 0);
                        let r = gate.enter((frame, long), roomy, || false, || false, || {});
                        assert!(r.is_some());
                        let n = inside.fetch_add(1, SeqCst) + 1;
                        alone.fetch_add(long.into(), SeqCst);
                        assert!(n <= if alone.load(SeqCst) > 0 { 1 } else { 2 });
                        std::thread::yield_now();
                        alone.fetch_sub(long.into(), SeqCst);
                        inside.fetch_sub(1, SeqCst);
                        gate.leave(long);
                    }
                });
            }
        });
        assert_eq!(*gate.lock(), PnPsoGateState::default());
    }

    #[test]
    fn work_ahead_stays_back_while_a_draw_waits_and_can_give_up() {
        let gate = Gate::default();
        let (draws, stop, passed) = (
            AtomicBool::new(true),
            AtomicBool::new(false),
            &AtomicUsize::new(0),
        );
        let (gate, draws, stop) = (&gate, &draws, &stop);
        std::thread::scope(|s| {
            for gives_up in [false, true] {
                s.spawn(move || {
                    let gone = || gives_up && stop.load(SeqCst);
                    let r = gate.enter((false, false), roomy, || draws.load(SeqCst), gone, || {});
                    assert_eq!(r.is_none(), gives_up);
                    passed.fetch_add(1, SeqCst);
                });
            }
            soon(|| gate.lock().spec_wait == 2);
            assert!(
                gate.enter((true, false), roomy, || true, || false, || {})
                    .is_some()
            );
            gate.leave(false);
            stop.store(true, SeqCst);
            soon(|| passed.load(SeqCst) == 1);
            assert_eq!(gate.lock().spec_wait, 1);
            draws.store(false, SeqCst);
        });
        gate.leave(false);
        assert_eq!(*gate.lock(), PnPsoGateState::default());
        assert!(gate.waited[1].load(SeqCst) > 0);
    }
}
