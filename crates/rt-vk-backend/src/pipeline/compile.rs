// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The way into the driver's shader compiler: the entries of the replay's function table that make pipelines are the
//! functions here, so every thread and every pipeline passes them.
//!
//! - Around each call the crash guard's record (`rt_pso::compile_guard`), and nothing of the engine's own: a crash in the
//!   engine's code before it blames no pipeline.
//! - For a driver that crashes in its compiler (`compile_lock` in rt-gpu-hal's `defaults.rs`: Arm's r49, Samsung's)
//!   one call at a time ([`rt_pso::turn`]), the calls on its pipeline caches too. `DM_VK_PSO_SLOTS=1` alone is not that:
//!   it holds the background compiles only, and the frame path, the compute lane, the present and the engine's own passes
//!   compile beside them. `DM_VK_PSO_SLOTS=2` or more (live) lets the calls run at once again. With another driver nothing
//!   waits here.
//!
//! - For the same drivers a crash inside the compiler ends the call with `VK_ERROR_UNKNOWN` ([`rt_pso::contain`],
//!   `DM_VK_PSO_CONTAIN`): the pipeline is left out as after a crash that ended the game, and [`crashed`] tells the caller.
//!
//! **Lock order:** the turn is the last lock. A thread may come here with a slot of the background gate,
//! the cache's saves or a claimed library entry in hand; between taking the turn and giving it back there is only the
//! driver's function and the crash guard's slot (a few atomics), never another lock of the engine; only a thread that
//! was let in beside a hang, or whose compile crashed, takes the guard's list, whose holders never come here. The turn is
//! not held from [`enter`] on: a build may wait there for a part that another thread is compiling.
//!
//! A cache-only try that may be put off ([`PN_COMPILE_NOWAIT`]) does not wait: it is answered as a miss, and the pipeline
//! is queued.

use super::vk::{Compute, FED_CACHE_HIT, FED_VALID, Fed, Feedback, Graphics};
use rt_pso::compile_guard::{self, *};
use rt_pso::contain::{self, Crash, Create};
use rt_pso::module::host::Few;
use rt_pso::prep_guard;
use rt_pso::turn::{self, HANG, TURN};
use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::time::Instant;

/// [`enter`]: compile without a record (the guard is off or every slot is taken).
pub const PN_COMPILE_OFF: c_int = -1;
/// [`enter`]: do not compile.
pub const PN_COMPILE_LEFT_OUT: c_int = -2;
/// [`enter`] with [`PN_COMPILE_NOWAIT`]: another compile holds the driver (`turn.rs`), so queue the
/// pipeline; a cache-only try made all the same is answered as a miss.
pub const PN_COMPILE_BUSY: c_int = -3;
/// Added to the kind: the caller can queue the pipeline instead of waiting for another thread's compile.
pub const PN_COMPILE_NOWAIT: u32 = 0x100;
/// Added to the kind: one that is left out is made in a careful version instead.
pub const PN_COMPILE_AGAIN: u32 = 0x200;
/// [`enter`]'s token: the compile is recorded around each driver call until [`leave`].
const NOTED: c_int = 0;

static INSTALLED: AtomicBool = AtomicBool::new(false);
/// `DM_VK_PSO_SLOTS` of 2 or more: the calls are not held.
static PARALLEL: AtomicBool = AtomicBool::new(false);

/// What this thread compiles, for the calls below (the guard's record is made inside the lock).
#[derive(Clone, Copy)]
struct Scope {
    what: Compile,
    /// A cache-only try is answered as a miss rather than waited for.
    nowait: bool,
    /// The lock was taken when the scope began: every cache-only try in it misses.
    busy: bool,
    /// The driver crashed in it: it is in the guard's list and stays there.
    crashed: bool,
}

thread_local! {
    /// The crash in this thread's last call that makes a pipeline.
    static CRASHED: Cell<Option<Crash>> = const { Cell::new(None) };
    /// The innermost last: a pipeline whose link fails is compiled whole within its own compile.
    static SCOPES: RefCell<Vec<Scope>> = const { RefCell::new(Vec::new()) };
}

/// Whether the calls are held one at a time.
fn active() -> bool {
    INSTALLED.load(Ordering::Acquire) && !PARALLEL.load(Ordering::Relaxed)
}

/// Whether calls into the driver's compiler and pipeline caches are serialized one at a time.
pub fn is_locked() -> bool {
    active()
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
    let (busy, hangs) = TURN.busy(HANG);
    tell_hang(hangs);
    busy
}

/// A call waited for another thread's since `since`: the lock does what it is for. Said at the 1st, 10th, 100th... one.
fn tell_wait(since: Instant) {
    static WAITS: AtomicU64 = AtomicU64::new(0);
    static NS: AtomicU64 = AtomicU64::new(0);
    let ns = since.elapsed().as_nanos() as u64;
    let all = NS.fetch_add(ns, Ordering::Relaxed) + ns;
    let n = WAITS.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 10u64.pow(n.ilog10()) {
        say(&format!(
            "[vk] compile lock: {n} call{} into the driver (a compile, or a pipeline cache's) waited for another thread's so far, {:.1} ms in all",
            if n == 1 { "" } else { "s" },
            all as f64 / 1e6
        ));
    }
}

/// Whether the driver crashed in this thread's last call that makes a pipeline, since [`enter`].
pub(super) fn crashed() -> bool {
    CRASHED.get().is_some()
}

/// The driver crashed in the call that just came back: its pipeline is left out from now on.
fn tell_crash(crash: Crash, scope: Option<Scope>) {
    static SAID: Few = Few::new();
    if let Some(s) = scope {
        compile_guard::contained(&s.what, crash.pc);
        SCOPES.with_borrow_mut(|all| {
            if let Some(s) = all.last_mut() {
                s.crashed = true;
            }
        });
    }
    if SAID.within(64) {
        let what = scope.map_or("a pipeline of the engine's own".into(), |s| {
            s.what.to_string()
        });
        say(&format!(
            "[RED] vk: crash in the driver's compiler contained, {} in this run: address {:#x} at {}, compiling {what}; that call fails and the game goes on",
            contain::count(),
            crash.at,
            compile_guard::place(crash.pc)
        ));
    }
}

/// Runs `call` with this thread's compile recorded, and alone where the driver needs it. `try_only`: it compiles nothing
/// (cache-only) and may be answered with None instead.
fn alone<T>(try_only: bool, call: impl FnOnce() -> T) -> Option<T> {
    CRASHED.set(None);
    let scope = SCOPES.with_borrow(|s| s.last().copied());
    let since = Instant::now();
    let pass = if !active() {
        None
    } else if let Some(s) = scope.filter(|s| try_only && s.nowait) {
        if s.busy {
            return None;
        }
        Some(TURN.try_enter(HANG)?)
    } else {
        // (the preparing step's own limit does not count the wait for the turn)
        Some(prep_guard::waiting(|| TURN.enter(turn::nice, HANG)))
    };
    if let Some(p) = &pass {
        tell_hang(p.found_hang);
        if p.waited {
            tell_wait(since);
        }
        compile_guard::overlap(p.beside);
        static TOLD: AtomicBool = AtomicBool::new(false);
        if p.beside && !TOLD.swap(true, Ordering::Relaxed) {
            say(
                "[RED] vk: pipelines are now compiled beside one that has not returned, which this driver may crash on: a crash then only makes its pipeline a suspect",
            );
        }
    }
    let slot = scope.and_then(|s| compile_guard::claim(&s.what));
    let r = call();
    if let Some(crash) = CRASHED.get() {
        tell_crash(crash, scope);
    }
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

/// The driver's cache as long as it holds what its file does: every pipeline made with it was in it. 0: none is watched, or
/// one was new.
static WATCHED: AtomicU64 = AtomicU64::new(0);

/// Watches `cache`, which was just made from its file, where the calls that make pipelines come through here.
pub(super) fn watch(cache: u64) {
    let through = |i: usize| !NEXT[i].load(Ordering::Acquire).is_null();
    let cache = if through(GRAPHICS) && through(COMPUTE) {
        cache
    } else {
        0
    };
    WATCHED.store(cache, Ordering::Relaxed);
}

/// Whether the driver found every pipeline since [`watch`] in its cache.
pub(super) fn nothing_new() -> bool {
    WATCHED.load(Ordering::Relaxed) != 0
}

/// One pipeline of `info`, which is `I`'s create info, made by `call` with the watched cache. The driver is asked whether
/// the cache had it; a driver that does not say has made a new one.
///
/// # Safety
/// `info` is `I`'s create info, valid through the call.
unsafe fn watched<const I: usize>(
    info: *const c_void,
    call: impl FnOnce(*const c_void) -> c_int,
) -> c_int {
    const STAGES: usize = 5;
    const FEEDBACK: c_int = 1_000_192_000;
    let (mut own, mut each) = (Fed::default(), [Fed::default(); STAGES]);
    // SAFETY: a create info of this type and its chain, whose links all start as `CreateHead` does; ours lives as long.
    let (r, all) = unsafe {
        let mut link = (*info.cast::<CreateHead>()).next.cast::<CreateHead>();
        while !link.is_null() && (*link).s_type != FEEDBACK {
            link = (*link).next.cast();
        }
        if let Some(theirs) = link.cast::<Feedback>().as_ref() {
            let r = call(info);
            (r, theirs.all.as_ref().copied().unwrap_or_default())
        } else {
            let mut ask = Feedback {
                next: (*info.cast::<CreateHead>()).next,
                all: &mut own,
                stages: each.as_mut_ptr(),
                ..Feedback::default()
            };
            let r = if I == GRAPHICS {
                let mut with = *info.cast::<Graphics>();
                if with.stage_count as usize > STAGES {
                    call(info) // (says nothing: a new one)
                } else {
                    ask.count = with.stage_count;
                    with.next = (&raw const ask).cast();
                    call((&raw const with).cast())
                }
            } else {
                let mut with = *info.cast::<Compute>();
                ask.count = 1;
                with.next = (&raw const ask).cast();
                call((&raw const with).cast())
            };
            (r, own)
        }
    };
    const HAD: u32 = FED_VALID | FED_CACHE_HIT;
    if r != VK_PIPELINE_COMPILE_REQUIRED && (r != 0 || all.flags & HAD != HAD) {
        WATCHED.store(0, Ordering::Relaxed);
    }
    r
}

thread_local! {
    static IN_DRIVER: Cell<u64> = const { Cell::new(0) };
}

/// The ns this thread has been in the driver's calls that make pipelines, without its waits for the turn.
pub(super) fn in_driver() -> u64 {
    IN_DRIVER.get()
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
        let make = |info| {
            let since = Instant::now();
            let (r, crash) = contain::call(f, dev, cache, n, info, alloc, out);
            CRASHED.set(crash);
            IN_DRIVER.set(IN_DRIVER.get() + since.elapsed().as_nanos() as u64);
            r
        };
        let watch = cache != 0 && cache == WATCHED.load(Ordering::Relaxed);
        if watch && n != 1 {
            WATCHED.store(0, Ordering::Relaxed); // (nobody makes several at once)
        }
        alone(try_only, || match watch && n == 1 {
            true => watched::<I>(info, make),
            false => make(info),
        })
        .unwrap_or_else(|| {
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
    compile_guard::vendor_compiler(on);
    if !on {
        return;
    }
    say(
        "[vk] pipelines are compiled one at a time on every thread: this driver's compiler crashes (DM_VK_PSO_SLOTS=2 or more: at once)",
    );
}

/// `DM_VK_PSO_SLOTS` as the player set it, below 0 unset (live: the gate looks, `gate.rs`).
pub fn pn_compile_lock_slots(set: c_int) {
    PARALLEL.store(set >= 2, Ordering::Relaxed);
}

/// Whether a compile would have to wait for another now.
pub fn pn_compile_busy() -> bool {
    busy()
}

/// This thread is about to compile the shaders of these library keys (0 for a stage the pipeline lacks) with that
/// pipeline state. Returns the token for [`leave`], [`PN_COMPILE_OFF`], or [`PN_COMPILE_LEFT_OUT`]: the caller goes on
/// without the pipeline, as it does without one the driver refused. The first refusal of each is one `[RED]` line. `kind`
/// may carry [`PN_COMPILE_NOWAIT`], which adds the answer [`PN_COMPILE_BUSY`].
pub fn enter(kind: u32, shaders: &[u64], state: &[u8]) -> c_int {
    CRASHED.set(None);
    let (nowait, again) = (kind & PN_COMPILE_NOWAIT != 0, kind & PN_COMPILE_AGAIN != 0);
    let kind = kind & !(PN_COMPILE_NOWAIT | PN_COMPILE_AGAIN);
    if !(compile_guard::on() || active()) || kind > PN_COMPILE_TRIMMED {
        return PN_COMPILE_OFF;
    }
    let what = Compile::of(kind, shaders, state);
    if compile_guard::left_out(&what, again) {
        return PN_COMPILE_LEFT_OUT;
    }
    let busy = nowait && busy();
    SCOPES.with_borrow_mut(|s| {
        s.push(Scope {
            what,
            nowait,
            busy,
            crashed: false,
        })
    });
    if busy { PN_COMPILE_BUSY } else { NOTED }
}

/// How a pipeline is made whole ahead of its draws (the prewarm). With pipeline libraries (`libraries`) that is the same
/// compile as the optimized twin a draw's linked pipeline gets later, so a crash in it leaves out the twin alone; a mesh
/// pipeline is never linked.
pub fn kind(prewarm: bool, libraries: bool, mesh: bool) -> u32 {
    if prewarm && libraries && !mesh {
        PN_COMPILE_OPTIMIZED
    } else {
        PN_COMPILE_PIPELINE
    }
}

/// The driver returned from the compile `token` stands for, the last one this thread entered. `done`: it compiled (made
/// or refused), so a suspect is one no more; not after a cache-only try that missed, whose compile is still to come.
pub fn leave(token: c_int, done: bool) {
    if token != NOTED && token != PN_COMPILE_BUSY {
        return;
    }
    let Some(scope) = SCOPES.with_borrow_mut(Vec::pop) else {
        return;
    };
    if done && !scope.crashed {
        compile_guard::made(&scope.what);
        if compile_guard::look_due() {
            super::cache::soon(compile_guard::look_again);
        }
    }
}

/// [`enter`] until [`Entered::leave`], or until it is dropped: a panic on the way to the driver leaves the thread, which
/// goes on, with no compile that later calls would be recorded as. A suspect stays one then.
pub struct Entered(c_int);

impl Entered {
    pub fn new(kind: u32, shaders: &[u64], state: &[u8]) -> Self {
        Self(enter(kind, shaders, state))
    }

    /// Nothing to record.
    pub fn none() -> Self {
        Self(PN_COMPILE_OFF)
    }

    pub fn answer(&self) -> c_int {
        self.0
    }

    /// [`leave`], the first time.
    pub fn leave(&mut self, done: bool) {
        leave(std::mem::replace(&mut self.0, PN_COMPILE_OFF), done);
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        self.leave(false);
    }
}
