// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A placed segment as Vulkan has it: one buffer over the whole of one memory, mapped at the guest's own address. When and where,
//! what is copied and which pages are protected meanwhile, the caller decides (`vka_mem.c`). [`super::alias`] is the other way, for
//! drivers without placed maps.

use super::vk::*;
use crate::texture::PnVkbFn;
use rt_config::log::log;
use std::ffi::{c_int, c_void};
use std::ptr::{from_ref, null, null_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The Vulkan functions, as in the caller's table; the last five may be missing where nothing asks for them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbSegFns {
    pub proc_address: PnVkbFn,
    pub create_buffer: PnVkbFn,
    pub destroy_buffer: PnVkbFn,
    pub buffer_requirements: PnVkbFn,
    pub allocate_memory: PnVkbFn,
    pub free_memory: PnVkbFn,
    pub bind_buffer_memory: PnVkbFn,
    pub map_memory: PnVkbFn,
    pub unmap_memory: PnVkbFn,
    /// `vkMapMemory2`, `vkUnmapMemory2`: placed maps.
    pub map_placed: PnVkbFn,
    pub unmap_placed: PnVkbFn,
    pub buffer_address: PnVkbFn,
    /// `vkGetMemoryFdKHR`, `vkGetPhysicalDeviceExternalBufferProperties`: exported memory.
    pub memory_fd: PnVkbFn,
    pub external_buffer: PnVkbFn,
}

/// A device as guest memory needs it: the replay's, or one that is only being looked at.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbSegDevice {
    pub device: *mut c_void,
    pub physical: *mut c_void,
    /// `VkPhysicalDeviceMemoryProperties`
    pub memory: *const c_void,
    /// The memory type of guest memory, `UINT32_MAX` = none.
    pub guest_type: u32,
    /// Buffers have device addresses.
    pub addresses: bool,
    /// A placed map may cover a part of the memory (`memoryMapRangePlaced`), and leave its range reserved when it goes.
    pub placed_range: bool,
    pub unmap_reserve: bool,
    /// Exported memory comes from AHardwareBuffers ([`super::alias`]), made by these; null where there are none.
    pub hardware_buffers: bool,
    pub hardware_buffer: PnVkbHardwareBufferFns,
    pub fns: PnVkbSegFns,
}

/// `AHardwareBuffer_allocate`, `_release` and `_sendHandleToUnixSocket`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbHardwareBufferFns {
    pub allocate: Option<unsafe extern "C" fn(*const c_void, *mut *mut c_void) -> c_int>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub send_handle: Option<unsafe extern "C" fn(*const c_void, c_int) -> c_int>,
}

/// The uses of guest memory's buffers, but for device addresses: transfers both ways, texel, uniform, storage, index, vertex and
/// indirect buffers.
pub const PN_VKB_GUEST_USAGE: u32 = 0x1FF;

/// What became of a new segment's memory.
///
/// cbindgen:prefix-with-name
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnVkbSegMade {
    Made = 0,
    NoBuffer = 1,
    /// The buffer cannot lie in the guest's memory type.
    WrongType = 2,
    /// The driver wants more bytes than the range has, and could only map all of them.
    TooLarge = 3,
    NoMemory = 4,
    /// There was memory, but the buffer could not be bound to it.
    NotBound = 5,
}

/// A buffer over the whole of its memory; and for a line about one that was not made, the `VkResult`, what the driver wants for the
/// buffer and the memory types it may lie in.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbSeg {
    pub buffer: u64,
    pub memory: u64,
    pub result: i32,
    pub wanted: u64,
    pub types: u32,
}

/// Segments' buffers with their memory that nobody has any more, the oldest first: a new segment of the same size takes one
/// ([`pn_vkb_seg_again`], [`super::alias::pn_vkb_alias_new`]). A driver takes 2 to 8 ms for a few MiB, on the thread of the game
/// that makes a pool, and games that end and make pools all the time ask for the same few sizes (DRAGON QUEST XI S: 16 s in
/// 2,048 segments).
static SPARES: Mutex<Vec<Spare>> = Mutex::new(Vec::new());

pub(super) struct Spare {
    len: u64,
    pub buffer: u64,
    pub memory: u64,
    /// Of memory with a file ([`super::alias`]), else -1.
    pub fd: c_int,
    /// Seen by a [`pn_vkb_seg_spares_age`].
    old: bool,
}

fn spares() -> MutexGuard<'static, Vec<Spare>> {
    SPARES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The spare of `len` bytes that came last. A device has files for all of its segments' memory or for none.
pub(super) fn take_spare(len: u64) -> Option<Spare> {
    let mut spares = spares();
    let at = spares.iter().rposition(|spare| spare.len == len)?;
    Some(spares.remove(at))
}

/// The device with its functions.
pub(super) struct Device<'a> {
    pub at: &'a PnVkbSegDevice,
    pub vk: SegVk,
}

impl<'a> Device<'a> {
    /// None when a function is missing that every device has.
    ///
    /// # Safety
    /// `at` is null or a device whose functions are the ones they are named after.
    pub unsafe fn new(at: *const PnVkbSegDevice) -> Option<Self> {
        // SAFETY: the caller's contract.
        unsafe {
            let at = at.as_ref()?;
            Some(Self {
                at,
                vk: SegVk::load(&at.fns)?,
            })
        }
    }

    pub fn buffer(&self, len: u64, next: *const c_void, usage: u32) -> Result<u64, i32> {
        let mut info = BufferInfo::new(len, 0);
        info.next = next;
        info.usage = usage;
        let mut made = 0;
        // SAFETY: the device's function; `next` is null or a structure that extends the info.
        match unsafe { (self.vk.create_buffer)(self.at.device, &info, null(), &mut made) } {
            0 => Ok(made),
            r => Err(r),
        }
    }

    /// The uses guest memory's buffers have.
    pub fn guest_usage(&self) -> u32 {
        BUFFER_ANY_USE | if self.at.addresses { BUFFER_ADDRESS } else { 0 }
    }

    pub fn requirements(&self, buffer: u64) -> Requirements {
        let mut wanted = Requirements::default();
        // SAFETY: a buffer of the device.
        unsafe { (self.vk.requirements)(self.at.device, buffer, &mut wanted) }
        wanted
    }

    pub fn allocate(&self, size: u64, memory_type: u32, next: *const c_void) -> Result<u64, i32> {
        let mut info = AllocateInfo::new(size, memory_type);
        info.next = next;
        let mut made = 0;
        // SAFETY: as `buffer`.
        match unsafe { (self.vk.allocate)(self.at.device, &info, null(), &mut made) } {
            0 => Ok(made),
            r => Err(r),
        }
    }

    pub fn bind(&self, buffer: u64, memory: u64) -> Result<(), i32> {
        // SAFETY: a buffer without memory, and memory made for it.
        match unsafe { (self.vk.bind_buffer)(self.at.device, buffer, memory, 0) } {
            0 => Ok(()),
            r => Err(r),
        }
    }

    /// The whole memory where the driver likes.
    pub fn map(&self, memory: u64) -> Result<*mut c_void, i32> {
        let mut at = null_mut();
        // SAFETY: memory the host can see, not mapped yet.
        match unsafe { (self.vk.map)(self.at.device, memory, 0, WHOLE_SIZE, 0, &mut at) } {
            0 => Ok(at),
            r => Err(r),
        }
    }

    pub fn unmap(&self, memory: u64) {
        // SAFETY: mapped by `map`.
        unsafe { (self.vk.unmap)(self.at.device, memory) }
    }

    pub fn destroy(&self, buffer: u64, memory: u64) {
        // SAFETY: the caller's own, which nothing uses any more.
        unsafe {
            if buffer != 0 {
                (self.vk.destroy_buffer)(self.at.device, buffer, null());
            }
            if memory != 0 {
                (self.vk.free)(self.at.device, memory, null());
            }
        }
    }

    /// The first memory type of `types` with all of `flags`.
    pub fn memory_type(&self, types: u32, flags: u32) -> Option<u32> {
        // SAFETY: the device's own table.
        let memory = unsafe { &*self.at.memory.cast::<MemoryTypes>() };
        let known = memory.types.iter().take(memory.count as usize);
        (0..)
            .zip(known)
            .find(|(i, kind)| types >> i & 1 != 0 && kind[0] & flags == flags)
            .map(|(i, _)| i)
    }

    fn segment(&self, len: u64, fits: bool, out: &mut PnVkbSeg) -> PnVkbSegMade {
        let failed = |out: &mut PnVkbSeg, result, why| {
            self.destroy(out.buffer, out.memory);
            (out.buffer, out.memory, out.result) = (0, 0, result);
            why
        };
        match self.buffer(len, null(), self.guest_usage()) {
            Ok(buffer) => out.buffer = buffer,
            Err(r) => return failed(out, r, PnVkbSegMade::NoBuffer),
        }
        let wanted = self.requirements(out.buffer);
        (out.wanted, out.types) = (wanted.size, wanted.types);
        let guest_type = self.at.guest_type;
        if guest_type >= 32 || wanted.types >> guest_type & 1 == 0 {
            return failed(out, 0, PnVkbSegMade::WrongType);
        }
        if fits && wanted.size > len && !self.at.placed_range {
            return failed(out, 0, PnVkbSegMade::TooLarge);
        }
        let addresses = AllocateFlags::addresses();
        let next = if self.at.addresses {
            from_ref(&addresses).cast()
        } else {
            null()
        };
        let mut memory = self.allocate(wanted.size, guest_type, next);
        if memory.is_err() && self.drop_kept() {
            memory = self.allocate(wanted.size, guest_type, next);
        }
        match memory {
            Ok(memory) => out.memory = memory,
            Err(r) => return failed(out, r, PnVkbSegMade::NoMemory),
        }
        match self.bind(out.buffer, out.memory) {
            Ok(()) => PnVkbSegMade::Made,
            Err(r) => failed(out, r, PnVkbSegMade::NotBound),
        }
    }

    /// Frees all that is kept for later segments; whether there was any.
    pub fn drop_kept(&self) -> bool {
        let spares = self.drop_spares(|_| true);
        self.age_blocks(true) || spares
    }

    /// Frees the spares `goes` is true for; whether there were any.
    fn drop_spares(&self, goes: impl Fn(&Spare) -> bool) -> bool {
        let mut all = spares();
        let gone: Vec<Spare>;
        (gone, *all) = std::mem::take(&mut *all).into_iter().partition(goes);
        drop(all);
        for spare in &gone {
            super::alias::close(spare.fd);
            self.destroy(spare.buffer, spare.memory);
        }
        !gone.is_empty()
    }

    /// Maps `[at, at + len)` to the memory, in up to `tries` tries: a map that lands elsewhere is taken away again.
    fn place(&self, memory: u64, at: u64, len: u64, tries: u32) -> Result<(), i32> {
        let mut last = 0;
        for _ in 0..tries {
            let place = MapPlaced::new(at);
            let ranged = self.at.placed_range;
            let mut info =
                MapInfo::new(MAP_PLACED, memory, 0, if ranged { len } else { WHOLE_SIZE });
            info.next = from_ref(&place).cast();
            let mut landed = null_mut();
            // SAFETY: memory that is not mapped; the caller has the range.
            last = match self.vk.map_placed {
                Some(map) => unsafe { map(self.at.device, &info, &mut landed) },
                None => EXTENSION_NOT_PRESENT,
            };
            if last == 0 && landed as u64 == at {
                return Ok(());
            }
            if last == 0 {
                self.unplace(memory);
            }
        }
        Err(last)
    }

    fn unplace(&self, memory: u64) {
        let info = UnmapInfo::new(u32::from(self.at.unmap_reserve), memory);
        if let Some(unmap) = self.vk.unmap_placed {
            // SAFETY: a placed map of the memory.
            unsafe { unmap(self.at.device, &info) };
        }
    }

    pub fn address(&self, buffer: u64) -> u64 {
        match self.vk.buffer_address {
            // SAFETY: a buffer made for addresses.
            Some(address) if self.at.addresses => unsafe {
                address(self.at.device, &AddressInfo::new(buffer))
            },
            _ => 0,
        }
    }

    fn sink(&self, len: u64) -> Result<u64, &'static str> {
        let buffer = self
            .buffer(len, null(), BUFFER_STORAGE | BUFFER_ADDRESS)
            .map_err(|_| "vkCreateBuffer failed")?;
        let wanted = self.requirements(buffer);
        let addresses = AllocateFlags::addresses();
        let memory = self
            .memory_type(wanted.types, MEMORY_DEVICE_LOCAL)
            .or_else(|| self.memory_type(wanted.types, 0))
            .and_then(|kind| {
                self.allocate(wanted.size, kind, from_ref(&addresses).cast())
                    .ok()
            });
        if memory.is_none_or(|memory| self.bind(buffer, memory).is_err()) {
            self.destroy(buffer, memory.unwrap_or(0));
            return Err("no memory");
        }
        Ok(self.address(buffer))
    }
}

/// Makes a buffer of `len` bytes over its own memory of the guest's type. `fits`: the memory will be mapped over exactly those
/// bytes. `out` holds what was made, or why it was not.
///
/// # Safety
/// `dev` is a device as its type says, and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_new(
    dev: *const PnVkbSegDevice,
    len: u64,
    fits: bool,
    out: *mut PnVkbSeg,
) -> PnVkbSegMade {
    // SAFETY: as documented.
    unsafe {
        *out = PnVkbSeg::default();
        match Device::new(dev) {
            Some(dev) => dev.segment(len, fits, &mut *out),
            None => PnVkbSegMade::NoBuffer,
        }
    }
}

/// As [`pn_vkb_seg_new`] for a placed segment, where one of the same size may be left ([`pn_vkb_seg_spare`]). Its memory still
/// holds the bytes it had.
///
/// # Safety
/// As [`pn_vkb_seg_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_again(
    dev: *const PnVkbSegDevice,
    len: u64,
    out: *mut PnVkbSeg,
) -> PnVkbSegMade {
    match take_spare(len) {
        Some(spare) => {
            // SAFETY: as documented.
            unsafe {
                *out = PnVkbSeg {
                    buffer: spare.buffer,
                    memory: spare.memory,
                    ..PnVkbSeg::default()
                }
            };
            PnVkbSegMade::Made
        }
        // SAFETY: as documented.
        None => unsafe { pn_vkb_seg_new(dev, len, true, out) },
    }
}

/// As [`pn_vkb_seg_free`], but the segment, of `len` bytes, is kept for the next of that size, as long as all that is kept has at
/// most `most` bytes. Memory with a file is only kept with it ([`super::alias::pn_vkb_alias_placed`]).
///
/// # Safety
/// As [`pn_vkb_seg_free`]; the memory is not mapped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_spare(
    dev: *const PnVkbSegDevice,
    buffer: u64,
    memory: u64,
    len: u64,
    alias: bool,
    most: u64,
) {
    // SAFETY: as documented.
    if unsafe { Device::new(dev) }.is_some_and(|dev| dev.end_piece(buffer, most > 0)) {
        return;
    }
    let fd = super::alias::take_file(memory);
    let mut gone = vec![Spare {
        len,
        buffer,
        memory,
        fd,
        old: false,
    }];
    if len <= most && (fd >= 0 || !alias) {
        let mut spares = spares();
        spares.append(&mut gone);
        let mut kept: u64 = spares.iter().map(|spare| spare.len).sum();
        while kept > most {
            kept -= spares[0].len;
            gone.push(spares.remove(0));
        }
    }
    for spare in gone {
        super::alias::close(spare.fd);
        // SAFETY: as documented, now or when it came.
        unsafe { pn_vkb_seg_free(dev, spare.buffer, spare.memory) };
    }
}

/// Frees what [`pn_vkb_seg_spare`] kept and nobody took since the last call but one, or all of it.
///
/// # Safety
/// As [`pn_vkb_seg_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_spares_age(dev: *const PnVkbSegDevice, all: bool) {
    // SAFETY: as documented.
    if let Some(dev) = unsafe { Device::new(dev) } {
        dev.drop_spares(|spare| all || spare.old);
        dev.age_blocks(all);
        spares().iter_mut().for_each(|spare| spare.old = true);
    }
}

/// Destroys a segment's buffer and frees its memory; 0 = there is none.
///
/// # Safety
/// As [`pn_vkb_seg_new`]; the GPU is done with both, and no placed map is left.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_free(dev: *const PnVkbSegDevice, buffer: u64, memory: u64) {
    // SAFETY: as documented.
    if let Some(dev) = unsafe { Device::new(dev) } {
        if dev.end_piece(buffer, false) {
            return;
        }
        super::alias::close(super::alias::take_file(memory));
        dev.destroy(buffer, memory);
    }
}

/// The memory mapped where the driver likes, null when it cannot be.
///
/// # Safety
/// As [`pn_vkb_seg_new`]; the memory is not mapped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_map(dev: *const PnVkbSegDevice, memory: u64) -> *mut c_void {
    // SAFETY: as documented.
    unsafe { Device::new(dev) }
        .and_then(|dev| dev.map(memory).ok())
        .unwrap_or(null_mut())
}

/// Ends [`pn_vkb_seg_map`].
///
/// # Safety
/// As [`pn_vkb_seg_new`]; the memory is mapped by that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_unmap(dev: *const PnVkbSegDevice, memory: u64) {
    // SAFETY: as documented.
    if let Some(dev) = unsafe { Device::new(dev) } {
        dev.unmap(memory);
    }
}

/// Maps the memory over `[at, at + len)`, in up to `tries` tries. false: it is not mapped, and what the range had may be gone;
/// `*result` is the last `VkResult`, 0 where the map landed somewhere else.
///
/// # Safety
/// As [`pn_vkb_seg_new`]; the memory is not mapped, nobody else changes the range's maps meanwhile, and `result` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_place(
    dev: *const PnVkbSegDevice,
    memory: u64,
    at: u64,
    len: u64,
    tries: u32,
    result: *mut i32,
) -> bool {
    // SAFETY: as documented.
    unsafe {
        let placed = Device::new(dev).map_or(Err(EXTENSION_NOT_PRESENT), |dev| {
            dev.place(memory, at, len, tries)
        });
        *result = placed.err().unwrap_or(0);
        placed.is_ok()
    }
}

/// Ends a placed map; the bytes stay in the memory.
///
/// # Safety
/// As [`pn_vkb_seg_new`]; the memory is placed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_unplace(dev: *const PnVkbSegDevice, memory: u64) {
    // SAFETY: as documented.
    if let Some(dev) = unsafe { Device::new(dev) } {
        dev.unplace(memory);
    }
}

/// The buffer's device address, 0 on a device without them.
///
/// # Safety
/// As [`pn_vkb_seg_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_address(dev: *const PnVkbSegDevice, buffer: u64) -> u64 {
    // SAFETY: as documented.
    unsafe { Device::new(dev) }.map_or(0, |dev| dev.address(buffer))
}

/// The device address of a storage buffer of `len` bytes that lives as long as the process, for raw global memory's accesses
/// outside every pool; 0 when it cannot be made (logged).
///
/// # Safety
/// As [`pn_vkb_seg_new`], on a device with addresses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_seg_sink(dev: *const PnVkbSegDevice, len: u64) -> u64 {
    // SAFETY: as documented.
    let made = unsafe { Device::new(dev) }.map_or(Err("no device"), |dev| dev.sink(len));
    made.unwrap_or_else(|why| {
        log(format_args!("[RED] vk: raw global memory sink: {why}"));
        0
    })
}
