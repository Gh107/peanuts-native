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

/// The context is kept under the host clock lock. The SDK sees only the first 32 bytes.
#[repr(C)]
#[derive(Default)]
pub struct PnClockContext {
    pub bytes: [u8; 32],
    drift: i64,
    made: bool,
}

/// Keep a stable context until the user clock moves by more than a second against
/// guest ticks. They stop during sleep or suspension. Re-anchor Unity's clock on
/// wake without changing the user offset that a game compares across saves.
/// Returns the signed drift change for the host log, zero on first use or no change.
#[unsafe(no_mangle)]
pub extern "C" fn pn_clock_context(
    ctx: &mut PnClockContext,
    user: i64,
    point: &[u8; 24],
    guest_ns: u64,
    fixed: bool,
) -> i64 {
    let drift = user.wrapping_sub((guest_ns / 1_000_000_000) as i64);
    let delta = drift.wrapping_sub(ctx.drift);
    if ctx.made && (fixed || delta.unsigned_abs() <= 1) {
        return 0;
    }
    let steady = i64::from_le_bytes(point[..8].try_into().unwrap());
    ctx.bytes[..8].copy_from_slice(&user.wrapping_sub(steady).to_le_bytes());
    ctx.bytes[8..].copy_from_slice(point);
    ctx.drift = drift;
    if std::mem::replace(&mut ctx.made, true) {
        delta
    } else {
        0
    }
}

/// A steady point's seconds and its full source ID as a terminated lowercase hex string.
#[repr(C)]
pub struct PnClockPointLog {
    pub seconds: i64,
    pub source: [std::ffi::c_char; 33],
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_clock_point_log(point: &[u8; 24]) -> PnClockPointLog {
    let mut source = [0; 33];
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (pair, &b) in source.chunks_exact_mut(2).zip(&point[8..]) {
        pair[0] = HEX[usize::from(b >> 4)] as _;
        pair[1] = HEX[usize::from(b & 15)] as _;
    }
    PnClockPointLog {
        seconds: i64::from_le_bytes(point[..8].try_into().unwrap()),
        source,
    }
}

type Snapshot = [u8; 0xd0];
const USER_POINT: usize = 0x08;
const NETWORK: usize = 0x48;
const STEADY: usize = 0x90;
const AUTO: usize = 0xcc;

/// Initialize a Horizon snapshot from one reading. The host fills the
/// clock context, calendar and zone next. Offline network fields stay zero.
#[unsafe(no_mangle)]
pub extern "C" fn pn_clock_snapshot(
    out: &mut [u8; 0xd0],
    user: i64,
    point: &[u8; 24],
    adjustable: bool,
) {
    out.fill(0);
    out[0x40..NETWORK].copy_from_slice(&user.to_le_bytes());
    out[STEADY..STEADY + point.len()].copy_from_slice(point);
    out[0xcd] = if adjustable { 2 } else { 1 };
}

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
    #[test]
    fn sleep_renews_the_point_without_changing_the_offset() {
        let mut ctx = PnClockContext::default();
        let mut point = [0x9a; 24];
        point[..8].copy_from_slice(&100i64.to_le_bytes());
        assert_eq!(pn_clock_context(&mut ctx, 90, &point, 0, false), 0);
        assert_eq!(&ctx.bytes[..8], &(-10i64).to_le_bytes());
        let first = ctx.bytes;
        point[..8].copy_from_slice(&110i64.to_le_bytes());
        for ticks in [9, 11] {
            assert_eq!(
                pn_clock_context(&mut ctx, 100, &point, ticks * 1_000_000_000, false),
                0
            );
            assert_eq!(ctx.bytes, first);
        }
        assert_eq!(pn_clock_context(&mut ctx, 100, &point, 0, true), 0);
        assert_eq!(ctx.bytes, first);
        assert_eq!(pn_clock_context(&mut ctx, 100, &point, 0, false), 10);
        assert_eq!(&ctx.bytes[..8], &first[..8]);
        assert_eq!(&ctx.bytes[8..], &point);
        assert_eq!(
            pn_clock_context(&mut ctx, 100, &point, 2_000_000_000, false),
            -2
        );
    }

    #[test]
    fn point_log_includes_all_sixteen_source_bytes() {
        let mut point = [0x0f; 24];
        point[..8].copy_from_slice(&(-10i64).to_le_bytes());
        point[23] = 0xab;
        let log = pn_clock_point_log(&point);
        assert_eq!(log.seconds, -10);
        assert_eq!(
            &log.source.map(|c| c as u8),
            b"0f0f0f0f0f0f0f0f0f0f0f0f0f0f0fab\0"
        );
    }

    use super::*;

    #[test]
    fn snapshot_initializes_every_byte_for_both_clock_types() {
        let point = std::array::from_fn(|i| i as u8 + 1);
        for (adjustable, kind) in [(false, 1), (true, 2)] {
            let mut output = [0xff; 0xd0];
            pn_clock_snapshot(&mut output, -123, &point, adjustable);
            let mut expected = [0; 0xd0];
            expected[0x40..0x48].copy_from_slice(&(-123_i64).to_le_bytes());
            expected[0x90..0xa8].copy_from_slice(&point);
            expected[0xcd] = kind;
            assert_eq!(output, expected);
        }
    }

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
