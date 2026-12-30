// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether a device can place guest memory: the whole sequence a guest pool goes through (map, unmap, placed map of the same memory,
//! and the same bytes seen through both), not just an extension bit. [`super::alias::pn_vkb_alias_works`] asks the same of
//! exported memory.

use super::segment::{Device, PnVkbSegDevice};
use super::vk::*;
use std::ffi::{c_char, c_void};
use std::ptr::{from_ref, null, null_mut};

const SIZE: u64 = 65536;
const FEATURE_NOT_PRESENT: i32 = -8;
const MEMORY_MAP_FAILED: i32 = -5;

/// Where it ended, and the driver's result there.
type Step = (&'static str, i32);

/// What was made meanwhile.
#[derive(Default)]
struct Made {
    buffer: u64,
    memory: u64,
    mapped: bool,
    placed: bool,
}

impl Device<'_> {
    /// The memory, mapped where the driver likes, as words: its first and its last.
    fn ends(&self, made: &mut Made, size: u64, step: &'static str) -> Result<[*mut u32; 2], Step> {
        let at = self.map(made.memory).map_err(|r| (step, r))?;
        made.mapped = !at.is_null();
        if at.is_null() {
            return Err((step, 0));
        }
        Ok(ends(at, size))
    }

    fn remaps(&self, align: usize, made: &mut Made) -> Result<Step, Step> {
        let kind = self.at.guest_type;
        let (Some(map), Some(unmap)) = (self.vk.map_placed, self.vk.unmap_placed) else {
            return Err(("entry points", FEATURE_NOT_PRESENT));
        };
        if kind == u32::MAX {
            return Err(("entry points", FEATURE_NOT_PRESENT));
        }
        let buffer = self.buffer(SIZE, null(), self.guest_usage());
        made.buffer = buffer.map_err(|r| ("create buffer", r))?;
        let wanted = self.requirements(made.buffer);
        if wanted.types >> kind & 1 == 0 {
            return Err(("memory type", FEATURE_NOT_PRESENT));
        }
        let addresses = AllocateFlags::addresses();
        let next = from_ref(&addresses).cast();
        let next = if self.at.addresses { next } else { null() };
        let memory = self.allocate(wanted.size, kind, next);
        made.memory = memory.map_err(|r| ("allocate", r))?;
        self.bind(made.buffer, made.memory)
            .map_err(|r| ("bind buffer", r))?;
        let [first, last] = self.ends(made, wanted.size, "initial map")?;
        // SAFETY: mapped memory of that size; the driver sees the writes.
        unsafe {
            first.write_volatile(0x5eed_1234);
            last.write_volatile(0xc0ff_ee00);
        }
        self.unmap(made.memory);
        made.mapped = false;
        let align = align.max(4096);
        let reserved = wanted.size as usize + align;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        // SAFETY: new address space. It is never unmapped: a refused map can have taken it away and the driver's unmap does, and
        // another thread's map may lie there by now. What is left is address space only.
        let at = unsafe { libc::mmap(null_mut(), reserved, libc::PROT_NONE, flags, -1, 0) };
        if at == libc::MAP_FAILED {
            return Err(("reserve address", MEMORY_MAP_FAILED));
        }
        let at = at.addr().next_multiple_of(align);
        let place = MapPlaced::new(at as u64);
        let mut info = MapInfo::new(MAP_PLACED, made.memory, 0, WHOLE_SIZE);
        info.next = from_ref(&place).cast();
        let mut landed = null_mut();
        // SAFETY: memory that is not mapped, and the range reserved above.
        let r = unsafe { map(self.at.device, &info, &mut landed) };
        if r != 0 {
            return Err(("placed remap", r));
        }
        (made.mapped, made.placed) = (true, true);
        if landed.addr() != at {
            return Err(("exact address", 0));
        }
        let [first, last] = ends(landed, wanted.size);
        // SAFETY: mapped memory of that size.
        unsafe {
            if first.read_volatile() != 0x5eed_1234 || last.read_volatile() != 0xc0ff_ee00 {
                return Err(("preserved bytes", 0));
            }
            first.write_volatile(0xc0ff_ee00);
            last.write_volatile(0x5eed_1234);
            let r = unmap(self.at.device, &UnmapInfo::new(0, made.memory));
            if r != 0 {
                return Err(("placed unmap", r));
            }
        }
        (made.mapped, made.placed) = (false, false);
        let [first, last] = self.ends(made, wanted.size, "readback map")?;
        // SAFETY: mapped memory of that size.
        let bytes = unsafe { [first.read_volatile(), last.read_volatile()] };
        if bytes == [0xc0ff_ee00, 0x5eed_1234] {
            Ok(("readback bytes", 0))
        } else {
            Err(("readback bytes", 0))
        }
    }
}

fn ends(at: *mut c_void, size: u64) -> [*mut u32; 2] {
    let first = at.cast::<u32>();
    [first, first.wrapping_add(size as usize / 4 - 1)]
}

/// Whether guest memory can be placed on this device, whose `guest_type` is the type it would have. `align`: the driver's smallest
/// alignment of a placed map. `why`: the answer in words, up to `cap` bytes.
///
/// # Safety
/// `dev` is null or a device whose functions are the ones they are named after; `why` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_placed_works(
    dev: *const PnVkbSegDevice,
    align: usize,
    why: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: as documented.
    let dev = unsafe { Device::new(dev) };
    let mut made = Made::default();
    let ended = match &dev {
        Some(dev) => dev.remaps(align, &mut made),
        None => Err(("entry points", FEATURE_NOT_PRESENT)),
    };
    if let Some(dev) = &dev {
        if made.placed {
            // SAFETY: the placed map made above.
            dev.vk
                .unmap_placed
                .map(|unmap| unsafe { unmap(dev.at.device, &UnmapInfo::new(0, made.memory)) });
        } else if made.mapped {
            dev.unmap(made.memory);
        }
        dev.destroy(made.buffer, made.memory);
    }
    let (Ok((step, r)) | Err((step, r))) = ended;
    let word = if ended.is_ok() { "passed" } else { "failed" };
    let said = format!("{word} guest-buffer map/remap ({step}, {r})");
    let len = said.len().min(cap.saturating_sub(1));
    if cap > 0 {
        // SAFETY: `len` bytes and the zero after them fit.
        unsafe {
            why.copy_from_nonoverlapping(said.as_ptr().cast(), len);
            why.add(len).write(0);
        }
    }
    ended.is_ok()
}
