// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Descriptor writes copied into a call of the command encoder (`vka_enc.c`), so that the caller may reuse its memory at once:
//! the writes, then the array each one names.

use std::ffi::c_void;
use std::ptr::null;

/// `VkWriteDescriptorSet`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Write {
    s_type: i32,
    next: *const c_void,
    set: u64,
    binding: u32,
    element: u32,
    count: u32,
    kind: i32,
    images: *const c_void,
    buffers: *const c_void,
    texel_views: *const c_void,
}
const _: () = assert!(size_of::<Write>() == 64);

/// The array a write's type reads: in which of its three pointers it is, and the words of an item
/// (`VkDescriptorImageInfo`, `VkDescriptorBufferInfo`, `VkBufferView`).
enum Names {
    Images,
    Buffers,
    TexelViews,
}

impl Write {
    fn names(&self) -> (Names, *const c_void, usize) {
        let count = self.count as usize;
        match self.kind {
            // samplers, sampled and storage images, input attachments
            0..=3 | 10 => (Names::Images, self.images, 3 * count),
            4 | 5 => (Names::TexelViews, self.texel_views, count),
            _ => (Names::Buffers, self.buffers, 3 * count),
        }
    }
}

/// # Safety
/// `n` writes at `writes`.
unsafe fn writes<'a>(writes: *const c_void, n: u32) -> &'a [Write] {
    if n == 0 {
        return &[];
    }
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(writes.cast(), n as usize) }
}

/// The bytes a copy of `n` writes takes, with their arrays. `SIZE_MAX`: one has a `pNext` chain or no array, and is not copied.
///
/// # Safety
/// `n` `VkWriteDescriptorSet` at `w`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_writes_size(w: *const c_void, n: u32) -> usize {
    // SAFETY: the caller's contract.
    let w = unsafe { writes(w, n) };
    let mut words = 8 * w.len();
    for w in w {
        let (_, items, size) = w.names();
        if !w.next.is_null() || items.is_null() {
            return usize::MAX;
        }
        words += size;
    }
    8 * words
}

/// Copies `n` writes and their arrays to `to`; the copies name the copied arrays.
///
/// # Safety
/// `n` `VkWriteDescriptorSet` at `w`, and [`pn_vkb_writes_size`] bytes at `to`, aligned to 8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_writes_copy(to: *mut c_void, w: *const c_void, n: u32) {
    // SAFETY: the caller's contract.
    let w = unsafe { writes(w, n) };
    let to = to.cast::<Write>();
    // SAFETY: the arrays follow the writes.
    let mut at = unsafe { to.add(w.len()) }.cast::<u64>();
    for (i, w) in w.iter().enumerate() {
        let (names, items, size) = w.names();
        let mut copy = Write {
            images: null(),
            buffers: null(),
            texel_views: null(),
            ..*w
        };
        *match names {
            Names::Images => &mut copy.images,
            Names::Buffers => &mut copy.buffers,
            Names::TexelViews => &mut copy.texel_views,
        } = at.cast();
        // SAFETY: room for each, as counted.
        unsafe {
            at.copy_from_nonoverlapping(items.cast(), size);
            to.add(i).write(copy);
            at = at.add(size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(kind: i32, count: u32, items: &[u64]) -> Write {
        let items = items.as_ptr().cast();
        Write {
            s_type: 35,
            next: null(),
            set: 77,
            binding: kind as u32,
            element: 0,
            count,
            kind,
            // (each names something: only the one of its type may be read)
            images: items,
            buffers: items,
            texel_views: items,
        }
    }

    #[test]
    fn a_copy_stands_alone() {
        let mut items: [Vec<u64>; 3] = [vec![1, 2, 3, 4, 5, 6], vec![7, 8], vec![9, 10, 11]];
        let ws = [
            write(1, 2, &items[0]),
            write(4, 2, &items[1]),
            write(6, 1, &items[2]),
        ];
        // SAFETY: three writes.
        let size = unsafe { pn_vkb_writes_size(ws.as_ptr().cast(), 3) };
        assert_eq!(size, 3 * 64 + 8 * (6 + 2 + 3));
        let mut to = vec![u64::MAX; size / 8 + 1];
        // SAFETY: room as asked for.
        unsafe { pn_vkb_writes_copy(to.as_mut_ptr().cast(), ws.as_ptr().cast(), 3) };
        assert_eq!(to[size / 8], u64::MAX);
        items.iter_mut().for_each(|i| i.fill(0));
        // SAFETY: the copies.
        let copies = unsafe { std::slice::from_raw_parts(to.as_ptr().cast::<Write>(), 3) };
        let read = |p: *const c_void, n| {
            assert!(to.as_ptr_range().contains(&p.cast()));
            // SAFETY: inside the copy.
            unsafe { std::slice::from_raw_parts(p.cast::<u64>(), n) }
        };
        assert_eq!(read(copies[0].images, 6), [1, 2, 3, 4, 5, 6]);
        assert_eq!(read(copies[1].texel_views, 2), [7, 8]);
        assert_eq!(read(copies[2].buffers, 3), [9, 10, 11]);
        assert!(copies[0].buffers.is_null() && copies[1].images.is_null());
        assert_eq!(
            (copies[1].set, copies[1].binding, copies[1].count),
            (77, 4, 2)
        );
    }

    #[test]
    fn what_is_not_copied_is_said() {
        let items = [1; 3];
        let mut w = write(6, 1, &items);
        // SAFETY: one write, or none.
        let size = |w: &Write, n| unsafe { pn_vkb_writes_size(std::ptr::from_ref(w).cast(), n) };
        assert_eq!((size(&w, 1), size(&w, 0)), (64 + 24, 0));
        w.next = items.as_ptr().cast();
        assert_eq!(size(&w, 1), usize::MAX);
        w.next = null();
        w.buffers = null();
        assert_eq!(size(&w, 1), usize::MAX);
    }
}
