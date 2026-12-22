// SPDX-License-Identifier: GPL-3.0-only
//! The display copy's GPU timestamps on the host clock. A pair of queries belongs to its present
//! slot's command buffer until the slot's normal fence retires it, so no wait is added.

use crate::latency::*;
use crate::latency_host::now;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null;
use std::sync::{Mutex, MutexGuard};

/// The present thread's frames in flight.
const SLOTS: usize = 3;
/// A calibration is used for 250 ms and may be off by 250 us.
const CALIBRATION_NS: u64 = 250_000_000;
const MAX_ERROR_NS: u64 = 250_000;

type Handle = *mut c_void;
type GetProc = unsafe extern "C" fn(Handle, *const c_char) -> *const c_void;

/// The host's Vulkan device. `clock`: calibrated timestamps are enabled as the KHR (2) or the EXT
/// (1) extension, 0 = not at all.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnLatencyDevice {
    pub instance: *mut c_void,
    pub physical: *mut c_void,
    pub device: *mut c_void,
    pub instance_proc: *const c_void,
    pub device_proc: *const c_void,
    pub family: u32,
    pub clock: i32,
    pub tick_ns: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct QueueFamily {
    flags: u32,
    count: u32,
    timestamp_bits: u32,
    granularity: [u32; 3],
}
#[repr(C)]
struct QueryPoolInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    query: u32,
    count: u32,
    statistics: u32,
}
#[repr(C)]
struct TimestampInfo {
    kind: u32,
    next: *const c_void,
    domain: u32,
}

type QueueFamilies = unsafe extern "C" fn(Handle, *mut u32, *mut QueueFamily);
type Domains = unsafe extern "C" fn(Handle, *mut u32, *mut u32) -> i32;
type CreatePool =
    unsafe extern "C" fn(Handle, *const QueryPoolInfo, *const c_void, *mut u64) -> i32;
type Reset = unsafe extern "C" fn(Handle, u64, u32, u32);
type Write = unsafe extern "C" fn(Handle, u32, u64, u32);
type Results = unsafe extern "C" fn(Handle, u64, u32, u32, usize, *mut c_void, u64, u32) -> i32;
type Calibrate = unsafe extern "C" fn(Handle, u32, *const TimestampInfo, *mut u64, *mut u64) -> i32;

const QUERY_POOL_INFO: u32 = 11;
const TIMESTAMP_INFO: u32 = 1_000_184_000;
const QUERY_TIMESTAMP: u32 = 2;
const RESULT_64: u32 = 1;
const TOP_OF_PIPE: u32 = 0x1;
const BOTTOM_OF_PIPE: u32 = 0x2000;
const DOMAIN_DEVICE: u32 = 0;
const DOMAIN_MONOTONIC: u32 = 1;

/// One reading of both clocks.
#[derive(Clone, Copy, Default)]
pub(crate) struct GpuClock {
    device: u64,
    host: u64,
    error: u64,
    mask: u64,
    tick_ns: f64,
}

impl GpuClock {
    fn ticks(self, tick: u64) -> u64 {
        pn_sched_latency_timestamp(tick, self.device, self.mask, self.host, self.tick_ns)
    }

    /// The host time of a GPU counter the replay already scaled to nanoseconds, 0 = none.
    pub(crate) fn host_ns(self, scaled: u64) -> u64 {
        self.ticks((scaled as f64 / self.tick_ns).round() as u64)
    }
}

#[derive(Clone, Copy)]
struct Calls {
    pool: u64,
    reset: Reset,
    write: Write,
    get: Results,
    calibrate: Option<Calibrate>,
}

struct Probe {
    device: Option<PnLatencyDevice>,
    tried: bool,
    calls: Option<Calls>,
    ticket: [u64; SLOTS],
    clock: GpuClock,
}
// SAFETY: the raw pointers are Vulkan handles and functions, usable from any thread; the present
// thread alone uses them after set_device.
unsafe impl Send for Probe {}

static PROBE: Mutex<Probe> = Mutex::new(Probe {
    device: None,
    tried: false,
    calls: None,
    ticket: [0; SLOTS],
    clock: GpuClock {
        device: 0,
        host: 0,
        error: 0,
        mask: 0,
        tick_ns: 0.0,
    },
});

fn probe() -> MutexGuard<'static, Probe> {
    PROBE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Look `name` up as an `F`.
///
/// # Safety
/// `proc` is vkGetInstanceProcAddr or vkGetDeviceProcAddr for `handle`, or NULL, and `F` is the
/// function pointer type of `name`.
unsafe fn find<F: Copy>(proc: *const c_void, handle: Handle, name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
    if proc.is_null() {
        return None;
    }
    // SAFETY: the caller's contract; a function pointer has a data pointer's size on every target.
    unsafe {
        let proc: GetProc = std::mem::transmute(proc);
        let f = proc(handle, name.as_ptr());
        (!f.is_null()).then(|| std::mem::transmute_copy(&f))
    }
}

/// Whether the driver relates its own clock to CLOCK_MONOTONIC.
///
/// # Safety
/// `d` holds live handles.
unsafe fn calibrated(d: &PnLatencyDevice) -> bool {
    let name = match d.clock {
        2 => c"vkGetPhysicalDeviceCalibrateableTimeDomainsKHR",
        1 => c"vkGetPhysicalDeviceCalibrateableTimeDomainsEXT",
        _ => return false,
    };
    // SAFETY: the name's own type.
    let Some(domains) = (unsafe { find::<Domains>(d.instance_proc, d.instance, name) }) else {
        return false;
    };
    let mut list = [u32::MAX; 16];
    let mut n = list.len() as u32;
    // SAFETY: list has room for n entries.
    if unsafe { domains(d.physical, &mut n, list.as_mut_ptr()) } != 0 {
        return false;
    }
    let list = &list[..(n as usize).min(list.len())];
    list.contains(&DOMAIN_DEVICE) && list.contains(&DOMAIN_MONOTONIC)
}

/// The query pool and its calls, and the counter's valid bits.
///
/// # Safety
/// `d` holds live handles.
unsafe fn open(d: &PnLatencyDevice) -> Option<(Calls, u64)> {
    let mut families = [QueueFamily::default(); 16];
    let mut n = families.len() as u32;
    // SAFETY: each name is looked up as its own type; families has room for n entries; info and
    // pool outlive the call that uses them.
    unsafe {
        find::<QueueFamilies>(
            d.instance_proc,
            d.instance,
            c"vkGetPhysicalDeviceQueueFamilyProperties",
        )?(d.physical, &mut n, families.as_mut_ptr());
        let bits = families[..(n as usize).min(16)]
            .get(d.family as usize)?
            .timestamp_bits;
        if !(1..=64).contains(&bits) || d.tick_ns <= 0.0 {
            return None;
        }
        let name = if d.clock == 2 {
            c"vkGetCalibratedTimestampsKHR"
        } else {
            c"vkGetCalibratedTimestampsEXT"
        };
        let calibrate = if calibrated(d) {
            find::<Calibrate>(d.device_proc, d.device, name)
        } else {
            None
        };
        let reset = find::<Reset>(d.device_proc, d.device, c"vkCmdResetQueryPool")?;
        let write = find::<Write>(d.device_proc, d.device, c"vkCmdWriteTimestamp")?;
        let get = find::<Results>(d.device_proc, d.device, c"vkGetQueryPoolResults")?;
        let create = find::<CreatePool>(d.device_proc, d.device, c"vkCreateQueryPool")?;
        let info = QueryPoolInfo {
            kind: QUERY_POOL_INFO,
            next: null(),
            flags: 0,
            query: QUERY_TIMESTAMP,
            count: 2 * SLOTS as u32,
            statistics: 0,
        };
        let mut pool = 0;
        if create(d.device, &info, null(), &mut pool) != 0 {
            return None;
        }
        let calls = Calls {
            pool,
            reset,
            write,
            get,
            calibrate,
        };
        Some((calls, u64::MAX >> (64 - bits)))
    }
}

pub(crate) fn set_device(device: PnLatencyDevice) {
    probe().device = Some(device);
}

/// The present thread's first retired slot opens the pool.
pub(crate) fn retire(slot: usize) {
    let mut guard = probe();
    let p = &mut *guard;
    let Some(d) = p.device else { return };
    if !p.tried {
        p.tried = true;
        // SAFETY: set_device's handles are live while the present thread runs.
        if let Some((calls, mask)) = unsafe { open(&d) } {
            p.calls = Some(calls);
            p.clock.mask = mask;
            p.clock.tick_ns = d.tick_ns;
        }
    }
    let Some(ticket) = p.ticket.get_mut(slot).map(std::mem::take) else {
        return;
    };
    let Some(calls) = p.calls else { return };
    if ticket == 0 {
        return;
    }
    let mut ticks = [0u64; 2];
    // SAFETY: two 64-bit results of the slot's own queries, whose fence signalled.
    let r = unsafe {
        (calls.get)(
            d.device,
            calls.pool,
            2 * slot as u32,
            2,
            size_of_val(&ticks),
            ticks.as_mut_ptr().cast(),
            8,
            RESULT_64,
        )
    };
    if r != 0 {
        return;
    }
    let duration = (ticks[1].wrapping_sub(ticks[0]) & p.clock.mask) as f64 * d.tick_ns;
    if duration > 1e9 {
        return;
    }
    pn_sched_latency_duration(ticket, duration as u64);
    let Some(calibrate) = calls.calibrate else {
        return;
    };
    if p.clock.host == 0 || now().saturating_sub(p.clock.host) > CALIBRATION_NS {
        let info = [DOMAIN_DEVICE, DOMAIN_MONOTONIC].map(|domain| TimestampInfo {
            kind: TIMESTAMP_INFO,
            next: null(),
            domain,
        });
        let mut both = [0u64; 2];
        let mut error = 0;
        p.clock.host = 0;
        // SAFETY: two domains, two results and one deviation.
        let r = unsafe { calibrate(d.device, 2, info.as_ptr(), both.as_mut_ptr(), &mut error) };
        if r != 0 || error > MAX_ERROR_NS {
            return;
        }
        [p.clock.device, p.clock.host] = both;
        p.clock.error = error;
    }
    let clock = p.clock;
    drop(guard);
    pn_sched_latency_copy(
        ticket,
        clock.ticks(ticks[0]),
        clock.ticks(ticks[1]),
        clock.error,
    );
}

/// The last calibration, once there is one.
pub(crate) fn clock() -> Option<GpuClock> {
    let clock = probe().clock;
    (clock.host != 0).then_some(clock)
}

/// # Safety
/// `commands` is the slot's command buffer, recording outside a render pass.
pub(crate) unsafe fn begin(commands: *mut c_void, slot: usize) -> bool {
    let Some(c) = probe().calls.filter(|_| slot < SLOTS) else {
        return false;
    };
    let first = 2 * slot as u32;
    // SAFETY: the caller's contract; the slot owns queries first and first + 1.
    unsafe {
        (c.reset)(commands, c.pool, first, 2);
        (c.write)(commands, TOP_OF_PIPE, c.pool, first);
    }
    true
}

/// # Safety
/// As `begin`, which returned true for this slot.
pub(crate) unsafe fn end(commands: *mut c_void, slot: usize) {
    if let Some(c) = probe().calls {
        // SAFETY: the caller's contract.
        unsafe { (c.write)(commands, BOTTOM_OF_PIPE, c.pool, 2 * slot as u32 + 1) };
    }
}

pub(crate) fn submitted(slot: usize, ticket: u64) {
    if let Some(t) = probe().ticket.get_mut(slot) {
        *t = ticket;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    static TICK: AtomicU64 = AtomicU64::new(0);
    static WRITES: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn families(_: Handle, n: *mut u32, f: *mut QueueFamily) {
        // SAFETY: the caller passes room for sixteen.
        unsafe {
            *n = 1;
            (*f).timestamp_bits = 48;
        }
    }
    unsafe extern "C" fn domains(_: Handle, n: *mut u32, d: *mut u32) -> i32 {
        // SAFETY: the caller passes room for sixteen.
        unsafe {
            *n = 2;
            *d = DOMAIN_DEVICE;
            *d.add(1) = DOMAIN_MONOTONIC;
        }
        0
    }
    unsafe extern "C" fn create(
        _: Handle,
        i: *const QueryPoolInfo,
        _: *const c_void,
        p: *mut u64,
    ) -> i32 {
        // SAFETY: both point to the caller's values.
        unsafe {
            assert_eq!(((*i).kind, (*i).query, (*i).count), (11, 2, 6));
            *p = 77;
        }
        0
    }
    unsafe extern "C" fn reset(_: Handle, pool: u64, first: u32, n: u32) {
        assert_eq!((pool, first, n), (77, 2, 2));
    }
    unsafe extern "C" fn write(_: Handle, stage: u32, pool: u64, query: u32) {
        assert_eq!((pool, stage), (77, [0x1, 0x2000][query as usize - 2]));
        WRITES.fetch_add(1, Relaxed);
    }
    unsafe extern "C" fn results(
        _: Handle,
        _: u64,
        first: u32,
        n: u32,
        size: usize,
        out: *mut c_void,
        stride: u64,
        flags: u32,
    ) -> i32 {
        assert_eq!((first, n, size, stride, flags), (2, 2, 16, 8, 1));
        let t = TICK.load(Relaxed);
        // SAFETY: room for two results.
        unsafe { out.cast::<[u64; 2]>().write([t, t + 1000]) };
        0
    }
    unsafe extern "C" fn calibrate(
        _: Handle,
        n: u32,
        i: *const TimestampInfo,
        t: *mut u64,
        e: *mut u64,
    ) -> i32 {
        // SAFETY: two entries each, one deviation.
        unsafe {
            assert_eq!((n, (*i).kind, (*i.add(1)).domain), (2, 1_000_184_000, 1));
            *t = 1 << 47;
            *t.add(1) = now();
            *e = 100;
        }
        0
    }
    unsafe extern "C" fn proc(_: Handle, name: *const c_char) -> *const c_void {
        // SAFETY: a C string literal.
        match unsafe { CStr::from_ptr(name) }.to_str().unwrap() {
            "vkGetPhysicalDeviceQueueFamilyProperties" => families as *const c_void,
            "vkGetPhysicalDeviceCalibrateableTimeDomainsKHR" => domains as *const c_void,
            "vkGetCalibratedTimestampsKHR" => calibrate as *const c_void,
            "vkCmdResetQueryPool" => reset as *const c_void,
            "vkCmdWriteTimestamp" => write as *const c_void,
            "vkGetQueryPoolResults" => results as *const c_void,
            "vkCreateQueryPool" => create as *const c_void,
            other => panic!("{other}"),
        }
    }

    #[test]
    fn a_retired_copy_lands_on_the_host_clock() {
        assert!(clock().is_none());
        // SAFETY: no pool yet, so nothing is recorded.
        assert!(!unsafe { begin(null_mut(), 1) });
        set_device(PnLatencyDevice {
            instance: null_mut(),
            physical: null_mut(),
            device: null_mut(),
            instance_proc: proc as *const c_void,
            device_proc: proc as *const c_void,
            family: 0,
            clock: 2,
            tick_ns: 50.0,
        });
        retire(1);
        // SAFETY: the stand-in driver ignores the command buffer.
        unsafe {
            assert!(begin(null_mut(), 1));
            assert!(!begin(null_mut(), SLOTS));
            end(null_mut(), 1);
        }
        assert_eq!(WRITES.load(Relaxed), 2);
        TICK.store((1 << 47) + 2000, Relaxed);
        submitted(1, 5);
        retire(1);
        let c = clock().expect("calibrated");
        assert_eq!(c.ticks((1 << 47) + 2000), c.host + 100_000);
        // The replay keeps its counter as nanoseconds: scaling back stays far below the 250 us limit
        let scaled = (((1u64 << 47) + 2000) as f64 * 50.0) as u64;
        assert!(c.host_ns(scaled).abs_diff(c.host + 100_000) <= 100);
        assert_eq!(probe().ticket, [0; SLOTS]);
    }
}
