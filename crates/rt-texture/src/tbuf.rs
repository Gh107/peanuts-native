// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Buffer textures (`NVN_TEXTURE_TARGET_BUFFER`): how the elements of one lie in an image, and which views and images of
//! them are kept ([`Kept`]).

/// Elements in a row of the 2D image a buffer texture is read as: the translator reads a 1D fetch it cannot tell from a
/// buffer read at (x & 0x3FFF, x >> 14).
pub const PN_TEX_TBUF_ROW: u32 = 16384;

/// Numeric class bits in `DMSH_VK_DIM_*` (neither bit = float / unorm).
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;

/// Whether a buffer texture's sampled numeric class in `dim` matches a format's `kind` (0 float/unorm, 1 uint, 2 sint).
pub fn img_class_match(dim: u8, kind: u8) -> bool {
    let want = if dim & DIM_SINT != 0 {
        2
    } else if dim & DIM_UINT != 0 {
        1
    } else {
        0
    };
    let have = match kind {
        1 => 1,
        2 => 2,
        _ => 0,
    };
    want == have
}

/// Whether `elems` elements fit in the GPU-copied image of `shape` on a device whose 2D limit is `max_2d`.
pub fn img_fits(elems: u32, shape: Shape, max_2d: u32) -> bool {
    matches!(shape, Shape::Line) || elems.div_ceil(PN_TEX_TBUF_ROW) <= max_2d
}

/// Preconditions on a registry entry for `DM_VK_TBUF_KEEP_PASS` before inspecting live images and pending GPU writes.
#[allow(clippy::too_many_arguments)]
pub fn keep_pass_candidate(
    id: i32,
    serial: u64,
    target: i32,
    has_mem: bool,
    is_img: bool,
    tbuf_mode: i32,
    has_map: bool,
    fmt_kind: Option<u8>,
) -> bool {
    id > 0
        && serial != 0
        && target == crate::layout::target::BUFFER
        && has_mem
        && !is_img
        && tbuf_mode != 0
        && !has_map
        && fmt_kind.is_some_and(|k| k < 3)
}

/// How a shader reads a buffer texture through an image binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// One row, as long as the device's 1D images are.
    Line,
    /// Rows of [`PN_TEX_TBUF_ROW`] elements.
    Rows,
}

/// The shape for a binding's `DMSH_VK_DIM_*`: 1D or 2D, no array, multisample or depth compare.
pub fn shape(dim: u8) -> Option<Shape> {
    const ARRAY_MS_DEPTH: u8 = 8 | 16 | 32;
    match (dim & ARRAY_MS_DEPTH, dim & 7) {
        (0, 0) => Some(Shape::Line),
        (0, 1) => Some(Shape::Rows),
        _ => None,
    }
}

/// The image `elems` elements are read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    Fits(u32, u32),
    /// Only the first elements of a line, as many as the device's 1D images hold.
    Cut(u32),
    TooLarge,
}

pub fn extent(elems: u32, shape: Shape, max_1d: u32, max_2d: u32) -> Extent {
    match shape {
        Shape::Rows => {
            let (w, h) = (elems.min(PN_TEX_TBUF_ROW), elems.div_ceil(PN_TEX_TBUF_ROW));
            if w > max_2d || h > max_2d {
                Extent::TooLarge
            } else {
                Extent::Fits(w, h)
            }
        }
        Shape::Line if elems > max_1d => Extent::Cut(max_1d),
        Shape::Line => Extent::Fits(elems, 1),
    }
}

/// Elements copied from `offset` in a buffer into `width` x `height` texels from row `y` on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub offset: u64,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The copies that fill the image of [`Shape::Rows`] from `offset` on: the full rows, then what is left.
pub fn rows(elems: u32, offset: u64, bytes: u32) -> impl Iterator<Item = Rows> {
    let (full, rest) = (elems / PN_TEX_TBUF_ROW, elems % PN_TEX_TBUF_ROW);
    [
        Rows {
            offset,
            y: 0,
            width: PN_TEX_TBUF_ROW,
            height: full,
        },
        Rows {
            offset: offset + u64::from(full) * u64::from(PN_TEX_TBUF_ROW) * u64::from(bytes),
            y: full,
            width: rest,
            height: 1,
        },
    ]
    .into_iter()
    .filter(|r| r.width != 0 && r.height != 0)
}

/// At most `N` things found by what they were made from. A full table gives up the one used longest ago.
pub struct Kept<K, V, const N: usize>(Vec<(K, V, u64)>);

impl<K, V, const N: usize> Default for Kept<K, V, N> {
    fn default() -> Self {
        Kept(Vec::new())
    }
}

impl<K: PartialEq, V, const N: usize> Kept<K, V, N> {
    /// The thing made from `key` and the frame it was used last in, which is the caller's to set.
    pub fn find(&mut self, key: &K) -> Option<(&mut V, &mut u64)> {
        self.0
            .iter_mut()
            .find(|(k, ..)| k == key)
            .map(|(_, v, last)| (v, last))
    }

    /// Keeps `v`; what it takes the place of is the caller's to let go.
    pub fn put(&mut self, key: K, v: V, last: u64) -> Option<V> {
        if self.0.len() < N {
            self.0.push((key, v, last));
            return None;
        }
        let oldest = self.0.iter_mut().min_by_key(|(.., last)| *last)?;
        Some(std::mem::replace(oldest, (key, v, last)).1)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = V> {
        self.0.drain(..).map(|(_, v, _)| v)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut V)> {
        self.0.iter_mut().map(|(k, v, _)| (&*k, v))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_and_extents() {
        assert_eq!(shape(0x40), Some(Shape::Line), "a signed 1D image");
        assert_eq!(shape(0x81), Some(Shape::Rows));
        for dim in [2, 3, 5, 9, 17, 33] {
            assert_eq!(shape(dim), None, "{dim}");
        }
        let of = |n, s| extent(n, s, 4096, 16384);
        assert_eq!(of(5, Shape::Rows), Extent::Fits(5, 1));
        assert_eq!(
            of(PN_TEX_TBUF_ROW * 65 - 1, Shape::Rows),
            Extent::Fits(PN_TEX_TBUF_ROW, 65)
        );
        assert_eq!(of(u32::MAX, Shape::Rows), Extent::TooLarge);
        assert_eq!(of(4096, Shape::Line), Extent::Fits(4096, 1));
        assert_eq!(of(4097, Shape::Line), Extent::Cut(4096));
    }

    #[test]
    fn full_rows_and_the_rest() {
        let of = |n| rows(n, 64, 4).collect::<Vec<_>>();
        let part = |offset, y, width, height| Rows {
            offset,
            y,
            width,
            height,
        };
        assert_eq!(of(7), [part(64, 0, 7, 1)]);
        assert_eq!(of(PN_TEX_TBUF_ROW * 2), [part(64, 0, PN_TEX_TBUF_ROW, 2)]);
        assert_eq!(
            of(PN_TEX_TBUF_ROW * 2 + 1),
            [part(64, 0, PN_TEX_TBUF_ROW, 2), part(64 + 131_072, 2, 1, 1)]
        );
    }

    #[test]
    fn a_full_table_gives_up_the_oldest() {
        let mut k = Kept::<u32, char, 2>::default();
        assert!(k.put(1, 'a', 5).is_none() && k.put(2, 'b', 5).is_none());
        assert_eq!(k.put(3, 'c', 6), Some('a'), "the first of the oldest");
        *k.find(&2).unwrap().1 = 9;
        assert_eq!(k.put(4, 'd', 9), Some('c'));
        assert!(k.find(&3).is_none());
        assert_eq!(k.drain().collect::<String>(), "db");
        assert!(k.is_empty());
    }

    #[test]
    fn keep_pass_candidate_checks_every_precondition() {
        let buf = crate::layout::target::BUFFER;
        assert!(keep_pass_candidate(
            1,
            42,
            buf,
            true,
            false,
            1,
            false,
            Some(0)
        ));
        assert!(keep_pass_candidate(
            1,
            42,
            buf,
            true,
            false,
            2,
            false,
            Some(2)
        ));
        assert!(!keep_pass_candidate(
            0,
            42,
            buf,
            true,
            false,
            1,
            false,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1,
            0,
            buf,
            true,
            false,
            1,
            false,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1,
            42,
            buf + 1,
            true,
            false,
            1,
            false,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1,
            42,
            buf,
            false,
            false,
            1,
            false,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1,
            42,
            buf,
            true,
            true,
            1,
            false,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1,
            42,
            buf,
            true,
            false,
            0,
            false,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1,
            42,
            buf,
            true,
            false,
            1,
            true,
            Some(0)
        ));
        assert!(!keep_pass_candidate(
            1, 42, buf, true, false, 1, false, None
        ));
        assert!(!keep_pass_candidate(
            1,
            42,
            buf,
            true,
            false,
            1,
            false,
            Some(3)
        ));
    }

    #[test]
    fn img_class_and_fit_helpers() {
        assert!(img_class_match(0, 0));
        assert!(img_class_match(1, 0));
        assert!(img_class_match(DIM_UINT | 1, 1));
        assert!(img_class_match(DIM_SINT | 1, 2));
        assert!(!img_class_match(DIM_UINT | 1, 0));
        assert!(!img_class_match(DIM_SINT | 1, 1));
        assert!(img_class_match(DIM_SINT | DIM_UINT, 2));

        assert!(img_fits(u32::MAX, Shape::Line, 1));
        assert!(img_fits(PN_TEX_TBUF_ROW * 4, Shape::Rows, 4));
        assert!(!img_fits(PN_TEX_TBUF_ROW * 4 + 1, Shape::Rows, 4));
        assert!(!img_fits(u32::MAX, Shape::Rows, 16384));
    }
}
