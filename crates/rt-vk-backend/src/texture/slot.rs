// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Present and frame generation use a shared command pool and per-slot sync objects.
//! Allocate the command buffer last. Failure then never frees from an existing pool.

use super::vk::{self, CommandBufferInfo, CommandPoolInfo, Create, FenceInfo, Handle, Vk};
use std::ffi::c_void;
use std::ptr::null;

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
