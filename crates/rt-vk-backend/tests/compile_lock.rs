// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// One call into the compiler at a time: a driver that counts how many threads are inside its functions, behind the table
// entries the replay calls. The lock and the guard are process-wide: one test at a time.

use std::ffi::{CString, c_int, c_void};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Barrier, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rt_pso::compile_guard::{
    self, PN_COMPILE_COMPUTE, PN_COMPILE_PIPELINE, PN_COMPILE_SLOTS, PnCompileDriver,
    pn_compile_open,
};
use rt_pso::prep_guard::{pn_prep_gone, pn_prep_open, pn_prep_skip, pn_prep_slot};
use rt_pso::turn::OneAtATime;
use rt_vk_backend::pipeline::compile::{
    self, Entered, PN_COMPILE_BUSY, PN_COMPILE_LEFT_OUT, PN_COMPILE_NOWAIT, pn_compile_busy,
    pn_compile_lock_install, pn_compile_lock_slots,
};

type Create =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const c_void, *const c_void, *mut u64) -> c_int;
type NewCache = unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, *mut u64) -> c_int;
type CacheData = unsafe extern "C" fn(*mut c_void, u64, *mut usize, *mut c_void) -> c_int;
type Merge = unsafe extern "C" fn(*mut c_void, u64, u32, *const u64) -> c_int;

/// No hang in this time.
const LONG: Duration = Duration::from_secs(600);
const COMPILE_REQUIRED: c_int = 1_000_297_000;

static INSIDE: AtomicU32 = AtomicU32::new(0);
static MOST: AtomicU32 = AtomicU32::new(0);
static CALLS: AtomicU32 = AtomicU32::new(0);
/// The most compiles the guard's page held during one call.
static RECORDED: AtomicUsize = AtomicUsize::new(0);
/// How long each call takes.
static TAKES_MS: AtomicU32 = AtomicU32::new(0);
/// A call stays inside while this is set.
static STAY: AtomicBool = AtomicBool::new(false);
static PAGE: OnceLock<PathBuf> = OnceLock::new();

fn driver() -> c_int {
    let n = INSIDE.fetch_add(1, SeqCst) + 1;
    MOST.fetch_max(n, SeqCst);
    CALLS.fetch_add(1, SeqCst);
    let page = PAGE.get().and_then(|p| std::fs::read(p).ok());
    if let Some(b) = page.filter(|b| b.len() == 4096) {
        let slots = b[64..].chunks_exact(64).take(PN_COMPILE_SLOTS);
        RECORDED.fetch_max(slots.filter(|s| s[..8] != [0; 8]).count(), SeqCst);
    }
    std::thread::yield_now();
    std::thread::sleep(Duration::from_millis(TAKES_MS.load(SeqCst).into()));
    while STAY.load(SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
    INSIDE.fetch_sub(1, SeqCst);
    0
}

unsafe extern "C" fn create(
    _: *mut c_void,
    _: u64,
    _: u32,
    _: *const c_void,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    // SAFETY: one handle.
    unsafe { *out = 7 };
    driver()
}
unsafe extern "C" fn new_cache(
    _: *mut c_void,
    _: *const c_void,
    _: *const c_void,
    _: *mut u64,
) -> c_int {
    driver()
}
unsafe extern "C" fn cache_data(_: *mut c_void, _: u64, _: *mut usize, _: *mut c_void) -> c_int {
    driver()
}
unsafe extern "C" fn merge(_: *mut c_void, _: u64, _: u32, _: *const u64) -> c_int {
    driver()
}

/// The replay's function table.
#[derive(Clone, Copy)]
struct Table {
    graphics: Create,
    compute: Create,
    new_cache: NewCache,
    cache_data: CacheData,
    merge: Merge,
}

fn install(on: bool) -> Table {
    let mut t = Table {
        graphics: create,
        compute: create,
        new_cache,
        cache_data,
        merge,
    };
    // SAFETY: five entries of the types the function names.
    unsafe {
        pn_compile_lock_install(
            on,
            (&raw mut t.graphics).cast(),
            (&raw mut t.compute).cast(),
            (&raw mut t.new_cache).cast(),
            (&raw mut t.cache_data).cast(),
            (&raw mut t.merge).cast(),
        );
    }
    t
}

/// One pipeline, with or without the flag of a cache-only try.
fn make(f: Create, cache_only: bool) -> (c_int, u64) {
    let mut info = [0u64; 18];
    info[2] = if cache_only { 0x100 } else { 0 };
    let mut out = 9;
    // SAFETY: one create info (its head is all that is read) and one handle.
    let r = unsafe { f(null_mut(), 0, 1, info.as_ptr().cast(), null(), &mut out) };
    (r, out)
}

fn enter(kind: u32, key: u64) -> c_int {
    compile::enter(kind, &[key], &[])
}

fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    STAY.store(false, SeqCst);
    for n in [&INSIDE, &MOST, &CALLS, &TAKES_MS] {
        n.store(0, SeqCst);
    }
    RECORDED.store(0, SeqCst);
    pn_compile_lock_slots(-1);
    g
}

fn wait_for(what: impl Fn() -> bool) {
    let t = Instant::now();
    while !what() {
        assert!(t.elapsed() < Duration::from_secs(10), "never came");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Every kind of call the engine makes, from `threads` threads at once.
fn storm(t: Table, threads: u64, rounds: u64) {
    std::thread::scope(|s| {
        for me in 0..threads {
            s.spawn(move || {
                for i in 0..rounds {
                    let (kind, f) = match i % 2 {
                        0 => (PN_COMPILE_PIPELINE, t.graphics),
                        _ => (PN_COMPILE_COMPUTE, t.compute),
                    };
                    let nowait = i % 3 == 0;
                    let token = enter(
                        kind | if nowait { PN_COMPILE_NOWAIT } else { 0 },
                        1000 * me + i,
                    );
                    let (r, _) = make(f, nowait);
                    compile::leave(token, r == 0);
                    make(t.graphics, false); // the engine's own pipeline, with no record
                    // SAFETY: the driver above reads none of these.
                    unsafe {
                        match i % 4 {
                            0 => (t.cache_data)(null_mut(), 1, null_mut(), null_mut()),
                            1 => (t.merge)(null_mut(), 1, 0, null()),
                            2 => (t.new_cache)(null_mut(), null(), null(), null_mut()),
                            _ => 0,
                        };
                    }
                }
            });
        }
    });
}

fn start(base: &CString) {
    let d = PnCompileDriver {
        name: null(),
        chain: null(),
        uuid: null(),
        entry: null(),
        library: 1,
        vendor: 1,
        device: 1,
        version: 1,
    };
    // SAFETY: valid for the call.
    unsafe { pn_compile_open(base.as_ptr(), true, &d) };
}

fn open_guard() -> CString {
    static BASE: OnceLock<CString> = OnceLock::new();
    let base = BASE.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("pn-compile-lock-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        PAGE.set(d.join("pc.bin.inflight")).unwrap();
        CString::new(d.join("pc.bin").to_str().unwrap()).unwrap()
    });
    start(base);
    base.clone()
}

#[test]
fn no_two_threads_are_inside_the_driver() {
    let _g = alone();
    let _base = open_guard();
    let t = install(true);
    storm(t, 12, 40);
    assert_eq!(MOST.load(SeqCst), 1, "one at a time");
    assert!(CALLS.load(SeqCst) > 12 * 40, "and they were made");
    assert_eq!(
        RECORDED.load(SeqCst),
        1,
        "one compile at most in the guard's page"
    );

    // without the lock the calls do overlap, and the count above would have shown it
    pn_compile_lock_slots(4);
    STAY.store(true, SeqCst);
    std::thread::scope(|s| {
        s.spawn(|| make(t.graphics, false));
        s.spawn(|| make(t.compute, false));
        wait_for(|| INSIDE.load(SeqCst) == 2);
        STAY.store(false, SeqCst);
    });
    assert_eq!(MOST.load(SeqCst), 2, "DM_VK_PSO_SLOTS=4: at once");
}

#[test]
fn a_try_that_can_be_put_off_does_not_wait() {
    let _g = alone();
    let _base = open_guard();
    let t = install(true);
    assert!(!pn_compile_busy());
    STAY.store(true, SeqCst);
    std::thread::scope(|s| {
        s.spawn(|| make(t.graphics, false));
        wait_for(|| INSIDE.load(SeqCst) == 1);
        assert!(pn_compile_busy());
        let token = enter(PN_COMPILE_COMPUTE | PN_COMPILE_NOWAIT, 5);
        assert_eq!(token, PN_COMPILE_BUSY);
        assert_eq!(
            make(t.compute, true),
            (COMPILE_REQUIRED, 0),
            "a miss, at once"
        );
        compile::leave(token, false);
        assert_eq!(CALLS.load(SeqCst), 1, "the driver was not asked");
        STAY.store(false, SeqCst);
    });
    let token = enter(PN_COMPILE_COMPUTE | PN_COMPILE_NOWAIT, 5);
    assert!(token >= 0);
    assert_eq!(make(t.compute, true), (0, 7), "free: the driver answers");
    compile::leave(token, true);
}

#[test]
fn only_the_compile_inside_is_suspected() {
    let _g = alone();
    let t = install(true); // (before the guard opens, as in the engine: it names the files)
    let base = open_guard();
    static ENTERED: AtomicU32 = AtomicU32::new(0);
    let compile = move |key| {
        let token = enter(PN_COMPILE_PIPELINE, key);
        ENTERED.fetch_add(1, SeqCst);
        make(t.graphics, false);
        compile::leave(token, true);
    };
    STAY.store(true, SeqCst);
    let inside = std::thread::spawn(move || compile(77));
    wait_for(|| INSIDE.load(SeqCst) == 1);
    let waits = std::thread::spawn(move || compile(78));
    wait_for(|| ENTERED.load(SeqCst) == 2);
    std::thread::sleep(Duration::from_millis(50)); // on to the lock
    let page = std::fs::read(PAGE.get().unwrap()).unwrap(); // as a SIGKILL would leave it now
    STAY.store(false, SeqCst);
    inside.join().unwrap();
    waits.join().unwrap();
    for _ in 0..2 {
        std::fs::write(PAGE.get().unwrap(), &page).unwrap();
        start(&base);
    }
    assert_eq!(enter(PN_COMPILE_PIPELINE, 77), PN_COMPILE_LEFT_OUT);
    let token = enter(PN_COMPILE_PIPELINE, 78);
    assert!(token >= 0, "it only waited");
    compile::leave(token, false);
}

/// The frame's thread waits at each place among three of the background: which waiting thread the system wakes first is
/// its own matter.
#[test]
fn the_frame_goes_before_the_background_threads() {
    for place in 0..4 {
        let (lock, queued) = (OneAtATime::new(), AtomicU32::new(0));
        let order = Mutex::new(Vec::new());
        let (l, o, q) = (&lock, &order, &queued);
        let first = lock.enter(|| 10, Duration::MAX);
        std::thread::scope(|s| {
            for i in 0..4 {
                let nice = if i == place { -8 } else { 10 };
                s.spawn(move || {
                    let asked = AtomicBool::new(false);
                    let asks = || {
                        q.fetch_add(u32::from(!asked.swap(true, SeqCst)), SeqCst);
                        nice
                    };
                    let p = l.enter(asks, Duration::MAX);
                    o.lock().unwrap().push(nice);
                    drop(p);
                });
                wait_for(|| queued.load(SeqCst) == i + 1);
            }
            // A thread is asked for its nice value under the lock, which it lets go of only to wait: all four do by now.
            assert!(l.try_enter(LONG).is_none());
            drop(first);
        });
        assert_eq!(order.into_inner().unwrap(), [-8, 10, 10, 10], "at {place}");
        assert!(!lock.busy(LONG).0);
    }
}

/// Sixteen threads, compiles of 100 ms: the last waits longer than the limit, but never for one compile.
#[test]
fn a_long_queue_is_no_hang() {
    let (lock, inside, most) = (OneAtATime::new(), AtomicU32::new(0), AtomicU32::new(0));
    std::thread::scope(|s| {
        for i in 0..16 {
            let (lock, inside, most) = (&lock, &inside, &most);
            s.spawn(move || {
                let pass = lock.enter(|| if i % 3 == 0 { -8 } else { 10 }, Duration::from_secs(1));
                assert!(pass.found_hang.is_none() && !pass.beside);
                most.fetch_max(inside.fetch_add(1, SeqCst) + 1, SeqCst);
                std::thread::sleep(Duration::from_millis(100));
                inside.fetch_sub(1, SeqCst);
            });
        }
    });
    assert_eq!(most.load(SeqCst), 1);
}

#[test]
fn a_hang_is_waited_for_once() {
    let limit = Duration::from_millis(300);
    let lock = OneAtATime::new();
    let hung = lock.enter(|| 10, limit);
    let t = Instant::now();
    let first = lock.enter(|| -8, limit);
    assert!(first.found_hang.is_some() && first.beside && t.elapsed() >= limit);
    assert!(first.waited && !hung.waited);
    for nice in [10, -8, 10] {
        assert!(!lock.busy(LONG).0);
        let later = lock.enter(|| nice, limit);
        assert!(later.found_hang.is_none(), "told once");
        assert!(!later.waited, "and no later call waits");
    }
    assert!(lock.try_enter(LONG).is_some());

    // it comes back after all: one at a time again, once the one let in beside it is out too
    drop(hung);
    assert!(lock.busy(LONG).0 && lock.try_enter(LONG).is_none());
    drop(first);
    let alone = lock.enter(|| 10, limit);
    assert!(alone.found_hang.is_none() && !alone.beside && lock.try_enter(LONG).is_none());
    assert!(!alone.waited);
    drop(alone);
    assert!(!lock.busy(LONG).0);
}

#[test]
fn a_thread_given_up_by_the_preparing_step_holds_nobody_up() {
    let lock = OneAtATime::new();
    let hung = lock.enter(|| 10, Duration::MAX);
    lock.give_up(u32::MAX);
    assert!(lock.busy(LONG).0, "another thread's");
    lock.give_up(compile_guard::thread());
    assert!(!lock.enter(|| -8, Duration::MAX).waited);
    drop(hung);
    assert!(lock.try_enter(LONG).is_some_and(|_| lock.busy(LONG).0));
}

/// With every other driver: the record is made while the driver has the compile, not while the engine prepares it.
#[test]
fn the_record_is_around_the_driver_call_alone() {
    let _g = alone();
    let _base = open_guard();
    let t = install(false);
    assert!(
        t.merge as usize == merge as *const () as usize,
        "no lock: the caches are the driver's own"
    );
    let recorded = || {
        let b = std::fs::read(PAGE.get().unwrap()).unwrap();
        b[64..]
            .chunks_exact(64)
            .take(PN_COMPILE_SLOTS)
            .filter(|s| s[..8] != [0; 8])
            .count()
    };
    let token = enter(PN_COMPILE_PIPELINE, 5);
    assert_eq!(recorded(), 0, "the engine's own part: modules, state");
    make(t.graphics, false);
    assert_eq!((RECORDED.load(SeqCst), recorded()), (1, 0));
    compile::leave(token, true);
    make(t.graphics, false);
    assert_eq!(RECORDED.load(SeqCst), 1);
    // and nothing waits
    STAY.store(true, SeqCst);
    std::thread::scope(|s| {
        s.spawn(|| make(t.graphics, false));
        s.spawn(|| make(t.compute, false));
        wait_for(|| INSIDE.load(SeqCst) == 2);
        assert!(!pn_compile_busy());
        STAY.store(false, SeqCst);
    });
}

/// Four threads of the preparing step, programs of 750 ms, a limit of 2 s: the last ones wait longer than the limit for
/// their turn, but no program takes that long.
#[test]
fn the_preparing_steps_limit_does_not_count_the_wait() {
    let _g = alone();
    let base = open_guard();
    let t = install(true);
    TAKES_MS.store(750, SeqCst);
    pn_prep_open(base.to_str().unwrap(), true, 2000);
    let done = AtomicU32::new(0);
    std::thread::scope(|s| {
        for me in 0..4 {
            let done = &done;
            s.spawn(move || {
                pn_prep_slot(me, 100 + me as u64);
                make(t.graphics, false);
                pn_prep_slot(me, 0);
                done.fetch_add(1, SeqCst);
            });
        }
        while done.load(SeqCst) < 4 {
            assert!(
                (0..4).all(|me| !pn_prep_gone(me)),
                "a healthy program was given up"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    assert_eq!(MOST.load(SeqCst), 1);
    assert!((0..4).all(|me| !pn_prep_skip(100 + me)));

    // one that does take that long is still given up, and the lock with it
    STAY.store(true, SeqCst);
    std::thread::scope(|s| {
        s.spawn(|| {
            pn_prep_slot(0, 100);
            make(t.graphics, false);
            pn_prep_slot(0, 0);
        });
        wait_for(|| pn_prep_gone(0));
        assert!(!pn_compile_busy());
        STAY.store(false, SeqCst);
    });
    assert!(pn_prep_skip(100));
}

/// Nobody waits, the frames only skip work while the lock is taken: their looks find the hang.
#[test]
fn a_hang_that_only_puts_work_off_ends_too() {
    let limit = Duration::from_millis(200);
    let lock = OneAtATime::new();
    let hung = lock.enter(|| 10, limit);
    let t = Instant::now();
    let found = loop {
        let (busy, found) = lock.busy(limit);
        if !busy {
            break found;
        }
        assert!(t.elapsed() < 10 * limit, "put off for good");
        std::thread::sleep(Duration::from_millis(16));
    };
    assert_eq!(found, Some(compile_guard::thread()));
    assert_eq!(lock.busy(limit), (false, None), "told once");
    assert!(lock.try_enter(limit).is_some_and(|p| p.beside));
    drop(hung);
    assert!(lock.try_enter(limit).is_some_and(|p| !p.beside));
}

/// The first hang comes back while one let in beside it hangs too: that one is found by its own name.
#[test]
fn a_second_hang_after_the_first_is_back_has_a_name() {
    let limit = Duration::from_millis(100);
    let lock = OneAtATime::new();
    let first = lock.enter(|| 10, limit);
    let (go, end) = (Barrier::new(2), Barrier::new(2));
    std::thread::scope(|s| {
        let (l, inside, out) = (&lock, &go, &end);
        let second = s.spawn(move || {
            let pass = l.enter(|| 10, limit); // finds that the first hangs
            assert_eq!((pass.found_hang.is_some(), pass.beside), (true, true));
            inside.wait();
            out.wait();
            compile_guard::thread()
        });
        inside.wait();
        drop(first);
        let third = lock.enter(|| 10, limit);
        assert!(third.beside);
        let found = third.found_hang;
        out.wait();
        assert_eq!(found, Some(second.join().unwrap()));
    });
}

/// A thread that panics on the way to the driver goes on: what it makes next is not recorded as the pipeline it had
/// entered.
#[test]
fn a_panic_leaves_the_compile() {
    let _g = alone();
    let _base = open_guard();
    let t = install(false);
    for answer in [Some(true), None] {
        let work = || {
            let whole = Entered::new(PN_COMPILE_PIPELINE, &[6], &[]);
            let mut within = Entered::new(PN_COMPILE_PIPELINE, &[7], &[]);
            assert!(whole.answer() >= 0 && within.answer() >= 0);
            if let Some(done) = answer {
                within.leave(done);
            }
            panic!("in the description");
        };
        assert!(std::panic::catch_unwind(work).is_err());
        make(t.graphics, false);
        assert_eq!(RECORDED.load(SeqCst), 0);
    }
}
