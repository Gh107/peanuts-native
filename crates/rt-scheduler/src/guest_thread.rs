// SPDX-License-Identifier: GPL-3.0-only
//! Guest threads the host starts for its own work, based on `engine/host/hle_guestthread.c`.
//!
//! Host work that calls the game's allocator or takes its locks (the audio renderer's render thread, the movie player's
//! deferred signals) needs a whole SDK thread context. So the SDK makes the thread: `nn::os::CreateThread` and `StartThread`
//! with a host function as the entry. `ThreadType`, the thread handle and the TLS slots are then in place, and the word of a
//! lock holds this thread's guest handle.
//!
//! Only a guest thread may call this (the SDK's calls go through the SVC gate). The game does not see it.
//!
//! The C names are weak, so that a host test with one of its own keeps that one. So are the three functions of the host used
//! here (`loader.c`, `hle_thread.c`): most host tests have none of them.

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::transmute;
use core::ptr::null_mut;
use rt_config::env_store::guest_spawn_test;
use rt_config::log::{Hex, log};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

const PAGE: usize = 0x1000;
const REGION: usize = 0x20_0000;

type Entry = extern "C" fn(*mut c_void);
type OnThread = extern "C" fn(*mut HostThread);

unsafe extern "C" {
    fn guest_sym(name: *const c_char) -> *mut c_void;
    safe fn dm_thread_mark_host();
    safe fn thr_cur_handle() -> u32;
}

macro_rules! die {
    ($($line:tt)*) => {{
        log(format_args!("FATAL host guest thread: {}", format_args!($($line)*)));
        std::process::abort()
    }};
}

/// A function of the game's modules as the type asked for, `None` without it.
macro_rules! sym {
    ($name:literal as $f:ty) => {
        // SAFETY: a null-terminated name; the SDK's function of this name has this type.
        unsafe { transmute::<*mut c_void, Option<$f>>(guest_sym(CStr::as_ptr($name))) }
    };
}

/// The same for a function there is no thread without.
macro_rules! need {
    ($name:literal as $f:ty) => {
        sym!($name as $f).unwrap_or_else(|| die!("missing symbol {}", $name.to_str().unwrap()))
    };
}

/// What `CreateThread` fills, and where the thread's stack is from.
#[repr(C, align(16))]
struct HostThread {
    /// `nn::os::ThreadType`, 0x1c0 bytes, with headroom.
    sdk: [u8; 0x200],
    /// What the game's `malloc` gave, null when it gave none.
    heap: *mut c_void,
    /// Else the address and size of the pages from the SDK's virtual address memory.
    pages: (u64, usize),
}

struct Start {
    entry: Entry,
    arg: *mut c_void,
}

/// The thread's entry: the game's yields do not wait for a thread marked as the host's (`hle_thread.c`).
extern "C" fn run(start: *mut c_void) {
    // SAFETY: `spawn` made it for this one call.
    let Start { entry, arg } = *unsafe { Box::from_raw(start.cast::<Start>()) };
    dm_thread_mark_host();
    entry(arg);
}

/// A stack from the SDK's virtual address memory, for a game whose `malloc` gives none: WWE 2K18 (SDK 3.4.0) defines `malloc`
/// over an allocator it never sets up and hands its whole heap to allocators of its own. The SDK's bookkeeping keeps the
/// game's regions apart, and `CreateThread` can map the pages. `None` without such memory (no system resource in the NPDM)
/// or when the SDK refuses.
fn from_virtual_memory(size: usize) -> Option<u64> {
    let enabled = sym!(c"_ZN2nn2os29IsVirtualAddressMemoryEnabledEv" as extern "C" fn() -> c_int)?;
    let region =
        sym!(c"_ZN2nn2os21AllocateAddressRegionEPmm" as extern "C" fn(&mut u64, usize) -> c_int)?;
    let pages = sym!(c"_ZN2nn2os19AllocateMemoryPagesEmm" as extern "C" fn(u64, usize) -> c_int)?;
    let free_region = sym!(c"_ZN2nn2os17FreeAddressRegionEm" as extern "C" fn(u64) -> c_int)?;
    if enabled() & 1 == 0 {
        return None;
    }
    let refused = |call, size, rc: c_int| {
        let (size, rc) = (Hex(size as u64), Hex(rc as u32 as u64));
        log(format_args!(
            "[RED] host guest thread: {call} {size} failed {rc}"
        ));
    };
    // Whole 2 MB blocks for the region, pages for the stack alone.
    let whole = size.next_multiple_of(REGION);
    let mut at = 0;
    let rc = region(&mut at, whole);
    if rc != 0 || at == 0 {
        refused("AllocateAddressRegion", whole, rc);
        return None;
    }
    let rc = pages(at, size);
    if rc != 0 {
        refused("AllocateMemoryPages", size, rc);
        free_region(at);
        return None;
    }
    Some(at)
}

extern "C" fn spawn(
    entry: Entry,
    arg: *mut c_void,
    priority: c_int,
    size: usize,
) -> *mut HostThread {
    let size = size.next_multiple_of(PAGE);
    // CreateThread maps the stack elsewhere (MapMemory), which takes guest memory: never the host's own malloc. The block is
    // kept as it came until DestroyThread has copied the stack back.
    let heap = need!(c"malloc" as extern "C" fn(usize) -> *mut c_void)(size + PAGE - 1);
    let mut pages = (0, 0);
    let stack = if !heap.is_null() {
        heap.addr().next_multiple_of(PAGE) as u64
    } else if let Some(at) = from_virtual_memory(size) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            let (size, at) = (Hex(size as u64), Hex(at));
            log(format_args!(
                "host guest thread: the game's malloc gave no stack; stacks come from virtual address memory ({size} at {at})"
            ));
        }
        pages = (at, size);
        at
    } else {
        die!("stack allocation failed")
    };
    let thread = Box::into_raw(Box::new(HostThread {
        sdk: [0; 0x200],
        heap,
        pages,
    }));
    let start = Box::into_raw(Box::new(Start { entry, arg }));
    let create = need!(
        c"_ZN2nn2os12CreateThreadEPNS0_10ThreadTypeEPFvPvES3_S3_mi"
            as extern "C" fn(*mut HostThread, Entry, *mut Start, u64, usize, c_int) -> c_int
    );
    let rc = create(thread, run, start, stack, size, priority);
    if rc != 0 {
        die!("CreateThread failed {}", Hex(rc as u32 as u64));
    }
    need!(c"_ZN2nn2os11StartThreadEPNS0_10ThreadTypeE" as OnThread)(thread);
    thread
}

/// Waits for a thread of [`spawn`]'s and gives back what it had.
extern "C" fn join(thread: *mut HostThread) {
    need!(c"_ZN2nn2os10WaitThreadEPNS0_10ThreadTypeE" as OnThread)(thread);
    need!(c"_ZN2nn2os13DestroyThreadEPNS0_10ThreadTypeE" as OnThread)(thread);
    // SAFETY: `spawn` made it, and the SDK is done with it.
    let HostThread { heap, pages, .. } = *unsafe { Box::from_raw(thread) };
    if !heap.is_null() {
        need!(c"free" as extern "C" fn(*mut c_void))(heap);
    } else {
        let (at, size) = pages;
        need!(c"_ZN2nn2os15FreeMemoryPagesEmm" as extern "C" fn(u64, usize) -> c_int)(at, size);
        need!(c"_ZN2nn2os17FreeAddressRegionEm" as extern "C" fn(u64) -> c_int)(at);
    }
}

#[derive(Default)]
struct Seen {
    malloc: bool,
    owner: bool,
    handle: u32,
}

/// The check's thread: the SDK's `malloc` and `free`, and a mutex that names this thread as its owner.
extern "C" fn check(seen: *mut c_void) {
    /// `nn::os::MutexType`, 0x20 bytes, with headroom.
    type Mutex = [u128; 4];
    type OnMutex = extern "C" fn(&mut Mutex);

    // SAFETY: `self_test` waits for this thread before it reads it.
    let seen = unsafe { &mut *seen.cast::<Seen>() };
    let malloc = need!(c"malloc" as extern "C" fn(usize) -> *mut c_void);
    let free = need!(c"free" as extern "C" fn(*mut c_void));
    let block = malloc(PAGE);
    if !block.is_null() {
        // SAFETY: a block of this size.
        unsafe { block.write_bytes(0x5a, PAGE) };
        free(block);
        seen.malloc = true;
    }
    let mut mutex: Mutex = [0; 4];
    need!(
        c"_ZN2nn2os15InitializeMutexEPNS0_9MutexTypeEbi" as extern "C" fn(&mut Mutex, c_int, c_int)
    )(&mut mutex, 0, 0);
    need!(c"_ZN2nn2os9LockMutexEPNS0_9MutexTypeE" as OnMutex)(&mut mutex);
    let owned = need!(
        c"_ZN2nn2os28IsMutexLockedByCurrentThreadEPKNS0_9MutexTypeE"
            as extern "C" fn(&Mutex) -> c_int
    );
    seen.owner = owned(&mutex) & 1 != 0;
    need!(c"_ZN2nn2os11UnlockMutexEPNS0_9MutexTypeE" as OnMutex)(&mut mutex);
    seen.handle = thr_cur_handle();
}

/// Stays for the whole run and keeps its handle, as a thread that decodes ahead would.
extern "C" fn stay(_: *mut c_void) {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// `DM_GUEST_SPAWN_TEST`, on the main thread before `nnMain`.
extern "C" fn self_test() {
    let Some(mode) = guest_spawn_test() else {
        return;
    };
    if mode == 2 {
        spawn(stay, null_mut(), 16, 16 << 10);
        log(format_args!(
            "host guest thread self-check: start a resident thread (later game thread handles shift up by one)"
        ));
    }
    let mut seen = Seen::default();
    join(spawn(check, (&raw mut seen).cast(), 16, 64 << 10));
    let mine = thr_cur_handle();
    let Seen {
        malloc,
        owner,
        handle,
    } = seen;
    let ok = malloc && owner && handle != 0 && handle != mine;
    log(format_args!(
        "{}host guest thread self-check: SDK malloc/free {}; mutex owner is this thread {}; thread handle {} (main thread {})",
        if ok { "" } else { "[RED] " },
        if malloc { "ok" } else { "broken" },
        if owner { "yes" } else { "no" },
        Hex(handle.into()),
        Hex(mine.into()),
    ));
}

#[cfg(target_arch = "aarch64")]
macro_rules! jump {
    ($to:literal) => {
        concat!("b ", $to)
    };
}
#[cfg(target_arch = "x86_64")]
macro_rules! jump {
    ($to:literal) => {
        concat!("jmp ", $to)
    };
}

core::arch::global_asm!(
    ".text",
    weak!("dm_guest_thread_spawn"),
    jump!("{spawn}"),
    weak!("dm_guest_thread_join"),
    jump!("{join}"),
    weak!("dm_guest_spawn_selftest"),
    jump!("{self_test}"),
    spawn = sym spawn,
    join = sym join,
    self_test = sym self_test,
);

// Without the host: no symbol, no mark, handle 0.
#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".text",
    weak!("guest_sym"),
    "mov x0, #0",
    "ret",
    weak!("dm_thread_mark_host"),
    "ret",
    weak!("thr_cur_handle"),
    "mov w0, #0",
    "ret",
);
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".text",
    weak!("guest_sym"),
    "xor eax, eax",
    "ret",
    weak!("dm_thread_mark_host"),
    "ret",
    weak!("thr_cur_handle"),
    "xor eax, eax",
    "ret",
);
