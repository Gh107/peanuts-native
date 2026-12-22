// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Cross-format compute storage aliasing (`DM_VK_CS_IMG_ALIAS`; `vka_draw.c` `cs_img_alias_prep`, `vka_tex.c`
//! `vka_tex_alias_copy`).
//!
//! Binding the same image subresource simultaneously as a read-only storage image in one view format or numeric class and a
//! written storage image in another in the same dispatch causes an 8x4 wave/tile hazard on Adreno. The read-only binding then
//! reads a copy, in one of [`PN_CSA_CACHE`] scratch images kept across dispatches.

use std::slice;

/// The scratch images kept.
pub const PN_CSA_CACHE: usize = 8;

/// A storage image binding of a dispatch.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCsaBind {
    /// The underlying image's serial; 0: not a candidate.
    pub serial: u64,
    /// The view's VkFormat.
    pub fmt: u32,
    /// The numeric class the shader declares: 0 float, 1 uint, 2 sint.
    pub cls: u8,
    /// The shader writes or does atomics through it.
    pub rw: bool,
    /// The view's mip level.
    pub lv: u32,
    /// The view's layers: `ly0..ly0 + nly`.
    pub ly0: u32,
    pub nly: u32,
}

/// What a scratch image was made for.
///
/// cbindgen:field-names=[img_f, view_f, vt, w, h, layers, use, valid]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCsaKey {
    pub img_f: u32,
    pub view_f: u32,
    /// The view's type: a cube's does not fit a 2D array of as many layers.
    pub vt: u32,
    pub w: u32,
    pub h: u32,
    pub layers: u32,
    /// The caller's count at its last use.
    pub last_use: u64,
    pub valid: bool,
}

/// `n` items at `p`, none for a negative `n`.
///
/// # Safety
/// `p` points to `n` items that nothing writes while the slice lives.
unsafe fn items<'a, T>(p: *const T, n: i32) -> &'a [T] {
    if n <= 0 {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe { slice::from_raw_parts(p, n as usize) }
}

fn aliases(read: &PnCsaBind, written: &PnCsaBind) -> bool {
    written.rw
        && written.serial == read.serial
        && written.lv == read.lv
        && read.ly0 < written.ly0.wrapping_add(written.nly)
        && written.ly0 < read.ly0.wrapping_add(read.nly)
        && (read.cls != written.cls
            || (read.fmt != 0 && written.fmt != 0 && read.fmt != written.fmt))
}

/// Records into `out_idx` (at most `max_out`) the indices of the read-only bindings that alias a written binding on an
/// overlapping subresource through another numeric class or view format; how many.
///
/// # Safety
/// `b` points to `n` bindings, `out_idx` to room for `max_out` indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_csa_find(
    b: *const PnCsaBind,
    n: i32,
    out_idx: *mut i32,
    max_out: i32,
) -> i32 {
    // SAFETY: the caller's promise.
    let b = unsafe { items(b, n) };
    let mut out = 0;
    for (i, read) in b.iter().enumerate() {
        if out >= max_out {
            break;
        }
        if !read.rw && read.serial != 0 && b.iter().any(|w| aliases(read, w)) {
            // SAFETY: `out` is below `max_out`.
            unsafe { *out_idx.add(out as usize) = i as i32 };
            out += 1;
        }
    }
    out
}

fn is_used(mask: u32, slot: usize) -> bool {
    mask & 1u32.wrapping_shl(slot as u32) != 0
}

/// The scratch image that fits `want` and is not in `used_mask` (used in this dispatch already), -1 when there is none.
///
/// # Safety
/// `slots` points to `n` keys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_csa_slot_find(
    slots: *const PnCsaKey,
    n: i32,
    want: &PnCsaKey,
    used_mask: u32,
) -> i32 {
    let shape = |k: &PnCsaKey| (k.img_f, k.view_f, k.vt, k.w, k.h, k.layers);
    // SAFETY: the caller's promise.
    let slots = unsafe { items(slots, n) };
    let mut all = slots.iter().enumerate();
    all.position(|(i, k)| !is_used(used_mask, i) && k.valid && shape(k) == shape(want))
        .map_or(-1, |i| i as i32)
}

/// The slot for a new scratch image: an empty one, or the least recently used, not in `used_mask`; -1 when every slot is.
///
/// # Safety
/// `slots` points to `n` keys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_csa_slot_pick(
    slots: *const PnCsaKey,
    n: i32,
    used_mask: u32,
) -> i32 {
    // SAFETY: the caller's promise.
    let slots = unsafe { items(slots, n) };
    let free = slots
        .iter()
        .enumerate()
        .filter(|&(i, _)| !is_used(used_mask, i));
    // The first empty slot before any other; of equally old ones the first.
    free.min_by_key(|(_, k)| if k.valid { (1, k.last_use) } else { (0, 0) })
        .map_or(-1, |(i, _)| i as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const R32_UINT: u32 = 98;
    const R32_SFLOAT: u32 = 100;
    const B10G11R11: u32 = 122;
    const RGBA8_UNORM: u32 = 37;

    fn bind(serial: u64, fmt: u32, cls: u8, rw: bool) -> PnCsaBind {
        PnCsaBind {
            serial,
            fmt,
            cls,
            rw,
            lv: 0,
            ly0: 0,
            nly: 1,
        }
    }

    fn find_at_most(b: &[PnCsaBind], max: usize) -> Vec<i32> {
        let mut out = vec![-1; max];
        // SAFETY: both lengths are the slices' own.
        let n =
            unsafe { pn_tex_csa_find(b.as_ptr(), b.len() as i32, out.as_mut_ptr(), max as i32) };
        out.truncate(n as usize);
        out
    }

    fn find(b: &[PnCsaBind]) -> Vec<i32> {
        find_at_most(b, 8)
    }

    #[test]
    fn another_class_or_format_of_the_same_subresource_aliases() {
        // DOOM computedeferredcomposite_cs: an R32_UINT read and a float B10G11R11 write of one image, and another image.
        let doom = [
            bind(2, B10G11R11, 1, false),
            bind(2, B10G11R11, 0, true),
            bind(46, B10G11R11, 0, true),
        ];
        assert_eq!(find(&doom), [0]);
        let format = [bind(7, R32_SFLOAT, 0, false), bind(7, RGBA8_UNORM, 0, true)];
        assert_eq!(find(&format), [0]);
        let layers = [
            PnCsaBind {
                nly: 2,
                ..bind(9, R32_UINT, 1, false)
            },
            PnCsaBind {
                ly0: 1,
                ..bind(9, B10G11R11, 0, true)
            },
        ];
        assert_eq!(find(&layers), [0]);
    }

    #[test]
    fn what_does_not_alias() {
        let read = bind(7, B10G11R11, 1, false);
        let write = bind(7, B10G11R11, 0, true);
        assert_eq!(find(&[read, write]), [0]);
        let same = PnCsaBind { cls: 0, ..read };
        assert!(find(&[same, write]).is_empty(), "same format and class");
        let unknown = PnCsaBind { fmt: 0, ..same };
        assert!(find(&[unknown, write]).is_empty(), "no format known");
        let other = PnCsaBind {
            serial: 46,
            ..write
        };
        assert!(find(&[read, other]).is_empty(), "another image");
        assert!(find(&[read, PnCsaBind { lv: 1, ..write }]).is_empty());
        assert!(find(&[read, PnCsaBind { ly0: 1, ..write }]).is_empty());
        assert!(find(&[read, same]).is_empty(), "two reads");
        assert!(find(&[PnCsaBind { rw: true, ..read }, write]).is_empty());
        let none = [read, write].map(|b| PnCsaBind { serial: 0, ..b });
        assert!(find(&none).is_empty(), "serial 0");
    }

    #[test]
    fn at_most_max_out() {
        let read = bind(3, R32_UINT, 1, false);
        let b = [read, read, read, bind(3, B10G11R11, 0, true)];
        assert_eq!(find(&b), [0, 1, 2]);
        assert_eq!(find_at_most(&b, 2), [0, 1]);
    }

    const EMPTY: PnCsaKey = PnCsaKey {
        img_f: 0,
        view_f: 0,
        vt: 0,
        w: 0,
        h: 0,
        layers: 0,
        last_use: 0,
        valid: false,
    };

    fn key(w: u32, last_use: u64) -> PnCsaKey {
        PnCsaKey {
            img_f: B10G11R11,
            view_f: R32_UINT,
            vt: 1,
            w,
            h: 720,
            layers: 1,
            last_use,
            valid: true,
        }
    }

    fn slot(slots: &[PnCsaKey], want: &PnCsaKey, used: u32) -> i32 {
        // SAFETY: the length is the slice's own.
        unsafe { pn_tex_csa_slot_find(slots.as_ptr(), slots.len() as i32, want, used) }
    }

    fn pick(slots: &[PnCsaKey], used: u32) -> i32 {
        // SAFETY: as above.
        unsafe { pn_tex_csa_slot_pick(slots.as_ptr(), slots.len() as i32, used) }
    }

    #[test]
    fn two_bindings_of_one_shape_take_two_slots() {
        let mut slots = [EMPTY; PN_CSA_CACHE];
        let want = key(1280, 0);
        assert_eq!((slot(&slots, &want, 0), pick(&slots, 0)), (-1, 0));
        slots[0] = key(1280, 1);
        assert_eq!((slot(&slots, &want, 1), pick(&slots, 1)), (-1, 1));
        slots[1] = key(1280, 2);
        // The next dispatch finds both.
        assert_eq!((slot(&slots, &want, 0), slot(&slots, &want, 1)), (0, 1));
    }

    #[test]
    fn a_full_cache_gives_up_the_least_recently_used() {
        let mut slots = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| key(64 + i, u64::from(i) + 1));
        assert_eq!(pick(&slots, 0), 0);
        assert_eq!(pick(&slots, 1), 1, "slot 0 is used in this dispatch");
        assert_eq!(slot(&slots, &slots[2], 0xff), -1);
        assert_eq!(pick(&slots, 0xff), -1);
        slots[5].last_use = 1;
        assert_eq!(pick(&slots, 0), 0, "the first of two as old");
        slots[6].valid = false;
        assert_eq!(pick(&slots, 0), 6, "an empty one first");
    }

    #[test]
    fn a_cube_is_not_a_2d_array_of_six_layers() {
        let cube = PnCsaKey {
            vt: 3,
            layers: 6,
            ..key(256, 10)
        };
        let array = PnCsaKey { vt: 4, ..cube };
        let slots = [cube];
        assert_eq!((slot(&slots, &array, 0), slot(&slots, &cube, 0)), (-1, 0));
    }
}
