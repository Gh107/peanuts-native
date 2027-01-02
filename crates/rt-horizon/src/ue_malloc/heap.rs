// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's C implementation in engine/host/hle_uemalloc.c.
//! Unreal Engine's allocator on a host malloc zone.
//!
//! Unreal Engine 4 and 5's FMallocBinned3 reserves 37 GB of address space for its pools (74 of 512 MB), which an iPhone cannot
//! give (about 5 GB without the extended virtual addressing entitlement), and its pools are too uneven to shrink. The rewriter
//! finds it in any main without a build ID (`packer/ue_malloc.py`: its name string, getter, vtable, constructor and the
//! constructor's one call), cuts the call, puts observation gate `OBS_UE_MALLOC` on it and names the vtable and its slot layout
//! in the fixups (`UE_MALLOC_VT`, `UE_MALLOC_SLOT`). At the gate the host puts its own vtable in the object (x0 there: made by
//! GCreateMalloc, or a bss object in nninitStartup). Every FMemory allocation reaches it through the object
//! (`FPlatformMemory::BaseAllocator` returns it, and the thread-local storage allocator calls its Malloc and Free slots), and
//! the guest's own trivial functions stay in the slots that do nothing.
//!
//! Unreal Engine 3's constructor is inlined into the GMalloc setup, which has no Binned3 name to find: the rewriter finds the
//! setup by its own code and cuts it (`patch_nso.py` ue3_gmalloc_sites, rule ue3_gmalloc), and the fixups name the object, its
//! vtable and the cut (`UE3_GMALLOC_OBJ`, `_VT`, `_CUT`), which the host fills before any guest code runs. A profile's row of
//! fixed addresses (`game.tsv` `ue_malloc`, passed as `DM_UE_MALLOC`) runs only on the main build it was found in, and comes
//! first where both are there.
//!
//! The guest calls the functions of the vtable directly, on its own stacks, some of 4 KB (e.g. Unreal's PthreadWorker on
//! Android). Every entry that calls the host allocator routes through `dm_bigstack_enter` on Android and arm64 Linux so
//! Bionic's allocator cannot overflow a small guest stack.

use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::{self, Write as _};
use std::hint::black_box;
use std::io::Write as _;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicPtr, Ordering::*};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::*;
use rt_config::env_store::{ue_free_check, ue_malloc_rows};
use rt_config::log::Hex;

/// `plat_zone_t` of `plat.h`.
#[allow(non_camel_case_types)]
pub struct plat_zone {
    _opaque: [u8; 0],
}

/// What the allocator uses of the host; it lives as long as the process. Every function may be called from any thread.
#[repr(C)]
pub struct PnUeHost {
    /// The platform's malloc zones (`plat.h`).
    pub zone_create: unsafe extern "C" fn(name: *const c_char) -> *mut plat_zone,
    pub zone_malloc: unsafe extern "C" fn(zone: *mut plat_zone, n: usize) -> *mut c_void,
    pub zone_memalign:
        unsafe extern "C" fn(zone: *mut plat_zone, align: usize, n: usize) -> *mut c_void,
    pub zone_realloc:
        unsafe extern "C" fn(zone: *mut plat_zone, p: *mut c_void, n: usize) -> *mut c_void,
    pub zone_free: unsafe extern "C" fn(zone: *mut plat_zone, p: *mut c_void),
    pub malloc_size: unsafe extern "C" fn(p: *const c_void) -> usize,
    pub malloc_good_size: unsafe extern "C" fn(n: usize) -> usize,
    /// The host mapping at or after an address: 0 with its start, size and protection.
    pub mem_region:
        unsafe extern "C" fn(at: u64, start: *mut u64, size: *mut u64, prot: *mut c_int) -> c_int,
    /// `hle_svc.c`: whether an address is in the guest block, and whether a range overlaps the source of a live MapMemory.
    pub guest_as_contains: unsafe extern "C" fn(at: usize) -> c_int,
    pub map_source_overlap:
        unsafe extern "C" fn(at: u64, size: u64, source: *mut u64, n: *mut u64) -> c_int,
    /// A symbol of the game's modules, NULL when none has it.
    pub guest_sym: unsafe extern "C" fn(name: *const c_char) -> *mut c_void,
    pub gate_present: unsafe extern "C" fn(gate: c_int) -> c_int,
    pub gate_set: unsafe extern "C" fn(
        gate: c_int,
        handler: Option<unsafe extern "C" fn(regs: *mut u64, param: c_int)>,
    ),
    /// `OBS_UE_MALLOC`.
    pub gate: c_int,
}

/// The game's main, with what the rewriter's fixups say of its allocator (`module_t`, `dm.h`); 0 for what they do not name.
#[repr(C)]
pub struct PnUeModule {
    pub base: *mut u8,
    pub build_id: *const c_char,
    pub image: PnUeMain,
    /// FMallocBinned3's vtable and the slot of its name getter.
    pub vtable: u64,
    pub slot: u32,
    /// GMalloc, and the GOT slot of the variable that holds its address, which the cut constructor would have set.
    pub gmalloc: u64,
    pub gmalloc_ptr: u64,
    /// The thread-local allocator pair over the cut object.
    pub tls_alloc: u64,
    pub tls_free: u64,
    /// Unreal Engine 3's GMalloc setup: its object, vtable and cut.
    pub ue3_obj: u64,
    pub ue3_vtable: u64,
    pub ue3_cut: u64,
}

/// Set by [`dm_ue_malloc_install`] before any guest code runs, as [`ZONE`], [`LAYOUT`] and the vtable are.
static HOST: AtomicPtr<PnUeHost> = AtomicPtr::new(ptr::null_mut());
static ZONE: AtomicPtr<plat_zone> = AtomicPtr::new(ptr::null_mut());
/// The slot layout of the installed vtable, -1 for none.
static LAYOUT: AtomicI32 = AtomicI32::new(-1);
/// The host's allocator has Unreal's object: the gate fired, or a fixed-address row or cut put the vtable in before any guest code.
static TAKEN: AtomicBool = AtomicBool::new(false);
/// Bytes in use (usable sizes) and their high-water mark.
static USED: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

/// The Itanium offset-to-top and RTTI words, then the slots from the address point on.
struct Vtable(UnsafeCell<[*const c_void; VTABLE_HEADER + PN_UE_SLOTS]>);
const VTABLE_HEADER: usize = 2;
// SAFETY: written only by the install, before any guest code runs.
unsafe impl Sync for Vtable {}
static VTABLE: Vtable = Vtable(UnsafeCell::new([ptr::null(); VTABLE_HEADER + PN_UE_SLOTS]));

impl Vtable {
    fn header(&self) -> *mut *const c_void {
        self.0.get().cast()
    }

    /// What the object points to.
    fn slots(&self) -> *mut *const c_void {
        // SAFETY: inside the array.
        unsafe { self.header().add(VTABLE_HEADER) }
    }
}

/// The main the allocator was installed in, for the gate and the thread-local pair.
struct Installed {
    /// "main" and the start of its build ID.
    what: String,
    base: usize,
    gmalloc: u64,
    gmalloc_ptr: u64,
    tls_alloc: u64,
    tls_free: u64,
}
static INSTALLED: Mutex<Option<Installed>> = Mutex::new(None);

fn installed() -> MutexGuard<'static, Option<Installed>> {
    INSTALLED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A log line on the stack, cut where it is full.
struct Line {
    text: [u8; 512],
    len: usize,
}

impl Line {
    fn new(what: fmt::Arguments) -> Self {
        let mut line = Self {
            text: [0; 512],
            len: 0,
        };
        let _ = line.write_fmt(what);
        line
    }

    fn bytes(&self) -> &[u8] {
        &self.text[..self.len]
    }
}

impl fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = &mut self.text[self.len..];
        let n = s.len().min(room.len());
        room[..n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// `LOG` of `dm.h`, without an allocation: one write per line.
fn log(what: fmt::Arguments) {
    let _ = std::io::stderr().write_all(Line::new(format_args!("[dm] {what}\n")).bytes());
}

/// `die` of `dm.h`.
fn die(what: fmt::Arguments) -> ! {
    log(format_args!("FATAL {what}"));
    std::process::abort()
}

fn first(said: &AtomicBool) -> bool {
    !said.swap(true, Relaxed)
}

fn gigabytes(n: i64) -> f64 {
    n as f64 / 1_073_741_824.0
}

/// The host. Only what runs after the install asks: the zone and the vtable are made there.
fn host() -> &'static PnUeHost {
    // SAFETY: set by the install, and it lives as long as the process.
    unsafe { &*HOST.load(Relaxed) }
}

fn zone() -> *mut plat_zone {
    ZONE.load(Relaxed)
}

/// Counts `change` bytes, with a `[mem]` line per 256 MB of new peak.
fn used(change: i64) {
    let after = USED.fetch_add(change, SeqCst).wrapping_add(change);
    let mut peak = PEAK.load(SeqCst);
    while after > peak {
        match PEAK.compare_exchange_weak(peak, after, SeqCst, SeqCst) {
            Ok(_) => {
                if after >> 28 != peak >> 28 {
                    log(format_args!(
                        "[mem] Unreal heap (host malloc zone) up to {:.2} GB in use",
                        gigabytes(after)
                    ));
                }
                break;
            }
            Err(now) => peak = now,
        }
    }
}

/// The alignment a block of `n` bytes gets for the `a` asked for.
fn align_of(n: usize, a: u32, pages: bool) -> u32 {
    // A page-aligned block of 64 KB or more gets 64 KB, the Switch's large-page granularity that Unreal's OS allocations come
    // in there. Wwise's rpmalloc maps its spans through FMemory::Malloc(size rounded up to 4 KB, 4096) and finds a span's header
    // by masking a block to 64 KB, so 4 KB alignment read an unmapped page (LEGO Horizon Adventures: SIGSEGV at main+0x515d3d0
    // setting the aligned-blocks flag, 1 s into the boot).
    if (4096..65536).contains(&a) && n >= 65536 {
        return 65536;
    }
    // UE4 Binned3 uses virtual pages outside its small pools. SDK workspaces can depend on this stronger alignment (#236).
    if pages && (a > 16 || n > 128 * 1024) && a < 4096 {
        return 4096;
    }
    a.max(16)
}

/// [`align_of`] by the installed layout. BORDERLANDS 3 (UE 4.20) has the same virtual-page allocator as UE 4.27, measured with
/// its own vtable.
fn installed_align(n: usize, a: u32) -> u32 {
    align_of(n, a, matches!(LAYOUT.load(Relaxed), PN_UE4_27 | PN_UE4_20))
}

/// The size asked of the platform's malloc for a 16-byte-aligned block (#455). C requires malloc's alignment only for the types
/// that fit in the size, and jemalloc (some Android builds use it instead of Scudo) keeps an 8-byte size class at 8-byte
/// alignment; Unreal's FMemory promises 16 for every size, and PhysX's foundation allocator refuses a pointer that is not
/// 16-aligned (returns null). Every size class from 16 up is a multiple of 16 in both allocators.
fn malloc16_size(n: usize) -> usize {
    n.max(16)
}

fn usable(p: *const c_void) -> usize {
    // SAFETY: a block of the zone.
    unsafe { (host().malloc_size)(p) }
}

fn alloc(n: usize, a: u32) -> *mut c_void {
    let a = installed_align(n, a);
    // SAFETY: the host's functions on its own zone.
    let p = unsafe {
        if a == 16 {
            (host().zone_malloc)(zone(), malloc16_size(n))
        } else {
            (host().zone_memalign)(zone(), a as usize, n.max(1))
        }
    };
    if !p.is_null() {
        used(usable(p) as i64);
    }
    p
}

/// `DM_UE_FREE_CHECK=1` (diagnostic): a block freed or moved by realloc while it holds the source of a live MapMemory (a thread
/// stack moved into the stack region) is logged: UnmapMemory copies the stack back over the source, so a block freed before that
/// is written after its reuse.
fn check_freed(p: *mut c_void, how: &str) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    if !ue_free_check() {
        return;
    }
    let size = usable(p) as u64;
    let (mut source, mut n) = (0, 0);
    // SAFETY: the host's function; both are written during the call only.
    let live = unsafe { (host().map_source_overlap)(p.addr() as u64, size, &mut source, &mut n) };
    if live != 0 && SAID.fetch_add(1, Relaxed) < 32 {
        log(format_args!(
            "[RED] Unreal heap: block {p:p} +{} {how} while it holds the source of a live MapMemory ({} +{}): its UnmapMemory will copy a stack over it",
            Hex(size),
            Hex(source),
            Hex(n)
        ));
    }
}

/// # Safety
/// `p` is NULL or a block of the zone that nothing uses any more.
unsafe fn release(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    check_freed(p, "freed");
    used(-(usable(p) as i64));
    // SAFETY: by the contract.
    unsafe { (host().zone_free)(zone(), p) }
}

/// # Safety
/// `p` is NULL or a block of the zone, which the caller gives up unless the result is NULL with `n` not 0.
unsafe fn realloc_aligned(p: *mut c_void, n: usize, a: u32) -> *mut c_void {
    if p.is_null() {
        return alloc(n, a);
    }
    if n == 0 {
        // SAFETY: by the contract.
        unsafe { release(p) };
        return ptr::null_mut();
    }
    let old = usable(p);
    check_freed(p, "reallocated");
    let a = installed_align(n, a);
    if a == 16 {
        // SAFETY: by the contract.
        let q = unsafe { (host().zone_realloc)(zone(), p, malloc16_size(n)) };
        if !q.is_null() {
            used(usable(q) as i64 - old as i64);
        }
        return q;
    }
    if p.addr() & (a as usize - 1) == 0 && old >= n {
        return p;
    }
    let q = alloc(n, a);
    if !q.is_null() {
        // SAFETY: a new block of `n` bytes, and the old one of `old`.
        unsafe {
            ptr::copy_nonoverlapping(p.cast::<u8>(), q.cast::<u8>(), old.min(n));
            release(p);
        }
    }
    q
}

// The host's functions of the vtable. The first argument is Unreal's object. Their arguments keep the widths of the guest's:
// Switch code does not extend a narrow one.

extern "C" fn m_malloc(_object: *mut c_void, n: usize, a: u32) -> *mut c_void {
    let p = alloc(n, a);
    if p.is_null() {
        die(format_args!(
            "Unreal heap: out of memory ({n} bytes, alignment {a}, {:.2} GB in use)",
            gigabytes(USED.load(SeqCst))
        ));
    }
    p
}

extern "C" fn m_try_malloc(_object: *mut c_void, n: usize, a: u32) -> *mut c_void {
    alloc(n, a)
}

unsafe extern "C" fn m_realloc(
    _object: *mut c_void,
    p: *mut c_void,
    n: usize,
    a: u32,
) -> *mut c_void {
    // SAFETY: Unreal gives a block of this allocator.
    let q = unsafe { realloc_aligned(p, n, a) };
    if q.is_null() && n != 0 {
        die(format_args!(
            "Unreal heap: out of memory in Realloc ({n} bytes, alignment {a}, {:.2} GB in use)",
            gigabytes(USED.load(SeqCst))
        ));
    }
    q
}

unsafe extern "C" fn m_try_realloc(
    _object: *mut c_void,
    p: *mut c_void,
    n: usize,
    a: u32,
) -> *mut c_void {
    // SAFETY: Unreal gives a block of this allocator.
    unsafe { realloc_aligned(p, n, a) }
}

unsafe extern "C" fn m_free(_object: *mut c_void, p: *mut c_void) {
    // SAFETY: Unreal gives a block of this allocator.
    unsafe { release(p) }
}

extern "C" fn m_quantize_size(_object: *mut c_void, n: usize, _a: u32) -> usize {
    // SAFETY: the host's function; it takes any size.
    unsafe { (host().malloc_good_size)(n) }
}

unsafe extern "C" fn m_allocation_size(
    _object: *mut c_void,
    p: *mut c_void,
    out: *mut usize,
) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: Unreal gives a place for the size.
    unsafe { out.write(usable(p)) };
    true
}

// Unreal Engine 3 has 32-bit sizes (DWORD Count and Alignment).

extern "C" fn m_malloc32(object: *mut c_void, n: u32, a: u32) -> *mut c_void {
    m_malloc(object, n as usize, a)
}

unsafe extern "C" fn m_realloc32(
    object: *mut c_void,
    p: *mut c_void,
    n: u32,
    a: u32,
) -> *mut c_void {
    // SAFETY: Unreal gives a block of this allocator.
    unsafe { m_realloc(object, p, n as usize, a) }
}

extern "C" fn m_quantize_size32(object: *mut c_void, n: u32, a: u32) -> u32 {
    u32::try_from(m_quantize_size(object, n as usize, a)).unwrap_or(n)
}

unsafe extern "C" fn m_allocation_size32(
    _object: *mut c_void,
    p: *mut c_void,
    out: *mut u32,
) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: Unreal gives a place for the size.
    unsafe { out.write(usable(p) as u32) };
    true
}

/// Routes guest calls into the host allocator through `dm_bigstack_enter` (`rt-scheduler/src/big_stack.rs`) on Android and
/// arm64 Linux so small guest stacks (e.g. 4 KB) cannot overflow inside the host allocator.
macro_rules! on_big_stack {
    ($($stub:ident $symbol:literal $hook:path;)*) => {$(
        #[cfg(any(target_os = "android", all(target_os = "linux", target_arch = "aarch64")))]
        std::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".hidden ", $symbol),
            concat!(".globl ", $symbol),
            concat!($symbol, ":"),
            "adrp x16, {hook}",
            "add x16, x16, :lo12:{hook}",
            "b dm_bigstack_enter",
            hook = sym $hook,
        );
        #[cfg(any(target_os = "android", all(target_os = "linux", target_arch = "aarch64")))]
        unsafe extern "C" {
            #[link_name = $symbol]
            fn $stub();
        }
        #[cfg(not(any(target_os = "android", all(target_os = "linux", target_arch = "aarch64"))))]
        use $hook as $stub;
    )*};
}

on_big_stack! {
    s_malloc "pn_ue_s_malloc" m_malloc;
    s_try_malloc "pn_ue_s_try_malloc" m_try_malloc;
    s_realloc "pn_ue_s_realloc" m_realloc;
    s_try_realloc "pn_ue_s_try_realloc" m_try_realloc;
    s_free "pn_ue_s_free" m_free;
    s_quantize_size "pn_ue_s_quantize_size" m_quantize_size;
    s_allocation_size "pn_ue_s_allocation_size" m_allocation_size;
    s_malloc32 "pn_ue_s_malloc32" m_malloc32;
    s_realloc32 "pn_ue_s_realloc32" m_realloc32;
    s_quantize_size32 "pn_ue_s_quantize_size32" m_quantize_size32;
    s_allocation_size32 "pn_ue_s_allocation_size32" m_allocation_size32;
    s_tls_alloc "pn_ue_s_tls_alloc" tls_alloc;
    s_tls_free "pn_ue_s_tls_free" tls_free;
    s_set_tls_allocator "pn_ue_s_set_tls_allocator" set_tls_allocator;
}

/// Trim (its bool argument is ignored), the thread-local cache setup and teardown, DumpAllocatorStats.
extern "C" fn m_nothing(_object: *mut c_void) {}

/// Observation gate `OBS_UE_MALLOC`, on the cut constructor call: the object in the register the gate number's upper bits name
/// (x0), before anything calls it.
///
/// Unreal Engine 5.8.1's constructor ends by setting GMalloc to the object and its fixed-location pointer to &GMalloc
/// (`ue_malloc.py` self_stores, fixups `UE_MALLOC_SELF` and `UE_MALLOC_SELF_PTR`); with the call cut the host makes both stores,
/// so FMemory finds the object (Professor Layton and the New World of Steam: GMalloc stayed null and the game thread read through
/// it at main+0x1b2fb0). Mains that do not name them (every earlier engine: GCreateMalloc sets GMalloc) are left as they are.
unsafe extern "C" fn object_made(regs: *mut u64, param: c_int) {
    static ONCE: AtomicBool = AtomicBool::new(false);
    static ONCE_GMALLOC: AtomicBool = AtomicBool::new(false);
    // SAFETY: the gate's registers; the one it names holds the object, whose first word is its vtable's place.
    let object = unsafe {
        let object = *regs.add(param as usize);
        ptr::with_exposed_provenance_mut::<*const c_void>(object as usize)
            .write(VTABLE.slots().cast());
        object
    };
    TAKEN.store(true, SeqCst);
    let main = installed();
    let Some(main) = main.as_ref() else {
        return;
    };
    if first(&ONCE) {
        log(format_args!(
            "{}: Unreal's allocator (FMallocBinned3 at {}) runs on a host malloc zone",
            main.what,
            Hex(object)
        ));
    }
    if main.gmalloc == 0 {
        return;
    }
    let base = ptr::with_exposed_provenance_mut::<u8>(main.base);
    // SAFETY: places in main's data, which the rewriter found; the GOT slot holds the relocated address of the variable.
    let variable = unsafe {
        let gmalloc = base.add(main.gmalloc as usize);
        gmalloc.cast::<u64>().write(object);
        let variable = match main.gmalloc_ptr {
            0 => 0,
            at => *base.add(at as usize).cast::<u64>(),
        };
        if variable != 0 {
            ptr::with_exposed_provenance_mut::<*mut u8>(variable as usize).write(gmalloc);
        }
        variable
    };
    if first(&ONCE_GMALLOC) {
        log(format_args!(
            "{}: GMalloc (main+{}) set to the object{}, as the cut constructor would",
            main.what,
            Hex(main.gmalloc),
            if variable != 0 {
                " and its fixed-location pointer to GMalloc"
            } else {
                ""
            }
        ));
    }
}

const READ_WRITE: c_int = 3;

/// The host mapping at or after `at`: its start, size and protection.
fn region(at: u64) -> Option<(u64, u64, c_int)> {
    let (mut start, mut size, mut prot) = (0, 0, 0);
    // SAFETY: the host's function; all three are written during the call only.
    let none = unsafe { (host().mem_region)(at, &mut start, &mut size, &mut prot) };
    (none == 0).then_some((start, size, prot))
}

/// The first address of `[a, a + n)` that no readable and writable host mapping holds; its end or a later one when all are held.
fn first_unbacked(a: u64, n: u64) -> u64 {
    let end = a.wrapping_add(n);
    let mut at = a;
    while at < end {
        match region(at) {
            Some((start, size, prot))
                if start <= at && size != 0 && prot & READ_WRITE == READ_WRITE =>
            {
                at = start.wrapping_add(size);
            }
            _ => break,
        }
    }
    at
}

fn in_guest_block(a: u64, n: u64) -> bool {
    let last = a.wrapping_add(n).wrapping_sub(1);
    // SAFETY: the host's function; it takes any address.
    [a, last]
        .into_iter()
        .any(|at| unsafe { (host().guest_as_contains)(at as usize) } != 0)
}

/// Whether `[a, a + n)` may be Unreal heap memory: with the host allocator installed, a range outside the guest block that the
/// host has mapped readable and writable.
///
/// Unreal allocates the stacks of the threads it creates with FMemory (OCTOPATH TRAVELER II's game thread: nnMain at main+0x544
/// mallocs it with 4 KB alignment; its FRunnableThreads take theirs from inside larger allocations, so a stack is not always a
/// block's start, and malloc has no cheap lookup from an interior pointer), and nn::os::CreateThread moves such a stack into the
/// stack region with svcMapMemory, whose source must be backed memory (`hle_svc.c` map_source_backed): this heap lives outside
/// the guest block, so the check refused it and the SDK aborted in MapAliasStack before the game started (the caller has already
/// checked the guest block's own regions).
///
/// The range may span several host mappings: Android's Scudo maps its heap in pieces that /proc/self/maps lists as separate
/// entries (Orbitals' first thread stack, 16 KB at 0x6fd233f000, lay across 0x6fd2301000+0x40000 and the next entry), so each
/// mapping from `a` on is taken in turn, all of them read-write and with no gap between them.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_heap_owns(a: u64, n: u64) -> c_int {
    if zone().is_null() || a == 0 || n == 0 || n > u64::MAX - a || in_guest_block(a, n) {
        return 0;
    }
    c_int::from(first_unbacked(a, n) >= a + n)
}

/// The game's Unreal heap is on the host: a companion's reads and writes of its objects are let through
/// (`rt-companion` `host/memory.rs`).
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_heap_live() -> c_int {
    c_int::from(!zone().is_null())
}

/// Why [`dm_ue_heap_owns`] refuses `[a, a + n)`, in a sentence for MapMemory's refusal line (the host mapping the platform
/// reports around it).
///
/// # Safety
/// `buf` has room for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_ue_heap_why(a: u64, n: u64, buf: *mut c_char, len: usize) {
    let why = if zone().is_null() {
        Line::new(format_args!("no host Unreal heap"))
    } else if in_guest_block(a, n) {
        Line::new(format_args!("inside the guest block"))
    } else {
        let at = first_unbacked(a, n);
        if at >= a.wrapping_add(n) {
            Line::new(format_args!("host mappings cover it read-write"))
        } else if let Some((start, size, prot)) = region(at) {
            Line::new(format_args!(
                "at {}: host mapping {}+{} prot {prot}{}",
                Hex(at),
                Hex(start),
                Hex(size),
                if start > at {
                    " (starts after it: unmapped)"
                } else {
                    " (not read-write)"
                }
            ))
        } else {
            Line::new(format_args!("no host mapping at or after {}", Hex(at)))
        }
    };
    let Some(room) = len.checked_sub(1) else {
        return;
    };
    let why = &why.bytes()[..why.len.min(room)];
    // SAFETY: by the contract; the text and its 0 fit.
    unsafe {
        ptr::copy_nonoverlapping(why.as_ptr(), buf.cast::<u8>(), why.len());
        buf.add(why.len()).write(0);
    }
}

/// Whether the host allocator runs with the UE 4.20 layout (BORDERLANDS 3); set by host_preload before any guest code
/// (`crates/rt-nvn/src/cmd_memory.rs`).
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_malloc_ue4_20() -> c_int {
    c_int::from(LAYOUT.load(Relaxed) == PN_UE4_20)
}

/// The start of a build ID, as `%.8s` prints it.
fn short(build: &[u8]) -> &str {
    std::str::from_utf8(&build[..build.len().min(8)]).unwrap_or("?")
}

/// The host's vtable over the guest's (the trivial slots stay the guest's), and the zone behind it.
///
/// # Safety
/// `main` is a loaded module with a whole vtable of `layout` at `vtable`, and no guest code runs.
unsafe fn fill(main: &PnUeModule, build: &[u8], vtable: u64, layout: i32) {
    let wide = PnUeFns {
        malloc: s_malloc as *const c_void,
        try_malloc: s_try_malloc as *const c_void,
        realloc: s_realloc as *const c_void,
        try_realloc: s_try_realloc as *const c_void,
        free: s_free as *const c_void,
        quantize_size: s_quantize_size as *const c_void,
        allocation_size: s_allocation_size as *const c_void,
        nothing: m_nothing as *const c_void,
    };
    // Unreal Engine 3, with no Try* slots
    let narrow = PnUeFns {
        malloc: s_malloc32 as *const c_void,
        try_malloc: ptr::null(),
        realloc: s_realloc32 as *const c_void,
        try_realloc: ptr::null(),
        quantize_size: s_quantize_size32 as *const c_void,
        allocation_size: s_allocation_size32 as *const c_void,
        ..wide
    };
    LAYOUT.store(layout, Relaxed);
    // SAFETY: by the contract; the host's vtable has room for every layout.
    unsafe {
        let guest = main.base.add(vtable as usize).cast();
        pn_hz_ue_vtable(layout, guest, &wide, &narrow, VTABLE.slots());
        ZONE.store((host().zone_create)(c"guest Unreal heap".as_ptr()), Relaxed);
    }
    *installed() = Some(Installed {
        what: format!("main {}", short(build)),
        base: main.base.expose_provenance(),
        gmalloc: main.gmalloc,
        gmalloc_ptr: main.gmalloc_ptr,
        tls_alloc: main.tls_alloc,
        tls_free: main.tls_free,
    });
}

/// [`fill`] at a row's place, and its vtable in the row's object.
///
/// # Safety
/// As [`fill`]; the row fits main.
unsafe fn take(main: &PnUeModule, build: &[u8], row: &PnUeRow) {
    // SAFETY: by the contract.
    unsafe {
        fill(main, build, row.vtable, row.layout);
        let object = main.base.add(row.obj as usize);
        object.cast::<*const c_void>().write(VTABLE.slots().cast());
    }
    TAKEN.store(true, SeqCst);
}

/// The profile's row of this main build (`DM_UE_MALLOC`), installed when it parses, fits main and finds the allocator's cut
/// there; else false, with a `[RED]` line for a row that is there.
///
/// # Safety
/// `main` is a loaded module, and no guest code runs.
unsafe fn row_install(main: &PnUeModule, build: &[u8]) -> bool {
    let spec = ue_malloc_rows().map_or(&b""[..], CStr::to_bytes);
    if spec.is_empty() {
        return false;
    }
    let id = short(build);
    // What runs when the row is not taken: the rewriter's cut of UE3's GMalloc setup installs the host allocator next, else the
    // game's own allocator stays.
    let then = if main.ue3_obj != 0 {
        "the rewriter's ue3_gmalloc cut installs the host allocator instead"
    } else {
        "Unreal's own allocator runs"
    };
    let row = match find(spec, build) {
        Ok(Some(row)) => row,
        Ok(None) => {
            log(format_args!(
                "[RED] main {id}: the profile's ue_malloc rows are for other main builds: {then}"
            ));
            return false;
        }
        Err(Malformed) => {
            log(format_args!(
                "[RED] main {id}: the profile's ue_malloc rows (DM_UE_MALLOC) are malformed: {then}"
            ));
            return false;
        }
    };
    if let Some(why) = misfit(&row, &main.image) {
        log(format_args!(
            "[RED] main {id}: the profile's ue_malloc row does not fit main ({}): {then}",
            why.to_str().unwrap_or("?")
        ));
        return false;
    }
    // SAFETY: the row fits main.
    unsafe {
        if *main.base.add(row.cut as usize).cast::<u32>() != row.cut_insn {
            log(format_args!(
                "[RED] main {id}: main is rewritten without the allocator cut at main+{} (its patches.tsv): {then}",
                Hex(row.cut)
            ));
            return false;
        }
        take(main, build, &row);
    }
    log(format_args!(
        "main {id}: Unreal's allocator (main+{}, layout {}, the profile's ue_malloc row) runs on a host malloc zone",
        Hex(row.obj),
        layout(row.layout).map_or("?", |l| l.name.to_str().unwrap_or("?"))
    ));
    true
}

/// Puts Unreal's allocator on a host malloc zone, for the builds whose constructor call is cut. Called once the modules are
/// loaded and relocated, before any guest code runs.
///
/// # Safety
/// `main` is NULL or the loaded main with its fixups, read only during this call; `host` lives as long as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_ue_malloc_install(main: *const PnUeModule, host: *const PnUeHost) {
    // The entry is then part of whatever object the linker takes out of the archive for this function.
    black_box(&raw const SET_TLS_ALLOCATOR);
    HOST.store(host.cast_mut(), Relaxed);
    // SAFETY: by the contract.
    let Some(main) = (unsafe { main.as_ref() }) else {
        return;
    };
    // SAFETY: a C string of the module's.
    let build = unsafe { c_bytes(main.build_id) };
    let id = short(build);
    if main.vtable != 0 {
        // Found by the rewriter (ue_malloc.py).
        let layout = pn_hz_ue_layout_at(main.slot);
        if layout < 0 {
            log(format_args!(
                "[RED] main: Unreal's FMallocBinned3 has its name getter at slot {}, a layout the host does not know: Unreal's own allocator runs on cut code",
                main.slot
            ));
            return;
        }
        let host = self::host();
        // SAFETY: the host's function.
        if unsafe { (host.gate_present)(host.gate) } == 0 {
            log(format_args!(
                "[RED] main: the fixups name Unreal's FMallocBinned3 but main has no allocator gate: the allocator would have no vtable"
            ));
            return;
        }
        // SAFETY: the rewriter verified the primary vtable's header in front of the slots. Its RTTI stays in the replacement.
        unsafe {
            let slots = main.base.add(main.vtable as usize);
            let header = slots.cast::<*const c_void>().sub(VTABLE_HEADER);
            ptr::copy_nonoverlapping(header, VTABLE.header(), VTABLE_HEADER);
            fill(main, build, main.vtable, layout);
            (host.gate_set)(host.gate, Some(object_made));
        }
        return;
    }
    // A main without the name to find (Unreal Engine 3) has its profile's fixed-address row, or the rewriter's cut of its GMalloc
    // setup, or both. The row comes first; a row that does not parse or fit main writes nothing.
    // SAFETY: a loaded main, by the contract.
    if unsafe { row_install(main, build) } || main.ue3_obj == 0 {
        return;
    }
    let mut row = PnUeRow::default();
    // SAFETY: `row` is written during the call only; a row that fits has its cut in main's code.
    let why = unsafe {
        let why = pn_hz_ue_rule_row(
            main.ue3_obj,
            main.ue3_vtable,
            main.ue3_cut,
            main.image,
            &mut row,
        );
        if !why.is_null() {
            CStr::from_ptr(why).to_str().ok()
        } else if *main.base.add(row.cut as usize).cast::<u32>() >> 26 != 0x05 {
            Some("the word at its cut is not a b")
        } else {
            None
        }
    };
    if let Some(why) = why {
        log(format_args!(
            "[RED] main {id}: the rewriter cut UE3's GMalloc setup, but its fixups do not fit main ({why}): the allocator has no vtable"
        ));
        return;
    }
    // SAFETY: the row fits main.
    unsafe { take(main, build, &row) };
    log(format_args!(
        "main {id}: Unreal's allocator (main+{}, layout UE3, the rewriter's ue3_gmalloc cut at main+{}) runs on a host malloc zone",
        Hex(row.obj),
        Hex(row.cut)
    ));
}

extern "C" fn tls_alloc(n: usize, a: usize) -> *mut c_void {
    alloc(n, if a > 16 && a <= 4096 { a as u32 } else { 16 })
}

unsafe extern "C" fn tls_free(p: *mut c_void, _n: usize) {
    // SAFETY: the SDK gives back what `tls_alloc` gave it.
    unsafe { release(p) }
}

const SET_TLS_NAME: &CStr = c"_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE";

/// `nn::os::SetMemoryAllocatorForThreadLocal(alloc, free)`: the pair the SDK takes the memory of thread-local storage from, which
/// it calls at once for the main thread.
///
/// Unreal Engine 5.8.1 (Professor Layton and the New World of Steam: nninitStartup main+0x21c514, right after the constructor
/// call the rewriter cuts) hands it a pair that calls FMallocBinned3's own allocate and free on the object directly
/// (main+0x21c520 and +0x21c550, branching to +0x8fb60 and +0x905d0), not through the vtable the host replaced, so with the
/// constructor cut they ran on pools that were never built (a null read at main+0x92214 at 0.37 s). The rewriter names that pair
/// (`ue_malloc.py` tls_pair: both make the cut call's object; fixups `UE_TLS_ALLOC` and `UE_TLS_FREE`). When the SDK is handed
/// exactly the named pair and the host's allocator has the object, it gets the host zone's pair instead: the same memory the
/// vtable gives. Any other pair goes through unchanged (Unreal Engine 4.26 and 4.27's over another allocator, Unreal Engine 5's
/// through the vtable, every other engine's). The SDK's own function does the rest.
unsafe extern "C" fn set_tls_allocator(mut alloc: *const c_void, mut free: *const c_void) {
    static REAL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static ONCE_HOST: AtomicBool = AtomicBool::new(false);
    static ONCE_OWN: AtomicBool = AtomicBool::new(false);
    let mut real = REAL.load(Relaxed);
    if real.is_null() && !HOST.load(Relaxed).is_null() {
        // SAFETY: the host's function, a C string.
        real = unsafe { (host().guest_sym)(SET_TLS_NAME.as_ptr()) };
        REAL.store(real, Relaxed);
    }
    {
        let main = installed();
        let named = main.as_ref().filter(|m| {
            let at = |offset: u64| m.base + offset as usize;
            m.tls_alloc != 0
                && alloc.addr() == at(m.tls_alloc)
                && free.addr() == at(m.tls_free)
                && TAKEN.load(SeqCst)
                && !zone().is_null()
        });
        if let Some(main) = named {
            if first(&ONCE_HOST) {
                log(format_args!(
                    "{}: thread-local storage memory from the host zone, not the game's allocator pair ({alloc:p} / {free:p}): Unreal's allocator runs on the host",
                    main.what
                ));
            }
            alloc = s_tls_alloc as *const c_void;
            free = s_tls_free as *const c_void;
        } else if first(&ONCE_OWN) {
            log(format_args!(
                "nn::os::SetMemoryAllocatorForThreadLocal: the game's own allocator pair ({alloc:p} / {free:p}) passes through"
            ));
        }
    }
    if real.is_null() {
        die(format_args!(
            "nn::os::SetMemoryAllocatorForThreadLocal: no module defines it"
        ));
    }
    // SAFETY: the SDK's function, which takes the two; the lock is free, for it calls the pair.
    unsafe {
        let real: unsafe extern "C" fn(*const c_void, *const c_void) = std::mem::transmute(real);
        real(alloc, free);
    }
}

/// `hle_force_ent` of `hle.h`: a function the loader takes over even where the SDK defines it.
#[repr(C)]
struct ForceEntry {
    name: *const c_char,
    hook: *const c_void,
    why: *const c_char,
}
// SAFETY: constants.
unsafe impl Sync for ForceEntry {}

/// The entry `HLE_FORCE` would make: `loader.c` reads the section through `plat_table("swforce")`. [`dm_ue_malloc_install`] refers
/// to it, so that every host has it.
#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
#[cfg_attr(
    all(unix, not(target_vendor = "apple")),
    unsafe(link_section = "swforce")
)]
static SET_TLS_ALLOCATOR: ForceEntry = ForceEntry {
    name: SET_TLS_NAME.as_ptr(),
    hook: s_set_tls_allocator as *const c_void,
    why: c"the thread-local allocator pair the rewriter names over a cut FMallocBinned3 (ue_malloc.py tls_pair); any other pair passes through".as_ptr(),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_aligned_block_of_64_kb_gets_64_kb() {
        for pages in [false, true] {
            assert_eq!(align_of(0x400000, 4096, pages), 65536);
            assert_eq!(align_of(0x10000, 16384, pages), 65536);
            assert_eq!(align_of(0xf000, 4096, pages), 4096);
            assert_eq!(align_of(0x400000, 131072, pages), 131072);
        }
        assert_eq!(align_of(0x400000, 2048, false), 2048);
    }

    #[test]
    fn ue4_gives_pages_outside_its_small_pools() {
        assert_eq!(align_of(0xf000, 64, true), 4096);
        assert_eq!(align_of(128 * 1024, 16, true), 16);
        assert_eq!(align_of(128 * 1024 + 1, 0, true), 4096);
        assert_eq!(align_of(64, 8192, true), 8192);
        assert_eq!(align_of(0xf000, 64, false), 64);
        assert_eq!(align_of(128 * 1024 + 1, 0, false), 16);
    }

    #[test]
    fn a_16_aligned_block_asks_for_16_bytes_at_least() {
        assert_eq!(
            [0, 1, 8, 16, 17, 4096].map(malloc16_size),
            [16, 16, 16, 16, 17, 4096]
        );
    }

    #[test]
    fn a_long_line_is_cut() {
        let line = Line::new(format_args!("{:600}", "x"));
        assert_eq!((line.len, line.text[0]), (512, b'x'));
    }
}
