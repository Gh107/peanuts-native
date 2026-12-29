// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's snapshot comparisons in engine/host/hle_time.c.
//! Horizon clock snapshots. Steady points can only be compared within one source.
//! A user's clock context has its own source, independent of the snapshot's point.

/// User time and the steady clock projected from one anchored host reading.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PnClockReading {
    pub user: i64,
    pub nanos: i64,
    pub steady: i64,
}

/// A replay can pin user time to a nonnegative second. Neither a replay
/// nor a custom user clock changes the steady point in a snapshot.
#[unsafe(no_mangle)]
pub extern "C" fn pn_clock_reading(now_ns: i64, offset: i64, fixed: i64) -> PnClockReading {
    let steady = now_ns / 1_000_000_000;
    let (user, nanos) = if fixed >= 0 {
        (fixed, 0)
    } else {
        (steady.wrapping_add(offset), now_ns % 1_000_000_000)
    };
    PnClockReading {
        user,
        nanos,
        steady,
    }
}

type Snapshot = [u8; 0xd0];
const USER_POINT: usize = 0x08;
const NETWORK: usize = 0x48;
const STEADY: usize = 0x90;
const AUTO: usize = 0xcc;

fn seconds(s: &Snapshot, at: usize) -> i64 {
    i64::from_le_bytes(s[at..at + 8].try_into().unwrap())
}

fn same_source(a: &Snapshot, b: &Snapshot, point: usize) -> bool {
    a[point + 8..point + 24] == b[point + 8..point + 24]
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub enum PnClockSource {
    Unknown,
    Steady,
    Network,
}

/// Compare steady points first. Across sources both network times must be present.
/// An unknown span leaves the SDK output untouched (issue #329).
///
/// # Safety
/// Both inputs must point to readable 0xd0-byte snapshots. On success out must
/// accept an i64, possibly unaligned. It may overlap a snapshot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_clock_span(a: *const u8, b: *const u8, out: *mut i64) -> PnClockSource {
    // SAFETY: the caller supplies complete snapshots, read before the output write.
    let (a, b) = unsafe { (&*a.cast::<Snapshot>(), &*b.cast::<Snapshot>()) };
    let (at, source) = if same_source(a, b, STEADY) {
        (STEADY, PnClockSource::Steady)
    } else if seconds(a, NETWORK) != 0 && seconds(b, NETWORK) != 0 {
        (NETWORK, PnClockSource::Network)
    } else {
        return PnClockSource::Unknown;
    };
    let delta = seconds(b, at).wrapping_sub(seconds(a, at));
    // SAFETY: the output is writable on success. Preserve the low 64 bits of TimeSpan.
    unsafe { out.write_unaligned(delta.wrapping_mul(1_000_000_000)) };
    source
}

#[repr(C)]
pub struct PnClockChange {
    pub seconds: i64,
    pub nanoseconds: i64,
}

/// User offset change in seconds for the host log and nanoseconds for the SDK.
/// # Safety
/// Both inputs must point to readable 0xd0-byte snapshots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_clock_user_change(a: *const u8, b: *const u8) -> PnClockChange {
    // SAFETY: both complete inputs remain readable for the call.
    let (a, b) = unsafe { (&*a.cast::<Snapshot>(), &*b.cast::<Snapshot>()) };
    let delta = if same_source(a, b, USER_POINT) && (a[AUTO] == 0 || b[AUTO] == 0) {
        seconds(b, 0).wrapping_sub(seconds(a, 0))
    } else {
        0
    };
    PnClockChange {
        seconds: delta,
        nanoseconds: delta.wrapping_mul(1_000_000_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_and_steady_cross_the_second_together() {
        assert_eq!(
            pn_clock_reading(1_999_999_999, -3, -1),
            PnClockReading {
                user: -2,
                nanos: 999_999_999,
                steady: 1
            }
        );
        assert_eq!(
            pn_clock_reading(2_000_000_000, -3, -1),
            PnClockReading {
                user: -1,
                nanos: 0,
                steady: 2
            }
        );
        assert_eq!(pn_clock_reading(1_000_000_000, i64::MAX, -1).user, i64::MIN);
    }

    #[test]
    fn fixed_time_wins_without_freezing_the_steady_point() {
        for fixed in [0, 123] {
            let before = pn_clock_reading(1_900_000_000, 3600, fixed);
            let after = pn_clock_reading(2_100_000_000, 3600, fixed);
            assert_eq!(
                before,
                PnClockReading {
                    user: fixed,
                    nanos: 0,
                    steady: 1
                }
            );
            assert_eq!(
                after,
                PnClockReading {
                    steady: 2,
                    ..before
                }
            );
        }
    }

    fn put(s: &mut Snapshot, at: usize, v: i64) {
        s[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn span(a: &Snapshot, b: &Snapshot) -> (PnClockSource, i64) {
        let mut out = 42;
        // SAFETY: complete inputs and writable output.
        let source = unsafe { pn_clock_span(a.as_ptr(), b.as_ptr(), &mut out) };
        (source, out)
    }

    #[test]
    fn steady_precedes_network_and_missing_time_preserves_output() {
        let mut a = [0; 0xd0];
        let mut b = a;
        put(&mut a, 0x90, 12);
        put(&mut b, 0x90, 9);
        put(&mut a, 0x48, 30);
        put(&mut b, 0x48, 35);
        assert_eq!(span(&a, &b), (PnClockSource::Steady, -3_000_000_000));
        for i in 0x98..0xa8 {
            b[i] = 1;
            assert_eq!(span(&a, &b), (PnClockSource::Network, 5_000_000_000));
            b[i] = 0;
        }
        b[0x98] = 1;
        put(&mut a, 0x48, 0);
        assert_eq!(span(&a, &b), (PnClockSource::Unknown, 42));
        assert_eq!(span(&b, &a), (PnClockSource::Unknown, 42));
    }

    #[test]
    fn user_context_has_its_own_source_and_correction_flags() {
        let mut a = [0; 0xd0];
        let mut b = a;
        put(&mut a, 0, 8);
        put(&mut b, 0, -5);
        b[0x98] = 1;
        for (x, y, expected) in [(0, 0, -13), (1, 0, -13), (0, 2, -13), (1, 2, 0)] {
            a[0xcc] = x;
            b[0xcc] = y;
            // SAFETY: complete snapshots.
            let change = unsafe { pn_clock_user_change(a.as_ptr(), b.as_ptr()) };
            assert_eq!(change.seconds, expected);
            assert_eq!(change.nanoseconds, expected * 1_000_000_000);
        }
        a[0xcc] = 0;
        b[0x1f] = 1;
        // SAFETY: complete snapshots.
        assert_eq!(
            unsafe { pn_clock_user_change(a.as_ptr(), b.as_ptr()) }.seconds,
            0
        );
    }

    #[test]
    fn extreme_times_wrap_like_guest_registers() {
        let mut a = [0; 0xd0];
        let mut b = a;
        put(&mut a, STEADY, i64::MAX);
        put(&mut b, STEADY, i64::MIN);
        assert_eq!(span(&a, &b), (PnClockSource::Steady, 1_000_000_000));
    }
}
