// SPDX-License-Identifier: GPL-3.0-only
//! The phone's gyroscope and accelerometer, as player 1's six-axis sensor and for shakes ([`crate::motion::phone`]), read on a thread of their own.
//!
//! 200 Hz, the console's own six-axis rate and the most Android gives without the high-sampling-rate permission: a sample for each entry of the history a game reads. An event carries the time
//! it was measured (CLOCK_BOOTTIME), so that events that waited for this thread keep their real spacing: stamped on arrival, events read together were turning counted as none.
//!
//! A sensor hub's clock can fall seconds behind the host's (GitHub issue #3256), across deep sleep, and be slewed back over minutes: an AYN Thor's gyroscope samples came 13 s "late" after
//! its lid was closed for 27 minutes, 0.9 s less every minute, and the host dropped every one as stale (more than 300 ms old), so that the gyroscope did nothing in the game for a quarter of an
//! hour. A read's newest sample cannot really be that old: the queue wakes its thread for each batch (delivery takes about 2 ms, at most about 20). So the smallest lag of the last half to one
//! second is the clock's ([`pn_hz_sensor_skew_feed`]), and what of it exceeds delivery is added to the times of a read's samples, their spacing kept. One late read among prompt ones moves
//! nothing. A workaround: the sensor's clock is the platform's and cannot be set right here.

use super::super::hid::{dm_motion_sens, dm_motion_set_switch_at};
use super::super::lock;
use super::super::native::{HostThread, name_thread};
use super::{input, log, now_ns};
use crate::motion::phone::{Shake, gravity, sample};
use crate::motion::{PnSensorSkew, pn_hz_sensor_skew_feed};
use rt_config::env_store;
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, Ordering::SeqCst};

const ACCELEROMETER: i32 = 1;
const GYROSCOPE: i32 = 4;
/// ALOOPER_PREPARE_ALLOW_NON_CALLBACKS. The sensor queue is added to the looper without a callback, which one prepared with 0 refuses. The queue then never woke the poll: the thread read
/// the sensors when its 200 ms timeout ran out, so that motion reached the game in bursts five times a second, up to 200 ms late.
const NON_CALLBACKS: c_int = 1;
const PERIOD_US: i32 = 5000;

/// libandroid.
/// cbindgen:ignore
mod ndk {
    use std::ffi::{c_char, c_int, c_void};

    /// `ASensorEvent` of android/sensor.h.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Event {
        pub version: i32,
        pub sensor: i32,
        pub kind: i32,
        pub reserved0: i32,
        /// Measured at, in ns.
        pub timestamp: i64,
        pub data: [f32; 16],
        pub flags: u32,
        pub reserved1: [i32; 3],
    }
    const _: () = assert!(size_of::<Event>() == 104);

    unsafe extern "C" {
        pub safe fn ALooper_prepare(options: c_int) -> *mut c_void;
        pub fn ALooper_pollOnce(
            timeout_ms: c_int,
            fd: *mut c_int,
            events: *mut c_int,
            data: *mut *mut c_void,
        ) -> c_int;
        pub fn ALooper_wake(looper: *mut c_void);
        pub fn ASensorManager_getInstanceForPackage(package: *const c_char) -> *mut c_void;
        pub fn ASensorManager_getDefaultSensor(manager: *mut c_void, kind: c_int) -> *const c_void;
        pub fn ASensorManager_createEventQueue(
            manager: *mut c_void,
            looper: *mut c_void,
            ident: c_int,
            callback: *const c_void,
            data: *mut c_void,
        ) -> *mut c_void;
        pub fn ASensorManager_destroyEventQueue(manager: *mut c_void, queue: *mut c_void) -> c_int;
        pub fn ASensorEventQueue_registerSensor(
            queue: *mut c_void,
            sensor: *const c_void,
            period_us: i32,
            latency_us: i64,
        ) -> c_int;
        pub fn ASensorEventQueue_disableSensor(queue: *mut c_void, sensor: *const c_void) -> c_int;
        pub fn ASensorEventQueue_getEvents(
            queue: *mut c_void,
            events: *mut Event,
            n: usize,
        ) -> isize;
    }
}
use ndk::*;

/// Surface.ROTATION_0 to 3; a phone held in landscape, its top to the left, until the launcher says.
static ROTATION: AtomicI32 = AtomicI32::new(1);
static RUNNING: AtomicBool = AtomicBool::new(false);
static LOOPER: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// Held by a start or a stop.
static THREAD: Mutex<Option<HostThread>> = Mutex::new(None);

/// The phone's own sensors, if it has them, and their queue.
struct Sensors {
    manager: *mut c_void,
    queue: *mut c_void,
    accelerometer: *const c_void,
    /// Null without one, or off.
    gyroscope: *const c_void,
}

impl Sensors {
    fn open(looper: *mut c_void) -> Option<Self> {
        // SAFETY: the system's objects, null where there is none, on this thread's looper.
        unsafe {
            let manager = ASensorManager_getInstanceForPackage(c"dev.nxnative.host".as_ptr());
            let sensor = |kind| match manager.is_null() {
                true => std::ptr::null(),
                false => ASensorManager_getDefaultSensor(manager, kind),
            };
            let (accelerometer, there) = (sensor(ACCELEROMETER), sensor(GYROSCOPE));
            let mut queue = null_mut();
            if !manager.is_null() {
                queue = ASensorManager_createEventQueue(
                    manager,
                    looper,
                    1,
                    std::ptr::null(),
                    null_mut(),
                );
            }
            let gyroscope = if env_store::phone_motion_off() {
                std::ptr::null()
            } else {
                there
            };
            let sensors = Self {
                manager,
                queue,
                accelerometer,
                gyroscope,
            };
            if queue.is_null() || accelerometer.is_null() {
                log(format_args!(
                    "[RED] input: no accelerometer (sensor manager {manager:p}): no phone motion"
                ));
                return None;
            }
            ASensorEventQueue_registerSensor(queue, accelerometer, PERIOD_US, 0);
            if !gyroscope.is_null() {
                ASensorEventQueue_registerSensor(queue, gyroscope, PERIOD_US, 0);
            }
            log(format_args!(
                "input: phone sensors on: accelerometer for shakes{}",
                if !gyroscope.is_null() {
                    ", gyroscope as player 1's six-axis sensor"
                } else if !there.is_null() {
                    " (gyroscope off by DM_MOTION / DM_PHONE_MOTION)"
                } else {
                    " (no gyroscope)"
                }
            ));
            Some(sensors)
        }
    }
}
impl Drop for Sensors {
    fn drop(&mut self) {
        // SAFETY: opened by this one, on this thread.
        unsafe {
            if self.queue.is_null() {
                return;
            }
            if !self.accelerometer.is_null() {
                ASensorEventQueue_disableSensor(self.queue, self.accelerometer);
            }
            if !self.gyroscope.is_null() {
                ASensorEventQueue_disableSensor(self.queue, self.gyroscope);
            }
            ASensorManager_destroyEventQueue(self.manager, self.queue);
        }
    }
}

/// How the gyroscope's samples arrive, for a line 10 s after the start and every minute after it.
struct Arrival {
    since: u64,
    last: u64,
    n: u64,
    gap: u64,
    late: u64,
    late_sum: u64,
    every: u64,
}
impl Arrival {
    fn note(&mut self, measured: u64, now: u64) {
        if self.since == 0 {
            self.since = now;
        }
        if self.last != 0 {
            self.gap = self.gap.max(measured.saturating_sub(self.last));
        }
        self.last = measured;
        self.n += 1;
        self.late = self.late.max(now - measured);
        self.late_sum += now - measured;
        let span = now - self.since;
        if span < self.every {
            return;
        }
        let ms = |ns: u64| ns as f64 / 1e6;
        log(format_args!(
            "input: phone gyroscope: {:.0} samples a second, the longest gap {:.1} ms; a sample arrives {:.1} ms after it was measured on average, {:.1} ms at most",
            self.n as f64 * 1e9 / span as f64,
            ms(self.gap),
            self.late_sum as f64 / self.n as f64 / 1e6,
            ms(self.late)
        ));
        *self = Self {
            since: now,
            last: self.last,
            n: 0,
            gap: 0,
            late: 0,
            late_sum: 0,
            every: 60_000_000_000,
        };
    }
}

/// The host's clock less CLOCK_BOOTTIME, which the events have.
fn clock_offset(now: u64) -> i64 {
    let mut boot = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for it.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut boot) };
    now as i64 - (boot.tv_sec * 1_000_000_000 + boot.tv_nsec)
}

/// The sensor's clock behind the host's.
#[derive(Default)]
struct Skew {
    lag: PnSensorSkew,
    /// What is added to the times of the samples.
    added: i64,
    told: u32,
}
impl Skew {
    /// After a read whose newest sample was measured at `newest` on the host's clock.
    fn note(&mut self, newest: i64, now: u64) {
        let lag = now as i64 - newest;
        let was = std::mem::replace(
            &mut self.added,
            pn_hz_sensor_skew_feed(&mut self.lag, now, lag),
        );
        if (self.added > 0) == (was > 0) || self.told >= 20 {
            return;
        }
        self.told += 1;
        if self.added > 0 {
            log(format_args!(
                "input: phone gyroscope: its samples are stamped {:.0} ms behind the host clock (the sensor's clock fell behind, as across a deep sleep): their times move {:.0} ms later, their spacing kept",
                lag as f64 / 1e6,
                self.added as f64 / 1e6
            ));
        } else {
            log(format_args!(
                "input: phone gyroscope: its sensor's clock has caught up with the host clock: the samples' own times again"
            ));
        }
    }
}

extern "C" fn run(_: *mut c_void) -> *mut c_void {
    name_thread(c"dm sensors");
    let looper = ALooper_prepare(NON_CALLBACKS);
    LOOPER.store(looper, SeqCst);
    if let Some(sensors) = Sensors::open(looper) {
        read_until_stopped(&sensors);
    }
    LOOPER.store(null_mut(), SeqCst);
    null_mut()
}

fn read_until_stopped(sensors: &Sensors) {
    const NONE: Event = Event {
        version: 0,
        sensor: 0,
        kind: 0,
        reserved0: 0,
        timestamp: 0,
        data: [0.0; 16],
        flags: 0,
        reserved1: [0; 3],
    };
    let mut shake = Shake::new(env_store::shake_threshold());
    let mut skew = Skew::default();
    let mut arrival = Arrival {
        since: 0,
        last: 0,
        n: 0,
        gap: 0,
        late: 0,
        late_sum: 0,
        every: 10_000_000_000,
    };
    let mut acceleration = None;
    let mut events = [NONE; 32];
    while RUNNING.load(SeqCst) {
        // SAFETY: this thread's looper.
        unsafe { ALooper_pollOnce(200, null_mut(), null_mut(), null_mut()) };
        loop {
            // SAFETY: room for that many.
            let n = unsafe {
                ASensorEventQueue_getEvents(sensors.queue, events.as_mut_ptr(), events.len())
            };
            let Some(events) = usize::try_from(n)
                .ok()
                .filter(|n| *n > 0)
                .map(|n| &events[..n])
            else {
                break;
            };
            let now = now_ns();
            let offset = clock_offset(now);
            let turns = events.iter().filter(|e| e.kind == GYROSCOPE);
            if let Some(newest) = turns.map(|e| e.timestamp + offset).max() {
                skew.note(newest, now);
            }
            for event in events {
                let value = [event.data[0], event.data[1], event.data[2]];
                if event.kind == ACCELEROMETER {
                    acceleration = Some(value);
                    let shaking = shake.feed(gravity(value), event.timestamp as u64);
                    input().touches.shake(shaking);
                } else if event.kind == GYROSCOPE
                    && let Some(acceleration) = acceleration
                {
                    let (acc, rate) = sample(ROTATION.load(SeqCst), acceleration, value);
                    // the sample's own time, never in the future
                    let measured = match u64::try_from(event.timestamp + offset + skew.added) {
                        Ok(at) if at > 0 && at < now => at,
                        _ => now,
                    };
                    // SAFETY: three floats each.
                    unsafe { dm_motion_set_switch_at(0, acc.as_ptr(), rate.as_ptr(), measured) };
                    arrival.note(measured, now);
                }
            }
        }
    }
}

/// The phone's sensors: from onResume until onPause.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_motion_start() -> bool {
    let mut thread = lock(&THREAD);
    if thread.is_none() {
        RUNNING.store(true, SeqCst);
        *thread = HostThread::start(run, null_mut(), 0);
    }
    thread.is_some()
}
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_motion_stop() {
    let mut thread = lock(&THREAD);
    if let Some(thread) = thread.take() {
        RUNNING.store(false, SeqCst);
        let looper = LOOPER.load(SeqCst);
        if !looper.is_null() {
            // SAFETY: the thread's, which is joined below.
            unsafe { ALooper_wake(looper) };
        }
        thread.join();
        input().touches.shake(false);
    }
}

/// The in-game panel's Motion sensitivity, live; 1 is the real turn.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_motion_sens(factor: f32) {
    dm_motion_sens(factor);
}
/// Display.getRotation(), on every change of the configuration.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_motion_rotation(rotation: c_int) {
    ROTATION.store(rotation & 3, SeqCst);
}
