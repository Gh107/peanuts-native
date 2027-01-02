// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Runs a test sequence as translated AArch64 code (arm32.md §7): discovery, optional dead-flag elimination,
// codegen, then `mmap(RW)` → copy → `dc cvau`/`ic ivau` → `mprotect(RX)`, and entry through the one shared
// `arm32_core::trampoline` on a reserved 4 GiB guest window laid out as `elf32_builder::layout`. An expected
// `IndirectMiss` runs the interpreter until it reaches a translated entry, as the runtime will, and enters again; any
// other halt, `Fallback` included, ends the run, and an unexpected `Poll` fails it.
//
// Probes installed through `ctx.exit_stub` and `ctx.dispatcher` record x18 and x24 inside CODE (CO-13) and count
// the dispatcher's entries, so a test can tell return-ring hits from misses (CO-09).

use core::arch::asm;
use core::ffi::c_void;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use arm32_core::format::{EntryRecord, HashSlot, build_hash_table};
use arm32_core::interp::{
    self, CodeSource, FlatMemory, GuestMemory, MemFault, compare_exchange_unshared,
};
use arm32_core::{GuestState, HaltReason};
use arm32_xlate::codegen::{self, TranslateOptions};
use arm32_xlate::discover::{DiscoverOptions, Image, Reason, Seed, discover};

use super::elf32_builder::layout;

const PROT_NONE: i32 = 0;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const PROT_EXEC: i32 = 4;
const MAP_PRIVATE: i32 = 0x02;
const MAP_ANONYMOUS: i32 = 0x20;
const MAP_NORESERVE: i32 = 0x4000;
const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, length: usize) -> i32;
    fn mprotect(addr: *mut c_void, length: usize, prot: i32) -> i32;
}

const PAGE: usize = 4096;

fn round_up(n: usize) -> usize {
    n.max(1).div_ceil(PAGE) * PAGE
}

/// The bytes of the test code region: the sequence, zero-filled to whole pages, as `qemu-arm` maps it.
pub fn code_region_len(code_len: usize) -> usize {
    round_up(code_len)
}

/// Translated code: `mmap(RW)`, copy, cache maintenance, `mprotect(RX)`.
pub struct ExecBuf {
    pub ptr: *mut u8,
    len: usize,
}

impl ExecBuf {
    pub fn new(code: &[u8]) -> ExecBuf {
        let len = round_up(code.len());
        // SAFETY: a fresh anonymous private mapping; it is written, flushed, then made RX before anything runs.
        unsafe {
            let p = mmap(
                core::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(p, MAP_FAILED, "mmap code failed");
            core::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
            flush_icache(p as usize, len);
            assert_eq!(mprotect(p, len, PROT_READ | PROT_EXEC), 0, "mprotect RX");
            ExecBuf {
                ptr: p as *mut u8,
                len,
            }
        }
    }
}

impl Drop for ExecBuf {
    fn drop(&mut self) {
        // SAFETY: mapped in `ExecBuf::new`.
        unsafe {
            let _ = munmap(self.ptr as *mut c_void, self.len);
        }
    }
}

/// Cleans the data cache to the point of unification and invalidates the instruction cache over a range, with the
/// line sizes CTR_EL0 gives (what `__clear_cache` does).
unsafe fn flush_icache(start: usize, len: usize) {
    let ctr: u64;
    // SAFETY: CTR_EL0 is readable at EL0 on Linux.
    unsafe { asm!("mrs {c}, ctr_el0", c = out(reg) ctr, options(nomem, nostack)) };
    let dline = 4usize << ((ctr >> 16) & 0xF);
    let iline = 4usize << (ctr & 0xF);
    let end = start + len;
    let mut p = start & !(dline - 1);
    while p < end {
        // SAFETY: the range is mapped.
        unsafe { asm!("dc cvau, {p}", p = in(reg) p, options(nostack)) };
        p += dline;
    }
    // SAFETY: barriers only.
    unsafe { asm!("dsb ish", options(nostack)) };
    p = start & !(iline - 1);
    while p < end {
        // SAFETY: the range is mapped.
        unsafe { asm!("ic ivau, {p}", p = in(reg) p, options(nostack)) };
        p += iline;
    }
    // SAFETY: barriers only.
    unsafe { asm!("dsb ish", "isb", options(nostack)) };
}

/// The 4 GiB guest window, `PROT_NONE` but for the code region (read-only, as `qemu-arm` maps it) and the test
/// page (read-write).
pub struct Window {
    pub base: *mut u8,
    pub code_len: usize,
}

const WINDOW_LEN: usize = 1 << 32;

// SAFETY: the window is plain memory; tests that share it synchronise through the guest program itself.
unsafe impl Send for Window {}
// SAFETY: as above.
unsafe impl Sync for Window {}

impl Window {
    pub fn new(code: &[u8], page: &[u8]) -> Window {
        assert!(page.len() <= layout::PAGE_SIZE);
        let code_len = code_region_len(code.len());
        // SAFETY: reserves address space only; the two regions are opened below and stay inside it.
        unsafe {
            let base = mmap(
                core::ptr::null_mut(),
                WINDOW_LEN,
                PROT_NONE,
                MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE,
                -1,
                0,
            );
            assert_ne!(base, MAP_FAILED, "mmap guest window failed");
            let base = base as *mut u8;
            let code_at = base.add(layout::CODE as usize);
            assert_eq!(
                mprotect(code_at as *mut c_void, code_len, PROT_READ | PROT_WRITE),
                0
            );
            core::ptr::copy_nonoverlapping(code.as_ptr(), code_at, code.len());
            assert_eq!(mprotect(code_at as *mut c_void, code_len, PROT_READ), 0);
            let page_at = base.add(layout::PAGE as usize);
            assert_eq!(
                mprotect(
                    page_at as *mut c_void,
                    layout::PAGE_SIZE,
                    PROT_READ | PROT_WRITE
                ),
                0
            );
            core::ptr::copy_nonoverlapping(page.as_ptr(), page_at, page.len());
            Window { base, code_len }
        }
    }

    /// The test page now.
    pub fn page(&self) -> Vec<u8> {
        let mut out = vec![0u8; layout::PAGE_SIZE];
        // SAFETY: the page is mapped readable.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.base.add(layout::PAGE as usize),
                out.as_mut_ptr(),
                out.len(),
            );
        }
        out
    }

    /// The host address of guest address `addr` in the test page.
    pub fn page_ptr(&self, addr: u32) -> *mut u8 {
        assert!((layout::PAGE..layout::PAGE + layout::PAGE_SIZE as u32).contains(&addr));
        // SAFETY: inside the mapped page.
        unsafe { self.base.add(addr as usize) }
    }

    fn readable(&self, addr: u32, len: usize) -> bool {
        let (a, end) = (addr as u64, addr as u64 + len as u64);
        let code = layout::CODE as u64..layout::CODE as u64 + self.code_len as u64;
        let page = layout::PAGE as u64..layout::PAGE as u64 + layout::PAGE_SIZE as u64;
        (code.contains(&a) && end <= code.end) || (page.contains(&a) && end <= page.end)
    }

    fn writable(&self, addr: u32, len: usize) -> bool {
        let (a, end) = (addr as u64, addr as u64 + len as u64);
        a >= layout::PAGE as u64 && end <= layout::PAGE as u64 + layout::PAGE_SIZE as u64
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: mapped in `Window::new`.
        unsafe {
            let _ = munmap(self.base as *mut c_void, WINDOW_LEN);
        }
    }
}

/// The window as the interpreter sees it, for the instructions translated code hands back.
struct WindowMem<'a>(&'a Window);

impl GuestMemory for WindowMem<'_> {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
        if !self.0.readable(addr, buf.len()) {
            return Err(MemFault { addr });
        }
        // SAFETY: checked readable.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.0.base.add(addr as usize),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        Ok(())
    }

    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
        if !self.0.writable(addr, data.len()) {
            return Err(MemFault { addr });
        }
        // SAFETY: checked writable.
        unsafe {
            core::ptr::copy_nonoverlapping(
                data.as_ptr(),
                self.0.base.add(addr as usize),
                data.len(),
            )
        };
        Ok(())
    }

    // Only the test thread touches the window, so plain accesses keep every order.
    fn read_acquire(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
        self.read(addr, buf)
    }

    fn write_release(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
        self.write(addr, data)
    }

    fn compare_exchange(
        &mut self,
        addr: u32,
        size: u32,
        expected: u64,
        new: u64,
        _release: bool,
    ) -> Result<bool, MemFault> {
        compare_exchange_unshared(self, addr, size, expected, new)
    }
}

/// The code region for the interpreter, with the translated entries, so it hands back where translated code can
/// take over.
pub struct EntrySource<'a> {
    pub code: &'a FlatMemory,
    pub entries: &'a BTreeSet<u32>,
}

impl CodeSource for EntrySource<'_> {
    fn fetch16(&self, addr: u32) -> Option<u16> {
        self.code.fetch16(addr)
    }

    fn is_entry(&self, key: u32) -> bool {
        self.entries.contains(&key)
    }
}

/// The guest half of every ring slot starts invalid, so nothing hits before a call fills it (arm32.md §5.2).
pub struct Ring {
    pub slots: Box<[u64; 128]>,
}

impl Ring {
    pub fn new() -> Ring {
        let mut slots = Box::new([0u64; 128]);
        for s in &mut slots[..64] {
            *s = u64::MAX;
        }
        Ring { slots }
    }
}

/// A translated program, ready to enter any number of times.
pub struct Translated {
    /// Holds the code mapped for as long as the table points into it.
    _exec: ExecBuf,
    pub table: Vec<HashSlot>,
    pub shift: u32,
    pub entries: BTreeSet<u32>,
}

/// Discovers from `seeds`, optionally runs dead-flag elimination, translates and builds the hash table.
pub fn translate(code: &[u8], seeds: &[u32], optimized: bool) -> Result<Translated, String> {
    translate_keeping(code, seeds, optimized, false)
}

/// [`translate`], but with `untranslated` set the blocks left to the interpreter stay, as in the runtime.
fn translate_keeping(
    code: &[u8],
    seeds: &[u32],
    optimized: bool,
    untranslated: bool,
) -> Result<Translated, String> {
    let image = Image {
        base: layout::CODE,
        bytes: code,
        text: 0..code.len() as u32,
    };
    let seeds: Vec<Seed> = seeds
        .iter()
        .map(|&key| Seed {
            key,
            reason: Reason::Entry,
        })
        .collect();
    let modules = [image];
    let d = discover(&modules, &seeds, &DiscoverOptions::default());
    if !d.diagnostics.is_empty() {
        return Err(format!("discovery diagnostics: {:?}", d.diagnostics));
    }
    let compiled = codegen::translate(
        &modules,
        &d,
        &[],
        &TranslateOptions {
            optimize: optimized,
        },
    )
    .map_err(|e| format!("codegen: {e:?}"))?;
    // a block handed to the interpreter would hide a code generation gap from the comparison
    if !untranslated && !compiled.untranslated.is_empty() {
        return Err(format!("untranslated blocks: {:?}", compiled.untranslated));
    }
    let exec = ExecBuf::new(&compiled.code);
    let (table, shift) = build_hash_table(&compiled.entries, exec.ptr as u64)
        .map_err(|e| format!("hash table: {e:?}"))?;
    let entries = compiled
        .entries
        .iter()
        .map(|e: &EntryRecord| e.key)
        .collect();
    Ok(Translated {
        _exec: exec,
        table,
        shift,
        entries,
    })
}

/// x18 and x24 must survive translated code (CO-13).
pub const X18_SENTINEL: u64 = 0x1818_5EED_0018_0018;
pub const X24_SENTINEL: u64 = 0x2424_5EED_0024_0024;
static X18_SENT: AtomicU64 = AtomicU64::new(X18_SENTINEL);
static X24_SENT: AtomicU64 = AtomicU64::new(X24_SENTINEL);
static EXIT_SEEN: AtomicU64 = AtomicU64::new(0);
static X18_EXIT: AtomicU64 = AtomicU64::new(0);
static X24_EXIT: AtomicU64 = AtomicU64::new(0);
/// Nonzero once a dispatch saw x18 or x24 changed (the XOR with the sentinel).
static BAD: AtomicU64 = AtomicU64::new(0);
static DISPATCHES: AtomicU64 = AtomicU64::new(0);
/// The probes use one set of statics, so probed runs take turns.
static PROBE_LOCK: Mutex<()> = Mutex::new(());

// Android reserves x18 for ShadowCallStack. Sample it without writing it before calling
// the shared trampoline. The exit and dispatch probes run inside CODE's register state and touch only registers
// that are scratch there (x15 at exit; x17 and x26 in the dispatcher) and no flags.
core::arch::global_asm!(
    ".globl pn_difftest_enter",
    ".p2align 4",
    "pn_difftest_enter:",
    "str  x24, [sp, #-32]!",
    "str  x30, [sp, #16]",
    "adrp x9, {s18}",
    ".if {android}",
    "str  x18, [x9, :lo12:{s18}]",
    ".else",
    "str  x18, [sp, #8]",
    "ldr  x18, [x9, :lo12:{s18}]",
    ".endif",
    "adrp x9, {s24}",
    "ldr  x24, [x9, :lo12:{s24}]",
    "bl   pn_arm32_trampoline_enter",
    "ldr  x30, [sp, #16]",
    ".if !{android}",
    "ldr  x18, [sp, #8]",
    ".endif",
    "ldr  x24, [sp], #32",
    "ret",
    ".p2align 4",
    "pn_difftest_exit:",
    "adrp x15, {seen}",
    "str x19, [x15, :lo12:{seen}]", // non-null context pointer
    "adrp x15, {e18}",
    "str  x18, [x15, :lo12:{e18}]",
    "adrp x15, {e24}",
    "str  x24, [x15, :lo12:{e24}]",
    "b    pn_arm32_trampoline_exit",
    ".p2align 4",
    "pn_difftest_dispatch:",
    "adrp x17, {count}",
    "ldr  x26, [x17, :lo12:{count}]",
    "add  x26, x26, #1",
    "str  x26, [x17, :lo12:{count}]",
    "adrp x17, {s24}",
    "ldr  x26, [x17, :lo12:{s24}]",
    "eor  x26, x26, x24",
    "cbnz x26, 1f",
    "adrp x17, {s18}",
    "ldr  x26, [x17, :lo12:{s18}]",
    "eor  x26, x26, x18",
    "cbz  x26, 2f",
    "1:",
    "adrp x17, {bad}",
    "str  x26, [x17, :lo12:{bad}]",
    "2:",
    "b    pn_arm32_trampoline_dispatch",
    android = const cfg!(target_os="android") as usize,
    seen = sym EXIT_SEEN,
    s18 = sym X18_SENT,
    s24 = sym X24_SENT,
    e18 = sym X18_EXIT,
    e24 = sym X24_EXIT,
    bad = sym BAD,
    count = sym DISPATCHES,
);

unsafe extern "C" {
    fn pn_difftest_enter(ctx: *mut GuestState) -> u32;
    fn pn_difftest_exit();
    fn pn_difftest_dispatch();
}

#[test]
fn unexpected_handbacks_fail_before_interpretation() {
    use super::elf32_builder::{Code, StateIn, code_bytes};
    let code = code_bytes(Code::A32(&[0xE12F_FF10, 0xE280_1001])); // bx r0; add r1,r0,#1
    let mut t = translate(&code, &[layout::CODE], false).unwrap();
    let mut init = super::three_way::guest_state(&StateIn::default());
    init.r[0] = layout::CODE + 4;
    let failure = |t: &Translated, init: &GuestState| {
        run(t, &code, init, &[], 2, None)
            .err()
            .expect("native error")
    };
    assert!(failure(&t, &init).contains("unexpected miss"));
    init.halt_req = 1;
    assert!(failure(&t, &init).contains("unexpected native Poll"));
    init.halt_req = 0;
    t.entries.clear();
    assert!(failure(&t, &init).contains("missing native entry"));
}

/// How a native run ended.
pub struct Native {
    pub state: GuestState,
    pub page: Vec<u8>,
    /// Expected `IndirectMiss` halts the interpreter took over.
    pub handbacks: u32,
    /// Dispatcher entries over the whole run (hash lookups: return-ring misses and other indirect branches).
    pub dispatches: u64,
}

/// Runs `t` from `init` (its guest fields; the runtime fields are filled in here) until a halt the interpreter
/// cannot take over, or `max_entries` entries.
pub fn run(
    t: &Translated,
    code: &[u8],
    init: &GuestState,
    page: &[u8],
    max_entries: u32,
    expected_miss: Option<u32>,
) -> Result<Native, String> {
    let window = Window::new(code, page);
    let mut code_src = FlatMemory::new(layout::CODE, window.code_len);
    code_src
        .write(layout::CODE, code)
        .map_err(|e| format!("code source: {e:?}"))?;
    let src = EntrySource {
        code: &code_src,
        entries: &t.entries,
    };
    let mut ring = Ring::new();
    let mut st = init.clone();
    st.guest_base = window.base as u64;
    st.hash_table = t.table.as_ptr() as u64;
    st.hash_shift = t.shift;
    st.ring = ring.slots.as_mut_ptr() as u64;
    st.ring_index = 0;
    st.exit_stub = pn_difftest_exit as *const () as usize as u64;
    st.dispatcher = pn_difftest_dispatch as *const () as usize as u64;

    let _turn = PROBE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    DISPATCHES.store(0, Ordering::SeqCst);
    BAD.store(0, Ordering::SeqCst);
    let (mut entries_run, mut handbacks) = (0u32, 0u32);
    let key = st.r[15] | u32::from(st.thumb);
    if !t.entries.contains(&key) || st.it_state != 0 {
        return Err(format!(
            "missing native entry {key:#x} or nonzero initial ITSTATE"
        ));
    }
    loop {
        if entries_run >= max_entries {
            return Err(format!("still running after {max_entries} entries"));
        }
        entries_run += 1;
        EXIT_SEEN.store(0, Ordering::SeqCst);
        X18_EXIT.store(0, Ordering::SeqCst);
        X24_EXIT.store(0, Ordering::SeqCst);
        let dispatches_before = DISPATCHES.load(Ordering::SeqCst);
        // SAFETY: the code, table, ring and window live to the end of this function; the window reserves the whole
        // 4 GiB a 32-bit guest address can reach from `guest_base`; the probes obey arm32.md §3 where they run. A test
        // sequence that touches memory outside its two regions faults the test process.
        let raw = unsafe { pn_difftest_enter(&mut st) };
        let reason = HaltReason::from_u32(raw).ok_or("bad halt reason")?;
        let (x18, x24) = (
            X18_EXIT.load(Ordering::SeqCst),
            X24_EXIT.load(Ordering::SeqCst),
        );
        // The dispatcher's miss and poll paths branch to the trampoline's exit directly, not through
        // `ctx.exit_stub` (arm32.md §5.3), so the exit probe does not run there; the dispatch probe checked x18 and x24
        // on the way in.
        let seen = EXIT_SEEN.load(Ordering::SeqCst) != 0;
        let via_dispatcher = !seen
            && matches!(reason, HaltReason::IndirectMiss | HaltReason::Poll)
            && DISPATCHES.load(Ordering::SeqCst) > dispatches_before;
        if !via_dispatcher
            && (!seen || x18 != X18_SENT.load(Ordering::SeqCst) || x24 != X24_SENTINEL)
        {
            return Err(format!(
                "CO-13: x18 = {x18:#x}, x24 = {x24:#x} at exit ({reason:?})"
            ));
        }
        let bad = BAD.load(Ordering::SeqCst);
        if bad != 0 {
            return Err(format!(
                "CO-13: x18 or x24 changed before a dispatch ({bad:#x})"
            ));
        }
        // Compare terminal halts (especially Fallback) before anything can overwrite
        // halt_info. Only explicitly expected misses may resume in the interpreter.
        match reason {
            HaltReason::IndirectMiss => {
                let resume = st.r[15] | u32::from(st.thumb);
                if handbacks != 0
                    || expected_miss != Some(resume)
                    || st.halt_info != resume
                    || st.it_state != 0
                    || t.entries.contains(&resume)
                    || !via_dispatcher
                {
                    return Err(format!(
                        "unexpected miss at {resume:#x}, info {:#x}",
                        st.halt_info
                    ));
                }
                handbacks += 1;
                let r = interp::run(&mut st, &mut WindowMem(&window), &src, 1_000_000);
                if r != HaltReason::None {
                    return finish(st, &window, handbacks);
                }
            }
            HaltReason::Poll => {
                return Err(format!(
                    "unexpected native Poll at {:#x}, IT {:#x}",
                    st.r[15], st.it_state
                ));
            }
            _ => return finish(st, &window, handbacks),
        }
    }
}

fn finish(state: GuestState, window: &Window, handbacks: u32) -> Result<Native, String> {
    Ok(Native {
        state,
        page: window.page(),
        handbacks,
        dispatches: DISPATCHES.load(Ordering::SeqCst),
    })
}

/// Enters `t` without the probes, for tests that run several guest threads at once on one window.
///
/// # Safety
///
/// `window` holds the program `t` was translated from; the program touches only the window's two regions.
pub unsafe fn enter_plain(t: &Translated, window: &Window, init: &GuestState) -> GuestState {
    let mut ring = Ring::new();
    let mut st = init.clone();
    st.guest_base = window.base as u64;
    st.hash_table = t.table.as_ptr() as u64;
    st.hash_shift = t.shift;
    st.ring = ring.slots.as_mut_ptr() as u64;
    // SAFETY: the caller's guarantees; the ring, table and code outlive the call.
    let reason = unsafe { arm32_core::trampoline::enter(&mut st) };
    assert_eq!(reason as u32, st.halt_reason);
    st
}

/// A compare-and-swap loop whose STREX shares a block with an interpreter-only CRC32: code generation gives the
/// interpreter the LDREX's block too (arm32.md §6.3). Run as the runtime will: each `Halt Fallback` goes to the
/// interpreter one instruction at a time, across entries while a reservation is open, then native code resumes. The
/// store succeeds on the first try and the loop ends at the UDF. With the LDREX translated it failed every time.
#[test]
fn an_exclusive_pair_runs_whole_in_the_interpreter() {
    use super::elf32_builder::{Code, StateIn, code_bytes};
    use arm32_core::lower::fallback;
    const C: u32 = layout::CODE;
    let code = code_bytes(Code::A32(&[
        0xE190_1F9F, // loop: ldrex r1, [r0]
        0xE151_0002, // cmp r1, r2
        0x1A00_0003, // bne out
        0xE180_3F94, // strex r3, r4, [r0]
        0xE145_5046, // crc32w r5, r5, r6 (interpreter only)
        0xE353_0000, // cmp r3, #0
        0x1AFF_FFF8, // bne loop
        0xE7F0_00F0, // out: udf #0
    ]));
    let page = vec![0u8; 64];
    let mut si = StateIn::default();
    si.r[0] = layout::PAGE + 0x10;
    si.r[4] = 0x1234_5678;
    let t = translate_keeping(&code, &[C], false, true).unwrap();
    assert_eq!(t.entries, BTreeSet::from([C, C + 12, C + 28]));
    let window = Window::new(&code, &page);
    let mut code_src = FlatMemory::new(C, window.code_len);
    code_src.write(C, &code).unwrap();
    let src = EntrySource {
        code: &code_src,
        entries: &t.entries,
    };
    let mut st = super::three_way::guest_state(&si);
    st.r[15] = C;
    let mut handbacks = 0;
    let end = loop {
        assert!(handbacks < 4, "still looping after {handbacks} handbacks");
        // SAFETY: the window holds the program, which touches only its two regions.
        st = unsafe { enter_plain(&t, &window, &st) };
        if (st.halt_reason, st.halt_info) != (HaltReason::Fallback as u32, fallback::NO_CODEGEN) {
            break HaltReason::from_u32(st.halt_reason).unwrap();
        }
        handbacks += 1;
        st.excl_valid = 0; // native entry leaves no software reservation
        let reason = loop {
            match interp::run(&mut st, &mut WindowMem(&window), &src, 1) {
                HaltReason::Poll => {}
                HaltReason::None if st.excl_valid != 0 => {}
                other => break other,
            }
        };
        if reason != HaltReason::None {
            break reason;
        }
    };
    let mut word = [0u8; 4];
    WindowMem(&window)
        .read(layout::PAGE + 0x10, &mut word)
        .unwrap();
    assert_eq!(
        (end, st.r[15], st.r[3], u32::from_le_bytes(word), handbacks),
        (HaltReason::Undefined, C + 28, 0, 0x1234_5678, 1)
    );
}
