// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Present and frame generation use a shared command pool and per-slot sync objects.
//! Allocate the command buffer last. Failure then never frees from an existing pool.

use super::vk::{self, CommandBufferInfo, CommandPoolInfo, Create, FenceInfo, Handle, Vk};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null;
use std::sync::atomic::AtomicI32;

vk::info!(SemaphoreInfo = 9 { flags: u32, });
pub(super) type Destroy = unsafe extern "C" fn(Handle, u64, *const c_void);
pub(super) struct Driver {
    pub create_pool: Create<CommandPoolInfo>,
    pub create_fence: Create<FenceInfo>,
    pub create_semaphore: Create<SemaphoreInfo>,
    pub allocate: unsafe extern "C" fn(Handle, *const CommandBufferInfo, *mut Handle) -> i32,
    pub destroy_pool: Destroy,
    pub destroy_fence: Destroy,
    pub destroy_semaphore: Destroy,
}

#[derive(Default, Debug)]
pub(super) struct Slot {
    pub pool: u64,
    pub command: Handle,
    pub fence: u64,
    pub semaphore: u64,
    pub acquire: u64,
}

impl Driver {
    /// # Safety
    /// The entry points, family and existing pool (if nonzero) must belong to the device.
    pub unsafe fn create(
        &self,
        device: Handle,
        family: u32,
        pool: u64,
        present: bool,
    ) -> Result<Slot, i32> {
        let mut slot = Slot {
            pool,
            ..Default::default()
        };
        let result = (|| {
            if pool == 0 {
                let info = CommandPoolInfo {
                    family,
                    flags: vk::POOL_RESET_COMMAND_BUFFER,
                    ..Default::default()
                };
                slot.pool = Vk::make(device, self.create_pool, &info)?;
            }
            let signalled = FenceInfo {
                flags: 1,
                ..Default::default()
            };
            slot.fence = Vk::make(device, self.create_fence, &signalled)?;
            if present {
                slot.semaphore =
                    Vk::make(device, self.create_semaphore, &SemaphoreInfo::default())?;
                slot.acquire = Vk::make(device, self.create_fence, &FenceInfo::default())?;
            }
            let info = CommandBufferInfo {
                pool: slot.pool,
                count: 1,
                ..Default::default()
            };
            // SAFETY: one primary buffer, the shared or newly created pool.
            match unsafe { (self.allocate)(device, &info, &mut slot.command) } {
                0 => Ok(()),
                r => Err(r),
            }
        })();
        if let Err(error) = result {
            // SAFETY: only handles successfully created in this call, never submitted.
            unsafe {
                if slot.acquire != 0 {
                    (self.destroy_fence)(device, slot.acquire, null());
                }
                if slot.semaphore != 0 {
                    (self.destroy_semaphore)(device, slot.semaphore, null());
                }
                if slot.fence != 0 {
                    (self.destroy_fence)(device, slot.fence, null());
                }
                if pool == 0 && slot.pool != 0 {
                    (self.destroy_pool)(device, slot.pool, null());
                }
            }
            return Err(error);
        }
        Ok(slot)
    }
}

/// A failed submit retires the acquire semaphore. Never publish a failed creation's output.
pub(super) fn ensure_acquire(
    device: Handle,
    acquire: &mut u64,
    create: Create<SemaphoreInfo>,
) -> Result<(), i32> {
    if *acquire == 0 {
        *acquire = Vk::make(device, create, &SemaphoreInfo::default())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        step: u64,
        fail: u64,
        live: Vec<u64>,
    }
    unsafe extern "C" fn make<T>(d: Handle, _: *const T, _: *const c_void, out: *mut u64) -> i32 {
        // SAFETY: d is the exclusive Fake passed by the test, out holds one handle.
        unsafe {
            let fake = &mut *d.cast::<Fake>();
            fake.step += 1;
            if fake.step == fake.fail {
                *out = u64::MAX; // An error leaves the output undefined.
                return -1;
            }
            *out = fake.step;
            fake.live.push(*out);
        }
        0
    }
    unsafe extern "C" fn allocate(
        d: Handle,
        info: *const CommandBufferInfo,
        out: *mut Handle,
    ) -> i32 {
        let mut h = 0;
        // SAFETY: same device and one command buffer.
        unsafe {
            let r = make(d, info, null(), &mut h);
            *out = h as Handle;
            r
        }
    }
    unsafe extern "C" fn destroy(d: Handle, h: u64, _: *const c_void) {
        // SAFETY: d is the exclusive Fake passed by the test.
        let live = unsafe { &mut (*d.cast::<Fake>()).live };
        assert_eq!(live.pop(), Some(h));
    }
    #[test]
    fn acquire_is_replaced_only_after_successful_creation() {
        let mut fake = Fake {
            fail: 1,
            ..Default::default()
        };
        let device = (&raw mut fake).cast();
        let mut acquire = 0;
        assert_eq!(ensure_acquire(device, &mut acquire, make), Err(-1));
        assert_eq!(acquire, 0);
        ensure_acquire(device, &mut acquire, make).unwrap();
        ensure_acquire(device, &mut acquire, make).unwrap();
        assert_eq!(acquire, 2);
        assert_eq!(fake.live, [2]);
    }

    #[test]
    fn every_failure_unwinds_before_retry() {
        let vk = Driver {
            create_pool: make,
            create_fence: make,
            create_semaphore: make,
            allocate,
            destroy_pool: destroy,
            destroy_fence: destroy,
            destroy_semaphore: destroy,
        };
        for present in [false, true] {
            for pool in [0, 99] {
                for fail in 1..=2 + u64::from(pool == 0) + 2 * u64::from(present) {
                    let mut fake = Fake {
                        fail,
                        ..Default::default()
                    };
                    let device = (&raw mut fake).cast();
                    // SAFETY: all entry points above use the same local fake.
                    unsafe {
                        assert_eq!(vk.create(device, 2, pool, present).unwrap_err(), -1);
                        assert!(fake.live.is_empty());
                        let slot = vk.create(device, 2, pool, present).unwrap();
                        assert_ne!(slot.pool, 0);
                        if pool != 0 {
                            assert_eq!(slot.pool, pool);
                        }
                        assert!(!slot.command.is_null());
                        assert_ne!(slot.fence, 0);
                        assert_eq!(slot.semaphore != 0, present);
                        assert_eq!(slot.acquire != 0, present);
                    }
                }
            }
        }
    }
}

/// Replay pools allow implicit reset on begin. A failed wait needs a fresh buffer instead.
struct Replay {
    device: Handle,
    allocate: unsafe extern "C" fn(Handle, *const CommandBufferInfo, *mut Handle) -> i32,
    begin: unsafe extern "C" fn(Handle, *const vk::BeginInfo) -> i32,
}

impl Replay {
    fn driver() -> Option<Self> {
        let t = super::tex()?;
        Some(Self {
            device: t.dev.device,
            allocate: t.vk.allocate_command_buffers,
            begin: t.vk.begin_command_buffer,
        })
    }

    /// # Safety
    /// The caller owns the command buffer or replacement pool and may call lost on this thread.
    unsafe fn record(
        &self,
        mut command: Handle,
        pool: u64,
        what: &CStr,
        said: &AtomicI32,
        lost: unsafe extern "C" fn(*const c_char),
    ) -> Handle {
        const DEVICE_LOST: i32 = -4;
        let mut result = 0;
        if pool != 0 {
            let info = CommandBufferInfo {
                pool,
                count: 1,
                ..Default::default()
            };
            // SAFETY: one primary buffer from the caller's pool.
            result = unsafe { (self.allocate)(self.device, &info, &mut command) };
        }
        if result == 0 {
            let info = vk::BeginInfo {
                flags: vk::ONE_TIME_SUBMIT,
                ..Default::default()
            };
            // SAFETY: the caller's completed buffer or the new one, never a failed allocation's output.
            result = unsafe { (self.begin)(command, &info) };
        }
        if result == 0 {
            return command;
        }
        crate::diag::red_once(said, || {
            format!("{} failed: {result}", what.to_string_lossy())
        });
        if result == DEVICE_LOST {
            // SAFETY: the description lives through this call, even when the diagnostic was suppressed.
            unsafe { lost(what.as_ptr()) };
        }
        std::ptr::null_mut()
    }
}

/// Begin a replay submission. Only a successfully recording buffer may be published.
///
/// # Safety
/// The command buffer is idle and exclusively owned. The callback is valid on this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_replay_begin(
    command: *mut c_void,
    lost: unsafe extern "C" fn(*const c_char),
) -> *mut c_void {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(driver) = Replay::driver() else {
        return std::ptr::null_mut();
    };
    // SAFETY: the caller's idle buffer and callback.
    unsafe { driver.record(command, 0, c"begin replay recording", &SAID, lost) }
}

/// Start the next part on its pool's thread. A failed begin has no top timestamp.
///
/// # Safety
/// As for pn_vkb_replay_begin, with a reserved timestamp query or UINT32_MAX.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_part_begin(
    command: *mut c_void,
    query: u32,
    lost: unsafe extern "C" fn(*const c_char),
) -> *mut c_void {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(driver) = Replay::driver() else {
        return std::ptr::null_mut();
    };
    // SAFETY: the caller's idle buffer and callback.
    let cmd = unsafe { driver.record(command, 0, c"begin replay part", &SAID, lost) };
    if !cmd.is_null() {
        crate::exec::times::pn_vkb_times_stamp(cmd, query, true);
    }
    cmd
}

/// Resume after a mid-submission wait. A nonzero pool replaces the previous buffer without touching it.
///
/// # Safety
/// The caller owns the idle command buffer or the replacement pool and may call lost on this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_replay_resume(
    command: *mut c_void,
    pool: u64,
    lost: unsafe extern "C" fn(*const c_char),
) -> *mut c_void {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(driver) = Replay::driver() else {
        return std::ptr::null_mut();
    };
    // SAFETY: the caller's buffer or pool and callback.
    unsafe { driver.record(command, pool, c"resume replay recording", &SAID, lost) }
}

/// Presentation and frame generation both reset the submission fence last.
pub(super) struct Recording {
    pub reset_fences: unsafe extern "C" fn(Handle, u32, *const u64) -> i32,
    pub reset: unsafe extern "C" fn(Handle, u32) -> i32,
    pub begin: unsafe extern "C" fn(Handle, *const vk::BeginInfo) -> i32,
}

impl Recording {
    /// # Safety
    /// The handles belong to this device, and no previous submission is pending.
    pub unsafe fn start(&self, device: Handle, cmd: Handle, fence: u64) -> i32 {
        let info = vk::BeginInfo {
            flags: vk::ONE_TIME_SUBMIT,
            ..Default::default()
        };
        // SAFETY: the previous submission has completed.
        unsafe {
            let r = (self.reset)(cmd, 0);
            if r != 0 {
                return r;
            }
            let r = (self.begin)(cmd, &info);
            if r != 0 {
                return r;
            }
            (self.reset_fences)(device, 1, &fence)
        }
    }
}

#[cfg(test)]
mod recording_tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        calls: Vec<&'static str>,
        fail: &'static str,
    }
    fn call(d: Handle, op: &'static str) -> i32 {
        // SAFETY: the stub device and command buffer are both the same live test fixture.
        let f = unsafe { &mut *d.cast::<Fake>() };
        f.calls.push(op);
        if f.fail == op { -1 } else { 0 }
    }
    unsafe extern "C" fn reset(d: Handle, _: u32) -> i32 {
        call(d, "reset")
    }
    unsafe extern "C" fn begin(d: Handle, _: *const vk::BeginInfo) -> i32 {
        call(d, "begin")
    }
    unsafe extern "C" fn fences(d: Handle, count: u32, fence: *const u64) -> i32 {
        assert_eq!(count, 1);
        // SAFETY: start passes the address of the slot's submission fence.
        assert_eq!(unsafe { *fence }, 1);
        call(d, "fences")
    }
    const DRIVER: Recording = Recording {
        reset,
        begin,
        reset_fences: fences,
    };
    #[test]
    fn replay_reports_device_loss_even_after_a_previous_failure() {
        use std::sync::atomic::Ordering::Relaxed;
        static LOST: AtomicI32 = AtomicI32::new(0);
        unsafe extern "C" fn lost(what: *const c_char) {
            // SAFETY: record passes the static description below.
            assert_eq!(unsafe { CStr::from_ptr(what) }, c"resume replay recording");
            LOST.fetch_add(1, Relaxed);
        }
        unsafe extern "C" fn allocate(
            d: Handle,
            info: *const CommandBufferInfo,
            out: *mut Handle,
        ) -> i32 {
            // SAFETY: record supplies one allocation request and output slot.
            unsafe {
                assert_eq!(((*info).pool, (*info).count), (7, 1));
                *out = d;
            }
            call(d, "allocate")
        }
        unsafe extern "C" fn start(cmd: Handle, info: *const vk::BeginInfo) -> i32 {
            // SAFETY: record passes a live begin structure.
            assert_eq!(unsafe { (*info).flags }, vk::ONE_TIME_SUBMIT);
            if call(cmd, "begin") == 0 { 0 } else { -4 }
        }
        let mut f = Fake::default();
        let device = (&raw mut f).cast();
        let driver = Replay {
            device,
            allocate,
            begin: start,
        };
        let said = AtomicI32::new(0);
        // SAFETY: the old buffer is unused for replacement. All other handles point to the fixture.
        let resume = |pool| unsafe {
            let old = if pool == 0 {
                device
            } else {
                std::ptr::null_mut()
            };
            driver.record(old, pool, c"resume replay recording", &said, lost)
        };
        f.fail = "allocate";
        assert!(resume(7).is_null());
        assert_eq!(f.calls, ["allocate"]);
        assert_eq!(LOST.load(Relaxed), 0);
        f.fail = "begin";
        assert!(resume(0).is_null());
        assert!(resume(7).is_null());
        assert_eq!(LOST.load(Relaxed), 2);
        f.fail = "";
        assert_eq!(resume(7), device);
        assert_eq!(resume(0), device);
        assert_eq!(
            f.calls,
            [
                "allocate", "begin", "allocate", "begin", "allocate", "begin", "begin"
            ]
        );
    }

    #[test]
    fn recording_stops_at_each_failure_and_can_restart() {
        let order = ["reset", "begin", "fences"];
        for (at, fail) in order.iter().enumerate() {
            let mut f = Fake {
                fail,
                ..Default::default()
            };
            let d = (&raw mut f).cast();
            // SAFETY: the fake driver receives only the local fixture and fake handles.
            assert_eq!(unsafe { DRIVER.start(d, d, 1) }, -1);
            assert_eq!(f.calls, &order[..=at]);
            f.calls.clear();
            f.fail = "";
            // SAFETY: same local fixture.
            assert_eq!(unsafe { DRIVER.start(d, d, 1) }, 0);
            assert_eq!(f.calls, order);
        }
    }
}
