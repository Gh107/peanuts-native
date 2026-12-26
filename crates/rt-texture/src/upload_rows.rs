// SPDX-License-Identifier: GPL-3.0-only
//! Which rows of a buffer texture are uploaded again once a GPU write into its storage is done (`DM_VK_GW_ROWS`, `upload_gw_rows` in
//! `engine/gfx/vk_android/vka_tex.c`): those the write and the ones still pending over the storage
//! ([`PnTexGw::rows_extend_locked`]) cover.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::gpu_writes::PnTexGw;

/// Rows of a buffer texture and the storage bytes they take.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexRows {
    /// The first row.
    pub first: u32,
    /// The row after the last one.
    pub end: u32,
    /// Where the first row starts in the storage.
    pub offset: u64,
    /// The bytes of the rows; the last one may end at the storage's end.
    pub bytes: u64,
}

/// The part of `[lo, hi)` that lies in the storage `[at, at + size)`, as offsets into it.
fn within(at: u64, size: u64, lo: u64, hi: u64) -> Option<(u64, u64)> {
    let end = at.saturating_add(size);
    let (lo, hi) = (lo.max(at), hi.min(end));
    (lo < hi).then(|| (lo - at, hi - at))
}

/// The rows of `pitch` bytes, at most `rows` of them, that hold `[lo, hi)` of a storage of `size` bytes.
fn covering(lo: u64, hi: u64, pitch: u64, rows: u32, size: u64) -> Option<PnTexRows> {
    if pitch == 0 || lo >= hi || lo >= size {
        return None;
    }
    let (first, end) = (lo / pitch, hi.div_ceil(pitch).min(rows.into()));
    if first >= end {
        return None;
    }
    let offset = first * pitch;
    Some(PnTexRows {
        // both at most `rows`
        first: first as u32,
        end: end as u32,
        offset,
        bytes: end.saturating_mul(pitch).min(size) - offset,
    })
}

/// A buffer texture of `rows` rows of `pitch` bytes over the storage `[at, at + size)`, and a write `[write, write_end)` there that is done, as every
/// write up to fence `done` is: the rows that it and the writes of `gw` still pending over the storage cover, in `out`. `*cap` comes down to just
/// before the oldest of those pending ones: the newest write the rows can hold. False when there is nothing to upload.
///
/// # Safety
/// `gw` is null or live with `g_tmu` held; `cap` and `out` are null or writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_gw_rows_locked(
    gw: *const PnTexGw,
    at: u64,
    size: u64,
    done: u64,
    write: u64,
    write_end: u64,
    pitch: u64,
    rows: u32,
    cap: *mut u64,
    out: *mut PnTexRows,
) -> bool {
    let (Some(cap), Some(out)) = (unsafe { cap.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let (mut lo, mut hi) = within(at, size, write, write_end).unwrap_or((u64::MAX, 0));
        if let Some(gw) = unsafe { gw.as_ref() } {
            (lo, hi, *cap) = unsafe { gw.rows_extend_locked(at, size, done, lo, hi, *cap) };
        }
        covering(lo, hi, pitch, rows, size)
            .map(|rows| *out = rows)
            .is_some()
    }))
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_writes::GwKind;

    #[test]
    fn a_pending_write_widens_the_rows_and_lowers_the_cap() {
        let gw = PnTexGw::new();
        let ask = |gw: *const PnTexGw, write: u64, end: u64| {
            let (mut cap, mut out) = (900, PnTexRows::default());
            let any = unsafe {
                pn_tex_gw_rows_locked(gw, AT, 1000, 5, write, end, 64, 16, &mut cap, &mut out)
            };
            any.then_some((out.first, out.end, cap))
        };
        let done = (AT + 130, AT + 140);
        assert_eq!(ask(core::ptr::null(), done.0, done.1), Some((2, 3, 900)));
        unsafe {
            gw.add_locked(GwKind::Fill, AT, 64, 0, 1, None);
            gw.commit_locked(5); // done
            gw.add_locked(GwKind::Update, AT + 500, 16, 0, 0, Some(&[7; 16]));
        }
        let before = gw.seq() - 1;
        assert_eq!(ask(&gw, done.0, done.1), Some((2, 9, before)));
        assert_eq!(
            ask(&gw, 0, 10),
            Some((7, 9, before)),
            "only the pending one"
        );
        assert_eq!(ask(core::ptr::null(), 0, 10), None);
        unsafe {
            let mut out = PnTexRows::default();
            let cap = core::ptr::null_mut();
            assert!(!pn_tex_gw_rows_locked(
                &gw, AT, 1000, 5, done.0, done.1, 64, 16, cap, &mut out
            ));
        }
    }

    #[test]
    fn opaque_writes_limit_the_sequence_without_adding_rows() {
        let gw = PnTexGw::new();
        unsafe {
            gw.add_locked(GwKind::Opaque, AT + 900, 16, 0, 0, None);
        }
        let before = gw.seq() - 1;
        unsafe {
            gw.add_locked(GwKind::Fill, AT + 500, 16, 0, 1, None);
        }
        // The fill widens the completed write through row 8. The older opaque
        // write in row 14 affects only the sequence we can mark as seen.
        let mut cap = gw.seq();
        let mut out = PnTexRows::default();
        assert!(unsafe {
            pn_tex_gw_rows_locked(
                &gw,
                AT,
                1000,
                0,
                AT + 130,
                AT + 140,
                64,
                16,
                &mut cap,
                &mut out,
            )
        });
        assert_eq!(cap, before);
        assert_eq!(
            (out.first, out.end, out.offset, out.bytes),
            (2, 9, 128, 448)
        );
    }

    #[test]
    fn partial_last_row_when_its_rounded_end_exceeds_u64() {
        let pitch = 1_u64 << 63;
        let size = u64::MAX - AT;
        let (lo, hi) = within(AT, size, u64::MAX - 1, u64::MAX).unwrap();
        let out = covering(lo, hi, pitch, 2, size).unwrap();
        assert_eq!((out.first, out.end), (1, 2));
        assert_eq!((out.offset, out.bytes), (pitch, size - pitch));
    }

    const AT: u64 = 0x1000;

    #[test]
    fn only_the_part_inside_the_storage_counts() {
        assert_eq!(within(AT, 1000, 0xf00, AT), None, "before it");
        assert_eq!(within(AT, 1000, AT + 1000, 0x2000), None, "after it");
        assert_eq!(within(AT, 1000, AT + 9, AT + 9), None, "nothing");
        assert_eq!(within(AT, 1000, AT + 9, AT + 3), None, "backwards");
        assert_eq!(within(AT, 1000, AT + 130, AT + 140), Some((130, 140)));
        assert_eq!(within(AT, 1000, 0xf00, AT + 1), Some((0, 1)));
        assert_eq!(within(AT, 1000, AT + 990, 0x3000), Some((990, 1000)));
        assert_eq!(within(AT, 1000, 0, u64::MAX), Some((0, 1000)));
    }

    #[test]
    fn a_storage_at_the_end_of_the_address_space() {
        assert_eq!(
            within(u64::MAX - 9, 100, u64::MAX - 4, u64::MAX),
            Some((5, 9))
        );
    }

    #[test]
    fn whole_rows_that_hold_the_bytes() {
        let rows = |first, end, offset, bytes| {
            Some(PnTexRows {
                first,
                end,
                offset,
                bytes,
            })
        };
        // 1000 bytes of 64 a row: 16 rows, the last one 40 bytes
        assert_eq!(covering(130, 140, 64, 16, 1000), rows(2, 3, 128, 64));
        assert_eq!(covering(127, 129, 64, 16, 1000), rows(1, 3, 64, 128));
        assert_eq!(covering(0, 1000, 64, 16, 1000), rows(0, 16, 0, 1000));
        assert_eq!(covering(999, 1000, 64, 16, 1000), rows(15, 16, 960, 40));
    }

    #[test]
    fn nothing_to_upload() {
        assert_eq!(covering(5, 10, 0, 16, 1000), None, "no pitch");
        assert_eq!(covering(10, 10, 64, 16, 1000), None, "no bytes");
        assert_eq!(covering(u64::MAX, 0, 64, 16, 1000), None, "no write yet");
        assert_eq!(covering(1000, 1001, 64, 16, 1000), None, "past the storage");
        assert_eq!(
            covering(960, 1000, 64, 15, 1000),
            None,
            "the image has fewer rows than the storage"
        );
        assert_eq!(covering(0, 1000, 64, 0, 1000), None, "no rows");
    }

    /// Every written byte of the storage is in the rows, and the first and last row each hold one.
    #[test]
    fn random_writes_against_a_byte_model() {
        let mut s = 88_172_645_463_325_252_u64;
        let mut r = |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % n
        };
        let mut uploads = 0;
        for _ in 0..20_000 {
            let (at, size, pitch) = (0x10000 + r(4096), 1 + r(5000), 1 + r(300));
            let rows = u32::try_from(size.div_ceil(pitch)).unwrap();
            let write = at - 3000 + r(12000);
            let end = write + r(2000);
            let hit: Vec<u64> = (write..end)
                .filter(|x| (at..at + size).contains(x))
                .map(|x| x - at)
                .collect();
            let got = within(at, size, write, end)
                .and_then(|(lo, hi)| covering(lo, hi, pitch, rows, size));
            let (Some(first), Some(last)) = (hit.first(), hit.last()) else {
                assert_eq!(got, None);
                continue;
            };
            let got = got.unwrap();
            assert_eq!(u64::from(got.first), first / pitch);
            assert_eq!(u64::from(got.end), last / pitch + 1);
            assert_eq!(got.offset, u64::from(got.first) * pitch);
            assert_eq!(
                got.offset + got.bytes,
                (u64::from(got.end) * pitch).min(size)
            );
            uploads += 1;
        }
        assert!(uploads > 1000);
    }
}
