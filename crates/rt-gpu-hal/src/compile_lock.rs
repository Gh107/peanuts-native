// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! One call into the driver's shader compiler at a time, for a driver that crashes in it (`compile_lock` in
//! `defaults.rs`: Arm's r49). `DM_VK_PSO_SLOTS=1` alone is not that: it holds the background compiles only, and the frame
//! path, the compute lane, the present and the engine's own passes compile beside them. Here the entries of the replay's
//! function table are replaced, so every thread and every pipeline goes through one lock around the driver call itself.
//! `DM_VK_PSO_SLOTS=2` or more (live) lets the calls run at once again. With another driver only the two entries that make
//! pipelines are replaced, and nothing waits there: they keep the crash guard's record around the driver's function, so
//! that a crash in the engine's own code before it blames no pipeline.
//!
//! **Lock order:** this lock is the last one. A thread may come here with a slot of the background gate, `g_pcl_rw`,
//! `g_save_mu`, `g_sw_mu` or a claimed library entry in hand; between taking this lock and giving it back there is only
//! the driver's function and the crash guard's slot (a few atomics), never another lock of the engine; only a thread that
//! was let in beside a hang takes the guard's list, whose holders never come here. The lock is not
//! held from [`pn_compile_enter`](crate::compile_guard::pn_compile_enter) on: a build may wait there for a part that
//! another thread is compiling.
//!
//! **Who goes first:** a thread under nice 1 (the frame path, the present, one a waiting frame raised) before the
//! background threads, so the frame waits for the one compile that is running, whose thread is raised meanwhile. A
//! cache-only try that may be put off ([`PN_COMPILE_NOWAIT`](crate::compile_guard::PN_COMPILE_NOWAIT)) does not wait: it is
//! answered as a miss, and the pipeline is queued.

use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::compile_guard::{self, Compile, say};
use crate::prep_guard;

/// A compile the others have waited for this long hangs: they go on beside it. Twice the longest healthy one known
/// (a program that took 40 s on a phone), and the preparing step's own measure (`DM_VK_PSO_PREP_STUCK_S`).
const HANG: Duration = Duration::from_secs(90);
/// How often a waiting thread looks: for a turn, for its own raised priority, and at the clock.
const LOOK: Duration = Duration::from_millis(50);

struct State {
    /// Threads in the driver: one, but for those let in beside a hang.
    inside: u32,
    /// Of them, the ones given up. While there is one, nobody waits.
    stuck: u32,
    /// The last pass given, and the last of the passes given up.
    last: u64,
    given_up: u64,
    /// How long the thread inside has been waited for, as the waiting threads saw it: a look adds the time since the
    /// one before, but no more than two looks' worth. Android freezes a process in the background with its clocks
    /// running, and a frozen compile is not a hanging one.
    waited: Duration,
    seen: Option<Instant>,
    /// The thread inside and its pass, 0 when none holds the lock by itself.
    owner: u32,
    owner_id: u64,
    owner_nice: c_int,
    raised: bool,
    /// Threads waiting that go before the background ones.
    urgent: u32,
}

impl State {
    fn restart_clock(&mut self) {
        (self.waited, self.seen) = (Duration::ZERO, None);
    }

    /// A look at the clock by a thread that waits, or skips work instead; true once that has lasted `hang`.
    fn look(&mut self, now: Instant, hang: Duration) -> bool {
        if let Some(seen) = self.seen {
            self.waited += now.saturating_duration_since(seen).min(2 * LOOK);
        }
        self.seen = Some(now);
        self.waited >= hang
    }

    fn give_up(&mut self) {
        (self.stuck, self.given_up) = (self.inside, self.last);
    }

    /// Whether a thread would wait now; the owner's id when this look found that it hangs.
    fn taken(&mut self, hang: Duration) -> (bool, Option<u32>) {
        if self.inside == 0 || self.stuck > 0 {
            return (false, None);
        }
        if !self.look(Instant::now(), hang) {
            return (true, None);
        }
        self.give_up();
        (false, Some(self.owner))
    }
}

/// The lock: one inside, urgent threads first.
pub struct OneAtATime {
    state: Mutex<State>,
    free: Condvar,
}

impl Default for OneAtATime {
    fn default() -> Self {
        Self::new()
    }
}

/// The right to be inside, given back when dropped.
pub struct Pass<'a> {
    lock: &'a OneAtATime,
    id: u64,
    nice: c_int,
    /// The thread inside that this one found to hang (told once per hang).
    pub found_hang: Option<u32>,
    /// Let in while another is still inside.
    pub beside: bool,
}

impl OneAtATime {
    pub const fn new() -> Self {
        let state = State {
            inside: 0,
            stuck: 0,
            last: 0,
            given_up: 0,
            waited: Duration::ZERO,
            seen: None,
            owner: 0,
            owner_id: 0,
            owner_nice: 0,
            raised: false,
            urgent: 0,
        };
        Self {
            state: Mutex::new(state),
            free: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pass(&self, mut s: MutexGuard<'_, State>, nice: c_int, found_hang: Option<u32>) -> Pass<'_> {
        let beside = s.inside > 0;
        s.inside += 1;
        s.last += 1;
        if s.stuck == 0 {
            (s.owner, s.owner_id) = (compile_guard::thread(), s.last);
            (s.owner_nice, s.raised) = (nice, false);
            s.restart_clock();
        }
        Pass {
            lock: self,
            id: s.last,
            nice,
            found_hang,
            beside,
        }
    }

    /// Whether a thread would wait. The caller skips work instead of waiting, so its looks count too: else a hang that
    /// nobody waits for would have it skipped for good. Also the thread this look found to hang.
    pub fn busy(&self, hang: Duration) -> (bool, Option<u32>) {
        let r = self.state().taken(hang);
        if r.1.is_some() {
            self.free.notify_all();
        }
        r
    }

    pub fn try_enter(&self, hang: Duration) -> Option<Pass<'_>> {
        let mut s = self.state();
        let (taken, found) = s.taken(hang);
        if found.is_some() {
            self.free.notify_all();
        }
        (!taken).then(|| self.pass(s, os::nice(), found))
    }

    /// Waits for its turn. A thread inside that was waited for longer than `hang` is given up: from then on everyone
    /// passes, until it comes back after all. `nice` is asked again while it waits: a frame may raise a background
    /// thread.
    pub fn enter(&self, nice: impl Fn() -> c_int, hang: Duration) -> Pass<'_> {
        let mut s = self.state();
        let (mut counted, mut found_hang) = (false, None);
        loop {
            let me = nice();
            if me <= 0 && !counted {
                s.urgent += 1;
                counted = true;
            }
            if s.stuck > 0 || (s.inside == 0 && (counted || s.urgent == 0)) {
                s.urgent -= u32::from(counted);
                return self.pass(s, me, found_hang);
            }
            if let (_, Some(thread)) = s.taken(hang) {
                found_hang = Some(thread);
                self.free.notify_all();
                continue;
            }
            if counted && s.owner != 0 && !s.raised && me < s.owner_nice {
                s.raised = true;
                os::raise(s.owner, me);
            }
            s = match self.free.wait_timeout(s, LOOK.min(hang)) {
                Ok((s, _)) => s,
                Err(e) => e.into_inner().0,
            };
        }
    }

    /// Thread `tid` hangs in the driver (the preparing step gave it up): nobody needs to find that out by waiting.
    pub fn give_up(&self, tid: u32) {
        let mut s = self.state();
        if s.inside > 0 && s.stuck == 0 && s.owner == tid {
            s.give_up();
            self.free.notify_all();
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let mut s = self.lock.state();
        s.inside -= 1;
        if s.stuck > 0 && self.id <= s.given_up {
            s.stuck -= 1; // back after all: with the last of them the lock holds again
        }
        s.restart_clock();
        let mut raised = false;
        if s.owner_id == self.id {
            raised = std::mem::take(&mut s.raised);
            (s.owner, s.owner_id) = (0, 0); // (nobody raises or gives up a thread that is gone)
        }
        drop(s);
        self.lock.free.notify_all();
        if raised {
            os::raise(0, self.nice); // back to its own
        }
    }
}

#[cfg(target_os = "android")]
mod os {
    use std::ffi::c_int;

    /// This thread's nice value (a failure's -1 reads as urgent).
    pub fn nice() -> c_int {
        // SAFETY: no pointers.
        unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }
    }

    /// Thread `tid` (0: this one) to `nice`.
    pub fn raise(tid: u32, nice: c_int) {
        // SAFETY: no pointers; a thread that is gone is an error nobody needs.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, nice) };
    }
}

#[cfg(not(target_os = "android"))]
mod os {
    use std::ffi::c_int;

    pub fn nice() -> c_int {
        0
    }
    pub fn raise(_: u32, _: c_int) {}
}

static LOCK: OneAtATime = OneAtATime::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// `DM_VK_PSO_SLOTS` of 2 or more: the calls are not held.
static PARALLEL: AtomicBool = AtomicBool::new(false);

/// What this thread compiles, for the calls below ([`crate::compile_guard`]'s record is made inside the lock).
#[derive(Clone, Copy, Default)]
struct Scope {
    what: Option<Compile>,
    /// A cache-only try is answered as a miss rather than waited for.
    nowait: bool,
    /// The lock was taken when the scope began: every cache-only try in it misses.
    busy: bool,
}

thread_local! {
    #[allow(
        clippy::missing_const_for_thread_local,
        reason = "it is const; the lint misreads the pthread key expansion Android gets"
    )]
    static SCOPE: Cell<Scope> = const {
        Cell::new(Scope { what: None, nowait: false, busy: false })
    };
}

/// Whether the calls are held one at a time.
pub(crate) fn active() -> bool {
    INSTALLED.load(Ordering::Acquire) && !PARALLEL.load(Ordering::Relaxed)
}

/// Says that `thread` hangs in the driver, once per hang, and has the crash guard remember its pipeline: the player's Stop
/// that follows is no word about it.
fn tell_hang(thread: Option<u32>) {
    let Some(thread) = thread else { return };
    say(&format!(
        "[RED] vk: a call into the driver's compiler has not returned for {} s: the others no longer wait for it",
        HANG.as_secs()
    ));
    compile_guard::hung(thread);
}

/// Whether this thread would have to wait now.
fn busy() -> bool {
    if !active() {
        return false;
    }
    let (busy, hangs) = LOCK.busy(HANG);
    tell_hang(hangs);
    busy
}

/// The preparing step gave up thread `tid`.
pub(crate) fn give_up(tid: u32) {
    LOCK.give_up(tid);
}

/// The compiles until [`end`] are of `what`; true when one runs now and this thread need not wait (`nowait`).
pub(crate) fn begin(what: Compile, nowait: bool) -> bool {
    let busy = nowait && busy();
    SCOPE.set(Scope {
        what: Some(what),
        nowait,
        busy,
    });
    busy
}

pub(crate) fn end() -> Option<Compile> {
    SCOPE.take().what
}

/// Runs `call` with this thread's compile recorded, and alone where the driver needs it. `try_only`: it compiles nothing
/// (cache-only) and may be answered with None instead.
fn alone<T>(try_only: bool, call: impl FnOnce() -> T) -> Option<T> {
    let scope = SCOPE.get();
    let pass = if !active() {
        None
    } else if try_only && scope.nowait {
        if scope.busy {
            return None;
        }
        Some(LOCK.try_enter(HANG)?)
    } else {
        // (the preparing step's own limit does not count the wait for the turn)
        Some(prep_guard::waiting(|| LOCK.enter(os::nice, HANG)))
    };
    if let Some(p) = &pass {
        tell_hang(p.found_hang);
        compile_guard::overlap(p.beside);
        static TOLD: AtomicBool = AtomicBool::new(false);
        if p.beside && !TOLD.swap(true, Ordering::Relaxed) {
            say(
                "[RED] vk: pipelines are now compiled beside one that has not returned, which this driver may crash on: a crash then only makes its pipeline a suspect",
            );
        }
    }
    let slot = scope.what.and_then(|c| compile_guard::claim(&c));
    let r = call();
    if let Some(i) = slot {
        compile_guard::clear(i);
    }
    drop(pass);
    Some(r)
}

const VK_PIPELINE_COMPILE_REQUIRED: c_int = 1_000_297_000;
const FAIL_ON_COMPILE_REQUIRED: u32 = 0x100;

/// The head of `VkGraphicsPipelineCreateInfo` and `VkComputePipelineCreateInfo`.
#[repr(C)]
struct CreateHead {
    s_type: c_int,
    next: *const c_void,
    flags: u32,
}

type Create =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const c_void, *const c_void, *mut u64) -> c_int;
type NewCache = unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, *mut u64) -> c_int;
type CacheData = unsafe extern "C" fn(*mut c_void, u64, *mut usize, *mut c_void) -> c_int;
type Merge = unsafe extern "C" fn(*mut c_void, u64, u32, *const u64) -> c_int;

/// The driver's functions behind the table's entries.
static NEXT: [AtomicPtr<c_void>; 5] = [const { AtomicPtr::new(std::ptr::null_mut()) }; 5];
const GRAPHICS: usize = 0;
const COMPUTE: usize = 1;
const NEW_CACHE: usize = 2;
const CACHE_DATA: usize = 3;
const MERGE: usize = 4;

/// # Safety
/// `F` must be the type of function `I`, which [`pn_compile_lock_install`] has set.
unsafe fn next<F: Copy, const I: usize>() -> F {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    let p = NEXT[I].load(Ordering::Acquire);
    // SAFETY: a function pointer of this type, per contract.
    unsafe { std::mem::transmute_copy(&p) }
}

unsafe extern "C" fn create<const I: usize>(
    dev: *mut c_void,
    cache: u64,
    n: u32,
    info: *const c_void,
    alloc: *const c_void,
    out: *mut u64,
) -> c_int {
    // SAFETY: the caller's arguments are the Vulkan function's: `n` create infos and `n` handles.
    unsafe {
        let head = info.cast::<CreateHead>().as_ref();
        let try_only = n == 1 && head.is_some_and(|h| h.flags & FAIL_ON_COMPILE_REQUIRED != 0);
        let f: Create = next::<_, I>();
        alone(try_only, || f(dev, cache, n, info, alloc, out)).unwrap_or_else(|| {
            *out = 0;
            VK_PIPELINE_COMPILE_REQUIRED
        })
    }
}

/// A cache object's call: held too, though it compiles nothing. It reads or fills the tables a compile adds to, the
/// driver's own locking there is as unproven as the compiler's, and a call takes milliseconds.
fn cache_call(call: impl FnOnce() -> c_int) -> c_int {
    alone(false, call).unwrap_or(VK_PIPELINE_COMPILE_REQUIRED) // (None only for a cache-only try)
}

unsafe extern "C" fn new_cache(
    dev: *mut c_void,
    info: *const c_void,
    alloc: *const c_void,
    out: *mut u64,
) -> c_int {
    // SAFETY: the caller's arguments are the Vulkan function's.
    cache_call(|| unsafe { next::<NewCache, NEW_CACHE>()(dev, info, alloc, out) })
}

unsafe extern "C" fn cache_data(
    dev: *mut c_void,
    cache: u64,
    size: *mut usize,
    data: *mut c_void,
) -> c_int {
    // SAFETY: the caller's arguments are the Vulkan function's.
    cache_call(|| unsafe { next::<CacheData, CACHE_DATA>()(dev, cache, size, data) })
}

unsafe extern "C" fn merge(dev: *mut c_void, to: u64, n: u32, from: *const u64) -> c_int {
    // SAFETY: the caller's arguments are the Vulkan function's.
    cache_call(|| unsafe { next::<Merge, MERGE>()(dev, to, n, from) })
}

/// Replaces the entries of the replay's function table that make pipelines, for the crash guard's record, and where the
/// driver needs it (`on`: `PnBackendDefaults.compile_lock`) those of its pipeline caches too, all behind the lock.
/// Before any other wrapper goes over them, so that both are around the driver's function alone.
///
/// # Safety
/// The five point to the table's entries for `vkCreateGraphicsPipelines`, `vkCreateComputePipelines`,
/// `vkCreatePipelineCache`, `vkGetPipelineCacheData` and `vkMergePipelineCaches`, null or the driver's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compile_lock_install(
    on: bool,
    graphics: *mut *mut c_void,
    compute: *mut *mut c_void,
    new: *mut *mut c_void,
    data: *mut *mut c_void,
    merge_: *mut *mut c_void,
) {
    let ours: [*mut c_void; 5] = [
        create::<GRAPHICS> as Create as *mut c_void,
        create::<COMPUTE> as Create as *mut c_void,
        new_cache as NewCache as *mut c_void,
        cache_data as CacheData as *mut c_void,
        merge as Merge as *mut c_void,
    ];
    for ((entry, ours), next) in [graphics, compute, new, data, merge_]
        .into_iter()
        .zip(ours)
        .zip(&NEXT)
        .take(if on { 5 } else { 2 })
    {
        // SAFETY: the table's entries per contract. (A second device setup loads the driver's pointers again.)
        unsafe {
            if !(*entry).is_null() && *entry != ours {
                next.store(*entry, Ordering::Release);
                *entry = ours;
            }
        }
    }
    INSTALLED.store(on, Ordering::Release);
    if !on {
        return;
    }
    say(
        "[vk] pipelines are compiled one at a time on every thread: this driver's compiler crashes (DM_VK_PSO_SLOTS=2 or more: at once)",
    );
}

/// `DM_VK_PSO_SLOTS` as the player set it, below 0 unset (`vka_pso.c` `gate_cap`, live).
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_lock_slots(set: c_int) {
    PARALLEL.store(set >= 2, Ordering::Relaxed);
}

/// Whether a compile would have to wait for another now.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_busy() -> bool {
    busy()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frozen_process_does_not_age_the_compile_inside() {
        let lock = OneAtATime::new();
        let _pass = lock.try_enter(HANG);
        let mut s = lock.state();
        let t = Instant::now();
        assert!(!s.look(t, HANG));
        let thawed = t + Duration::from_secs(3600);
        assert!(!s.look(thawed, HANG), "an hour in the background");
        let mut now = thawed;
        let mut looks = 0;
        while !s.look(now, HANG) {
            now += LOOK;
            looks += 1;
        }
        let waited = LOOK * looks;
        assert!(waited > HANG - 3 * LOOK && waited <= HANG, "{waited:?}");
    }
}
