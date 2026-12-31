// SPDX-License-Identifier: GPL-3.0-only
//! Locks, threads and semaphores of the sound and movie services, over the same system calls as the C host's.
//!
//! They are pthread's own, not `std`'s: `hle_thread.c` takes a lock it is handed ([`HostMutex::lock_native`]) and can let go of it while
//! a guest thread is paused, and a wait for one counts as host work ([`HostMutex::lock_work`]), so that a wake handoff between two guest
//! threads of a core does not wait for a thread that is blocked here.

use rt_config::log::Hex;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_long, c_void};
use std::ops::{Deref, DerefMut};

unsafe extern "C" {
    // hle_thread.c
    fn dm_host_lock(mutex: *mut libc::pthread_mutex_t);
    safe fn dm_host_work_add(n: c_int);
    safe fn dm_host_helper_qos(class: c_int);
    // plat.h
    fn plat_thread_set_name(name: *const c_char);
    // plat.h
    safe fn plat_sem_create(value: c_long) -> *mut c_void;
    fn plat_sem_signal(semaphore: *mut c_void);
    fn plat_sem_wait_ns(semaphore: *mut c_void, ns: i64) -> c_int;
    fn plat_sem_destroy(semaphore: *mut c_void);
    fn plat_cond_timedwait_rel(
        condition: *mut libc::pthread_cond_t,
        mutex: *mut libc::pthread_mutex_t,
        time: *const libc::timespec,
    ) -> c_int;
    /// `loader.c`: the module's name, its first field ([`Module`]); null for an address outside the game's modules, which it only compares.
    fn module_of(at: *const c_void) -> *const c_char;
}

/// `plat.h` `plat_qos_t`.
pub(super) const QOS_USER_INITIATED: c_int = 0x19;
pub(super) const QOS_USER_INTERACTIVE: c_int = 0x21;

/// The first fields of `module_t` (`dm.h`).
#[repr(C)]
struct Module {
    name: [c_char; 16],
    base: *const u8,
}

/// Where a game called from, as "module+offset" for the log; "host" when the host itself did (null) or no module holds the address.
pub(super) fn call_site(at: *const c_void) -> String {
    let module = if at.is_null() {
        std::ptr::null()
    } else {
        // SAFETY: only compared.
        unsafe { module_of(at) }.cast::<Module>()
    };
    // SAFETY: null or a module of the loader's, which stays, with its name as a C string.
    match unsafe { module.as_ref() } {
        Some(module) => {
            let name = unsafe { CStr::from_ptr(module.name.as_ptr()) }.to_string_lossy();
            let offset = at.addr().wrapping_sub(module.base.addr()) as u64;
            format!("{name}+{}", Hex(offset))
        }
        None => "host".into(),
    }
}

/// Counts the calling thread as in host work while it lives: a guest thread gives its core free meanwhile.
pub(super) struct HostWork;
impl HostWork {
    pub(super) fn enter() -> Self {
        dm_host_work_add(1);
        Self
    }
}
impl Drop for HostWork {
    fn drop(&mut self) {
        dm_host_work_add(-1);
    }
}

pub(super) struct HostMutex<T> {
    raw: UnsafeCell<libc::pthread_mutex_t>,
    value: UnsafeCell<T>,
}
// SAFETY: `value` is reached through the guard of the lock.
unsafe impl<T: Send> Sync for HostMutex<T> {}
// SAFETY: nobody holds a lock that is moved.
unsafe impl<T: Send> Send for HostMutex<T> {}

impl<T> HostMutex<T> {
    pub(super) const fn new(value: T) -> Self {
        Self {
            raw: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
            value: UnsafeCell::new(value),
        }
    }

    pub(super) fn lock(&self) -> HostGuard<'_, T> {
        // SAFETY: an initialized lock, in place for as long as it is held.
        unsafe { libc::pthread_mutex_lock(self.raw.get()) };
        HostGuard(self)
    }

    fn try_lock(&self) -> Option<HostGuard<'_, T>> {
        // SAFETY: as above.
        let taken = unsafe { libc::pthread_mutex_trylock(self.raw.get()) } == 0;
        // a guard is only made for a lock that is held: its drop unlocks
        taken.then(|| HostGuard(self))
    }

    /// `dm.h` `dm_host_mutex_lock`: a wait for the lock is host work. Without contention the order of the guest's threads stays as it is.
    pub(super) fn lock_work(&self) -> HostGuard<'_, T> {
        self.try_lock().unwrap_or_else(|| {
            let _work = HostWork::enter();
            self.lock()
        })
    }

    /// `hle_thread.c` `dm_host_lock`: for a lock that is held while the game's code runs. A guest thread that waits for it is in a native
    /// wait, and one that is paused there lets go of the lock.
    pub(super) fn lock_native(&self) -> HostGuard<'_, T> {
        // SAFETY: as in `lock`; it returns with the lock held.
        unsafe { dm_host_lock(self.raw.get()) };
        HostGuard(self)
    }
}

impl<T: Default> Default for HostMutex<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

pub(super) struct HostGuard<'a, T>(&'a HostMutex<T>);
impl<T> Deref for HostGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the lock is held.
        unsafe { &*self.0.value.get() }
    }
}
impl<T> DerefMut for HostGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above, and the guard is borrowed alone.
        unsafe { &mut *self.0.value.get() }
    }
}
impl<T> Drop for HostGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: held by this thread.
        unsafe { libc::pthread_mutex_unlock(self.0.raw.get()) };
    }
}

pub(super) struct HostCondition(UnsafeCell<libc::pthread_cond_t>);
// SAFETY: a condition is made for several threads.
unsafe impl Sync for HostCondition {}
// SAFETY: nobody waits on one that is moved.
unsafe impl Send for HostCondition {}

impl HostCondition {
    pub(super) const fn new() -> Self {
        Self(UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER))
    }

    pub(super) fn signal(&self) {
        // SAFETY: an initialized condition.
        unsafe { libc::pthread_cond_signal(self.0.get()) };
    }

    pub(super) fn broadcast(&self) {
        // SAFETY: as above.
        unsafe { libc::pthread_cond_broadcast(self.0.get()) };
    }

    pub(super) fn wait<T>(&self, held: &mut HostGuard<'_, T>) {
        // SAFETY: as above, with the lock held.
        unsafe { libc::pthread_cond_wait(self.0.get(), held.0.raw.get()) };
    }

    /// Whether it was woken (perhaps for nothing) before the time on [`realtime_in`]'s clock.
    pub(super) fn wait_until<T>(&self, held: &mut HostGuard<'_, T>, time: &libc::timespec) -> bool {
        // SAFETY: as in `wait`.
        unsafe { libc::pthread_cond_timedwait(self.0.get(), held.0.raw.get(), time) == 0 }
    }

    pub(super) fn wait_ns<T>(&self, held: &mut HostGuard<'_, T>, ns: u64) {
        let time = libc::timespec {
            tv_sec: (ns / 1_000_000_000) as _,
            tv_nsec: (ns % 1_000_000_000) as _,
        };
        // SAFETY: as in `wait`.
        unsafe { plat_cond_timedwait_rel(self.0.get(), held.0.raw.get(), &time) };
    }
}

/// The time `ms` milliseconds from now, below a second.
pub(super) fn realtime_in(ms: c_long) -> libc::timespec {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: writes the time.
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut time) };
    time.tv_nsec += ms * 1_000_000;
    if time.tv_nsec >= 1_000_000_000 {
        time.tv_sec += 1;
        time.tv_nsec -= 1_000_000_000;
    }
    time
}

/// A counting semaphore of the host.
pub(super) struct Semaphore(*mut c_void);
// SAFETY: made for several threads.
unsafe impl Send for Semaphore {}
// SAFETY: as above.
unsafe impl Sync for Semaphore {}
impl Semaphore {
    pub(super) fn new() -> Self {
        Self(plat_sem_create(0))
    }

    pub(super) fn signal(&self) {
        // SAFETY: alive until the drop.
        unsafe { plat_sem_signal(self.0) };
    }

    /// Waits at most `ns`, below 0 without end.
    pub(super) fn wait_ns(&self, ns: i64) -> bool {
        // SAFETY: as above.
        unsafe { plat_sem_wait_ns(self.0, ns) == 0 }
    }
}
impl Drop for Semaphore {
    fn drop(&mut self) {
        // SAFETY: nobody uses it any more.
        unsafe { plat_sem_destroy(self.0) };
    }
}

/// Names the calling thread.
pub(super) fn name_thread(name: &CStr) {
    // SAFETY: a C string.
    unsafe { plat_thread_set_name(name.as_ptr()) };
}

/// A host thread that runs one of the services' loops.
pub(super) struct HostThread(libc::pthread_t);
// SAFETY: a thread's name is good on any thread.
unsafe impl Send for HostThread {}

type Loop = extern "C" fn(*mut c_void) -> *mut c_void;

impl HostThread {
    /// Starts `run(argument)`, on a stack of `stack` bytes when that is not 0.
    pub(super) fn start(run: Loop, argument: *mut c_void, stack: usize) -> Option<Self> {
        // SAFETY: the attributes live through the call; what `argument` points to is the caller's to keep.
        unsafe {
            let mut thread = std::mem::zeroed();
            let mut attributes = std::mem::zeroed();
            libc::pthread_attr_init(&mut attributes);
            if stack != 0 {
                libc::pthread_attr_setstacksize(&mut attributes, stack);
            }
            let result = libc::pthread_create(&mut thread, &attributes, run, argument);
            libc::pthread_attr_destroy(&mut attributes);
            (result == 0).then_some(Self(thread))
        }
    }

    pub(super) fn join(self) {
        // SAFETY: joined once.
        unsafe { libc::pthread_join(self.0, std::ptr::null_mut()) };
    }

    /// Joins it as host work: a guest thread gives its core free meanwhile.
    pub(super) fn join_as_host_work(self) {
        let _work = HostWork::enter();
        self.join();
    }

    pub(super) fn detach(self) {
        // SAFETY: not joined after it.
        unsafe { libc::pthread_detach(self.0) };
    }
}

/// Under `DM_QOS_MAP` a helper thread takes a class of its own instead of the one of the thread that started it.
pub(super) fn helper_class(class: c_int) {
    dm_host_helper_qos(class);
}

/// Android's audio priority (THREAD_PRIORITY_AUDIO).
pub(super) const AUDIO_NICE: c_int = -16;

/// At the game threads' own priority, which every thread inherits, a deadline of a few ms was missed when they kept all cores busy.
pub(super) fn raise_to_audio() {
    // SAFETY: of the calling thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS as _, 0, AUDIO_NICE) };
}

pub(super) fn sleep_us(us: u32) {
    // SAFETY: no memory is involved.
    unsafe { libc::usleep(us) };
}
