// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/android/av_android.h.
//! How a picture lies in a MediaCodec output buffer, and its crop as tight NV12 (`hle_movie_av1.c`, `movie_avc_android.c`).
//! The decoders, their queues and the conversion to RGBA stay in C.
//!
//! A buffer's size, stride, slice height and crop are whatever the phone's decoder says: nothing here reads past the bytes it
//! gave, and a layout that does not fit them gives no picture.

use std::mem::MaybeUninit;

/// The layouts of a ByteBuffer output picture: none the host can read, planar, and semi-planar with U or V first.
pub const PN_HZ_YUV_NONE: i32 = 0;
pub const PN_HZ_YUV_I420: i32 = 1;
pub const PN_HZ_YUV_NV12: i32 = 2;
pub const PN_HZ_YUV_NV21: i32 = 3;

/// A picture in a decoder's buffer. The crop is `width` x `height` from its left and top edge.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnHzYuvLayout {
    /// `PN_HZ_YUV_*`.
    pub kind: i32,
    /// The format's "stride" and "slice-height".
    pub stride: i32,
    pub slice: i32,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// The layout (`PN_HZ_YUV_*`) of a MediaCodec colour format: COLOR_FormatYUV420Planar 19 and PackedPlanar 20; SemiPlanar 21,
/// PackedSemiPlanar 39, Flexible 0x7f420888 when 21 was asked for and Qualcomm's 32m 0x7fa30c04; Qualcomm's NV21 0x7fa30c00.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_movie_yuv_kind(color_format: i32) -> i32 {
    match color_format {
        19 | 20 => PN_HZ_YUV_I420,
        21 | 39 | 0x7f42_0888 | 0x7fa3_0c04 => PN_HZ_YUV_NV12,
        0x7fa3_0c00 => PN_HZ_YUV_NV21,
        _ => PN_HZ_YUV_NONE,
    }
}

/// Writes `bytes` into `out`, up to the end of the shorter one.
fn put(out: &mut [MaybeUninit<u8>], bytes: &[u8]) {
    for (o, b) in out.iter_mut().zip(bytes) {
        o.write(*b);
    }
}

/// A layout that can be: the crop lies within the stride and the slice height.
struct Plan {
    kind: i32,
    stride: usize,
    slice: usize,
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

impl Plan {
    fn new(l: &PnHzYuvLayout) -> Option<Self> {
        let of = |v: i32| usize::try_from(v).ok();
        let p = Self {
            kind: l.kind,
            stride: of(l.stride)?,
            slice: of(l.slice)?,
            left: of(l.left)?,
            top: of(l.top)?,
            width: of(l.width)?,
            height: of(l.height)?,
        };
        let fits = p.left + p.width <= p.stride && p.top + p.height <= p.slice;
        let known = matches!(p.kind, PN_HZ_YUV_I420 | PN_HZ_YUV_NV12 | PN_HZ_YUV_NV21);
        (known && fits && p.width != 0 && p.height != 0).then_some(p)
    }

    /// The stride of a chroma plane: U and V in turns, or one of the two.
    fn chroma_stride(&self) -> usize {
        if self.kind == PN_HZ_YUV_I420 {
            self.stride.div_ceil(2)
        } else {
            self.stride
        }
    }

    /// The luma at its slice height, then the chroma rows the crop reads, not the slice height's. Qualcomm's AV1 decoder
    /// (`c2.qti.av1.decoder`) gives the first picture of a stream with its luma padded to a slice height of 1088 and 540
    /// chroma rows after it (3,125,760 bytes for 1920x1080): counted at 544 chroma rows the buffer looked short, the copy
    /// fell back to a slice height of 1080 and read its chroma from the luma's zero padding, which showed as green stripes
    /// at the top of the first picture of every movie (Ocarina of Time, Galaxy S25).
    fn bytes(&self) -> usize {
        let plane = self.slice.div_ceil(2);
        let rows = (self.top / 2 + self.height.div_ceil(2)).min(plane);
        // I420: all of U, then the V rows read
        let before = if self.kind == PN_HZ_YUV_I420 {
            plane
        } else {
            0
        };
        self.stride * self.slice + (before + rows) * self.chroma_stride()
    }

    /// The crop as tight NV12 of an even size, in `out`; `None` when the buffer or `out` is too small for it.
    fn copy_nv12(&self, src: &[u8], out: &mut [MaybeUninit<u8>]) -> Option<()> {
        let (w, h) = (
            self.width.next_multiple_of(2),
            self.height.next_multiple_of(2),
        );
        let out = out.get_mut(..w.checked_mul(h)? / 2 * 3)?;
        if src.len() < self.bytes() {
            return None;
        }
        let (luma, chroma) = src.split_at(self.stride * self.slice);
        let (y, uv) = out.split_at_mut(w * h);
        for (r, row) in y.chunks_exact_mut(w).enumerate() {
            let at = (self.top + r.min(self.height - 1)) * self.stride + self.left;
            let line = &luma[at..][..self.width];
            put(row, line);
            row[w - 1].write(line[self.width - 1]);
        }
        let (stride, plane) = (self.chroma_stride(), self.slice.div_ceil(2));
        for (r, row) in uv.chunks_exact_mut(w).enumerate() {
            let at = (self.top / 2 + r).min(plane - 1) * stride;
            if self.kind == PN_HZ_YUV_I420 {
                let u = &chroma[at + self.left / 2..][..w / 2];
                let v = &chroma[plane * stride + at + self.left / 2..][..w / 2];
                for ((o, u), v) in row.chunks_exact_mut(2).zip(u).zip(v) {
                    o[0].write(*u);
                    o[1].write(*v);
                }
                continue;
            }
            // an odd stride holds only the first byte of an odd crop's last pair: past the buffer's end the other is no colour
            let pairs = &chroma[at + self.left / 2 * 2..];
            let have = pairs.len().min(w);
            put(row, pairs);
            row[have..].fill(MaybeUninit::new(128));
            if self.kind == PN_HZ_YUV_NV21 {
                for o in row.chunks_exact_mut(2) {
                    o.swap(0, 1);
                }
            }
        }
        Some(())
    }
}

/// The bytes a buffer with a picture of this layout has at least, 0 for a layout that cannot be.
///
/// # Safety
/// `layout` points to a layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_yuv_bytes(layout: *const PnHzYuvLayout) -> usize {
    // SAFETY: the caller's contract.
    Plan::new(unsafe { &*layout }).map_or(0, |p| p.bytes())
}

/// The cropped picture as tight NV12 at `out`: width and height rounded up to even (the last column and row repeated), the
/// luma, then the chroma, both with the width as their stride. False, with `out` as it was, when the buffer is smaller than
/// the layout says or `room` than the picture.
///
/// # Safety
/// `src` is readable for `n` bytes, `layout` points to a layout, and `out` is writable for `room` bytes apart from both;
/// its bytes need not be initialised.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_yuv_to_nv12(
    src: *const u8,
    n: usize,
    layout: *const PnHzYuvLayout,
    out: *mut u8,
    room: usize,
) -> bool {
    if n == 0 || room == 0 {
        return false;
    }
    // SAFETY: the caller's contract.
    let (src, layout, out) = unsafe {
        (
            std::slice::from_raw_parts(src, n),
            *layout,
            std::slice::from_raw_parts_mut(out.cast::<MaybeUninit<u8>>(), room),
        )
    };
    Plan::new(&layout)
        .and_then(|p| p.copy_nv12(src, out))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    impl PnHzYuvLayout {
        fn bytes(&self) -> usize {
            Plan::new(self).unwrap().bytes()
        }

        fn to_nv12(self, src: &[u8], out: &mut [u8]) -> Option<()> {
            let (n, room) = (src.len(), out.len());
            // SAFETY: live slices with their own lengths, and a live layout.
            unsafe { pn_hz_movie_yuv_to_nv12(src.as_ptr(), n, &self, out.as_mut_ptr(), room) }
                .then_some(())
        }
    }

    const fn layout(kind: i32, stride: i32, slice: i32, crop: [i32; 4]) -> PnHzYuvLayout {
        let [left, top, width, height] = crop;
        PnHzYuvLayout {
            kind,
            stride,
            slice,
            left,
            top,
            width,
            height,
        }
    }

    /// A whole buffer of this layout, each sample saying where it is: Y = row * 10 + column, U from 100, V from 200.
    fn buffer(l: &PnHzYuvLayout) -> Vec<u8> {
        let (stride, slice) = (l.stride as usize, l.slice as usize);
        let at = |base: usize, r: usize, c: usize| (base + r * 10 + c) as u8;
        let mut b: Vec<u8> = (0..slice * stride)
            .map(|i| at(0, i / stride, i % stride))
            .collect();
        let (rows, half) = (slice.div_ceil(2), stride.div_ceil(2));
        let (first, second) = if l.kind == PN_HZ_YUV_NV21 {
            (200, 100)
        } else {
            (100, 200)
        };
        if l.kind == PN_HZ_YUV_I420 {
            for base in [100, 200] {
                b.extend((0..rows * half).map(|i| at(base, i / half, i % half)));
            }
        } else {
            b.extend((0..rows * stride).map(|i| {
                let (r, c) = (i / stride, i % stride);
                at(if c % 2 == 0 { first } else { second }, r, c / 2)
            }));
        }
        b
    }

    fn picture(l: &PnHzYuvLayout, src: &[u8]) -> Option<Vec<u8>> {
        let even = |v: i32| (v as usize).next_multiple_of(2);
        let mut out = vec![0xee; even(l.width) * even(l.height) * 3 / 2];
        l.to_nv12(src, &mut out).map(|()| out)
    }

    const KINDS: [i32; 3] = [PN_HZ_YUV_I420, PN_HZ_YUV_NV12, PN_HZ_YUV_NV21];

    #[test]
    fn the_colour_formats_of_decoders() {
        for (format, kind) in [
            (19, PN_HZ_YUV_I420),
            (20, PN_HZ_YUV_I420),
            (21, PN_HZ_YUV_NV12),
            (39, PN_HZ_YUV_NV12),
            (0x7f42_0888, PN_HZ_YUV_NV12),
            (0x7fa3_0c04, PN_HZ_YUV_NV12),
            (0x7fa3_0c00, PN_HZ_YUV_NV21),
            (0x7f00_0789, PN_HZ_YUV_NONE),
            (0, PN_HZ_YUV_NONE),
        ] {
            assert_eq!(pn_hz_movie_yuv_kind(format), kind, "{format:#x}");
        }
    }

    #[test]
    fn every_layout_gives_the_same_crop() {
        for kind in KINDS {
            let l = layout(kind, 8, 6, [2, 2, 6, 4]);
            let out = picture(&l, &buffer(&l)).unwrap();
            let luma = [
                [22, 23, 24, 25, 26, 27],
                [32, 33, 34, 35, 36, 37],
                [42, 43, 44, 45, 46, 47],
                [52, 53, 54, 55, 56, 57],
            ];
            assert_eq!(out[..24], *luma.as_flattened(), "kind {kind}");
            let chroma = [111, 211, 112, 212, 113, 213, 121, 221, 122, 222, 123, 223];
            assert_eq!(out[24..], chroma, "kind {kind}");
        }
    }

    #[test]
    fn an_odd_size_repeats_the_last_column_and_row() {
        for kind in KINDS {
            let l = layout(kind, 8, 6, [0, 0, 5, 3]);
            let out = picture(&l, &buffer(&l)).unwrap();
            assert_eq!(out[..6], [0, 1, 2, 3, 4, 4]);
            assert_eq!(out[12..18], [20, 21, 22, 23, 24, 24]);
            assert_eq!(out[18..24], out[12..18], "the fourth row");
            assert_eq!(out[24..30], [100, 200, 101, 201, 102, 202]);
            assert_eq!(out[30..36], [110, 210, 111, 211, 112, 212]);
        }
    }

    /// Qualcomm's AV1 decoder pads a stream's first picture's luma to its slice height and gives only the picture's own chroma
    /// rows after it: read at the picture's height, the chroma came from the padding, green stripes.
    #[test]
    fn chroma_after_a_padded_luma() {
        let l = layout(PN_HZ_YUV_NV12, 4, 6, [0, 0, 4, 4]);
        let mut src = vec![80; 16];
        src.extend([0; 8]);
        src.extend(120..128);
        assert_eq!(l.bytes(), src.len());
        let out = picture(&l, &src).unwrap();
        assert_eq!(out[..16], [80; 16]);
        assert_eq!(out[16..], src[24..]);
        assert_eq!(picture(&l, &src[..31]), None, "a byte short");
        assert_eq!(
            layout(PN_HZ_YUV_NV12, 1920, 1088, [0, 0, 1920, 1080]).bytes(),
            3_125_760
        );
    }

    #[test]
    fn a_whole_buffer_has_the_bytes_and_no_shorter_one_is_read() {
        for kind in KINDS {
            for crop in [[0, 0, 8, 6], [1, 1, 7, 5], [3, 2, 1, 1], [0, 0, 7, 6]] {
                let l = layout(kind, 8, 6, crop);
                let src = buffer(&l);
                assert!(l.bytes() <= src.len(), "{l:?}");
                assert!(picture(&l, &src[..l.bytes()]).is_some(), "{l:?}");
                assert_eq!(picture(&l, &src[..l.bytes() - 1]), None, "{l:?}");
            }
        }
    }

    /// The last chroma pair of an odd stride has no second byte in the last row: the C read it past the buffer.
    #[test]
    fn an_odd_stride_reads_nothing_past_the_buffer() {
        for kind in [PN_HZ_YUV_NV12, PN_HZ_YUV_NV21] {
            let l = layout(kind, 5, 2, [0, 0, 5, 2]);
            let src = buffer(&l);
            assert_eq!(src.len(), l.bytes());
            let out = picture(&l, &src).unwrap();
            let last = if kind == PN_HZ_YUV_NV12 {
                [102, 128]
            } else {
                [128, 202]
            };
            assert_eq!(out[12..], [100, 200, 101, 201, last[0], last[1]]);
        }
    }

    #[test]
    fn layouts_that_cannot_be_give_no_picture() {
        let src = vec![1; 4096];
        let mut out = vec![0xee; 4096];
        for l in [
            layout(PN_HZ_YUV_NONE, 8, 6, [0, 0, 8, 6]),
            layout(7, 8, 6, [0, 0, 8, 6]),
            layout(PN_HZ_YUV_NV12, 8, 6, [1, 0, 8, 6]),
            layout(PN_HZ_YUV_NV12, 8, 6, [0, 1, 8, 6]),
            layout(PN_HZ_YUV_NV12, 8, 6, [-2, 0, 4, 4]),
            layout(PN_HZ_YUV_NV12, 8, 6, [0, -2, 4, 4]),
            layout(PN_HZ_YUV_NV12, 8, 6, [0, 0, 0, 4]),
            layout(PN_HZ_YUV_NV12, 8, 6, [0, 0, 4, -4]),
            layout(PN_HZ_YUV_NV12, -8, -6, [0, 0, 4, 4]),
            layout(PN_HZ_YUV_I420, 8, 6, [i32::MAX, 0, 4, 4]),
            layout(PN_HZ_YUV_I420, i32::MAX, i32::MAX, [0, 0, 4, 4]),
        ] {
            assert_eq!(l.to_nv12(&src, &mut out), None, "{l:?}");
        }
        assert!(out.iter().all(|&b| b == 0xee), "nothing was written");
    }

    #[test]
    fn the_c_entry_keeps_to_the_room_it_is_given() {
        let l = layout(PN_HZ_YUV_NV12, 8, 6, [0, 0, 8, 6]);
        let src = buffer(&l);
        let mut out = vec![0xee; 72];
        let mut call = |n: usize, room: usize| {
            // SAFETY: live slices, and lengths within them.
            unsafe { pn_hz_movie_yuv_to_nv12(src.as_ptr(), n, &l, out.as_mut_ptr(), room) }
        };
        assert!(!call(72, 71));
        assert!(!call(72, 0));
        assert!(!call(0, 72));
        assert!(call(72, 72));
        assert_eq!(out, src);
        // memory that was never written, as malloc gives it
        let mut new = Vec::<u8>::with_capacity(72);
        // SAFETY: a live slice, and 72 bytes of room, all written when the answer is true.
        unsafe {
            assert!(pn_hz_movie_yuv_to_nv12(
                src.as_ptr(),
                72,
                &l,
                new.as_mut_ptr(),
                72
            ));
            new.set_len(72);
        }
        assert_eq!(new, src);
        // SAFETY: a live layout.
        assert_eq!(unsafe { pn_hz_movie_yuv_bytes(&l) }, 72);
    }
}
