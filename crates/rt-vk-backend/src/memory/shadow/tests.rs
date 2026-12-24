// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! With the real tracker, real pages and its fault handler. The pool and the tracker are the process's, so one test runs at a time.
//! Counts are in the pages of the machine ([`page`]), of one or more of the pool's.

use super::*;
use std::ffi::c_int;
use std::ptr::null_mut;
use std::sync::Once;
use std::sync::atomic::AtomicBool;

/// Of one chunk and a bit.
const LEN: usize = CHUNK + 8 * 16384;

static ONE: Mutex<()> = Mutex::new(());
static CACHED: AtomicBool = AtomicBool::new(false);
/// Offset and size of every range flushed and invalidated, and the calls.
static FLUSHED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static INVALIDATED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static FLUSHES: AtomicU32 = AtomicU32::new(0);
/// Memory type 0 is coherent, 1 cached and not coherent, as on Mali.
static TYPES: MemoryTypes = MemoryTypes {
    count: 2,
    types: {
        let mut types = [[0; 2]; 32];
        (types[0], types[1]) = ([7, 0], [0xb, 0]);
        types
    },
};

fn page() -> usize {
    // SAFETY: a question.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

fn pages_of() -> u64 {
    (page() / PAGE) as u64
}

fn memory() -> *mut u8 {
    let (rw, how) = (
        libc::PROT_READ | libc::PROT_WRITE,
        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
    );
    // SAFETY: new memory.
    let at = unsafe { libc::mmap(null_mut(), LEN, rw, how, -1, 0) };
    assert_ne!(at, libc::MAP_FAILED);
    at.cast()
}

unsafe extern "C" fn create_buffer(
    _: Handle,
    info: *const BufferInfo,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    // SAFETY: Vulkan's rules, here and below.
    unsafe { *out = (*info).size };
    0
}
unsafe extern "C" fn requirements(_: Handle, buffer: u64, out: *mut Requirements) {
    unsafe {
        *out = Requirements {
            size: buffer,
            alignment: 4096,
            types: 3,
        }
    }
}
unsafe extern "C" fn allocate(
    _: Handle,
    info: *const AllocateInfo,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    unsafe {
        assert_eq!((*info).memory_type, u32::from(CACHED.load(Relaxed)));
        *out = memory().expose_provenance() as u64;
    }
    0
}
unsafe extern "C" fn free(_: Handle, memory: u64, _: *const c_void) {
    unsafe { libc::munmap(std::ptr::with_exposed_provenance_mut(memory as usize), LEN) };
}
unsafe extern "C" fn bind(_: Handle, _: u64, _: u64, _: u64) -> i32 {
    0
}
unsafe extern "C" fn map(
    _: Handle,
    memory: u64,
    _: u64,
    _: u64,
    _: u32,
    out: *mut *mut c_void,
) -> i32 {
    unsafe { *out = std::ptr::with_exposed_provenance_mut(memory as usize) };
    0
}
unsafe extern "C" fn unmap(_: Handle, _: u64) {}
unsafe extern "C" fn destroy(_: Handle, _: u64, _: *const c_void) {}
unsafe extern "C" fn flush(_: Handle, n: u32, ranges: *const MappedRange) -> i32 {
    FLUSHES.fetch_add(1, Relaxed);
    keep(&FLUSHED, unsafe {
        std::slice::from_raw_parts(ranges, n as usize)
    })
}
unsafe extern "C" fn invalidate(_: Handle, n: u32, ranges: *const MappedRange) -> i32 {
    keep(&INVALIDATED, unsafe {
        std::slice::from_raw_parts(ranges, n as usize)
    })
}
fn keep(to: &Mutex<Vec<(u64, u64)>>, ranges: &[MappedRange]) -> i32 {
    to.lock()
        .unwrap()
        .extend(ranges.iter().map(|r| (r.offset, r.size)));
    0
}
fn told(of: &Mutex<Vec<(u64, u64)>>) -> Vec<(u64, u64)> {
    std::mem::take(&mut of.lock().unwrap())
}

unsafe extern "C" fn all_mapped(_: usize, _: usize) -> u64 {
    0
}
unsafe extern "C" fn no_read(_: *mut c_void, _: usize, _: usize) -> u64 {
    unreachable!("everything is mapped")
}
unsafe extern "C" fn before_write(at: *mut c_void, len: usize) {
    dirty::pn_mem_dirty_before_write(at, len);
}
extern "C" fn no() -> c_int {
    0
}
extern "C" fn on_fault(signal: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    unsafe {
        if !dirty::pn_mem_dirty_fault((*info).si_addr(), 0, 0) {
            libc::signal(signal, libc::SIG_DFL);
        }
    }
}

fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| unsafe {
        dirty::pn_mem_dirty_start(&dirty::PnMemDirtySetup {
            block_kb: 64,
            block_at: u64::MAX,
            fault_run_kb: 0,
            fault_sites: false,
            skip_chunks: no,
        });
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_fault as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGSEGV, &action, null_mut());
        libc::sigaction(libc::SIGBUS, &action, null_mut());
        // The functions' types are the crate's own (`functions!`).
        macro_rules! f {
            ($f:ident) => {
                Some(std::mem::transmute::<*const (), unsafe extern "C" fn()>(
                    $f as *const (),
                ))
            };
        }
        pn_vkb_shadow_start(&PnVkbShadowHost {
            device: PnVkbSegDevice {
                device: null_mut(),
                physical: null_mut(),
                memory: from_ref(&TYPES).cast(),
                guest_type: 0,
                addresses: false,
                placed_range: false,
                unmap_reserve: false,
                hardware_buffers: false,
                hardware_buffer: super::super::PnVkbHardwareBufferFns {
                    allocate: None,
                    release: None,
                    send_handle: None,
                },
                fns: super::super::PnVkbSegFns {
                    proc_address: None,
                    create_buffer: f!(create_buffer),
                    destroy_buffer: f!(destroy),
                    buffer_requirements: f!(requirements),
                    allocate_memory: f!(allocate),
                    free_memory: f!(free),
                    bind_buffer_memory: f!(bind),
                    map_memory: f!(map),
                    unmap_memory: f!(unmap),
                    map_placed: None,
                    unmap_placed: None,
                    buffer_address: None,
                    memory_fd: None,
                    external_buffer: None,
                },
            },
            flush: f!(flush),
            invalidate: f!(invalidate),
            atom: 64,
            guest_unmapped: all_mapped,
            guest_read: no_read,
            guest_write: before_write,
        });
    });
}

/// Guest memory with its slab.
struct Memory {
    guest: *mut u8,
    seg: PnVkbShadowSeg,
    _one: MutexGuard<'static, ()>,
}

impl Memory {
    fn new(cached: bool) -> Self {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        start();
        CACHED.store(cached, Relaxed);
        told(&FLUSHED);
        told(&INVALIDATED);
        let guest = memory();
        let mut seg = PnVkbShadowSeg {
            buffer: 0,
            memory: 0,
            address: 0,
            mapped: null_mut(),
        };
        // SAFETY: writable.
        unsafe {
            guest.write_bytes(0x11, LEN);
            assert!(pn_vkb_shadow_alloc(
                guest.addr(),
                guest.addr() + LEN,
                cached,
                &mut seg
            ));
        }
        Self {
            guest,
            seg,
            _one: one,
        }
    }

    fn at(&self, offset: usize) -> u64 {
        (self.guest.addr() + offset) as u64
    }

    /// The game writes a whole page of the machine's.
    fn write(&self, index: usize, value: u8) {
        // SAFETY: this memory's; a protected page faults once.
        unsafe {
            for i in 0..page() {
                self.guest.add(index * page() + i).write_volatile(value);
            }
        }
    }

    fn guest(&self, offset: usize) -> u8 {
        // SAFETY: this memory's.
        unsafe { self.guest.add(offset).read_volatile() }
    }

    fn slab(&self, offset: usize) -> u8 {
        // SAFETY: the slab's.
        unsafe { self.seg.mapped.add(offset).read_volatile() }
    }

    fn gpu_writes(&self, offset: usize, value: u8, len: usize) {
        // SAFETY: the slab's.
        unsafe { self.seg.mapped.add(offset).write_bytes(value, len) }
    }

    fn track(&self) {
        dirty::pn_mem_dirty_add(self.guest.cast(), LEN);
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        let (lo, seg) = (self.guest.addr(), self.seg);
        dirty::pn_mem_dirty_remove(self.guest.cast(), LEN);
        // SAFETY: this memory's, which nothing uses any more.
        unsafe {
            pn_vkb_shadow_free(lo, lo + LEN, seg.buffer, seg.memory, true);
            libc::munmap(self.guest.cast(), LEN);
        }
        assert_eq!(stats().slabs, 0);
    }
}

fn stats() -> PnVkbShadowStats {
    let mut out = PnVkbShadowStats::default();
    // SAFETY: writable.
    unsafe { pn_vkb_shadow_stats(&mut out) };
    out
}

/// One sync's copied pages, and the slabs it passed over.
fn sync() -> (u64, u64) {
    let before = stats();
    pn_vkb_shadow_sync(0);
    let after = stats();
    (after.pages - before.pages, after.skipped - before.skipped)
}

fn next() -> (u64, u64) {
    pn_vkb_shadow_begin();
    sync()
}

#[test]
fn untracked_memory_is_copied_once_a_submission() {
    let m = Memory::new(false);
    assert_eq!(next(), (0, 0), "nothing is read");
    pn_vkb_shadow_read(m.at(100), page() as u64);
    m.write(0, 0x22);
    assert_eq!(sync(), (pages_of() + 1, 0));
    assert_eq!(m.slab(0), 0x22);
    m.write(0, 0x33);
    assert_eq!(sync(), (0, 0), "the same submission");
    assert_eq!(next(), (pages_of() + 1, 0));
    assert_eq!(m.slab(0), 0x33);
    pn_vkb_shadow_read(m.at(LEN - 1), LONGEST_READ + 1);
    assert_eq!(next(), ((LEN / PAGE) as u64, 0), "a read without an end");
}

#[test]
fn a_tracked_slab_costs_nothing_until_it_is_written() {
    let m = Memory::new(false);
    m.track();
    pn_vkb_shadow_read(m.at(0), 2 * page() as u64);
    assert_eq!(next(), (2 * pages_of(), 0));
    assert_eq!(next(), (0, 1), "passed over");
    m.write(1, 0x44);
    assert_eq!(next(), (pages_of(), 0), "only the written page");
    assert_eq!(m.slab(page()), 0x44);
    m.write(5, 0x55);
    assert_eq!(next(), (0, 0), "a page the GPU does not read");
    pn_vkb_shadow_read(m.at(5 * page()), 1);
    assert_eq!(sync(), (1, 0), "until it does");
    assert_eq!(m.slab(5 * page()), 0x55);
    m.write(0, 0x66);
    pn_vkb_shadow_read(m.at(3 * page()), 1);
    assert_eq!(next(), (pages_of() + 1, 0), "a written page and a new one");
}

#[test]
fn a_chunk_written_every_time_is_left_unprotected_for_a_while() {
    let m = Memory::new(false);
    m.track();
    pn_vkb_shadow_read(m.at(0), 2 * page() as u64);
    next();
    let faults = || {
        let (mut faults, mut prepared) = (0, 0);
        // SAFETY: both are writable.
        unsafe { dirty::pn_mem_dirty_stats(&mut faults, &mut prepared) };
        faults
    };
    let before = faults();
    for value in 1..=8 {
        m.write(0, value);
        let whole = u32::from(value) > HOT_AFTER;
        assert_eq!(next().0, pages_of() * if whole { 2 } else { 1 });
        assert_eq!(m.slab(0), value);
    }
    assert_eq!(stats().hot_chunks, 1);
    assert_eq!(sync(), (0, 0), "the same submission");
    assert_eq!(faults() - before, u64::from(HOT_AFTER));
    for _ in 4..COOL_AFTER {
        assert_eq!(stats().hot_chunks, 1);
        assert_eq!(next(), (2 * pages_of(), 0));
    }
    assert_eq!(stats().hot_chunks, 0);
    assert_eq!(next(), (0, 1));
}

#[test]
fn what_the_gpu_wrote_comes_back_with_its_fence() {
    let m = Memory::new(false);
    m.track();
    pn_vkb_shadow_read(m.at(0), 2 * page() as u64);
    next();
    pn_vkb_shadow_begin();
    pn_vkb_shadow_write(m.at(7 * page()), 8);
    pn_vkb_shadow_write(m.at(PAGE), 8);
    pn_vkb_shadow_write(m.at(PAGE + 8), 8);
    assert!(pn_vkb_shadow_commit(10));
    assert!(!pn_vkb_shadow_commit(11), "nothing more");
    m.gpu_writes(PAGE, 0x7a, 16);
    pn_vkb_shadow_read(m.at(7 * page()), 1);
    assert_eq!([next(), next()], [(0, 0); 2], "a page still to be copied");
    m.write(0, 0x66);
    let left_out = u64::from(page() > PAGE);
    assert_eq!(next().0, pages_of() - left_out, "but the GPU's own page");
    assert_eq!(m.slab(PAGE), 0x7a);
    pn_vkb_shadow_done(9);
    assert_ne!(m.guest(PAGE), 0x7a);
    pn_vkb_shadow_done(10);
    assert_eq!((m.guest(PAGE + 15), m.slab(PAGE + 15)), (0x7a, 0x7a));
    assert_ne!(m.guest(PAGE + 16), 0x7a);
    pn_vkb_shadow_write(m.at(0), 8);
    pn_vkb_shadow_discard();
    assert!(!pn_vkb_shadow_commit(12));
}

#[test]
fn cached_memory_is_flushed_and_invalidated_in_whole_atoms() {
    let m = Memory::new(true);
    assert_eq!(told(&FLUSHED), [(0, WHOLE_SIZE)]);
    let page = PAGE as u64;
    pn_vkb_shadow_read(m.at(PAGE), 2 * page);
    pn_vkb_shadow_read(m.at(LEN - PAGE), page);
    let calls = FLUSHES.load(Relaxed);
    next();
    assert_eq!(
        told(&FLUSHED),
        [(page, 2 * page), ((LEN - PAGE) as u64, WHOLE_SIZE)]
    );
    sync();
    assert_eq!(
        FLUSHES.load(Relaxed),
        calls + 1,
        "one call, and none for nothing"
    );
    pn_vkb_shadow_write(m.at(100), 10);
    pn_vkb_shadow_commit(20);
    m.gpu_writes(100, 0x77, 10);
    pn_vkb_shadow_done(20);
    assert_eq!(told(&INVALIDATED), [(64, 64)]);
    assert_eq!(
        [99, 100, 109, 110].map(|i| m.guest(i)),
        [0x11, 0x77, 0x77, 0x11]
    );
}

#[test]
fn a_capture_reads_the_copies_and_a_replay_makes_them_anew() {
    let m = Memory::new(true);
    pn_vkb_shadow_begin();
    pn_vkb_shadow_read(m.at(0), PAGE as u64);
    pn_vkb_shadow_capture(0);
    assert_eq!(told(&INVALIDATED), [(0, WHOLE_SIZE)]);
    m.gpu_writes(128, 0x9e, 1);
    let page = |offset| pn_vkb_shadow_page(m.guest.addr() + offset, 64);
    assert_eq!(page(128), m.seg.mapped.wrapping_add(128).cast_const());
    assert!(page(PAGE).is_null(), "never copied");
    assert!(page(PAGE - 32).is_null(), "over the page's end");
    assert!(page(LEN).is_null());
    pn_vkb_shadow_reset();
    assert!(page(128).is_null());
    assert_eq!(next(), (1, 0));
    assert_eq!(m.slab(128), 0x11);
}
