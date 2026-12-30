// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on the six-axis implementation in igawa6's crates/rt-horizon/src/host_os/hid/motion.rs.
//! Controller, raw HID and phone motion for nn::hid. Sample time drives integration, arrival time
//! determines freshness, and the guest clock numbers the 200 Hz history the game reads.

use super::{PnMotion, PnMotionMap, shape};
use crate::motion_sample::{PN_SIX_AXIS_PERIOD_NS, PnSixAxisState, state};
use crate::pads::{PN_PAD_DEVICE, PN_PAD_PLAYERS, PnPad, pn_hz_pad_motion_from};
use crate::sensor_handles::pn_hz_six_axis_styles;
use std::sync::Mutex;

pub const PN_MOTION_STALE_NS: u64 = 300_000_000;
const HISTORY: usize = 64;
const READ_MAX: usize = 40;
const PERIOD: u64 = PN_SIX_AXIS_PERIOD_NS as u64;

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub enum PnMotionSource {
    Controller,
    Phone,
    Hid,
}

/// The host takes one snapshot of the npad, activity times and shake interval per read.
#[repr(C)]
pub struct PnMotionRead {
    pub pad: PnPad,
    pub phone_mode: i32,
    pub used: [u64; PN_PAD_PLAYERS],
    pub now_ns: u64,
    pub guest_ns: u64,
    pub shake_start: u64,
    pub shake_end: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    time: u64,
    motion: PnMotion,
}

struct Stream {
    history: [Sample; HISTORY],
    next: usize,
    count: usize,
    received: u64,
    logged: u64,
}

impl Stream {
    const EMPTY: Self = Self {
        history: [Sample {
            time: 0,
            // Empty entries are never read. Keep the transport rings in zero-initialized storage.
            motion: PnMotion {
                to_world: [[0.0; 3]; 3],
                acc: [0.0; 3],
                ..PnMotion::START
            },
        }; HISTORY],
        next: 0,
        count: 0,
        received: 0,
        logged: 0,
    };

    fn back(&self, index: usize) -> Sample {
        self.history[(self.next + HISTORY - 1 - index) % HISTORY]
    }

    fn latest(&self, now: u64) -> Option<Sample> {
        // A sender may have delivered a sample after the reader took its clock snapshot.
        (self.count != 0 && now.saturating_sub(self.received) <= PN_MOTION_STALE_NS)
            .then(|| self.back(0))
    }

    fn push(
        &mut self,
        now: u64,
        time: u64,
        map: &PnMotionMap,
        acc: [f32; 3],
        rot: [f32; 3],
    ) -> bool {
        if time == 0 || time > now || now - time > PN_MOTION_STALE_NS {
            return false;
        }
        let (mut motion, dt) = match self.latest(now) {
            Some(last) if time <= last.time => return false,
            Some(last) => (last.motion, ((time - last.time) as f64 / 1e9) as f32),
            None => {
                self.count = 0;
                (PnMotion::START, 0.0)
            }
        };
        motion.update(map, acc, rot, dt, 0.5);
        self.history[self.next] = Sample { time, motion };
        self.next = (self.next + 1) % HISTORY;
        self.count = (self.count + 1).min(HISTORY);
        self.received = now;
        true
    }

    // Hold each reading until the next one. Repeating the newest for all ticks loses turns
    // between game frames when the controller samples faster than the game polls.
    fn history(&self, now: u64, out: &mut [PnMotion]) {
        let mut back = 0;
        for (i, entry) in out.iter_mut().enumerate() {
            let target = now.saturating_sub(i as u64 * PERIOD);
            while back + 1 < self.count && self.back(back).time > target {
                back += 1;
            }
            *entry = self.back(back).motion;
        }
    }
}

type Slot = Mutex<Stream>;
static CONTROLLERS: [Slot; PN_PAD_PLAYERS] = [const { Mutex::new(Stream::EMPTY) }; PN_PAD_PLAYERS];
static HID: [Slot; PN_PAD_PLAYERS] = [const { Mutex::new(Stream::EMPTY) }; PN_PAD_PLAYERS];
static PHONE: Slot = Mutex::new(Stream::EMPTY);

fn slot(player: i32, source: PnMotionSource) -> Option<&'static Slot> {
    match source {
        PnMotionSource::Controller => CONTROLLERS.get(player as usize),
        PnMotionSource::Hid => HID.get(player as usize),
        PnMotionSource::Phone => (player == 0).then_some(&PHONE),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_motion_clear(player: i32, source: PnMotionSource) {
    if let Some(slot) = slot(player, source) {
        slot.lock().unwrap().count = 0;
    }
}

/// Publish a sample. Return true only when a diagnostic sample was written to log.
///
/// # Safety
/// acc and rot each point to three floats. map is a valid controller mapping. log is null
/// or points to space for one motion, distinct from the inputs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_push(
    player: i32,
    source: PnMotionSource,
    now: u64,
    sample_ns: u64,
    acc: *const f32,
    rot: *const f32,
    map: *const PnMotionMap,
    sensitivity: f32,
    log: *mut PnMotion,
) -> bool {
    let Some(slot) = slot(player, source) else {
        return false;
    };
    let time = if sample_ns == 0 && source != PnMotionSource::Hid {
        now
    } else {
        sample_ns
    };
    // SAFETY: the caller supplies two three-element vectors and a valid axis map.
    let (acc, rot, map) = unsafe { (*acc.cast::<[f32; 3]>(), *rot.cast::<[f32; 3]>(), &*map) };
    let map = if source == PnMotionSource::Controller {
        map
    } else {
        &PnMotionMap::IDENTITY
    };
    let rot = if source == PnMotionSource::Phone {
        shape(rot, sensitivity, 0.5 * std::f32::consts::PI / 180.0)
    } else {
        shape(rot, 1.0, 0.0)
    };
    let mut stream = slot.lock().unwrap();
    if !stream.push(now, time, map, acc, rot)
        || log.is_null()
        || player != 0
        || time.saturating_sub(stream.logged) <= 1_000_000_000
    {
        return false;
    }
    stream.logged = time;
    // SAFETY: a non-null diagnostic buffer is writable by contract.
    unsafe { log.write(stream.back(0).motion) };
    true
}

fn fresh(slot: &Slot, now: u64) -> Option<(&Slot, PnMotion)> {
    let sample = slot.lock().unwrap().latest(now)?;
    Some((slot, sample.motion))
}

impl PnMotionRead {
    fn source(&self) -> Option<(&'static Slot, PnMotion)> {
        if self.pad.player as usize >= PN_PAD_PLAYERS {
            return None;
        }
        let phone = if self.pad.player == 0 && self.phone_mode != 0 {
            let own = fresh(&PHONE, self.now_ns);
            if self.phone_mode > 0 {
                return own;
            }
            own
        } else {
            None
        };
        let mut available = 0;
        let mut choices = [None; PN_PAD_PLAYERS];
        for (p, choice) in choices.iter_mut().enumerate() {
            if self.pad.sources >> p & 1 == 0 {
                continue;
            }
            *choice = fresh(&CONTROLLERS[p], self.now_ns).or_else(|| fresh(&HID[p], self.now_ns));
            if choice.is_some() {
                available |= 1 << p;
            }
        }
        // SAFETY: used contains one time for every player.
        match unsafe {
            pn_hz_pad_motion_from(
                self.pad.sources,
                available,
                self.used.as_ptr(),
                phone.is_some(),
            )
        } {
            PN_PAD_DEVICE => phone,
            -1 => None,
            p => choices[p as usize],
        }
    }

    fn live_history(&self, out: &mut [PnMotion]) -> bool {
        let Some((slot, newest)) = self.source() else {
            return false;
        };
        if out.len() == 1 {
            out[0] = newest;
        } else {
            let stream = slot.lock().unwrap();
            if stream.latest(self.now_ns).is_some() {
                stream.history(self.now_ns, out);
            } else {
                // The device disconnected between selection and reading its ring.
                out.fill(newest);
            }
        }
        true
    }

    fn shake(&self, time: u64) -> i64 {
        if self.pad.player == 0 && (self.shake_start..self.shake_end).contains(&time) {
            (time - self.shake_start) as i64
        } else {
            -1
        }
    }

    fn sample(&self, tick: i64, motion: Option<&PnMotion>) -> PnSixAxisState {
        state(tick, motion, self.shake((tick as u64).wrapping_mul(PERIOD)))
    }

    fn connected(&self, handle: u32) -> bool {
        self.pad.style & pn_hz_six_axis_styles(handle) != 0
    }
}

/// # Safety
/// read must point to a valid snapshot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_rest(read: *const PnMotionRead) -> bool {
    // SAFETY: the snapshot is valid for the call.
    let read = unsafe { &*read };
    read.shake(read.guest_ns) < 0
        && read
            .source()
            .is_none_or(|(_, m)| m.gyro.iter().map(|v| v.abs()).sum::<f32>() < 0.01)
}

/// Write all requested entries newest first, repeating the oldest retained reading beyond 40.
///
/// # Safety
/// read must point to a valid snapshot. For positive n, out must be writable for n entries
/// and must not alias read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_motion_states(
    read: *const PnMotionRead,
    handle: u32,
    out: *mut PnSixAxisState,
    n: i32,
) -> i32 {
    if n <= 0 {
        return 0;
    }
    // SAFETY: the caller supplies the snapshot and output storage.
    let read = unsafe { &*read };
    if !read.connected(handle) {
        // SAFETY: every field of a disconnected state is zero.
        unsafe { out.write_bytes(0, n as usize) };
        return 0;
    }
    let mut history = [PnMotion::START; READ_MAX];
    let count = history.len().min(n as usize);
    let live = read.live_history(&mut history[..count]);
    let tick = (read.guest_ns / PERIOD) as i64;
    for i in 0..n as usize {
        let motion = live.then(|| &history[i.min(count - 1)]);
        // SAFETY: i is below n, and the output need not be initialized.
        unsafe { out.add(i).write(read.sample(tick - i as i64, motion)) };
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use PnMotionSource::{Controller, Hid, Phone};
    const FLAT: [f32; 3] = [0.0, 0.0, -1.0];

    fn snapshot() -> PnMotionRead {
        PnMotionRead {
            pad: PnPad {
                player: 0,
                style: 1,
                sources: 1,
            },
            phone_mode: -1,
            used: [0; PN_PAD_PLAYERS],
            now_ns: 2_000_000_000,
            guest_ns: 500_000_000,
            shake_start: 0,
            shake_end: 0,
        }
    }

    #[test]
    fn history_wraps_and_resets_after_a_gap() {
        let mut s = Stream::EMPTY;
        let now = 2_000_000_000;
        for i in 0..70 {
            let time = now - (69 - i) * PERIOD;
            assert!(s.push(
                time,
                time,
                &PnMotionMap::IDENTITY,
                [i as f32, 0., 0.],
                [0.; 3]
            ));
        }
        for rejected in [0, now - PN_MOTION_STALE_NS - 1, now - 1, now, now + 1] {
            assert!(!s.push(now, rejected, &PnMotionMap::IDENTITY, FLAT, [0.; 3]));
        }
        let mut past = [PnMotion::START; 70];
        s.history(now, &mut past);
        assert_eq!(
            (past[0].acc[0], past[1].acc[0], past[69].acc[0]),
            (69., 68., 6.)
        );
        let end = now + PN_MOTION_STALE_NS;
        assert!(s.latest(end).is_some());
        assert!(s.latest(end + 1).is_none());
        assert!(s.push(end + 1, end + 1, &PnMotionMap::IDENTITY, FLAT, [0.; 3]));
        s.history(end + 1, &mut past);
        assert!(past.iter().all(|m| m.acc == FLAT));
    }

    #[test]
    fn live_sources_and_guest_ticks() {
        let mut r = snapshot();
        let now = r.now_ns;
        let send = |source, time, x| {
            let acc = [x, 0., -1.];
            let rot = [0., 0., 1.];
            // SAFETY: two three-element vectors, a valid map and no diagnostic output.
            unsafe {
                pn_hz_motion_push(
                    0,
                    source,
                    now,
                    time,
                    acc.as_ptr(),
                    rot.as_ptr(),
                    &PnMotionMap::IDENTITY,
                    1.,
                    std::ptr::null_mut(),
                )
            };
        };
        send(Phone, 0, 1.);
        for i in 0..41 {
            send(Hid, now - (40 - i) * PERIOD, i as f32);
        }
        let mut states = [PnSixAxisState::default(); 42];
        // SAFETY: the output contains 42 writable states.
        unsafe {
            assert_eq!(pn_hz_motion_states(&r, 3, states.as_mut_ptr(), 42), 42);
            assert!(!pn_hz_motion_rest(&r));
        }
        assert_eq!((states[0].sampling, states[1].sampling), (100, 99));
        assert_eq!(
            (states[0].acc[0], states[1].acc[0], states[41].acc[0]),
            (40., 39., 1.)
        );
        assert!((states[0].angle[2] - 0.2 / std::f32::consts::TAU).abs() < 1e-6);
        send(Controller, 0, 2.);
        assert_eq!(r.source().unwrap().1.acc[0], 2.);
        r.phone_mode = 1;
        assert_eq!(r.source().unwrap().1.acc[0], 1.);
        pn_hz_motion_clear(0, Phone);
        assert!(r.source().is_none());
        r.phone_mode = -1;
        pn_hz_motion_clear(0, Controller);
        assert_eq!(r.source().unwrap().1.acc[0], 40.);
        pn_hz_motion_clear(0, Hid);
        // SAFETY: the snapshot and states are valid for both calls.
        unsafe {
            assert!(pn_hz_motion_rest(&r));
            assert_eq!(pn_hz_motion_states(&r, 4, states.as_mut_ptr(), 42), 0);
        }
        assert_eq!(states, [PnSixAxisState::default(); 42]);
    }

    #[test]
    fn shake_window_only_affects_player_one() {
        let mut r = snapshot();
        r.shake_start = 10 * PERIOD;
        r.shake_end = 30 * PERIOD;
        assert_eq!(r.shake(10 * PERIOD), 0);
        assert_eq!(r.shake(30 * PERIOD), -1);
        assert!(r.sample(12, None).acc[0] > 0.);
        r.pad.player = 1;
        assert_eq!(r.sample(12, None).acc, FLAT);
    }

    #[test]
    fn invalid_sources_have_no_slot() {
        assert!(slot(1, Phone).is_none());
        assert!(slot(-1, Controller).is_none());
        assert!(slot(PN_PAD_PLAYERS as i32, Hid).is_none());
        let mut r = snapshot();
        r.pad.player = -1;
        assert!(r.source().is_none());
    }
}
