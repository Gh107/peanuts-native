// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the sound and movie services call of the C host, for their tests on a computer (`c-media`).

use super::native::HostMutex;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_long, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The services keep one state for the process: one test of them at a time.
pub(crate) fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits up to five seconds for something another thread does.
pub(crate) fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(5), "{what}");
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// Runs a test of this file again in a process of its own, with switches that are read once.
pub(crate) fn in_a_process(test: &str, switches: &[(&str, &str)]) {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--ignored", "--nocapture"])
        .envs(switches.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{test} with {switches:?}:\n{text}"
    );
}

/// What the callback of a sound card must not do: counts what this thread allocates (a log line does) and locks.
pub(super) struct Counting;
thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}
// SAFETY: the system's allocator, counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        // SAFETY: the caller's contract, here and below.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        unsafe { System.dealloc(at, layout) }
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

pub(super) fn allocations() -> usize {
    ALLOCATIONS.get()
}

/// A SystemEvent of the game's, in the memory the game has for it.
#[repr(C)]
#[derive(Default)]
pub(super) struct Event {
    pub bound: AtomicU32,
    pub set: AtomicU32,
    pub signals: AtomicU32,
    pub clears: AtomicU32,
}

impl Event {
    pub(super) fn at(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }

    pub(super) fn is_set(&self) -> bool {
        self.set.load(SeqCst) != 0
    }

    /// # Safety
    /// `at` is an event in the game's memory.
    pub(super) unsafe fn of<'a>(at: *const c_void) -> &'a Event {
        // SAFETY: the caller's contract.
        unsafe { &*at.cast() }
    }
}

/// Runs once, between the last look at a queue and the clear of its event.
type Once = Box<dyn FnOnce() + Send>;
pub(super) static BEFORE_CLEAR: Mutex<Option<Once>> = Mutex::new(None);

#[unsafe(no_mangle)]
unsafe extern "C" fn hle_bind_system_event(event: *mut c_void, _autoclear: c_int) {
    // SAFETY: an event of a test's, here and below.
    unsafe { Event::of(event) }.bound.store(1, SeqCst);
}
#[unsafe(no_mangle)]
unsafe extern "C" fn hle_signal_system_event(event: *mut c_void) {
    let event = unsafe { Event::of(event) };
    event.signals.fetch_add(1, SeqCst);
    event.set.store(1, SeqCst);
}
#[unsafe(no_mangle)]
unsafe extern "C" fn hle_signal_bound_system_event(event: *mut c_void) -> c_int {
    unsafe { Event::of(event) }.set.store(1, SeqCst);
    1
}
#[unsafe(no_mangle)]
unsafe extern "C" fn hle_clear_system_event(event: *mut c_void) {
    let before = super::lock(&BEFORE_CLEAR).take();
    if let Some(before) = before {
        before();
    }
    let event = unsafe { Event::of(event) };
    event.clears.fetch_add(1, SeqCst);
    event.set.store(0, SeqCst);
}

/// The game's modules: what a name is.
pub(super) type Find = fn(&str) -> *mut c_void;
pub(super) static GUEST: Mutex<Option<Find>> = Mutex::new(None);

#[unsafe(no_mangle)]
unsafe extern "C" fn guest_sym(name: *const c_char) -> *mut c_void {
    let find = *super::lock(&GUEST);
    // SAFETY: a C string.
    let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
    find.map_or(null_mut(), |find| find(name))
}

#[unsafe(no_mangle)]
extern "C" fn module_of(_: *const c_void) -> *const c_void {
    std::ptr::null()
}

static SUSPENDED: AtomicU32 = AtomicU32::new(0);
#[unsafe(no_mangle)]
extern "C" fn dm_guest_suspended() -> c_int {
    SUSPENDED.load(SeqCst) as c_int
}

#[unsafe(no_mangle)]
extern "C" fn now_ns() -> u64 {
    // SAFETY: writes the time.
    let time = unsafe {
        let mut time = std::mem::zeroed::<libc::timespec>();
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time);
        time
    };
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

/// The guest thread `dm_guest_thread_spawn` starts: a real one, or none.
pub(super) static GUEST_THREADS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
type Run = unsafe extern "C" fn(*mut c_void);

#[unsafe(no_mangle)]
extern "C" fn dm_guest_thread_spawn(
    run: Run,
    argument: *mut c_void,
    _priority: c_int,
    _stack: usize,
) -> *mut c_void {
    if !GUEST_THREADS.load(SeqCst) {
        return null_mut();
    }
    let argument = argument.expose_provenance();
    let thread = std::thread::spawn(move || {
        // SAFETY: what the service started the thread with.
        unsafe { run(std::ptr::with_exposed_provenance_mut(argument)) }
    });
    Box::into_raw(Box::new(thread)).cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_guest_thread_join(thread: *mut c_void) {
    // SAFETY: made above, joined once.
    let thread = unsafe { Box::from_raw(thread.cast::<std::thread::JoinHandle<()>>()) };
    thread.join().unwrap();
}
#[unsafe(no_mangle)]
extern "C" fn hle_dup_readable_handle(handle: u32) -> u32 {
    handle + 1
}
#[unsafe(no_mangle)]
extern "C" fn dm_audren_served() -> c_int {
    0
}

thread_local! {
    static HOST_WORK: Cell<c_int> = const { Cell::new(0) };
}
pub(super) fn host_work() -> c_int {
    HOST_WORK.get()
}
/// The waits that began as host work, of all threads.
pub(super) static WAITS: AtomicUsize = AtomicUsize::new(0);
#[unsafe(no_mangle)]
extern "C" fn dm_host_work_add(n: c_int) {
    WAITS.fetch_add(usize::from(n > 0), SeqCst);
    HOST_WORK.set(HOST_WORK.get() + n);
}
#[unsafe(no_mangle)]
extern "C" fn dm_host_helper_qos(_: c_int) {}
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_host_lock(mutex: *mut libc::pthread_mutex_t) {
    // SAFETY: a lock of the services'.
    unsafe { libc::pthread_mutex_lock(mutex) };
}

/// plat_android.c's, on a computer.
#[unsafe(no_mangle)]
extern "C" fn plat_sem_create(value: c_long) -> *mut c_void {
    let semaphore = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<libc::sem_t>() }));
    // SAFETY: in place until the destroy.
    unsafe { libc::sem_init(semaphore, 0, value as u32) };
    semaphore.cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn plat_sem_signal(semaphore: *mut c_void) {
    // SAFETY: of `plat_sem_create`, here and below.
    unsafe { libc::sem_post(semaphore.cast()) };
}
#[unsafe(no_mangle)]
unsafe extern "C" fn plat_sem_wait_ns(semaphore: *mut c_void, ns: i64) -> c_int {
    unsafe {
        if ns < 0 {
            return libc::sem_wait(semaphore.cast());
        }
        let mut time = std::mem::zeroed::<libc::timespec>();
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut time);
        let ns = time.tv_nsec as i64 + ns;
        time.tv_sec += (ns / 1_000_000_000) as libc::time_t;
        time.tv_nsec = (ns % 1_000_000_000) as c_long;
        libc::sem_timedwait(semaphore.cast(), &time)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn plat_sem_destroy(semaphore: *mut c_void) {
    unsafe {
        libc::sem_destroy(semaphore.cast());
        drop(Box::from_raw(semaphore.cast::<libc::sem_t>()));
    }
}

#[unsafe(no_mangle)]
extern "C" fn plat_thread_set_name(_: *const c_char) {}
#[unsafe(no_mangle)]
unsafe extern "C" fn plat_cond_timedwait_rel(
    condition: *mut libc::pthread_cond_t,
    mutex: *mut libc::pthread_mutex_t,
    time: *const libc::timespec,
) -> c_int {
    // SAFETY: the caller holds the lock.
    unsafe {
        let mut until = std::mem::zeroed::<libc::timespec>();
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut until);
        let ns = until.tv_nsec + (*time).tv_nsec;
        until.tv_sec += (*time).tv_sec + ns / 1_000_000_000;
        until.tv_nsec = ns % 1_000_000_000;
        libc::pthread_cond_timedwait(condition, mutex, &until)
    }
}

#[test]
fn a_wait_for_a_lock_is_host_work() {
    static LOCK: HostMutex<u32> = HostMutex::new(0);
    let _alone = alone();
    let before = WAITS.load(SeqCst);
    let held = LOCK.lock();
    let waiter = std::thread::spawn(|| {
        *LOCK.lock_work() += 1;
        host_work()
    });
    wait_for("the wait counts", || WAITS.load(SeqCst) > before);
    // SAFETY: no memory is involved.
    unsafe { libc::usleep(1000) };
    assert_eq!(*held, 0, "the one that waits does not open it");
    drop(held);
    assert_eq!(
        waiter.join().unwrap(),
        0,
        "what the wait counted, it took back"
    );
    assert_eq!((*LOCK.lock_native(), host_work()), (1, 0));
}
