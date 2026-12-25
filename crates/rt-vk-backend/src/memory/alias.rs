// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Exported memory: Vulkan memory as a file the host maps over the guest's pages itself, for drivers without placed maps. An
//! `OPAQUE_FD` does not promise that it can be mapped, so nothing here is used before the device at hand passed [`Device::sees`];
//! the driver's own map stays, and lies elsewhere. A driver that cannot export its memory (Mali's system driver) imports an
//! AHardwareBuffer's instead (`DM_VK_AHB_ALIAS`), whose dmabuf is mapped the same way: at the guest's pages, and once here in the
//! place of the driver's map.

use super::segment::*;
use super::vk::*;
use crate::texture::PnVkbFn;
use rt_config::log::log;
use rt_memory::small_blocks::{Gone, SmallBlocks};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Error;
use std::mem::transmute;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The files of placed memory large enough to be used again ([`pn_vkb_alias_placed`]), by memory. There is no way to have the file
/// of an imported AHardwareBuffer once more.
static FILES: Mutex<Vec<(u64, c_int)>> = Mutex::new(Vec::new());
/// The least memory whose file stays open: a game may have thousands of small pools, and files are few.
const KEEP_FILE: u64 = 1 << 20;

/// The file kept for this memory, the caller's now; -1 = none.
pub(super) fn take_file(memory: u64) -> c_int {
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    let at = files.iter().position(|file| file.0 == memory);
    at.map_or(-1, |at| files.swap_remove(at).1)
}

pub(super) fn close(fd: c_int) {
    if fd >= 0 {
        // SAFETY: a file from `take_file`, nobody else's.
        unsafe { libc::close(fd) };
    }
}

/// The blocks small pools have pieces of. Only for AHardwareBuffers: other memory is made much faster.
static BLOCKS: Mutex<SmallBlocks> = Mutex::new(SmallBlocks::new());
/// The GPU and the CPU saw each other's writes in a piece ([`pn_vkb_alias_gpu_works`]).
static PIECES_WORK: AtomicBool = AtomicBool::new(false);
/// A piece is at most this part of its block; a larger pool has memory of its own.
const PIECES: u64 = 8;

fn blocks() -> MutexGuard<'static, SmallBlocks> {
    BLOCKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The probes' memory, and its words.
const LEN: usize = 65536;
const WORDS: usize = LEN / 4;

/// Memory with a file.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbAlias {
    pub buffer: u64,
    pub memory: u64,
    /// All of it mapped where the driver likes, or by the host (`own`: that many bytes), for an AHardwareBuffer's.
    pub mapped: *mut c_void,
    pub own: usize,
    /// -1 = none.
    pub fd: c_int,
    /// Where it starts in the file.
    pub offset: u64,
    /// The memory and the file are a block's, and only the buffer is its own.
    pub piece: bool,
}

impl PnVkbAlias {
    const NONE: Self = Self {
        buffer: 0,
        memory: 0,
        mapped: null_mut(),
        own: 0,
        fd: -1,
        offset: 0,
        piece: false,
    };

    fn close(&mut self) {
        if self.fd >= 0 && !self.piece {
            // SAFETY: its own.
            unsafe { libc::close(self.fd) };
        }
        self.fd = -1;
    }

    /// Takes the host's own map away.
    fn unmap_own(&mut self) {
        if self.own != 0 {
            // SAFETY: its own.
            unsafe { libc::munmap(self.mapped, self.own) };
            (self.mapped, self.own) = (null_mut(), 0);
        }
    }
}

/// A file's bytes, mapped here; unmapped at the end.
struct Mapped(*mut c_void);

impl Mapped {
    /// The file from `offset` on. `at`: over this address.
    fn new(fd: c_int, offset: u64, at: *mut c_void) -> Result<Self, Error> {
        let flags = libc::MAP_SHARED | if at.is_null() { 0 } else { libc::MAP_FIXED };
        // SAFETY: a new map, or one over a range the caller reserved.
        let to = unsafe {
            libc::mmap(
                at,
                LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                flags,
                fd,
                offset as _,
            )
        };
        if to == libc::MAP_FAILED {
            Err(Error::last_os_error())
        } else {
            Ok(Self(to))
        }
    }

    fn words(&self) -> Words {
        Words(self.0.cast())
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: its own.
        unsafe { libc::munmap(self.0, LEN) };
    }
}

/// `WORDS` words somebody else writes, too.
#[derive(Clone, Copy)]
struct Words(*mut u32);

impl Words {
    fn fill(self, value: impl Fn(u32) -> u32) {
        // SAFETY: `LEN` mapped bytes.
        (0..WORDS).for_each(|i| unsafe { self.0.add(i).write_volatile(value(i as u32)) });
    }

    /// How many are as they should be.
    fn count(self, value: impl Fn(u32) -> u32) -> usize {
        // SAFETY: as `fill`.
        let right = |i: &usize| unsafe { self.0.add(*i).read_volatile() } == value(*i as u32);
        (0..WORDS).filter(right).count()
    }

    fn are(self, value: impl Fn(u32) -> u32) -> bool {
        self.count(value) == WORDS
    }
}

/// An AHardwareBuffer until its end here: Vulkan memory imported from it holds its own reference.
struct HardwareBuffer<'a>(*mut c_void, &'a PnVkbHardwareBufferFns);

impl Drop for HardwareBuffer<'_> {
    fn drop(&mut self) {
        if let Some(release) = self.1.release {
            // SAFETY: made by `allocate`.
            unsafe { release(self.0) }
        }
    }
}

impl HardwareBuffer<'_> {
    /// Its memory's dmabuf, a file of the caller's own: not always the handle's first ([`rt_memory::strategy`]).
    fn file(&self, len: usize) -> Option<c_int> {
        #[repr(C)]
        struct NativeHandle {
            version: c_int,
            files: c_int,
            ints: c_int,
        }
        type Of = unsafe extern "C" fn(*const c_void) -> *const NativeHandle;
        static HANDLE_OF: OnceLock<Option<Of>> = OnceLock::new();
        let handle_of = HANDLE_OF.get_or_init(|| {
            // SAFETY: the system's own library, only if it is there already.
            unsafe {
                let flags = libc::RTLD_NOW | libc::RTLD_NOLOAD;
                let lib = libc::dlopen(c"libnativewindow.so".as_ptr(), flags);
                if lib.is_null() {
                    return None;
                }
                let of = libc::dlsym(lib, c"AHardwareBuffer_getNativeHandle".as_ptr());
                transmute::<*mut c_void, Option<Of>>(of)
            }
        });
        if let Some(of) = handle_of {
            // SAFETY: a live buffer; its files follow the three numbers.
            unsafe {
                if let Some(handle) = of(self.0).as_ref().filter(|h| h.files > 0) {
                    let files = from_ref(handle).add(1).cast::<c_int>();
                    let files = std::slice::from_raw_parts(files, handle.files as usize);
                    let fd = libc::fcntl(files[pick(files, len)], libc::F_DUPFD_CLOEXEC, 0);
                    return (fd >= 0).then_some(fd);
                }
            }
        }
        self.sent(len)
    }

    /// The public way: the handle's files come through a socket.
    fn sent(&self, len: usize) -> Option<c_int> {
        let (to, from) = UnixStream::pair().ok()?;
        // SAFETY: a live buffer and an open socket.
        if unsafe { (self.1.send_handle?)(self.0, to.as_raw_fd()) } != 0 {
            return None;
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = libc::MSG_CMSG_CLOEXEC;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = 0;
        let (mut data, mut control) = ([0u8; 1024], [0u64; 32]);
        let mut io = libc::iovec {
            iov_base: data.as_mut_ptr().cast(),
            iov_len: data.len(),
        };
        let mut files = Vec::new();
        // SAFETY: the message's buffers live as long as it does, and its control part is read as the system lays it out.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            (message.msg_iov, message.msg_iovlen) = (&mut io, 1);
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = size_of_val(&control) as _;
            if libc::recvmsg(from.as_raw_fd(), &mut message, flags) <= 0 {
                return None;
            }
            let mut part = libc::CMSG_FIRSTHDR(&message);
            #[allow(clippy::unnecessary_cast)] // the length is a u32 on macOS
            while let Some(head) = part.as_ref() {
                if (head.cmsg_level, head.cmsg_type) == (libc::SOL_SOCKET, libc::SCM_RIGHTS) {
                    let bytes = head.cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                    let first = libc::CMSG_DATA(part).cast::<c_int>();
                    files.extend((0..bytes / 4).map(|i| first.add(i).read_unaligned()));
                }
                part = libc::CMSG_NXTHDR(&message, part);
            }
        }
        let keep = (!files.is_empty()).then(|| files.swap_remove(pick(&files, len)));
        // SAFETY: the others came with it, and are nobody else's.
        files.iter().for_each(|&fd| unsafe {
            libc::close(fd);
        });
        keep
    }
}

fn pick(files: &[c_int], len: usize) -> usize {
    // SAFETY: open files.
    let at =
        unsafe { rt_memory::pn_mem_ahb_fd_pick(files.as_ptr(), files.len() as c_int, len as u64) };
    at as usize
}

impl Device<'_> {
    fn function(&self, name: &CStr) -> PnVkbFn {
        // SAFETY: the device's own function.
        unsafe { self.vk.proc_address?(self.at.device, name.as_ptr()) }
    }

    fn exported(&self, len: u64, out: &mut PnVkbAlias) -> Result<(), i32> {
        let (Some(memory_fd), Some(external)) = (self.vk.memory_fd, self.vk.external_buffer) else {
            return Err(EXTENSION_NOT_PRESENT);
        };
        let usage = self.guest_usage();
        let asked = ExternalBufferInfo::new(0, usage, HANDLE_OPAQUE_FD);
        let mut can = ExternalBufferProperties::new([0; 3]);
        // SAFETY: a query of the physical device.
        unsafe { external(self.at.physical, &asked, &mut can) };
        if can.features[0] & FEATURE_EXPORTABLE == 0 {
            return Err(FEATURE_NOT_PRESENT);
        }
        let exported = ExternalBuffer::new(HANDLE_OPAQUE_FD);
        out.buffer = self.buffer(len, from_ref(&exported).cast(), usage)?;
        let wanted = self.requirements(out.buffer);
        let seen = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        // The last cached one, else the first
        let kind = (0..32)
            .rev()
            .find(|i| {
                self.memory_type(wanted.types & 1 << i, seen | MEMORY_HOST_CACHED)
                    .is_some()
            })
            .or_else(|| self.memory_type(wanted.types, seen))
            .ok_or(FEATURE_NOT_PRESENT)?;
        let addresses = AllocateFlags::addresses();
        let mut own = Dedicated::new(0, out.buffer);
        own.next = self.next_if_addressed(&addresses);
        let mut export = ExportMemory::new(HANDLE_OPAQUE_FD);
        export.next = from_ref(&own).cast();
        out.memory = self.allocate(wanted.size, kind, from_ref(&export).cast())?;
        self.bind(out.buffer, out.memory)?;
        out.mapped = self.map(out.memory)?;
        let file = MemoryFdInfo::new(out.memory, HANDLE_OPAQUE_FD);
        // SAFETY: memory made to be exported.
        match unsafe { memory_fd(self.at.device, &file, &mut out.fd) } {
            0 => Ok(()),
            r => {
                out.fd = -1;
                Err(r)
            }
        }
    }

    fn next_if_addressed(&self, addresses: &AllocateFlags) -> *const c_void {
        if self.at.addresses {
            from_ref(addresses).cast()
        } else {
            null()
        }
    }

    /// A new AHardwareBuffer of `len` bytes, and what the driver says of it.
    fn hardware(&self, len: u64) -> Result<(HardwareBuffer<'_>, HardwareBufferProperties), i32> {
        let fns = &self.at.hardware_buffer;
        let name = c"vkGetAndroidHardwareBufferPropertiesANDROID";
        // SAFETY: the function's own type.
        let properties = unsafe {
            transmute::<PnVkbFn, Option<HardwareBufferPropertiesOf>>(self.function(name))
        };
        let (Some(properties), Some(allocate)) = (properties, fns.allocate) else {
            return Err(FEATURE_NOT_PRESENT);
        };
        let width = u32::try_from(len)
            .ok()
            .filter(|&n| n != 0)
            .ok_or(FEATURE_NOT_PRESENT)?;
        let desc = HardwareBufferDesc::blob(width);
        let mut made = null_mut();
        // SAFETY: Android's own function and its structure.
        if unsafe { allocate(from_ref(&desc).cast(), &mut made) } != 0 || made.is_null() {
            return Err(OUT_OF_DEVICE_MEMORY);
        }
        let hardware = HardwareBuffer(made, fns);
        let mut has = HardwareBufferProperties::new(0, 0);
        // SAFETY: a live buffer.
        match unsafe { properties(self.at.device, made, &mut has) } {
            0 => Ok((hardware, has)),
            r => Err(r),
        }
    }

    fn hardware_usable(&self, len: u64) -> Result<u64, i32> {
        let external = ExternalBuffer::new(HANDLE_HARDWARE_BUFFER);
        self.buffer(len, from_ref(&external).cast(), self.guest_usage())
    }

    fn imported(&self, len: u64, out: &mut PnVkbAlias) -> Result<(), i32> {
        let (hardware, has) = self.hardware(len)?;
        out.buffer = self.hardware_usable(len)?;
        let wanted = self.requirements(out.buffer);
        let types = has.types & wanted.types;
        if types == 0 || wanted.size > has.size {
            return Err(FEATURE_NOT_PRESENT);
        }
        let addresses = AllocateFlags::addresses();
        let mut own = Dedicated::new(0, out.buffer);
        own.next = self.next_if_addressed(&addresses);
        let mut import = ImportHardwareBuffer::new(hardware.0);
        import.next = from_ref(&own).cast();
        let first = types.trailing_zeros();
        out.memory = self.allocate(has.size, first, from_ref(&import).cast())?;
        self.bind(out.buffer, out.memory)?;
        out.fd = hardware.file(len as usize).ok_or(INVALID_EXTERNAL_HANDLE)?;
        self.map_file(len, out)
    }

    /// Whether the driver takes AHardwareBuffers for memory that several buffers share.
    fn shares(&self) -> bool {
        static ANSWER: OnceLock<bool> = OnceLock::new();
        *ANSWER.get_or_init(|| {
            let Some(external) = self.vk.external_buffer.filter(|_| self.at.hardware_buffers)
            else {
                return false;
            };
            let asked = ExternalBufferInfo::new(0, self.guest_usage(), HANDLE_HARDWARE_BUFFER);
            let mut can = ExternalBufferProperties::new([0; 3]);
            // SAFETY: a query of the physical device.
            unsafe { external(self.at.physical, &asked, &mut can) };
            can.features[0] & (FEATURE_DEDICATED_ONLY | FEATURE_IMPORTABLE) == FEATURE_IMPORTABLE
        })
    }

    /// A buffer of `len` bytes in a block of `block` bytes that others have pieces of, too. None: it has to have memory of its own.
    fn piece(&self, len: u64, block: u64) -> Option<PnVkbAlias> {
        if len > block / PIECES || !self.shares() {
            return None;
        }
        let mut out = PnVkbAlias {
            buffer: self.hardware_usable(len).ok()?,
            piece: true,
            ..PnVkbAlias::NONE
        };
        let made = self.piece_of(len, block, &mut out);
        if made.is_err() {
            self.end(&mut out);
        }
        made.ok().map(|()| out)
    }

    fn piece_of(&self, len: u64, block: u64, out: &mut PnVkbAlias) -> Result<(), i32> {
        let wanted = self.requirements(out.buffer);
        // SAFETY: a question about the system.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        let align = wanted.alignment.max(page).next_power_of_two();
        let size = wanted.size.max(len);
        let take = || blocks().take(out.buffer, size, align, wanted.types);
        let piece = match take() {
            Some(piece) => piece,
            None => {
                self.new_block(block, wanted.types)?;
                take().ok_or(FEATURE_NOT_PRESENT)?
            }
        };
        (out.memory, out.fd, out.offset) = (piece.memory, piece.file, piece.at);
        // SAFETY: a buffer without memory, and the part of the memory nobody else has.
        match unsafe { (self.vk.bind_buffer)(self.at.device, out.buffer, out.memory, out.offset) } {
            0 => self.map_file(len, out),
            r => Err(r),
        }
    }

    /// One more block, whose memory type is one of `types`.
    fn new_block(&self, len: u64, types: u32) -> Result<(), i32> {
        let (hardware, has) = self.hardware(len)?;
        let types = has.types & types;
        if types == 0 || has.size < len {
            return Err(FEATURE_NOT_PRESENT);
        }
        let kind = types.trailing_zeros();
        let addresses = AllocateFlags::addresses();
        let mut import = ImportHardwareBuffer::new(hardware.0);
        import.next = self.next_if_addressed(&addresses);
        let memory = self.allocate(has.size, kind, from_ref(&import).cast())?;
        let Some(file) = hardware.file(len as usize) else {
            self.destroy(0, memory);
            return Err(INVALID_EXTERNAL_HANDLE);
        };
        let (count, pieces, all, used) = {
            let mut blocks = blocks();
            blocks.add(memory, file, len, kind);
            blocks.stats()
        };
        if count.is_power_of_two() {
            log(format_args!(
                "[vk] small memory pools share {count} blocks, {:.1} MiB, of which {pieces} pools have {:.1} MiB",
                all as f64 / 1048576.0,
                used as f64 / 1048576.0
            ));
        }
        Ok(())
    }

    /// The buffer goes, and its piece of a block is free; false: it is no piece. `keep`: one empty block may stay.
    pub(super) fn end_piece(&self, buffer: u64, keep: bool) -> bool {
        // Out of the table first: once the buffer is destroyed the driver may give its handle to a new one, which has a piece of
        // its own. That one may lie over this buffer until it is destroyed: nothing uses this one any more.
        let Some(gone) = blocks().give(buffer, keep) else {
            return false;
        };
        self.destroy(buffer, 0);
        self.free_blocks(gone);
        true
    }

    fn free_blocks(&self, gone: impl IntoIterator<Item = Gone>) -> bool {
        let mut any = false;
        for block in gone {
            self.destroy(0, block.memory);
            close(block.file);
            any = true;
        }
        any
    }

    /// Frees empty blocks: all, or those that were empty at the last call. Whether there were any.
    pub(super) fn age_blocks(&self, all: bool) -> bool {
        let gone = blocks().age(all);
        self.free_blocks(gone)
    }

    /// A segment that has gone, mapped again ([`take_spare`]).
    fn spare(&self, len: u64) -> Option<PnVkbAlias> {
        let spare = take_spare(len)?;
        let mut out = PnVkbAlias {
            buffer: spare.buffer,
            memory: spare.memory,
            fd: spare.fd,
            ..PnVkbAlias::NONE
        };
        let mapped = if self.at.hardware_buffers {
            self.map_file(len, &mut out)
        } else {
            self.map(out.memory).map(|at| out.mapped = at)
        };
        if mapped.is_err() {
            self.end(&mut out);
        }
        mapped.ok().map(|()| out)
    }

    /// Maps an AHardwareBuffer's file in the place of the driver's map.
    fn map_file(&self, len: u64, out: &mut PnVkbAlias) -> Result<(), i32> {
        // SAFETY: a new map of the buffer's memory.
        let mapped = unsafe {
            let prot = libc::PROT_READ | libc::PROT_WRITE;
            libc::mmap(
                null_mut(),
                len as usize,
                prot,
                libc::MAP_SHARED,
                out.fd,
                out.offset as _,
            )
        };
        if mapped == libc::MAP_FAILED {
            return Err(MEMORY_MAP_FAILED);
        }
        (out.mapped, out.own) = (mapped, len as usize);
        Ok(())
    }

    fn alias(&self, len: u64) -> Result<PnVkbAlias, i32> {
        let mut out = PnVkbAlias::NONE;
        let made = if self.at.hardware_buffers {
            self.imported(len, &mut out)
        } else {
            self.exported(len, &mut out)
        };
        match made {
            Ok(()) => Ok(out),
            Err(r) => {
                self.end(&mut out);
                Err(r)
            }
        }
    }

    fn end(&self, alias: &mut PnVkbAlias) {
        alias.close();
        alias.unmap_own();
        if alias.piece {
            // (a piece that has got no place in a block is only a buffer)
            if !self.end_piece(alias.buffer, false) {
                self.destroy(alias.buffer, 0);
            }
            *alias = PnVkbAlias::NONE;
            return;
        }
        if !alias.mapped.is_null() {
            self.unmap(alias.memory);
        }
        self.destroy(alias.buffer, alias.memory);
        *alias = PnVkbAlias::NONE;
    }

    /// Whether the CPU has the same bytes through the driver's map and a map of the file over a range of its own, before and after
    /// a page of it was protected; and that in words.
    fn sees(&self) -> (bool, String) {
        let hardware = self.at.hardware_buffers;
        let mut alias = match self.alias(LEN as u64) {
            Ok(alias) => alias,
            Err(r) if hardware => return (false, format!("AHardwareBuffer import failed ({r})")),
            Err(r) => return (false, format!("export allocation failed ({r})")),
        };
        let errno = |e: Error| e.raw_os_error().unwrap_or(0);
        // SAFETY: a range nobody has, for the map over it.
        let range = unsafe {
            let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
            libc::mmap(null_mut(), LEN, libc::PROT_NONE, flags, -1, 0)
        };
        let answer = if range == libc::MAP_FAILED {
            let e = errno(Error::last_os_error());
            (false, format!("alias reservation failed (errno {e})"))
        } else {
            // (a map over it that fails can have taken the range away already, and another thread's may lie there: it is
            // not unmapped then)
            match Mapped::new(alias.fd, 0, range) {
                Ok(over) => {
                    let ok = both_ways(Words(alias.mapped.cast()), &over);
                    let how = if ok { "passed" } else { "failed" };
                    (ok, format!("{how} bidirectional fixed alias and mprotect"))
                }
                Err(e) => {
                    let what = if hardware {
                        "AHardwareBuffer"
                    } else {
                        "exported"
                    };
                    (false, format!("{what} fd mmap failed (errno {})", errno(e)))
                }
            }
        };
        self.end(&mut alias);
        answer
    }

    /// Whether the GPU's writes are seen through the host's map, and the CPU's through that map by the GPU; None when it could not
    /// be asked.
    fn gpu_sees(&self, family: u32, submit: PnVkbSubmit) -> Option<bool> {
        let probe = "exported alias GPU probe";
        match self.alias(LEN as u64) {
            Ok(alias) => self.gpu_sees_in(probe, alias, family, submit),
            Err(r) => {
                log(format_args!("[vk] {probe}: no allocation ({r})"));
                None
            }
        }
    }

    /// As [`Self::gpu_sees`] for a piece of a block that is not its first.
    fn gpu_sees_piece(&self, family: u32, submit: PnVkbSubmit) -> bool {
        let block = PIECES * LEN as u64;
        let Some(mut first) = self.piece(LEN as u64, block) else {
            log(format_args!(
                "[vk] small memory pools: the driver shares no block among them"
            ));
            return false;
        };
        let second = self
            .piece(LEN as u64, block)
            .filter(|piece| piece.offset != 0);
        let seen = second
            .and_then(|piece| self.gpu_sees_in("shared block GPU probe", piece, family, submit));
        self.end(&mut first);
        self.age_blocks(true);
        seen == Some(true)
    }

    fn gpu_sees_in(
        &self,
        probe: &str,
        mut alias: PnVkbAlias,
        family: u32,
        submit: PnVkbSubmit,
    ) -> Option<bool> {
        let seen = match Mapped::new(alias.fd, alias.offset, null_mut()) {
            Ok(over) => {
                let mut copy = (0, 0);
                let seen = self.gpu_run(&alias, over.words(), &mut copy, family, submit);
                self.destroy(copy.0, copy.1);
                seen
            }
            Err(e) => {
                let e = e.raw_os_error().unwrap_or(0);
                log(format_args!("[vk] {probe}: alias mmap failed (errno {e})"));
                self.end(&mut alias);
                return None;
            }
        };
        let answer = match seen {
            Err(r) => {
                log(format_args!("[vk] {probe}: failed ({r})"));
                None
            }
            Ok([WORDS, _, WORDS]) => {
                log(format_args!(
                    "[vk] {probe}: coherent both ways (the GPU's writes seen through the alias, the CPU's through the alias seen by the GPU; {WORDS} words)"
                ));
                Some(true)
            }
            Ok([gpu, driver, cpu]) => {
                log(format_args!(
                    "[RED] vk: {probe}: NOT coherent: the GPU's writes seen through the alias in {gpu} of {WORDS} words (through the driver's own map {driver}), the CPU's writes through the alias seen by the GPU in {cpu}"
                ));
                Some(false)
            }
        };
        self.end(&mut alias);
        answer
    }

    /// The GPU fills the memory; then the CPU writes through `over`, and the GPU copies that into `copy`, a buffer and memory the
    /// caller destroys. How many words were right: the GPU's through `over` and through the driver's map, and the CPU's in the copy.
    fn gpu_run(
        &self,
        alias: &PnVkbAlias,
        over: Words,
        copy: &mut (u64, u64),
        family: u32,
        submit: PnVkbSubmit,
    ) -> Result<[usize; 3], i32> {
        // SAFETY: the driver's own functions.
        let vk = unsafe { ProbeVk::load(|name| self.function(name)) }.ok_or(FEATURE_NOT_PRESENT)?;
        let device = self.at.device;
        let done = |r: i32| if r == 0 { Ok(()) } else { Err(r) };
        copy.0 = self.buffer(LEN as u64, null(), BUFFER_TRANSFER_DST)?;
        let wanted = self.requirements(copy.0);
        let kind = self
            .memory_type(wanted.types, MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT)
            .ok_or(FEATURE_NOT_PRESENT)?;
        copy.1 = self.allocate(wanted.size, kind, null())?;
        self.bind(copy.0, copy.1)?;
        let copied = Words(self.map(copy.1)?.cast());
        let (mut pool, mut cmd, mut fence) = (0, null_mut(), 0);
        // SAFETY: objects of the device, each made before it is used. The pool stays with its one command buffer.
        unsafe {
            let info = CommandPool::new(POOL_RESET_COMMAND_BUFFER, family);
            done((vk.create_pool)(device, &info, null(), &mut pool))?;
            let info = CommandBuffers::new(pool, 0, 1);
            done((vk.allocate_cmd)(device, &info, &mut cmd))?;
            let info = FenceInfo::new(0);
            done((vk.create_fence)(device, &info, null(), &mut fence))?;
        }
        let run = |record: &dyn Fn()| {
            // SAFETY: as above; the command buffer is not in use, for the fence was waited for.
            unsafe {
                (vk.reset_cmd)(cmd, 0);
                (vk.begin_cmd)(cmd, &BeginInfo::new(ONE_TIME_SUBMIT, null()));
                record();
                let seen = MemoryBarrier::new(ACCESS_TRANSFER_WRITE, ACCESS_HOST_READ);
                let (from, to) = (STAGE_TRANSFER, STAGE_HOST);
                (vk.barrier)(cmd, from, to, 0, 1, &seen, 0, null(), 0, null());
                (vk.end_cmd)(cmd);
                (vk.reset_fences)(device, 1, &fence);
                let info = SubmitInfo::new(0, null(), null(), 1, &cmd, 0, null());
                done(submit(from_ref(&info).cast(), fence))?;
                done((vk.wait_fences)(device, 1, &fence, 1, 2_000_000_000))
            }
        };
        let filled = |_: u32| 0xa5a5_a5a5;
        let written = |i: u32| i ^ 0x3c3c_5a5a;
        let both = || {
            over.fill(|_| 0);
            // SAFETY: a command buffer being recorded, here and below.
            run(&|| unsafe { (vk.fill)(cmd, alias.buffer, 0, LEN as u64, filled(0)) })?;
            let driver = Words(alias.mapped.cast());
            let gpu = [over.count(filled), driver.count(filled)];
            over.fill(written);
            copied.fill(|_| 0);
            let all = BufferCopy {
                from: 0,
                to: 0,
                size: LEN as u64,
            };
            run(&|| unsafe { (vk.copy)(cmd, alias.buffer, copy.0, 1, &all) })?;
            Ok([gpu[0], gpu[1], copied.count(written)])
        };
        let seen = both();
        // SAFETY: its own.
        unsafe { (vk.destroy_fence)(device, fence, null()) };
        seen
    }
}

fn both_ways(driver: Words, over: &Mapped) -> bool {
    let (first, second) = (|i: u32| i ^ 0x5eed_1234, |i: u32| i ^ 0xc0ff_ee00);
    driver.fill(first);
    if !over.words().are(first) {
        return false;
    }
    over.words().fill(second);
    // SAFETY: the map's second page.
    let kept = unsafe {
        let page = over.0.add(4096);
        libc::mprotect(page, 4096, libc::PROT_READ) == 0
            && libc::mprotect(page, 4096, libc::PROT_READ | libc::PROT_WRITE) == 0
    };
    kept && driver.are(second) && over.words().are(second)
}

/// Hands a `VkSubmitInfo` and its fence to the queue, under the queue's lock.
pub type PnVkbSubmit = unsafe extern "C" fn(info: *const c_void, fence: u64) -> i32;

/// Makes memory with a file, or takes some that a segment of that size has left ([`pn_vkb_seg_spare`]), with the bytes it had; the
/// `VkResult` when it cannot be, with nothing left behind. `block`: small ones are pieces of blocks of so many bytes where that
/// works (0: none are), with the bytes of whoever had the piece before.
///
/// # Safety
/// `dev` is a device as its type says, and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_alias_new(
    dev: *const PnVkbSegDevice,
    len: u64,
    block: u64,
    out: *mut PnVkbAlias,
) -> i32 {
    // SAFETY: as documented.
    unsafe {
        *out = PnVkbAlias::NONE;
        let Some(dev) = Device::new(dev) else {
            return EXTENSION_NOT_PRESENT;
        };
        let piece = PIECES_WORK.load(Relaxed).then(|| dev.piece(len, block));
        if let Some(piece) = piece.flatten() {
            *out = piece;
            return 0;
        }
        let made = match dev.spare(len) {
            Some(alias) => Ok(alias),
            // Without what is kept there may be memory
            None => (dev.alias(len)).or_else(|r| {
                if dev.drop_kept() {
                    dev.alias(len)
                } else {
                    Err(r)
                }
            }),
        };
        match made {
            Ok(alias) => {
                *out = alias;
                0
            }
            Err(r) => r,
        }
    }
}

/// The file is mapped over the guest's pages, and the bytes that were there are copied: the file and the host's own map go, the
/// buffer, the memory and the driver's map stay. `keep` (its bytes, 0 = not): the file stays open for a later segment, until
/// [`pn_vkb_seg_spare`], where the memory is large enough.
///
/// # Safety
/// `alias` is one of [`pn_vkb_alias_new`]'s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_alias_placed(alias: *mut PnVkbAlias, keep: u64) {
    // SAFETY: as documented.
    let alias = unsafe { &mut *alias };
    if keep >= KEEP_FILE && alias.fd >= 0 && !alias.piece {
        let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
        files.push((alias.memory, alias.fd));
        alias.fd = -1;
    }
    alias.close();
    alias.unmap_own();
}

/// Takes all of it away.
///
/// # Safety
/// As [`pn_vkb_alias_new`]; nothing uses it any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_alias_end(dev: *const PnVkbSegDevice, alias: *mut PnVkbAlias) {
    // SAFETY: as documented.
    unsafe {
        if let Some(dev) = Device::new(dev) {
            dev.end(&mut *alias);
        }
    }
}

/// Whether exported memory can be mapped over the guest's pages on this device. `why`: the answer in words, up to `cap` bytes.
///
/// # Safety
/// As [`pn_vkb_alias_new`]; `why` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_alias_works(
    dev: *const PnVkbSegDevice,
    why: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: as documented.
    let dev = unsafe { Device::new(dev) };
    let (works, said) = dev.map_or_else(|| (false, "no device".into()), |dev| dev.sees());
    let len = said.len().min(cap.saturating_sub(1));
    if cap > 0 {
        // SAFETY: `len` bytes and the zero after them fit.
        unsafe {
            why.copy_from_nonoverlapping(said.as_ptr().cast(), len);
            *why.add(len) = 0;
        }
    }
    works
}

/// Whether the GPU and the CPU see each other's writes in exported memory: 1 = both do, 0 = not, -1 = could not be asked. Asked
/// once and logged. `pieces`: small segments may be pieces of blocks, if the same holds in one. [`pn_vkb_alias_works`] tells only that the CPU sees the same bytes through both maps: Kirby and the Forgotten
/// Land on the Adreno 740's system driver never builds its title background (954 pipelines and 11 compute on Turnip at the title,
/// 140 and 0 there), as if a value the GPU writes and the game polls for never arrives (2026-11-13; open).
///
/// # Safety
/// As [`pn_vkb_alias_new`]; `submit` reaches a queue of `family` with transfers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_alias_gpu_works(
    dev: *const PnVkbSegDevice,
    family: u32,
    submit: PnVkbSubmit,
    pieces: bool,
) -> c_int {
    static ANSWER: OnceLock<c_int> = OnceLock::new();
    *ANSWER.get_or_init(|| {
        // SAFETY: as documented.
        let Some(dev) = (unsafe { Device::new(dev) }) else {
            return -1;
        };
        let sees = dev.gpu_sees(family, submit);
        if pieces && sees == Some(true) && dev.at.hardware_buffers {
            PIECES_WORK.store(dev.gpu_sees_piece(family, submit), Relaxed);
        }
        sees.map_or(-1, c_int::from)
    })
}
