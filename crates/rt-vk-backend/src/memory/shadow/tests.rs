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
static COHERENT_CACHED: AtomicBool = AtomicBool::new(false);
/// Offset and size of every range flushed and invalidated, and the calls.
static FLUSHED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static INVALIDATED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static FLUSHES: AtomicU32 = AtomicU32::new(0);
/// Memory type 0 is coherent, 1 cached and not coherent, 2 coherent and cached.
static TYPES: MemoryTypes = MemoryTypes {
    count: 3,
    types: {
        let mut types = [[0; 2]; 32];
        (types[0], types[1], types[2]) = ([7, 0], [0xb, 0], [0xf, 0]);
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
    let types = if COHERENT_CACHED.load(Relaxed) { 7 } else { 3 };
    unsafe {
        *out = Requirements {
            size: buffer,
            alignment: 4096,
            types,
        }
    }
}
unsafe extern "C" fn allocate(
    _: Handle,
    info: *const AllocateInfo,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    let expected = if COHERENT_CACHED.load(Relaxed) {
        2
    } else {
        u32::from(CACHED.load(Relaxed))
    };
    unsafe {
        assert_eq!((*info).memory_type, expected);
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
        super::start(PnVkbShadowHost {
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
    seg: Segment,
    _one: MutexGuard<'static, ()>,
}

impl Memory {
    fn new(cached: bool) -> Self {
        Self::new_with(cached, false)
    }

    fn new_coherent_cached() -> Self {
        Self::new_with(true, true)
    }

    fn new_with(cached: bool, coherent_cached: bool) -> Self {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        start();
        CACHED.store(cached, Relaxed);
        COHERENT_CACHED.store(coherent_cached, Relaxed);
        told(&FLUSHED);
        told(&INVALIDATED);
        let guest = memory();
        // SAFETY: writable.
        unsafe { guest.write_bytes(0x11, LEN) };
        let seg = alloc(guest.addr(), guest.addr() + LEN, cached).expect("a slab");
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
        COHERENT_CACHED.store(false, Relaxed);
        dirty::pn_mem_dirty_remove(self.guest.cast(), LEN);
        // SAFETY: this memory's, which nothing uses any more.
        unsafe {
            super::free(lo, lo + LEN, seg.buffer, seg.memory, true);
            libc::munmap(self.guest.cast(), LEN);
        }
        assert_eq!(stats().slabs, 0);
    }
}

/// One sync's copied pages, and the slabs it passed over.
fn sync() -> (u64, u64) {
    let before = stats();
    super::sync(0);
    let after = stats();
    (after.pages - before.pages, after.skipped - before.skipped)
}

fn next() -> (u64, u64) {
    super::begin();
    sync()
}

#[test]
fn untracked_memory_is_copied_once_a_submission() {
    let m = Memory::new(false);
    assert_eq!(next(), (0, 0), "nothing is read");
    super::read(m.at(100), page() as u64);
    m.write(0, 0x22);
    assert_eq!(sync(), (pages_of() + 1, 0));
    assert_eq!(m.slab(0), 0x22);
    m.write(0, 0x33);
    assert_eq!(sync(), (0, 0), "the same submission");
    assert_eq!(next(), (pages_of() + 1, 0));
    assert_eq!(m.slab(0), 0x33);
    super::read(m.at(LEN - 1), LONGEST_READ + 1);
    assert_eq!(next(), ((LEN / PAGE) as u64, 0), "a read without an end");
}

#[test]
fn a_tracked_slab_costs_nothing_until_it_is_written() {
    let m = Memory::new(false);
    m.track();
    super::read(m.at(0), 2 * page() as u64);
    assert_eq!(next(), (2 * pages_of(), 0));
    assert_eq!(next(), (0, 1), "passed over");
    m.write(1, 0x44);
    assert_eq!(next(), (pages_of(), 0), "only the written page");
    assert_eq!(m.slab(page()), 0x44);
    m.write(5, 0x55);
    assert_eq!(next(), (0, 0), "a page the GPU does not read");
    super::read(m.at(5 * page()), 1);
    assert_eq!(sync(), (1, 0), "until it does");
    assert_eq!(m.slab(5 * page()), 0x55);
    m.write(0, 0x66);
    super::read(m.at(3 * page()), 1);
    assert_eq!(next(), (pages_of() + 1, 0), "a written page and a new one");
}

#[test]
fn a_chunk_written_every_time_is_left_unprotected_for_a_while() {
    let m = Memory::new(false);
    m.track();
    super::read(m.at(0), 2 * page() as u64);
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
    super::read(m.at(0), 2 * page() as u64);
    next();
    super::begin();
    super::write(m.at(7 * page()), 8);
    super::write(m.at(PAGE), 8);
    super::write(m.at(PAGE + 8), 8);
    assert!(super::commit(10));
    assert!(!super::commit(11), "nothing more");
    m.gpu_writes(PAGE, 0x7a, 16);
    super::read(m.at(7 * page()), 1);
    assert_eq!([next(), next()], [(1, 0), (0, 1)], "beside the GPU's");
    m.write(0, 0x66);
    assert_eq!(next().0, pages_of());
    assert_eq!(m.slab(PAGE), 0x7a);
    super::done(9);
    assert_ne!(m.guest(PAGE), 0x7a);
    super::done(10);
    assert_eq!((m.guest(PAGE + 15), m.slab(PAGE + 15)), (0x7a, 0x7a));
    assert_ne!(m.guest(PAGE + 16), 0x7a);
    super::write(m.at(0), 8);
    super::discard();
    assert!(!super::commit(12));
}

#[test]
fn cached_memory_is_flushed_and_invalidated_in_whole_atoms() {
    let m = Memory::new(true);
    assert_eq!(told(&FLUSHED), [(0, WHOLE_SIZE)]);
    let page = PAGE as u64;
    super::read(m.at(PAGE), 2 * page);
    super::read(m.at(LEN - PAGE), page);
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
    super::write(m.at(100), 10);
    super::commit(20);
    m.gpu_writes(100, 0x77, 10);
    super::done(20);
    assert_eq!(told(&INVALIDATED), [(64, 64)]);
    assert_eq!(
        [99, 100, 109, 110].map(|i| m.guest(i)),
        [0x11, 0x77, 0x77, 0x11]
    );
}

#[test]
fn a_capture_reads_the_copies_and_a_replay_makes_them_anew() {
    let m = Memory::new(true);
    super::begin();
    super::read(m.at(0), PAGE as u64);
    super::capture(0);
    assert_eq!(told(&INVALIDATED), [(0, WHOLE_SIZE)]);
    m.gpu_writes(128, 0x9e, 1);
    let page = |offset| super::page(m.guest.addr() + offset, 64);
    assert_eq!(page(128), m.seg.mapped.wrapping_add(128).cast_const());
    assert!(page(PAGE).is_null(), "never copied");
    assert!(page(PAGE - 32).is_null(), "over the page's end");
    assert!(page(LEN).is_null());
    super::reset();
    assert!(page(128).is_null());
    assert_eq!(next(), (1, 0));
    assert_eq!(m.slab(128), 0x11);
}

/// A storage buffer over page 1, the GPU's writes in it by `gpu`, the CPU's meanwhile by `cpu`.
fn stores(m: &Memory, fence: u64, gpu: impl FnOnce(), cpu: impl FnOnce()) {
    super::begin();
    super::store(m.at(page()), page() as u64);
    super::read(m.at(page()), page() as u64);
    super::sync(fence - 1);
    assert!(super::commit(fence));
    gpu();
    cpu();
    super::done(fence);
}

#[test]
fn what_the_cpu_writes_beside_a_shaders_stores_stays() {
    for cached in [false, true] {
        let m = Memory::new(cached);
        m.track();
        let p = page();
        // SAFETY: this memory's, here and below.
        let set = |at: usize, value: u8| unsafe { m.guest.add(p + at).write_volatile(value) };
        let gpu = || {
            m.gpu_writes(p + 4, 0x21, 4);
            m.gpu_writes(p + 9, 0x22, 1);
        };
        stores(&m, 1, gpu, || {
            set(0, 0x31);
            set(8, 0x32);
            set(100, 0x33);
        });
        let guest = |of: &[usize]| of.iter().map(|&i| m.guest(p + i)).collect::<Vec<_>>();
        assert_eq!(guest(&[4, 7, 9]), [0x21, 0x21, 0x22], "the GPU's");
        assert_eq!(guest(&[0, 8, 100]), [0x31, 0x32, 0x33], "the CPU's");
        assert_eq!(guest(&[1, 10, 101]), [0x11; 3]);
        // The next submission gets the CPU's bytes, and one that writes nothing brings nothing back.
        stores(&m, 2, || (), || set(4, 0x41));
        assert_eq!([p, p + 8, p + 100].map(|i| m.slab(i)), [0x31, 0x32, 0x33]);
        assert_eq!(guest(&[4, 5]), [0x41, 0x21]);
    }
}

#[test]
fn a_copy_under_way_comes_back_whole_under_a_new_storage_buffer() {
    let m = Memory::new(false);
    super::begin();
    super::write(m.at(page() + 16), 16);
    assert!(super::commit(1));
    m.gpu_writes(page() + 16, 0x51, 16);
    super::store(m.at(page()), page() as u64);
    super::done(1);
    assert_eq!(
        [15, 16, 31, 32].map(|i| m.guest(page() + i)),
        [0x11, 0x51, 0x51, 0x11]
    );
    super::discard();
}

#[test]
fn a_write_through_a_virtual_pool_comes_back_to_its_physical_memory() {
    use rt_ir::objects::{PnNvnMappingRequest, PnNvnMemoryPool};
    use rt_memory::virtual_pools::{pn_mem_vp_map, pn_mem_vp_release, pn_mem_vp_reserve};
    let m = Memory::new(false);
    let object = |flags, mem, size| PnNvnMemoryPool {
        magic: PnNvnMemoryPool::MAGIC,
        flags,
        mem,
        size,
        vp: null_mut(),
        vmode: 0,
    };
    let size = 2 * page() as u64;
    let physical = object(0, m.guest.cast(), LEN as u64);
    let mut sparse = object(0x200, null_mut(), 2 * size);
    let request = PnNvnMappingRequest {
        phys: &physical,
        poff: 4 * page() as i64,
        voff: size as i64,
        size,
        storage_class: 0,
        reserved: 0,
    };
    // SAFETY: the objects are this test's.
    unsafe {
        pn_mem_vp_reserve(&mut sparse, u64::MAX);
        assert_eq!(pn_mem_vp_map(&mut sparse, &request, 1) as u32, 1, "mapped");
    }
    let at = sparse.mem.addr() as u64;
    // From the part before it, which is not mapped.
    super::write(at + size - 8, 24);
    super::store(at + size + 64, 16);
    assert!(super::commit(1));
    m.gpu_writes(4 * page(), 0x61, 16);
    m.gpu_writes(4 * page() + 64, 0x62, 4);
    super::done(1);
    assert_eq!(
        [0, 15, 16, 64, 68].map(|i| m.guest(4 * page() + i)),
        [0x61, 0x61, 0x11, 0x62, 0x11]
    );
    // SAFETY: as above.
    unsafe { pn_mem_vp_release(&mut sparse) };
}

#[test]
fn the_gpu_gets_what_the_cpu_writes_beside_a_store_under_way() {
    for cached in [false, true] {
        let m = Memory::new(cached);
        m.track();
        let p = page();
        super::begin();
        super::store(m.at(p), 64);
        super::read(m.at(p), p as u64);
        super::sync(0);
        assert!(super::commit(1));
        // The shader changes one word, or none, and the CPU writes for the next submission.
        m.gpu_writes(p + 8, 0x21, 4);
        // SAFETY: this memory's.
        unsafe { m.guest.add(p + 100).write_bytes(0x33, 8) };
        super::begin();
        super::sync(0);
        if !cached {
            assert_eq!([100, 107, 108].map(|i| m.slab(p + i)), [0x33, 0x33, 0x11]);
        }
        assert_eq!(m.slab(p + 8), 0x21, "the GPU's own");
        m.gpu_writes(p + 8, 0x11, 4);
        super::done(1);
        assert_eq!(m.guest(p + 8), 0x11);
        super::begin();
        super::sync(1);
        assert_eq!([100, 107, 108].map(|i| m.slab(p + i)), [0x33, 0x33, 0x11]);
    }
}

#[test]
fn the_gpu_gets_what_the_cpu_writes_beside_a_copy_under_way() {
    for cached in [false, true] {
        let m = Memory::new(cached);
        m.track();
        let p = page();
        super::read(m.at(p), p as u64);
        super::begin();
        super::write(m.at(p + 32), 16);
        super::sync(0);
        super::mark(1);
        super::write(m.at(p + 48), 16);
        super::sync(0);
        assert!(super::commit(1));
        m.gpu_writes(p + 32, 0x51, 32);
        // SAFETY: this memory's.
        unsafe { m.guest.add(p).write_bytes(0x33, 32) };
        unsafe { m.guest.add(p + 64).write_bytes(0x34, 32) };
        super::begin();
        super::sync(0);
        let slab = || [0, 31, 32, 63, 64, 95, 96].map(|i| m.slab(p + i));
        let wanted = [0x33, 0x33, 0x51, 0x51, 0x34, 0x34, 0x11];
        if !cached {
            assert_eq!(slab(), wanted);
        }
        super::done(1);
        super::begin();
        super::sync(1);
        assert_eq!(slab(), wanted);
        assert_eq!([32, 63].map(|i| m.guest(p + i)), [0x51; 2]);
    }
}

#[test]
fn what_a_fence_that_is_done_wrote_is_not_lost_before_it_comes_back() {
    let m = Memory::new(false);
    m.track();
    let p = page();
    super::read(m.at(p), p as u64);
    for (fence, at) in [(1, 32), (2, 48)] {
        super::begin();
        super::write(m.at(p + at), 16);
        super::sync(0);
        assert!(super::commit(fence));
        m.gpu_writes(p + at, 0x51, 16);
    }
    // SAFETY: this memory's.
    unsafe { m.guest.add(p + 100).write_volatile(0x33) };
    super::begin();
    super::sync(1);
    assert_eq!([32, 48, 100].map(|i| m.slab(p + i)), [0x51, 0x51, 0x33]);
    super::done(2);
    assert_eq!([32, 48].map(|i| m.guest(p + i)), [0x51; 2]);
}

#[test]
fn a_store_keeps_what_an_earlier_part_of_its_submission_wrote() {
    let m = Memory::new(false);
    let p = page();
    super::read(m.at(p), p as u64);
    super::begin();
    super::write(m.at(p + 32), 16);
    super::sync(0);
    super::mark(1);
    m.gpu_writes(p + 32, 0x51, 16);
    super::store(m.at(p + 256), 64);
    super::begin();
    super::sync(0);
    assert_eq!(
        [31, 32, 47, 48].map(|i| m.slab(p + i)),
        [0x11, 0x51, 0x51, 0x11]
    );
    assert!(super::commit(1));
    super::done(1);
    assert_eq!(
        [31, 32, 47, 48].map(|i| m.guest(p + i)),
        [0x11, 0x51, 0x51, 0x11]
    );
}

#[test]
fn writeback_does_not_ping_pong_or_heat_chunk() {
    let m = Memory::new_coherent_cached();
    m.track();
    let p = page();
    super::read(m.at(0), 2 * p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync");
    for fence in 1..=10u64 {
        let tex_stamp = dirty::pn_mem_dirty_now();
        super::begin();
        super::write(m.at(p), 8);
        assert!(super::commit(fence));
        m.gpu_writes(p, fence as u8, 8);
        super::done(fence);
        assert_eq!(
            m.guest(p),
            fence as u8,
            "gpu writeback reached guest memory"
        );
        assert_ne!(
            dirty::pn_mem_dirty_since(m.guest.wrapping_add(p).cast(), 8, tex_stamp),
            0,
            "submission {fence}: texture cache must still observe GPU writeback"
        );
        let before = stats();
        super::sync(fence);
        let copied = stats().pages - before.pages;
        assert_eq!(
            copied, 0,
            "submission {fence}: writeback must not ping-pong"
        );
        assert_eq!(
            stats().hot_chunks,
            0,
            "submission {fence}: writeback must not heat chunk"
        );
    }
    for fence in 11..=16u64 {
        let tex_stamp = dirty::pn_mem_dirty_now();
        super::begin();
        super::store(m.at(p), 8);
        assert!(super::commit(fence));
        m.gpu_writes(p, fence as u8, 8);
        super::done(fence);
        assert_eq!(m.guest(p), fence as u8);
        assert_ne!(
            dirty::pn_mem_dirty_since(m.guest.wrapping_add(p).cast(), 8, tex_stamp),
            0,
            "submission {fence}: texture cache must still observe store writeback"
        );
        let before = stats();
        super::sync(fence);
        let copied = stats().pages - before.pages;
        assert_eq!(
            copied, 0,
            "submission {fence}: store writeback must not ping-pong"
        );
        assert_eq!(stats().hot_chunks, 0);
    }
    assert_eq!(m.slab(p), 16);
    assert_eq!(m.guest(p), 16);
}

#[test]
fn cpu_write_after_gpu_writeback_is_synced() {
    let m = Memory::new_coherent_cached();
    m.track();
    let p = page();
    super::read(m.at(0), 2 * p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync");

    super::begin();
    super::write(m.at(p), 8);
    assert!(super::commit(1));
    m.gpu_writes(p, 0x7a, 8);
    super::done(1);
    assert_eq!(m.guest(p), 0x7a);

    // First sync (after fence 1 is done) clears the clean GPU writeback and re-protects the chunk.
    let before = stats();
    super::begin();
    super::sync(1);
    assert_eq!(stats().pages - before.pages, 0);
    // CPU writes a byte in the same word (offset 3) and a different byte (offset 64).
    // SAFETY: this memory's.
    unsafe {
        m.guest.add(p + 3).write_volatile(0xc3);
        m.guest.add(p + 64).write_volatile(0xd4);
    }
    let before = stats();
    super::begin();
    super::sync(1);
    assert_eq!(
        stats().pages - before.pages,
        pages_of(),
        "cpu write after writeback is synced"
    );
    assert_eq!(
        [0, 2, 3, 7, 8, 64].map(|i| m.slab(p + i)),
        [0x7a, 0x7a, 0xc3, 0x7a, 0x11, 0xd4]
    );
}

#[test]
fn partial_cpu_dirty_survives_gpu_writeback() {
    let m = Memory::new_coherent_cached();
    m.track();
    let p = page();
    super::read(m.at(0), 2 * p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync");

    super::begin();
    super::write(m.at(p), 8);
    assert!(super::commit(1));
    m.gpu_writes(p, 0x55, 8);

    // CPU dirties page 1 (offset 128) BEFORE done() runs.
    // SAFETY: this memory's.
    unsafe { m.guest.add(p + 128).write_volatile(0x99) };

    super::done(1);
    assert_eq!(m.guest(p), 0x55);
    assert_eq!(m.guest(p + 128), 0x99);

    // Next sync after fence 1 completes must still see page 1 as dirty and copy CPU's bytes without losing GPU's.
    let before = stats();
    super::begin();
    super::sync(1);
    assert_eq!(
        stats().pages - before.pages,
        pages_of(),
        "cpu dirty survived gpu writeback"
    );
    assert_eq!(
        [0, 7, 8, 128].map(|i| m.slab(p + i)),
        [0x55, 0x55, 0x11, 0x99]
    );
}

#[test]
fn concurrent_cpu_write_during_writeback_is_not_lost() {
    let m = Memory::new_coherent_cached();
    m.track();
    let p = page();
    super::read(m.at(0), 2 * p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync");

    let addr = m.guest.addr() + p + 256;
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_t = stop.clone();
    let writer = std::thread::spawn(move || {
        let mut v = 1u8;
        while !stop_t.load(Relaxed) {
            // SAFETY: guest memory stays mapped for the duration of the test and is joined before drop.
            unsafe {
                std::ptr::with_exposed_provenance_mut::<u8>(addr).write_volatile(v);
            }
            v = v.wrapping_add(1);
        }
        v.wrapping_sub(1)
    });

    for fence in 1..=200u64 {
        super::begin();
        super::write(m.at(p), 8);
        assert!(super::commit(fence));
        m.gpu_writes(p, fence as u8, 8);
        super::done(fence);
        super::sync(fence);
    }

    stop.store(true, Relaxed);
    let last_cpu = writer.join().unwrap();
    // Final sync after the writer finishes must bring the last CPU byte and last GPU byte into the slab.
    super::begin();
    super::sync(200);
    assert_eq!(m.guest(p + 256), last_cpu);
    assert_eq!(m.slab(p + 256), last_cpu, "last CPU write must not be lost");
    assert_eq!(m.guest(p), 200);
    assert_eq!(m.slab(p), 200, "last GPU write must remain intact");
}

#[test]
fn uncached_slab_skips_slab_read_comparison() {
    // Memory type 0 is coherent=true, cached=false. Without chunk.common, sync must not read s.mapped to skip copying.
    let m = Memory::new(false);
    m.track();
    let p = page();
    super::read(m.at(0), 2 * p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync");

    super::begin();
    super::write(m.at(p), 8);
    assert!(super::commit(1));
    m.gpu_writes(p, 0x42, 8);
    super::done(1);
    assert_eq!(m.guest(p), 0x42);

    // Since s.cached is false and common is empty, the dirty page is copied instead of comparing via uncached slab reads.
    let before = stats();
    super::begin();
    super::sync(1);
    assert_eq!(stats().pages - before.pages, pages_of());
    assert_eq!(m.slab(p), 0x42);
}

#[test]
fn dirty_mask_skips_clean_hole_between_dirty_pages() {
    let m = Memory::new_coherent_cached();
    m.track();
    let p = page();
    super::read(m.at(0), 4 * p as u64);
    assert_eq!(next().0, 4 * pages_of(), "initial sync");

    // Dirty page 0 and page 3, leaving pages 1 and 2 clean.
    m.write(0, 0xaa);
    m.write(3, 0xbb);
    assert_eq!(
        next().0,
        2 * pages_of(),
        "only the two dirty pages are copied, not the clean hole in between"
    );
    assert_eq!(m.slab(0), 0xaa);
    assert_eq!(m.slab(p), 0x11);
    assert_eq!(m.slab(2 * p), 0x11);
    assert_eq!(m.slab(3 * p), 0xbb);
}

#[test]
fn write_in_one_slab_does_not_invalidate_other_slabs_clean_state() {
    let a = Memory::new_coherent_cached();
    a.track();
    // Create a second independent guest memory region & slab while holding `a`'s lock.
    let guest_b = memory();
    // SAFETY: newly mapped memory.
    unsafe { guest_b.write_bytes(0x22, LEN) };
    let seg_b = alloc(guest_b.addr(), guest_b.addr() + LEN, true).expect("slab b");
    dirty::pn_mem_dirty_add(guest_b.cast(), LEN);

    let p = page();
    super::read(a.at(0), p as u64);
    super::read(guest_b.addr() as u64, p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync for both slabs");
    assert_eq!(next(), (0, 2), "both slabs fast-skipped when clean");

    // Write only slab A; slab B must remain fast-skipped while slab A syncs its new byte.
    let before = stats();
    a.write(0, 0x77);
    let (copied, skipped) = next();
    let after = stats();
    assert_eq!(copied, pages_of(), "only slab A's written page is copied");
    assert_eq!(skipped, 1, "slab B stays fast-skipped");
    assert_eq!(after.unclean_slabs - before.unclean_slabs, 1);
    assert_eq!(a.slab(0), 0x77);

    // Clean up slab B before `a` drops (which asserts slabs == 0).
    dirty::pn_mem_dirty_remove(guest_b.cast(), LEN);
    // SAFETY: test-owned slab B.
    unsafe {
        super::free(
            guest_b.addr(),
            guest_b.addr() + LEN,
            seg_b.buffer,
            seg_b.memory,
            true,
        );
        libc::munmap(guest_b.cast(), LEN);
    }
}

#[test]
fn span_is_only_refreshed_when_dirty_index_changes() {
    let m = Memory::new_coherent_cached();
    let p = page();
    super::read(m.at(0), p as u64);
    assert_eq!(next().0, pages_of(), "untracked initial sync");
    let gen_before = dirty::changes();

    // Without index changes, subsequent syncs stay untracked and do not re-lookup span.
    let b0 = stats();
    assert_eq!(next().0, pages_of());
    let b1 = stats();
    assert_eq!(dirty::changes(), gen_before);
    assert_eq!(
        b1.span_ns, b0.span_ns,
        "no span re-lookup without index change"
    );

    // Registering tracking bumps dirty::changes(), so the next sync refreshes the span and tracks the slab.
    m.track();
    assert_ne!(dirty::changes(), gen_before);
    assert_eq!(next().0, pages_of(), "first tracked sync protects slab");
    assert_eq!(next(), (0, 1), "subsequent sync fast-skips via cached span");
}

#[test]
fn clean_fast_skip_resets_chunk_streak_before_next_part() {
    let m = Memory::new_coherent_cached();
    m.track();
    let p = page();
    super::read(m.at(0), 2 * p as u64);
    assert_eq!(next().0, 2 * pages_of(), "initial sync");

    // Three consecutive dirty epochs bring streak to HOT_AFTER - 1 (3).
    for value in 1..HOT_AFTER {
        m.write(0, value as u8);
        assert_eq!(next().0, pages_of());
    }
    assert_eq!(stats().hot_chunks, 0);

    // Next epoch starts clean and hits the O(1) fast-skip path.
    assert_eq!(next(), (0, 1), "clean epoch fast-skips slab");

    // A write in a second part of that same epoch must start streak over at 1 instead of escalating to HOT_AFTER.
    m.write(0, 0x42);
    assert_eq!(sync().0, pages_of());
    assert_eq!(
        stats().hot_chunks,
        0,
        "fast-skipped clean epoch must reset streak"
    );
}

#[test]
fn free_removes_matching_memory_for_duplicate_range() {
    let m = Memory::new_coherent_cached();
    let lo = m.guest.addr();
    let hi = lo + LEN;
    let dup = super::alloc(lo, hi, true).expect("duplicate slab");
    assert_ne!(dup.memory, m.seg.memory);
    assert_eq!(stats().slabs, 2);

    // Freeing the newer duplicate slab must remove `dup` and keep `m.seg`.
    unsafe {
        super::free(lo, hi, dup.buffer, dup.memory, true);
    }
    assert_eq!(stats().slabs, 1);
    assert_eq!(super::pool().slabs[0].memory, m.seg.memory);
}

#[test]
fn merge_guest_batches_contiguous_changed_mapped_runs_from_single_read() {
    use std::cell::RefCell;

    thread_local! {
        static CALLS: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
        static UNMAPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "C" fn rec_write(at: *mut c_void, len: usize) {
        CALLS.with(|c| c.borrow_mut().push((at.addr(), len)));
    }
    unsafe extern "C" fn is_unmapped(at: usize, _len: usize) -> u64 {
        u64::from(UNMAPPED.with(|u| u.get()) == at)
    }

    // 5 page-aligned guest pages: [changed, changed, unchanged, changed (unmapped), changed]
    start();
    let total = 5 * PAGE;
    let guest_ptr = memory();
    // SAFETY: `guest_ptr` is an `LEN` (> `total`) page-aligned anonymous mapping.
    let guest = unsafe { std::slice::from_raw_parts_mut(guest_ptr, total) };
    guest.fill(0x11);
    let mut slab = vec![0x11u8; total];
    let mut common = vec![0x11u8; total];
    for p in [0, 1, 3, 4] {
        slab[p * PAGE] = (0x20 + p) as u8;
    }
    let guest_base = guest_ptr.expose_provenance();
    let unmapped_page = guest_base + 3 * PAGE;
    CALLS.with(|c| c.borrow_mut().clear());
    UNMAPPED.with(|u| u.set(unmapped_page));

    let mut host = super::pool().host.expect("started host");
    host.guest_write = rec_write;
    host.guest_unmapped = is_unmapped;
    let mut buf = Vec::new();
    host.merge_guest(guest_base, slab.as_ptr(), &mut common, &mut buf);

    // Pages 0+1 must coalesce into one 2-page guest_write; page 2 is unchanged; page 3 is unmapped; page 4 is its own 1-page run.
    CALLS.with(|c| {
        assert_eq!(
            *c.borrow(),
            vec![(guest_base, 2 * PAGE), (guest_base + 4 * PAGE, PAGE)]
        );
    });
    assert_eq!(guest[0], 0x20);
    assert_eq!(guest[PAGE], 0x21);
    assert_eq!(guest[2 * PAGE], 0x11);
    assert_eq!(guest[3 * PAGE], 0x11, "unmapped page must remain untouched");
    assert_eq!(guest[4 * PAGE], 0x24);
    assert_eq!(common[0], 0x20);
    assert_eq!(common[3 * PAGE], 0x11);
    assert_eq!(common[4 * PAGE], 0x24);
    // SAFETY: `guest_ptr` came from `memory()`.
    unsafe { libc::munmap(guest_ptr.cast(), LEN) };
}
