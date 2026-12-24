// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A semaphore wait that ran into its timeout is not a lost device.
//!
//! Arm's driver r40p0 (Mali-G57) answers every `vkWaitSemaphores` that runs into its timeout with `VK_ERROR_DEVICE_LOST`
//! instead of `VK_TIMEOUT`, after 10 ms as after 1 s. The device works on: the semaphore's counter still reads, the
//! submission ends, the next one is taken. `vkWaitForFences` answers `VK_TIMEOUT` there. The replay waits for a frame in
//! steps of 500 ms, so a frame that kept the GPU busy for longer (Super Mario Odyssey's loading frame) ended the game
//! as a GPU hang.
//!
//! So the replay's `vkWaitSemaphores` goes through [`wait`], with any driver: what the driver does decides, not its name.
//! A device that is really lost is still found at once by a wait that ends before its timeout, by a counter that does
//! not read, and by the next submission or present. Where none of these says so, the hang time does.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::Relaxed};
use std::time::{Duration, Instant};

const TIMEOUT: i32 = 2;
const DEVICE_LOST: i32 = -4;

/// Whether a wait that took `waited` ran into its timeout. A driver may count that on a coarser clock: Qualcomm's on an
/// Adreno 740 returns up to 3 ms early (596.8 ms of 600).
fn ran_out(waited: Duration, timeout_ns: u64) -> bool {
    let early = Duration::from_nanos(timeout_ns / 16) + Duration::from_millis(1);
    waited + early >= Duration::from_nanos(timeout_ns)
}

/// `VkSemaphoreWaitInfo`.
#[repr(C)]
struct WaitInfo {
    s_type: i32,
    next: *const c_void,
    flags: u32,
    count: u32,
    semaphores: *const u64,
    values: *const u64,
}

type Wait = unsafe extern "C" fn(*mut c_void, *const WaitInfo, u64) -> i32;
type Counter = unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> i32;

/// The driver's functions, null until [`pn_hal_timeline_wait_install`].
static WAIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static COUNTER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TOLD: AtomicBool = AtomicBool::new(false);

/// The replay's `vkWaitSemaphores`.
unsafe extern "C" fn wait(device: *mut c_void, info: *const WaitInfo, timeout_ns: u64) -> i32 {
    // SAFETY: the table holds this function only after both were stored, each the driver's function of that type. The
    // rest is the caller's: a valid info with at least one semaphore.
    unsafe {
        let real = std::mem::transmute::<*mut c_void, Wait>(WAIT.load(Relaxed));
        let start = Instant::now();
        let r = real(device, info, timeout_ns);
        if r != DEVICE_LOST || !ran_out(start.elapsed(), timeout_ns) {
            return r;
        }
        let counter = std::mem::transmute::<*mut c_void, Counter>(COUNTER.load(Relaxed));
        let mut value = 0;
        if counter(device, *(*info).semaphores, &raw mut value) != 0 {
            return r;
        }
    }
    if !TOLD.swap(true, Relaxed) {
        crate::log(
            "timelines: this driver calls a semaphore wait that ran into its timeout a lost device, and its counter still reads: taken as a timeout",
        );
    }
    TIMEOUT
}

/// Puts this file's wait in the place of `vkWaitSemaphores` in the replay's function table. Call it once the table is loaded,
/// before other wrappers. Without either function it changes nothing.
///
/// # Safety
/// `table` points to the table's entry for `vkWaitSemaphores`; it and `counter` (`vkGetSemaphoreCounterValue`) are null or
/// the driver's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_timeline_wait_install(table: *mut *mut c_void, counter: *mut c_void) {
    // SAFETY: the caller's contract.
    unsafe {
        if (*table).is_null() || counter.is_null() {
            return;
        }
        WAIT.store(*table, Relaxed);
        COUNTER.store(counter, Relaxed);
        *table = wait as *mut c_void;
    }
}

/// `VkSemaphoreTypeCreateInfo`.
#[repr(C)]
struct TypeInfo {
    s_type: i32,
    next: *const c_void,
    semaphore_type: i32,
    initial_value: u64,
}

/// `VkSemaphoreCreateInfo`.
#[repr(C)]
struct CreateInfo {
    s_type: i32,
    next: *const c_void,
    flags: u32,
}

type Create = unsafe extern "C" fn(*mut c_void, *const CreateInfo, *const c_void, *mut u64) -> i32;
type Destroy = unsafe extern "C" fn(*mut c_void, u64, *const c_void);

/// What the driver itself answers to a semaphore wait that runs into its timeout, for the conformance report: a wait of
/// 10 ms for a semaphore that nobody signals. 2 (`VK_TIMEOUT`) is right, -4 is a driver that calls it a lost
/// device. 1 (`VK_NOT_READY`) where it could not be asked.
///
/// # Safety
/// `device` is the device of the installed functions; `create` and `destroy` (`vkCreateSemaphore`, `vkDestroySemaphore`)
/// are null or the driver's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_timeline_timeout_answer(
    device: *mut c_void,
    create: *mut c_void,
    destroy: *mut c_void,
) -> i32 {
    const NOT_READY: i32 = 1;
    let real = WAIT.load(Relaxed);
    if real.is_null() || create.is_null() || destroy.is_null() {
        return NOT_READY;
    }
    // SAFETY: the caller's contract; the infos and what they point to live through the calls.
    unsafe {
        let kind = TypeInfo {
            s_type: 1_000_207_002,
            next: std::ptr::null(),
            semaphore_type: 1, // VK_SEMAPHORE_TYPE_TIMELINE
            initial_value: 0,
        };
        let info = CreateInfo {
            s_type: 9,
            next: (&raw const kind).cast(),
            flags: 0,
        };
        let mut semaphore = 0;
        let create = std::mem::transmute::<*mut c_void, Create>(create);
        if create(device, &raw const info, std::ptr::null(), &raw mut semaphore) != 0 {
            return NOT_READY;
        }
        let wait = WaitInfo {
            s_type: 1_000_207_004,
            next: std::ptr::null(),
            flags: 0,
            count: 1,
            semaphores: &raw const semaphore,
            values: &1,
        };
        let r = std::mem::transmute::<*mut c_void, Wait>(real)(device, &raw const wait, 10_000_000);
        std::mem::transmute::<*mut c_void, Destroy>(destroy)(device, semaphore, std::ptr::null());
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// The driver's wait: its answer, and whether it takes the whole timeout. The counter's answer.
        static DRIVER: Cell<(i32, bool, i32)> = const { Cell::new((0, false, 0)) };
        /// Semaphores made and not destroyed.
        static SEMAPHORES: Cell<i32> = const { Cell::new(0) };
    }

    unsafe extern "C" fn driver_wait(_: *mut c_void, info: *const WaitInfo, ns: u64) -> i32 {
        let (r, whole, _) = DRIVER.get();
        assert_eq!(unsafe { *(*info).semaphores }, 7);
        if whole {
            std::thread::sleep(Duration::from_nanos(ns));
        }
        r
    }
    unsafe extern "C" fn driver_create(_: *mut c_void, info: *const CreateInfo, _: *const c_void, s: *mut u64) -> i32 {
        assert_eq!(unsafe { (*(*info).next.cast::<TypeInfo>()).semaphore_type }, 1);
        SEMAPHORES.set(SEMAPHORES.get() + 1);
        unsafe { *s = 7 };
        0
    }
    unsafe extern "C" fn driver_destroy(_: *mut c_void, s: u64, _: *const c_void) {
        assert_eq!(s, 7);
        SEMAPHORES.set(SEMAPHORES.get() - 1);
    }
    unsafe extern "C" fn driver_counter(_: *mut c_void, semaphore: u64, value: *mut u64) -> i32 {
        assert_eq!(semaphore, 7);
        unsafe { *value = 3 };
        DRIVER.get().2
    }

    #[test]
    fn a_wait_may_end_a_little_early() {
        let ms = |ms: f64| Duration::from_secs_f64(ms / 1e3);
        for (waited, timeout, out) in [
            (9.1, 10, true),
            (596.8, 600, true),
            (500.2, 500, true),
            (400.0, 500, false),
            (3000.0, 6000, false),
            (0.0, 0, true),
        ] {
            assert_eq!(ran_out(ms(waited), timeout * 1_000_000), out, "{waited} of {timeout}");
        }
    }

    #[test]
    fn a_wait_that_ran_out_is_a_timeout_and_a_lost_device_stays_lost() {
        let mut entry = driver_wait as *mut c_void;
        // nothing to ask the counter with: the driver's function stays
        unsafe { pn_hal_timeline_wait_install(&raw mut entry, std::ptr::null_mut()) };
        assert_eq!(entry, driver_wait as *mut c_void);
        unsafe { pn_hal_timeline_wait_install(&raw mut entry, driver_counter as *mut c_void) };
        let table = unsafe { std::mem::transmute::<*mut c_void, Wait>(entry) };

        let (semaphores, values) = ([7u64, 8], [4u64, 5]);
        let info = WaitInfo {
            s_type: 1_000_207_004,
            next: std::ptr::null(),
            flags: 0,
            count: 2,
            semaphores: semaphores.as_ptr(),
            values: values.as_ptr(),
        };
        const MS: u64 = 1_000_000;
        // the conformance report's question goes to the driver, not to this file's wait
        for answer in [DEVICE_LOST, TIMEOUT] {
            DRIVER.set((answer, true, 0));
            let (create, destroy) = (driver_create as *mut c_void, driver_destroy as *mut c_void);
            let got = unsafe { pn_hal_timeline_timeout_answer(std::ptr::null_mut(), create, destroy) };
            assert_eq!((got, SEMAPHORES.get()), (answer, 0));
        }
        for (answer, whole, counter, timeout, want) in [
            (DEVICE_LOST, true, 0, 20 * MS, TIMEOUT),
            (DEVICE_LOST, false, 0, 0, TIMEOUT),
            (DEVICE_LOST, false, 0, 500 * MS, DEVICE_LOST), // before its time: the device is lost
            (DEVICE_LOST, false, 0, u64::MAX, DEVICE_LOST),
            (DEVICE_LOST, true, DEVICE_LOST, 20 * MS, DEVICE_LOST), // the counter does not read either
            (TIMEOUT, true, 0, 20 * MS, TIMEOUT),
            (0, false, 0, 500 * MS, 0),
            (-1, true, 0, 20 * MS, -1), // another error stays what it is
        ] {
            DRIVER.set((answer, whole, counter));
            let got = unsafe { table(std::ptr::null_mut(), &raw const info, timeout) };
            assert_eq!(got, want, "{answer} {whole} {counter} {timeout}");
        }
    }
}
