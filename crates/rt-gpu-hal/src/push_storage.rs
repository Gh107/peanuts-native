// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_PUSH_STORAGE`: the memory Qualcomm's driver before 512.800 keeps push descriptors in, given to it through the
//! command pool's `VkAllocationCallbacks`.
//!
//! Seen in 512.676.53 by reading the driver's code, and assumed for the other versions before 512.800: one function
//! allocates that storage, with one owner slot per command buffer: `free(cmd->slot); p = calloc(1, count * 56);
//! cmd->slot = p`. Setting up a push set calls it twice and keeps the first pointer, so the second call frees the array
//! the driver goes on writing to. That is harmless while `calloc` returns the block freed a moment before. If another
//! thread takes the block in between, the driver's 56-byte records land in that thread's memory. Confirmed on an Adreno
//! 740 with the check mode below (2026-12-22): 216,637 freed blocks written to in 2,000 frames of a game. The suspected
//! cause of random crashes with that driver.
//!
//! A pool made with callbacks should use them for this storage. They keep a freed block of it with its
//! thread until the thread's next such free, and the thread's next allocation of it gets the block back, in place of a
//! trip through the heap that another thread can win. All such blocks are of one size, so that two calls with different
//! counts still share one; the driver's other allocations go to the heap as they are. Every pointer is one of the C heap's, so a plain `free()` in the driver stays valid.
//!
//! The check mode (2) looks for the bug instead of hiding it: a freed block is filled with a pattern and held back, and
//! compared whenever the counters are logged and before it really goes back to the heap.

use core::cell::Cell;
use core::ffi::{CStr, c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The C library's heap. Callers pass live pointers of this heap, as for the C functions themselves.
mod heap {
    use core::ffi::c_void;

    unsafe extern "C" {
        fn calloc(n: usize, size: usize) -> *mut c_void;
        #[link_name = "free"]
        fn c_free(p: *mut c_void);
        #[cfg(unix)]
        fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> i32;
        #[cfg_attr(windows, link_name = "_msize")]
        #[cfg_attr(target_vendor = "apple", link_name = "malloc_size")]
        fn malloc_usable_size(p: *mut c_void) -> usize;
    }

    /// The blocks not yet freed, for the tests.
    #[cfg(test)]
    pub static LIVE: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(0);

    pub unsafe fn free(p: *mut c_void) {
        #[cfg(test)]
        LIVE.fetch_sub(isize::from(!p.is_null()), super::Relaxed);
        // SAFETY: the caller gives up a live block, or passes null.
        unsafe { c_free(p) };
    }

    /// Zeroed memory, or null. `calloc` aligns 16 bytes and more to 16 on every 64-bit target.
    pub unsafe fn zeroed(size: usize, align: usize) -> *mut c_void {
        // SAFETY: any size and alignment is valid.
        let p = unsafe { make(size, align) };
        #[cfg(test)]
        LIVE.fetch_add(isize::from(!p.is_null()), super::Relaxed);
        p
    }

    unsafe fn make(size: usize, align: usize) -> *mut c_void {
        if align <= 16 {
            // SAFETY: any size is valid.
            return unsafe { calloc(1, size) };
        }
        #[cfg(unix)]
        {
            let mut p = core::ptr::null_mut();
            // SAFETY: `p` is writable; a block that was made holds `size` bytes.
            unsafe {
                if posix_memalign(&mut p, align, size) != 0 {
                    return core::ptr::null_mut();
                }
                p.write_bytes(0, size);
            }
            p
        }
        // Windows has no block of a larger alignment that free() takes; no driver there gets these callbacks.
        #[cfg(not(unix))]
        core::ptr::null_mut()
    }

    /// The bytes a live block has room for; 0 for null.
    pub unsafe fn room(p: *mut c_void) -> usize {
        if p.is_null() {
            return 0;
        }
        // SAFETY: `p` is a live block of this heap.
        unsafe { malloc_usable_size(p) }
    }
}

/// One descriptor record of the driver; push descriptor storage is a multiple of it.
const RECORD: usize = 56;
/// The room every such block gets, enough for 36 records (that driver takes 32 push descriptors): its two calls then fit
/// one block whatever their counts.
const STEP: usize = 2048;

/// The block this thread freed last. In check mode only its room: the block itself is in `HELD`.
struct Parked {
    block: Cell<*mut c_void>,
    room: Cell<usize>,
    /// Nothing was allocated on this thread since that free.
    fresh: Cell<bool>,
}

impl Drop for Parked {
    fn drop(&mut self) {
        // SAFETY: a parked block is live and nobody else's; free() ignores null.
        unsafe { heap::free(self.block.get()) };
    }
}

thread_local! {
    #[allow(
        clippy::missing_const_for_thread_local,
        reason = "it is const; the lint misreads the pthread key expansion Android gets"
    )]
    static PARKED: Parked = const {
        Parked { block: Cell::new(null_mut()), room: Cell::new(0), fresh: Cell::new(false) }
    };
}

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static REUSED: AtomicU64 = AtomicU64::new(0);
/// A free, and the thread's next allocation did not get that block.
static MISSED: AtomicU64 = AtomicU64::new(0);
/// Those of them whose block is as large as the freed one: what the driver's second call must not get.
static MOVED: AtomicU64 = AtomicU64::new(0);
static CHECK: AtomicBool = AtomicBool::new(false);

const FILL: u8 = 0xA5;
const HELD_BLOCKS: usize = 4096;

#[derive(Clone, Copy)]
struct Block {
    p: *mut c_void,
    room: usize,
    /// A write into it was counted already.
    told: bool,
}

/// Check mode's freed blocks: `len` of them from `first` on, oldest first, `bytes` together.
struct Held {
    first: usize,
    len: usize,
    blocks: [Block; HELD_BLOCKS],
}
// SAFETY: the blocks belong to the ring alone.
unsafe impl Send for Held {}

impl Held {
    fn each(&mut self) -> impl Iterator<Item = &mut Block> {
        let (wrapped, rest) = self.blocks.split_at_mut(self.first);
        rest.iter_mut().chain(wrapped).take(self.len)
    }

    fn push(&mut self, p: *mut c_void, room: usize) -> bool {
        if self.len == HELD_BLOCKS {
            return false;
        }
        self.blocks[(self.first + self.len) % HELD_BLOCKS] = Block {
            p,
            room,
            told: false,
        };
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<Block> {
        let old = (self.len != 0).then(|| self.blocks[self.first])?;
        self.first = (self.first + 1) % HELD_BLOCKS;
        self.len -= 1;
        Some(old)
    }
}

static HELD: Mutex<Held> = Mutex::new(Held {
    first: 0,
    len: 0,
    blocks: [Block {
        p: null_mut(),
        room: 0,
        told: false,
    }; HELD_BLOCKS],
});
/// Blocks that went into the ring. Each is compared there or when it leaves it.
static CHECKED: AtomicU64 = AtomicU64::new(0);
static WRITTEN: AtomicU64 = AtomicU64::new(0);
/// The first write has its log line.
static TOLD: AtomicBool = AtomicBool::new(false);

/// A write into a freed block: the block's size, the first changed byte's offset, and up to 64 bytes from there.
struct Write {
    size: usize,
    at: usize,
    len: usize,
    bytes: [u8; 64],
}

unsafe extern "system" fn allocate(
    _user: *mut c_void,
    size: usize,
    align: usize,
    _scope: i32,
) -> *mut c_void {
    if size == 0 {
        return null_mut();
    }
    let align = align.max(16);
    ALLOCATIONS.fetch_add(1, Relaxed);
    // The driver makes thousands of other small allocations a frame: they stay as they are.
    if size > STEP || size % RECORD != 0 {
        // SAFETY: any size and alignment is valid.
        return unsafe { heap::zeroed(size, align) };
    }
    // (the parked block if it is aligned enough, the freed block's room if this is the first allocation since that free)
    let (block, freed) = PARKED
        .try_with(|s| {
            let block = s.block.get();
            let fits = !block.is_null() && block.addr() % align == 0;
            if fits {
                s.block.set(null_mut());
            }
            let freed = s.fresh.replace(false).then_some(s.room.get());
            (if fits { block } else { null_mut() }, freed)
        })
        .unwrap_or((null_mut(), None));
    if !block.is_null() {
        REUSED.fetch_add(1, Relaxed);
        // SAFETY: the parked block was this thread's alone and has room for a step.
        unsafe { block.write_bytes(0, STEP) };
        return block;
    }
    // SAFETY: the new block is live when its room is read.
    unsafe {
        let new = heap::zeroed(STEP, align);
        if let Some(room) = freed {
            MISSED.fetch_add(1, Relaxed);
            MOVED.fetch_add(u64::from(heap::room(new) == room), Relaxed);
        }
        new
    }
}

unsafe extern "system" fn release(_user: *mut c_void, p: *mut c_void) {
    if p.is_null() {
        return;
    }
    // SAFETY: the driver passes a live block of the heap and gives it up.
    let room = unsafe { heap::room(p) };
    if !(STEP..2 * STEP).contains(&room) {
        // SAFETY: as above. No block of this size holds push descriptors.
        unsafe { heap::free(p) };
        return;
    }
    let check = CHECK.load(Relaxed);
    // While the slot's destructor runs there is no slot, and the block goes straight back. After it, it depends on the
    // platform: Linux and Windows have no slot for the rest of the thread; on Android the slot is a pthread key, which
    // std resets behind the destructor, so a later free on the ending thread makes a new slot, and pthread runs its
    // destructor in a further round.
    let old = PARKED
        .try_with(|s| {
            s.room.set(room);
            s.fresh.set(true);
            // The parked block freed a second time leaves the slot: it goes back to the heap once, and to nobody here.
            let again = s.block.get() == p;
            s.block.replace(if check || again { null_mut() } else { p })
        })
        .unwrap_or(if check { null_mut() } else { p });
    // SAFETY: `old` left the slot, so this is its only owner; free() ignores null.
    unsafe { heap::free(old) };
    if check {
        // SAFETY: as above, for `p` and its room.
        unsafe { hold(p, room) };
    }
}

unsafe extern "system" fn reallocate(
    user: *mut c_void,
    old: *mut c_void,
    size: usize,
    align: usize,
    scope: i32,
) -> *mut c_void {
    // SAFETY: `old` is null or a live block; it is given up only when its contents are in the new one.
    unsafe {
        if size == 0 {
            release(user, old);
            return null_mut();
        }
        let new = allocate(user, size, align, scope);
        if !old.is_null() && !new.is_null() {
            new.cast::<u8>()
                .copy_from_nonoverlapping(old.cast(), heap::room(old).min(size));
            release(user, old);
        }
        new
    }
}

/// Fills a freed block and puts it into the ring; the oldest ones leave it for the heap until there is room.
unsafe fn hold(p: *mut c_void, room: usize) {
    loop {
        let old = {
            let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
            // freed twice: it is here already, and must reach the heap only once
            if held.each().any(|b| b.p == p) {
                return;
            }
            if held.push(p, room) {
                // SAFETY: `p` has room for `room` bytes and is the ring's now, whose lock is held.
                unsafe { p.write_bytes(FILL, room) };
                CHECKED.fetch_add(1, Relaxed);
                return;
            }
            held.pop()
        };
        let Some(old) = old else { return };
        // SAFETY: the block left the ring, so it is still live and this call is its only owner.
        unsafe {
            if !old.told
                && let Some(w) = late_write(old.p, old.room)
            {
                report(&w, 1);
            }
            heap::free(old.p);
        }
    }
}

/// Compares the blocks still in the ring, so that a write shows without thousands of frees behind it.
fn sweep() {
    let (mut first, mut n) = (None, 0);
    for b in HELD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .each()
        .filter(|b| !b.told)
    {
        // SAFETY: a block in the ring is live, and the ring is locked.
        if let Some(w) = unsafe { late_write(b.p, b.room) } {
            b.told = true;
            n += 1;
            first.get_or_insert(w);
        }
    }
    // the ring is unlocked here: a log line may wait for stderr
    if let Some(w) = first {
        report(&w, n);
    }
}

/// The write into a filled block, if there was one.
///
/// # Safety
/// `p` is a live block with room for `room` bytes.
unsafe fn late_write(p: *mut c_void, room: usize) -> Option<Write> {
    // SAFETY: inside the block. Volatile: the driver may be writing to it at this moment.
    let byte = |i: usize| unsafe { p.cast::<u8>().add(i).read_volatile() };
    let at = (0..room).find(|&i| byte(i) != FILL)?;
    let len = (room - at).min(64);
    let mut bytes = [0; 64];
    for (i, b) in bytes[..len].iter_mut().enumerate() {
        *b = byte(at + i);
    }
    Some(Write {
        size: room,
        at,
        len,
        bytes,
    })
}

/// Counts `n` blocks written to; the run's first one gets a log line at once.
fn report(w: &Write, n: u64) {
    WRITTEN.fetch_add(n, Relaxed);
    if !TOLD.swap(true, Relaxed) {
        let mut line = [0; 320];
        let n = late_write_line(w, &mut line);
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(&line[..n]);
    }
}

/// The log line in `line`, and its length. On the stack: this runs inside the driver's free.
fn late_write_line(w: &Write, line: &mut [u8]) -> usize {
    use std::io::Write as _;
    let cap = line.len();
    let mut out = line;
    let _ = write!(
        out,
        "[dm] [vk] push storage: written to after its free: a block of {} bytes, from byte {}: ",
        w.size, w.at
    );
    for b in &w.bytes[..w.len] {
        let _ = write!(out, "{b:02x}");
    }
    let _ = out.write_all(b"\n");
    cap - out.len()
}

/// `VkAllocationCallbacks`.
#[repr(C)]
struct AllocationCallbacks {
    user: *mut c_void,
    allocation: unsafe extern "system" fn(*mut c_void, usize, usize, i32) -> *mut c_void,
    reallocation:
        unsafe extern "system" fn(*mut c_void, *mut c_void, usize, usize, i32) -> *mut c_void,
    free: unsafe extern "system" fn(*mut c_void, *mut c_void),
    internal: [*const c_void; 2],
}
// SAFETY: it never changes, and its pointers are null.
unsafe impl Sync for AllocationCallbacks {}

static CALLBACKS: AllocationCallbacks = AllocationCallbacks {
    user: null_mut(),
    allocation: allocate,
    reallocation: reallocate,
    free: release,
    internal: [null(); 2],
};

type CreatePool = unsafe extern "system" fn(
    *mut c_void,
    *const c_void,
    *const AllocationCallbacks,
    *mut c_void,
) -> i32;
type DestroyPool = unsafe extern "system" fn(*mut c_void, u64, *const AllocationCallbacks);

/// The driver's own two entry points; set when the callbacks are in use.
static POOL_FNS: OnceLock<(CreatePool, DestroyPool)> = OnceLock::new();

/// The caller's own callbacks stay: creation and destruction then still agree.
fn callbacks_or(own: *const AllocationCallbacks) -> *const AllocationCallbacks {
    if own.is_null() { &CALLBACKS } else { own }
}

unsafe extern "system" fn create_pool(
    device: *mut c_void,
    info: *const c_void,
    own: *const AllocationCallbacks,
    out: *mut c_void,
) -> i32 {
    let Some((create, _)) = POOL_FNS.get() else {
        return -3; // VK_ERROR_INITIALIZATION_FAILED; not reached, the table gets this function after the set
    };
    // SAFETY: the caller's arguments, unchanged but for the callbacks.
    unsafe { create(device, info, callbacks_or(own), out) }
}

unsafe extern "system" fn destroy_pool(
    device: *mut c_void,
    pool: u64,
    own: *const AllocationCallbacks,
) {
    if let Some((_, destroy)) = POOL_FNS.get() {
        // SAFETY: the caller's arguments, unchanged but for the callbacks.
        unsafe { destroy(device, pool, callbacks_or(own)) }
    }
}

fn log(line: &str) {
    use std::io::Write as _;
    // One write per line, so that C's lines do not land in the middle of it.
    let _ = std::io::stderr().write_all(format!("[dm] [vk] {line}\n").as_bytes());
}

/// Gives every command pool made from here on `push_storage.rs`'s callbacks, by replacing `vkCreateCommandPool` and
/// `vkDestroyCommandPool` in the replay's function table, and logs the choice. Call it before the first pool is made.
/// `sw` is `DM_VK_PUSH_STORAGE`: 0 off, 1 on with any driver, 2 check mode, -1 unset (on where `qcom_old`). Unset with
/// another driver it does nothing and logs nothing.
///
/// # Safety
/// `create` and `destroy` point to the table's entries for those two functions, which are null or the driver's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_push_storage_install(
    create: *mut *mut c_void,
    destroy: *mut *mut c_void,
    sw: i32,
    qcom_old: bool,
) {
    if sw < 0 && !qcom_old {
        return;
    }
    if sw == 0 {
        log("push storage: the driver's own allocations (DM_VK_PUSH_STORAGE=0)");
        return;
    }
    let (create, destroy) = (
        create.cast::<Option<CreatePool>>(),
        destroy.cast::<Option<DestroyPool>>(),
    );
    // SAFETY: the caller passes the two entries, which hold a function of this type or null.
    unsafe {
        let (Some(c), Some(d)) = (*create, *destroy) else {
            return;
        };
        if POOL_FNS.set((c, d)).is_err() {
            return;
        }
        CHECK.store(sw == 2, Relaxed);
        *create = Some(create_pool);
        *destroy = Some(destroy_pool);
    }
    log(&format!(
        "push storage: {} ({})",
        if sw == 2 {
            "check mode, a freed block is filled, held back and compared before it goes back to the heap"
        } else {
            "a block the driver frees stays with its thread for the next allocation"
        },
        match sw {
            2 => "DM_VK_PUSH_STORAGE=2",
            1 => "DM_VK_PUSH_STORAGE=1",
            _ => "Qualcomm's driver before 512.800; DM_VK_PUSH_STORAGE=0: off",
        }
    ));
}

/// Appends the counters since the start to the text in `out` (the log's `descriptors:` line); nothing while the
/// callbacks are not in use. In check mode it compares the blocks held back first.
///
/// # Safety
/// `out` is null or holds `cap` bytes with a NUL-terminated text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_push_storage_stats(out: *mut c_char, cap: usize) {
    if out.is_null() || POOL_FNS.get().is_none() {
        return;
    }
    // SAFETY: the caller passes `cap` bytes.
    let buf = unsafe { core::slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    if CHECK.load(Relaxed) {
        sweep();
    }
    append(buf, &stats_text());
}

fn stats_text() -> String {
    let n = |c: &AtomicU64| c.load(Relaxed);
    let mut s = format!(
        "push storage (DM_VK_PUSH_STORAGE) so far: {} allocations, {} got the block just freed, {} missed it ({} of its size)",
        n(&ALLOCATIONS),
        n(&REUSED),
        n(&MISSED),
        n(&MOVED)
    );
    if CHECK.load(Relaxed) {
        s += &format!(
            "; {} freed blocks compared, {} written to after the free",
            n(&CHECKED),
            n(&WRITTEN)
        );
    }
    s
}

/// Adds `text` behind the NUL-terminated text in `buf`, cut to what fits.
fn append(buf: &mut [u8], text: &str) {
    let Ok(at) = CStr::from_bytes_until_nul(buf).map(CStr::count_bytes) else {
        return;
    };
    let text = format!("{}{text}", if at == 0 { "descriptors: " } else { "; " });
    let n = text.len().min(buf.len() - at - 1);
    buf[at..at + n].copy_from_slice(&text.as_bytes()[..n]);
    buf[at + n] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::MutexGuard;

    /// The counters and the check mode are the process's, so one test runs at a time.
    static ONE: Mutex<()> = Mutex::new(());

    /// Holds `ONE`, and empties this thread's slot and the ring at the test's end.
    struct Turn(#[allow(dead_code)] MutexGuard<'static, ()>);
    impl Drop for Turn {
        fn drop(&mut self) {
            unsafe { heap::free(PARKED.with(|s| s.block.replace(null_mut()))) };
            PARKED.with(|s| s.fresh.set(false));
            while let Some(b) = { HELD.lock().unwrap().pop() } {
                unsafe { heap::free(b.p) };
            }
        }
    }

    fn start(check: bool) -> Turn {
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        CHECK.store(check, Relaxed);
        TOLD.store(false, Relaxed);
        for c in [&ALLOCATIONS, &REUSED, &MISSED, &MOVED, &CHECKED, &WRITTEN] {
            c.store(0, Relaxed);
        }
        Turn(one)
    }

    fn alloc(size: usize, align: usize) -> *mut u8 {
        unsafe { allocate(null_mut(), size, align, 0) }.cast()
    }
    fn realloc(p: *mut u8, size: usize) -> *mut u8 {
        unsafe { reallocate(null_mut(), p.cast(), size, 8, 0) }.cast()
    }
    fn free(p: *mut u8) {
        unsafe { release(null_mut(), p.cast()) }
    }
    fn bytes<'a>(p: *mut u8, n: usize) -> &'a mut [u8] {
        assert!(!p.is_null());
        unsafe { core::slice::from_raw_parts_mut(p, n) }
    }
    fn parked() -> *mut u8 {
        PARKED.with(|s| s.block.get()).cast()
    }

    /// The driver's push-set setup, with equal and different counts in its two calls, against a thread that takes and
    /// frees blocks of that size all the time.
    #[test]
    fn the_second_call_gets_the_first_ones_block() {
        let _one = start(false);
        let stop = AtomicBool::new(false);
        // counted, not asserted: a panic in the scope would wait for the other thread for ever
        let (mut other, mut dirty) = (0, 0);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut kept = Vec::new();
                while !stop.load(Relaxed) {
                    kept.push(unsafe { heap::zeroed(STEP, 8) });
                    if kept.len() == 64 {
                        kept.drain(..).for_each(|p| unsafe { heap::free(p) });
                    }
                }
                kept.into_iter().for_each(|p| unsafe { heap::free(p) });
            });
            let mut slot = null_mut();
            for i in 0..200_000 {
                let (one, two) = [(112, 112), (56, 36 * 56), (36 * 56, 56)][i % 3];
                free(slot);
                let first = alloc(one, 8);
                bytes(first, one).fill(0xEE);
                slot = first;
                free(slot);
                slot = alloc(two, 8);
                other += u32::from(slot != first);
                dirty += u32::from(bytes(slot, two).iter().any(|&b| b != 0));
            }
            free(slot);
            stop.store(true, Relaxed);
        });
        assert_eq!((other, dirty), (0, 0));
        assert_eq!(ALLOCATIONS.load(Relaxed), 400_000);
        assert_eq!(REUSED.load(Relaxed), 399_999, "all but the first");
        assert_eq!(MISSED.load(Relaxed), 0);
    }

    #[test]
    fn only_push_storage_is_parked_and_reused() {
        let _one = start(false);
        let a = alloc(56, 8);
        for size in [8, 100, 90 * 56, 20_000] {
            free(alloc(size, 8));
        }
        assert!(parked().is_null(), "other sizes go straight back");
        free(a);
        let other = alloc(100, 8);
        assert_eq!(parked(), a, "and do not take the parked block");
        assert_eq!(alloc(36 * 56, 8), a);
        assert_eq!(MISSED.load(Relaxed), 0);
        assert_eq!(REUSED.load(Relaxed), 1);
        [a, other].into_iter().for_each(free);
    }

    #[test]
    fn a_second_free_of_the_parked_block() {
        for check in [false, true] {
            let _one = start(check);
            let live = heap::LIVE.load(Relaxed);
            let a = alloc(56, 8);
            free(a);
            free(a);
            assert!(parked().is_null());
            assert_eq!(HELD.lock().unwrap().len, usize::from(check));
            let held = isize::from(check);
            assert_eq!(heap::LIVE.load(Relaxed), live + held, "freed once");
            let (b, c) = (alloc(56, 8), alloc(56, 8));
            assert_ne!(b, c);
            [b, c].into_iter().for_each(free);
        }
    }

    #[test]
    fn null_and_size_zero() {
        let _one = start(false);
        assert!(alloc(0, 8).is_null());
        assert!(realloc(null_mut(), 0).is_null());
        let a = alloc(56, 8);
        free(a);
        free(null_mut());
        assert_eq!(parked(), a, "freeing null leaves the slot alone");
        assert_eq!(ALLOCATIONS.load(Relaxed), 1);
    }

    #[test]
    fn reallocation_keeps_the_contents() {
        let _one = start(false);
        let a = realloc(null_mut(), 112);
        assert!(bytes(a, 100).iter().all(|&b| b == 0));
        bytes(a, 100).iter_mut().zip(1..).for_each(|(b, i)| *b = i);
        let b = realloc(a, 5000);
        assert!(bytes(b, 100).iter().copied().eq(1..=100));
        assert_eq!(parked(), a, "the old block is freed like any other");
        let c = realloc(b, 56);
        assert!(bytes(c, 40).iter().copied().eq(1..=40));
        assert!(realloc(c, usize::MAX / 2).is_null());
        assert!(
            bytes(c, 40).iter().copied().eq(1..=40),
            "a refused one leaves the block as it was"
        );
        assert!(realloc(c, 0).is_null());
        assert_eq!(parked(), c);
    }

    #[test]
    fn alignment() {
        let _one = start(false);
        for size in 1..200 {
            let p = alloc(size, 1);
            assert_eq!(p.addr() % 16, 0);
            free(p);
        }
        #[cfg(unix)]
        for align in [32, 64, 256, 4096] {
            let kept: Vec<_> = (0..32).map(|_| alloc(112, align)).collect();
            for &p in &kept {
                assert_eq!(p.addr() % align, 0);
                assert!(bytes(p, 112).iter().all(|&b| b == 0));
                bytes(p, 112).fill(1);
            }
            kept.into_iter().for_each(free);
        }
        // a parked block that is not aligned enough is not handed out
        let mut kept = Vec::new();
        let odd = loop {
            let p = alloc(112, 16);
            if p.addr() % 4096 != 0 {
                break p;
            }
            kept.push(p);
        };
        free(odd);
        let p = alloc(112, 4096);
        assert_ne!(p, odd);
        assert_eq!(parked(), odd);
        kept.push(p);
        kept.into_iter().for_each(free);
    }

    #[test]
    fn a_thread_that_ends_frees_its_block() {
        let _one = start(false);
        /// Its destructor uses the callbacks after the slot's destructor ran: the slot was made later. (No slot then on
        /// the hosts that run this; Android would make a new one.)
        struct Late(Cell<*mut u8>);
        impl Drop for Late {
            fn drop(&mut self) {
                assert!(PARKED.try_with(|_| ()).is_err());
                free(self.0.get());
                free(alloc(56, 8));
            }
        }
        thread_local! {
            #[allow(clippy::missing_const_for_thread_local, reason = "as for PARKED")]
            static LATE: Late = const { Late(Cell::new(null_mut())) };
        }
        let live = heap::LIVE.load(Relaxed);
        std::thread::spawn(move || {
            LATE.with(|l| l.0.set(alloc(56, 8)));
            let p = alloc(112, 8);
            free(p);
            assert_eq!(parked(), p);
            assert_eq!(heap::LIVE.load(Relaxed), live + 2);
        })
        .join()
        .unwrap();
        assert_eq!(heap::LIVE.load(Relaxed), live);
    }

    #[test]
    fn check_mode_finds_a_write_after_the_free() {
        let _one = start(true);
        let n = |c: &AtomicU64| c.load(Relaxed) as usize;
        let turn = |n: usize| (0..n).for_each(|_| free(alloc(56, 8)));
        turn(2 * HELD_BLOCKS);
        sweep();
        assert_eq!(n(&REUSED), 0);
        assert_eq!(
            (n(&MISSED), n(&MOVED)),
            (2 * HELD_BLOCKS - 1, 2 * HELD_BLOCKS - 1)
        );
        assert_eq!((n(&CHECKED), n(&WRITTEN)), (2 * HELD_BLOCKS, 0));
        assert!(!TOLD.load(Relaxed), "nobody wrote: silent");

        // seen while the block is still held back, and counted once
        let write = || {
            let a = alloc(112, 8);
            free(a);
            let b = alloc(112, 8);
            assert_ne!(a, b);
            unsafe { a.add(56).write_bytes(0x11, 8) };
            free(b);
            a
        };
        let a = write();
        let w = unsafe { late_write(a.cast(), 112) }.unwrap();
        let mut line = [0; 320];
        let len = late_write_line(&w, &mut line);
        assert_eq!(
            str::from_utf8(&line[..len]).unwrap(),
            format!(
                "[dm] [vk] push storage: written to after its free: a block of 112 bytes, from byte 56: {}{}\n",
                "11".repeat(8),
                "a5".repeat(48)
            )
        );
        sweep();
        assert_eq!(n(&WRITTEN), 1);
        assert!(TOLD.load(Relaxed), "the line is out at once");
        sweep();
        turn(HELD_BLOCKS);
        assert_eq!(n(&WRITTEN), 1);

        // seen when the block leaves the ring
        write();
        turn(HELD_BLOCKS);
        assert_eq!(n(&WRITTEN), 2);
        assert!(stats_text().ends_with("compared, 2 written to after the free"));
    }

    static SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    unsafe extern "system" fn fake_create(
        _: *mut c_void,
        _: *const c_void,
        a: *const AllocationCallbacks,
        _: *mut c_void,
    ) -> i32 {
        SEEN.lock().unwrap().push(a.addr());
        7
    }
    unsafe extern "system" fn fake_destroy(
        _: *mut c_void,
        pool: u64,
        a: *const AllocationCallbacks,
    ) {
        assert_eq!(pool, 42);
        SEEN.lock().unwrap().push(a.addr());
    }

    #[test]
    fn every_pool_gets_the_callbacks_where_it_is_on() {
        let _one = start(false);
        let mut create: Option<CreatePool> = Some(fake_create);
        let mut destroy: Option<DestroyPool> = Some(fake_destroy);
        let (c, d) = ((&raw mut create).cast(), (&raw mut destroy).cast());
        let mut line = *b"x\0..............";
        let stats = |line: &mut [u8]| unsafe {
            pn_hal_push_storage_stats(line.as_mut_ptr().cast(), line.len())
        };
        for (sw, qcom_old) in [(-1, false), (0, false), (0, true)] {
            unsafe { pn_hal_push_storage_install(c, d, sw, qcom_old) };
            assert_eq!(
                unsafe { *c.cast::<usize>() },
                fake_create as *const () as usize
            );
            assert_eq!(
                unsafe { *d.cast::<usize>() },
                fake_destroy as *const () as usize
            );
        }
        stats(&mut line);
        assert_eq!(&line[..3], b"x\0.", "off: the line stays as it is");

        unsafe {
            pn_hal_push_storage_install(c, d, -1, true);
            // a second call leaves the driver's own functions behind the wrappers
            pn_hal_push_storage_install(c, d, -1, true);
            assert_eq!(
                (*c.cast::<Option<CreatePool>>()).unwrap()(null_mut(), null(), null(), null_mut()),
                7
            );
            (*d.cast::<Option<DestroyPool>>()).unwrap()(null_mut(), 42, null());
        }
        let own = (&raw const CALLBACKS).addr();
        assert_eq!(*SEEN.lock().unwrap(), [own, own]);
        stats(&mut line);
        assert_eq!(&line, b"x; push storage\0");
        let mut empty = [0; 32];
        stats(&mut empty);
        assert_eq!(&empty, b"descriptors: push storage (DM_V\0");
    }
}
