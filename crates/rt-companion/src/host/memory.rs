// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's memory for the companion runtime. The game's addresses are the host's, so a read inside a mapped range is a copy.
//!
//! What is readable (the guest block's regions from `/proc/self/maps`, and the modules) is cached, refreshed every 2 s by the
//! tick thread and after a miss. Outside it the kernel decides (`process_vm_readv`): a system call per read was the runtime's
//! whole cost once, 15 % of the process for about 700 reads a tick.

use super::c::{self, Priority, User, logcat, modules};
use super::copy;
use super::text::{Text, find, hex, is_space};
use rt_config::log::Hex;
use std::ffi::{OsStr, c_int};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};

/// The name the host gives the guest block's mappings.
pub const GUEST: &[u8] = b"[anon:nxnative guest]";
/// Breath of the Wild's block was in 4,414 pieces between 2,103 placed GPU segments after a few minutes (the segments have
/// other names and end a run). A cache of 512 kept the lowest, and every read above them was a system call: the companion
/// took half a core. A block in more pieces than this still loses the highest ones, and says so once.
const MOST_RANGES: usize = 16384;

#[derive(Clone, Copy)]
pub struct Range {
    pub from: u64,
    pub to: u64,
}

/// By address. Held only for a look or the swap of a refresh, never by a thread of the game's.
static READABLE: Mutex<Vec<Range>> = Mutex::new(Vec::new());
static REFRESHED_MS: AtomicI64 = AtomicI64::new(0);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    (c::now_ns() / 1_000_000) as i64
}

/// A line of `/proc/self/maps`: the range, its protection, and the five fields' rest, which is the name.
pub struct Mapping<'a> {
    pub range: Range,
    pub protection: &'a [u8],
    pub name: &'a [u8],
}

impl<'a> Mapping<'a> {
    pub fn parse(line: &'a [u8]) -> Option<Self> {
        let (from, rest) = hex(line)?;
        let (to, rest) = hex(rest.strip_prefix(b"-")?)?;
        let mut rest = rest.trim_ascii();
        let mut field = || {
            let end = rest.iter().position(is_space).unwrap_or(rest.len());
            let (field, after) = rest.split_at(end);
            rest = after.trim_ascii_start();
            field
        };
        let protection = field();
        for _ in ["offset", "device", "inode"] {
            field();
        }
        Some(Self {
            range: Range { from, to },
            protection,
            name: rest,
        })
    }
}

/// The lines of `/proc/self/maps`, one at a time: a game has thousands.
pub fn each_mapping(mut each: impl FnMut(&[u8])) {
    let Ok(file) = File::open("/proc/self/maps") else {
        return;
    };
    let mut file = BufReader::new(file);
    let mut line = Vec::with_capacity(512);
    while matches!(file.read_until(b'\n', &mut line), Ok(1..)) {
        each(&line);
        line.clear();
    }
}

/// The readable regions of the guest block, neighbours joined. The GPU's dirty tracking takes and gives back the write
/// protection of single pages all the time, which cuts the block into many regions; joined it is a handful, whatever its
/// pages' protection is.
fn scan_readable(ranges: &mut Vec<Range>) {
    let modules = ranges.len();
    each_mapping(|line| {
        if find(line, GUEST).is_none() {
            return; // the name first: most lines are not the game's, and need no parsing
        }
        let Some(m) = Mapping::parse(line).filter(|m| m.protection.starts_with(b"r")) else {
            return;
        };
        let full = ranges.len() >= MOST_RANGES;
        match ranges[modules..].last_mut() {
            Some(last) if last.to == m.range.from => last.to = m.range.to,
            _ if full => {}
            _ => ranges.push(m.range),
        }
    });
}

/// One at a time, into a buffer of its own; a thread that finds one under way leaves it to that one.
pub fn refresh() {
    static NEXT: Mutex<Vec<Range>> = Mutex::new(Vec::new());
    static SAID: AtomicBool = AtomicBool::new(false);
    let mut next = match NEXT.try_lock() {
        Ok(next) => next,
        Err(TryLockError::Poisoned(next)) => next.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    next.clear();
    // the modules first: the block's pieces can fill the table, the modules' code and data are read every tick
    let of_the_pack = modules().filter(|m| m.is_loaded() && !m.is_nro());
    next.extend(of_the_pack.take(MOST_RANGES).map(|m| Range {
        from: m.base(),
        to: m.end(),
    }));
    scan_readable(&mut next);
    if next.len() == MOST_RANGES && !SAID.swap(true, Relaxed) {
        logcat(
            Priority::Info,
            format_args!(
                "companion: the guest block is in more readable pieces than the read cache holds ({MOST_RANGES}): reads above them go through the kernel (logged once)"
            ),
        );
    }
    next.sort_unstable_by_key(|r| r.from);
    std::mem::swap(&mut *lock(&READABLE), &mut *next);
    REFRESHED_MS.store(now_ms(), SeqCst);
}

/// Before a tick: refreshes a cache older than 2 s.
pub fn refresh_when_old(now_ms: i64) {
    if now_ms - REFRESHED_MS.load(SeqCst) > 2000 {
        refresh();
    }
}

/// The span lies inside one cached range.
pub fn is_cached(at: u64, len: usize) -> bool {
    let ranges = lock(&READABLE);
    let after = ranges.partition_point(|r| r.from <= at);
    let range = after.checked_sub(1).map(|i| ranges[i]);
    range.is_some_and(|r| at < r.to && len as u64 <= r.to - at)
}

// ---- main's code as its file has it ----

/// The runs of main the rewriter changed (`packer/patch_nso.py`: x18 sites, cuts, patches; `main.changed.tsv`) with the
/// file's own bytes of them (`main.orig.bin`). A module that hashes a function to know the build, or decodes its instructions
/// for an address, fails on every function with such a run (Fire Emblem: Three Houses: 2 of the 42 its monastery map needs, so
/// the page waited for ever). So a read gets the file's bytes there, and no pointer into that part of main is handed out.
struct Original {
    runs: Vec<Run>,
    bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Run {
    from: u64,
    len: u64,
    /// in `bytes`
    at: usize,
}

static ORIGINAL: OnceLock<Original> = OnceLock::new();

impl Original {
    fn from(&self) -> u64 {
        self.runs[0].from
    }

    fn to(&self) -> u64 {
        self.runs.last().map_or(0, |r| r.from + r.len)
    }

    /// The runs that share a byte with the span.
    fn in_span(&self, at: u64, len: usize) -> impl Iterator<Item = &Run> {
        let end = at.saturating_add(len as u64);
        let first = self.runs.partition_point(|r| r.from + r.len <= at);
        self.runs[first..].iter().take_while(move |r| r.from < end)
    }

    fn apply(&self, at: u64, out: &mut [u8]) {
        let end = at + out.len() as u64;
        if at >= self.to() || end <= self.from() {
            return; // most reads are not of main's code
        }
        for run in self.in_span(at, out.len()) {
            let (from, to) = (run.from.max(at), (run.from + run.len).min(end));
            let bytes = &self.bytes[run.at + (from - run.from) as usize..][..(to - from) as usize];
            out[(from - at) as usize..][..bytes.len()].copy_from_slice(bytes);
        }
    }
}

/// Loads the runs of main once. A pack made before the rewriter wrote `main.orig.bin` has none: the runtime then reads the
/// rewritten code, as before, until the game is built again.
pub fn load_original(main: u64) {
    let Some(dir) = c::main_dir().filter(|_| ORIGINAL.get().is_none()) else {
        return;
    };
    let dir = Path::new(OsStr::from_bytes(dir.to_bytes()));
    let Ok(table) = std::fs::read(dir.join("main.changed.tsv")) else {
        return;
    };
    let mut runs = Vec::new();
    let mut size = 0;
    for line in table.split(|b| *b == b'\n') {
        let Some((offset, rest)) = hex(line.trim_ascii_start()) else {
            continue; // (a comment)
        };
        let Some((len @ 1..=0x100_0000, _)) = hex(rest.trim_ascii_start()) else {
            continue;
        };
        runs.push(Run {
            from: main + offset,
            len,
            at: size,
        });
        size += len as usize;
    }
    let file = if runs.is_empty() {
        Err(io::ErrorKind::NotFound.into())
    } else {
        File::open(dir.join("main.orig.bin"))
    };
    let missing = file.is_err();
    let mut bytes = Vec::new();
    let whole = file
        .and_then(|f| f.take(size as u64 + 1).read_to_end(&mut bytes))
        .is_ok_and(|n| n == size);
    if !whole {
        logcat(
            Priority::Info,
            format_args!(
                "companion: {} ({} changed runs of main, {size} bytes): the runtime reads main's code as rewritten; build the game again for the file's own bytes",
                if missing {
                    "no main.orig.bin in the pack"
                } else {
                    "main.orig.bin is not the size main.changed.tsv says"
                },
                runs.len()
            ),
        );
        return;
    }
    logcat(
        Priority::Info,
        format_args!(
            "companion: main's code is read as its file has it ({} rewritten runs, {size} bytes from main.orig.bin)",
            runs.len()
        ),
    );
    let _ = ORIGINAL.set(Original { runs, bytes });
}

/// For a package's load plan (`rt/peanuts_helper.cpp`): 1 when the span holds a run of main the rewriter changed or moved, or
/// when its list is not there.
pub extern "C" fn code_rewritten(_: User, at: u64, len: usize) -> c_int {
    let any = |o: &Original| o.in_span(at, len).next().is_some();
    ORIGINAL.get().is_none_or(any).into()
}

// ---- the helper block ----

/// The block handed out last (the load plan's mailbox is in it): a companion may read, write and point into it.
static HELPER: (AtomicU64, AtomicU64) = (AtomicU64::new(0), AtomicU64::new(0));

/// Room for a package's guest helper (`rt/peanuts_helper.cpp`). It is guest code for the host's thread pause from now on
/// (`hle_thread.c`): a game thread that runs the helper is stopped as one that runs the game.
pub extern "C" fn code_block(_: User, size: usize) -> u64 {
    let at = find_code_block(size).unwrap_or(0);
    if at != 0 {
        let end = at + size as u64;
        c::dm_guest_code_range(at, end);
        HELPER.1.store(end, SeqCst);
        HELPER.0.store(at, SeqCst);
    }
    at
}

/// `linux/mman.h`; the libc crate does not have it for Android.
const MAP_FIXED_NOREPLACE: c_int = 0x100000;

fn find_code_block(size: usize) -> Option<u64> {
    let main = c::module(b"main")?;
    if size == 0 || size & 0x3FFF != 0 {
        return None;
    }
    let len = size as u64;
    let (patch_off, patch_len) = main.patch();
    // the end of the gap the loader leaves closed between a patch area before main and its base (loader.c map_image: 16 or
    // 32 MB, of which the patches take a few)
    if patch_off < 0 && patch_off.unsigned_abs() >= patch_len + len {
        let at = main.base() - len;
        let open = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: closed pages the loader keeps before main: nobody uses them.
        unsafe {
            let block: *mut u8 = std::ptr::with_exposed_provenance_mut(at as usize);
            if libc::mprotect(block.cast(), size, open) != 0 {
                return None;
            }
            block.write_bytes(0, size);
        }
        return Some(at);
    }
    // Past the last module, not past main: the modules stand back to back (loader.c's module arena), so with others after main
    // there is no free page behind it (Pokemon Sword). A branch reaches 128 MB either way: the search ends 120 MB from main's
    // base, and the helper's own linking refuses a branch that does not reach
    let reach = main.base() + (120 << 20);
    let tail = c::dm_module_arena_tail(size).expose_provenance() as u64;
    if tail != 0 && tail.wrapping_add(len) <= reach {
        return Some(tail);
    }
    let of_the_pack = modules().filter(|m| !m.is_nro()).map(c::Module::end);
    let top = of_the_pack.fold(main.end(), u64::max);
    let mut at = (top + 0xFFFF) & !0xFFFF;
    while at + len <= reach {
        // SAFETY: a new mapping, which the kernel refuses where there is one already.
        unsafe {
            let got = libc::mmap(
                std::ptr::with_exposed_provenance_mut(at as usize),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
                -1,
                0,
            );
            if got.expose_provenance() as u64 == at {
                return Some(at);
            }
            if got != libc::MAP_FAILED {
                libc::munmap(got, size);
            }
        }
        at += 0x10000;
    }
    None
}

/// The game's heap for a module's `get_heap_begin` (Pokemon Sword's companion reads everything from the heap's start).
pub unsafe extern "C" fn heap_range(_: User, base: *mut u64, open: *mut u64) {
    let mut n = 0;
    // SAFETY: the runtime's variables.
    unsafe {
        c::dm_guest_heap_range(base, &mut n);
        *open = n as u64;
    }
}

// ---- reads and writes ----

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Read,
    Write,
    Pointer,
}

/// What a companion may reach: the game's memory and nothing else. A package names addresses (a manifest point can start from
/// an absolute one and follow pointers), and the kernel would copy to and from any page of the process. So a span must lie in
/// - the guest block (the reservation itself, so a segment the GPU side placed in it stays reachable), and for a write or a
///   pointer only on pages the host's bookkeeping says are mapped now: the read cache is up to 2 s old, a heap the game shrank
///   or alias pages it unmapped are closed at once, and a module's loads through a pointer are its own, which no hook takes;
/// - a loaded module's image, or the package's helper block;
/// - for a read only: the host's shared font mappings (rt-horizon `host_os/pl.rs`), which Echoes of Wisdom's font reader looks at;
/// - for a read or a write only: anything outside the guest block when the host runs the game's Unreal heap (`rt-horizon`
///   `ue_malloc/heap.rs`): Octopath Traveler 0's and Dragon Quest III's companions read and write their objects there, and that
///   heap is not told apart from the host's other memory.
fn is_allowed(at: u64, len: usize, access: Access) -> bool {
    let Some(last) = (len as u64)
        .checked_sub(1)
        .and_then(|more| at.checked_add(more))
    else {
        return false;
    };
    let in_block = |at: u64| c::dm_guest_as_contains(at as usize) != 0;
    if in_block(at) {
        return in_block(last)
            && (access == Access::Read || c::dm_guest_unmapped(at as usize, len) == 0);
    }
    let holds = |m: c::Module| {
        m.is_loaded() && m.base() != 0 && at >= m.base() && last - m.base() < m.size()
    };
    if modules().any(holds) {
        return true;
    }
    let helper = (HELPER.0.load(SeqCst), HELPER.1.load(SeqCst));
    if helper.0 != 0 && at >= helper.0 && last < helper.1 {
        return true;
    }
    if access == Access::Read && c::dm_shared_font_contains(at as usize, len) != 0 {
        return true;
    }
    access != Access::Pointer && c::dm_ue_heap_live() != 0 && !in_block(last)
}

/// Reads answered by the cache, by the kernel, and refused, for the line of the tick thread every 30 s, with the last few
/// places of the latter two: Breath of the Wild's companion took half a core once, and nothing said which reads those were.
static CACHED: AtomicU64 = AtomicU64::new(0);
static BY_KERNEL: Places = Places::new();
static KERNEL_BYTES: AtomicU64 = AtomicU64::new(0);
static REFUSED: Places = Places::new();
pub static FAULTS: AtomicU64 = AtomicU64::new(0);

struct Places {
    count: AtomicU64,
    /// by MiB: neighbours are one sample. A ring written without a lock
    ring: [AtomicU64; 8],
    next: AtomicU32,
}

impl Places {
    const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
            ring: [const { AtomicU64::new(0) }; 8],
            next: AtomicU32::new(0),
        }
    }

    fn note(&self, at: u64) {
        self.count.fetch_add(1, Relaxed);
        let place = at & !0xFFFFF;
        if self.ring.iter().all(|p| p.load(Relaxed) != place) {
            let next = self.next.fetch_add(1, Relaxed) as usize % self.ring.len();
            self.ring[next].store(place, Relaxed);
        }
    }

    fn take(&self) -> Vec<u64> {
        let places = self.ring.iter().map(|p| p.swap(0, SeqCst));
        places.filter(|p| *p != 0).collect()
    }
}

/// The read's answer: 1 and the bytes, or 0.
///
/// # Safety
/// `out` has `len` writable bytes.
pub unsafe extern "C" fn read(_: User, at: u64, out: *mut u8, len: usize) -> c_int {
    if !is_allowed(at, len, Access::Read) {
        REFUSED.note(at);
        return 0;
    }
    // SAFETY: per contract; the bytes are only written before they were read once.
    let out = unsafe { std::slice::from_raw_parts_mut(out, len) };
    let original = |out: &mut [u8]| {
        if let Some(original) = ORIGINAL.get() {
            original.apply(at, out);
        }
    };
    if is_cached(at, len) {
        if copy::copy(at, out) {
            original(out);
            CACHED.fetch_add(1, Relaxed);
            return 1;
        }
        if FAULTS.fetch_add(1, SeqCst) == 0 {
            logcat(
                Priority::Info,
                format_args!(
                    "companion: a range the read cache held was no longer readable (0x{at:x}): read through the kernel instead, the cache is read again (logged once)"
                ),
            );
        }
        refresh(); // the cache was wrong: read it again, and let the kernel answer this read
    }
    if !c::kernel_read(at, out) {
        REFUSED.note(at);
        return 0;
    }
    BY_KERNEL.note(at);
    KERNEL_BYTES.fetch_add(len as u64, Relaxed);
    original(out);
    // Readable but not in the cache: maybe a new mapping, so refresh, but at most every 500 ms. Some pages read memory that
    // stays outside the cached ranges (Animal Crossing's, every tick), and a pass over /proc/self/maps for each such read held
    // the tick thread at 100 %
    static MISSED_MS: AtomicI64 = AtomicI64::new(0);
    let now = now_ms();
    if now - MISSED_MS.load(SeqCst) >= 500 {
        MISSED_MS.store(now, SeqCst);
        refresh();
    }
    1
}

/// The reads since the last call as text; the counters start over.
pub fn read_stats(ticks: u32) -> Text<1600> {
    let ticks = f64::from(ticks.max(1));
    let cached = CACHED.swap(0, SeqCst);
    let kernel = BY_KERNEL.count.swap(0, SeqCst);
    let refused = REFUSED.count.swap(0, SeqCst);
    let bytes = KERNEL_BYTES.swap(0, SeqCst);
    let mut out = Text::of(format_args!(
        "; reads a tick: {:.0} from the cache ({} ranges), {:.0} through the kernel ({:.0} bytes), {:.0} refused",
        cached as f64 / ticks,
        lock(&READABLE).len(),
        kernel as f64 / ticks,
        bytes as f64 / ticks,
        refused as f64 / ticks
    ));
    if kernel + refused == 0 {
        return out;
    }
    let kinds = [("kernel-read", &BY_KERNEL), ("refused", &REFUSED)];
    let mut places: Vec<(&str, u64, Option<Text<72>>)> = Vec::new();
    for (kind, of) in kinds {
        places.extend(of.take().into_iter().map(|at| (kind, at, None)));
    }
    each_mapping(|line| {
        let Some(m) = Mapping::parse(line) else {
            return;
        };
        for (_, at, what) in &mut places {
            if what.is_none() && *at + 0x100000 > m.range.from && *at < m.range.to {
                let mut text = Text::from_bytes(m.protection);
                text.push(b" ");
                text.push(match m.name {
                    b"" => b"(anonymous, no name)",
                    name => &name[..name.len().min(48)],
                });
                *what = Some(text);
            }
        }
    });
    let mut before = "";
    for (kind, at, what) in &places {
        if *kind == before {
            out.push(b", ");
        } else {
            out.add(format_args!("; {kind} near "));
        }
        before = kind;
        out.add(format_args!("0x{at:x} ["));
        out.push(what.as_ref().map_or(b"no mapping", Text::bytes));
        out.push(b"]");
    }
    out
}

/// Writes the bytes into a pipe and has the kernel read them out at the game's address. It fails on a page that is not there or
/// is read-only instead of faulting, as `process_vm_writev` does.
fn write_through_a_pipe(at: u64, bytes: &[u8]) -> io::Result<()> {
    let mut ends = [-1; 2];
    // SAFETY: the pipe's own two descriptors; the kernel checks the address.
    unsafe {
        if libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut to = at;
        let ok = bytes.chunks(4096).all(|part| {
            let n = part.len() as isize;
            let out = std::ptr::without_provenance_mut(to as usize);
            to += part.len() as u64;
            libc::write(ends[1], part.as_ptr().cast(), part.len()) == n
                && libc::read(ends[0], out, part.len()) == n
        });
        let result = if ok {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        libc::close(ends[0]);
        libc::close(ends[1]);
        result
    }
}

/// # Safety
/// `from` has `len` readable bytes.
pub unsafe extern "C" fn write(_: User, at: u64, from: *const u8, len: usize) -> c_int {
    static REFUSED: AtomicBool = AtomicBool::new(false);
    static VIA_PIPE: AtomicBool = AtomicBool::new(false);
    static FAILED: AtomicBool = AtomicBool::new(false);
    if !is_allowed(at, len, Access::Write) {
        if !REFUSED.swap(true, SeqCst) {
            logcat(
                Priority::Warn,
                format_args!(
                    "companion guest write of {len} bytes at 0x{at:x} refused: not the game's mapped memory (logged once)"
                ),
            );
        }
        return 0;
    }
    // SAFETY: per contract.
    let bytes = unsafe { std::slice::from_raw_parts(from, len) };
    // The host's rule for its own writes of the game's memory: a page the GPU's dirty tracking holds read-only is given back
    // first and marked as written, since a system call into it fails where the game's own store would be let through. The hooks
    // take no lock, also with the game's threads stopped
    c::dm_guest_write_prepare(std::ptr::with_exposed_provenance_mut(at as usize), len);
    if c::kernel_write(at, bytes) {
        return 1;
    }
    // A policy that refuses process_vm_* (ENOSYS, EPERM) goes unnoticed by the reads, which are copies, but fails every write:
    // Octopath Traveler 0 hides its party HUD and raises the command panel on the top screen through here
    let number = |e: io::Error| e.raw_os_error().unwrap_or(0);
    let vm = number(io::Error::last_os_error());
    let Err(pipe) = write_through_a_pipe(at, bytes) else {
        if !VIA_PIPE.swap(true, SeqCst) {
            logcat(
                Priority::Info,
                format_args!(
                    "companion guest writes: process_vm_writev failed (errno {vm} at 0x{at:x}), writing through a pipe instead"
                ),
            );
        }
        return 1;
    };
    if !FAILED.swap(true, SeqCst) {
        let pipe = number(pipe);
        logcat(
            Priority::Warn,
            format_args!(
                "companion guest write of {len} bytes at 0x{at:x} failed (vm errno {vm}, pipe errno {pipe})"
            ),
        );
    }
    0
}

/// A pointer into the game's memory that stays readable to its end, or null. What a module loads through it is its own, so it
/// is handed out only into pages the host knows are mapped.
pub extern "C" fn pointer(_: User, at: u64, len: usize) -> *mut u8 {
    if !is_allowed(at, len, Access::Pointer) {
        return std::ptr::null_mut(); // (also an empty or wrapping span)
    }
    // main's rewritten part: read through `read`
    let rewritten = |o: &Original| at < o.to() && at + len as u64 > o.from() & !0xFFF;
    if ORIGINAL.get().is_some_and(rewritten) {
        return std::ptr::null_mut();
    }
    let ends = || {
        let mut byte = [0];
        c::kernel_read(at, &mut byte) && c::kernel_read(at + len as u64 - 1, &mut byte)
    };
    // both ends read: the guest block is contiguous between
    if is_cached(at, len) || ends() {
        std::ptr::with_exposed_provenance_mut(at as usize)
    } else {
        std::ptr::null_mut()
    }
}

/// "module+offset" for an address inside a loaded module, else "-".
pub fn describe(at: u64) -> Text<48> {
    let holds = |m: &c::Module| m.is_loaded() && (m.base()..m.end()).contains(&at);
    let mut out = Text::new();
    match modules().find(holds) {
        Some(m) => {
            out.push(m.name().to_bytes());
            out.add(format_args!("+{}", Hex(at - m.base())));
        }
        None => out.push(b"-"),
    }
    out
}
