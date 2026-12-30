// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Command buffers: their memory, the game's callback that adds some, and what a game asks about it. The segments and what the
//! host lends: [`crate::cmd_memory`].

use super::frame::count as frames;
use super::{code_place, die};
#[cfg(target_arch = "aarch64")]
use crate::cmd_memory::called_by_the_callback;
use crate::cmd_memory::{pn_nvn_cmd_add, pn_nvn_cmd_ask_for_room, pn_nvn_cmd_lend};
use crate::cmd_stats::{pn_nvn_cs_frame, pn_nvn_cs_setup};
use crate::record::{PnNvnImpl, implementations, on};
use rt_config::log::{Hex, log};
use rt_config::nvn::{callbacks_logged, commands_counted};
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnMemoryPool};
use std::ffi::{c_int, c_void};
use std::mem::transmute;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const MAGIC: u32 = u32::from_le_bytes(*b"CMDB");
/// `NVN_COMMAND_BUFFER_MEMORY_EVENT_OUT_OF_COMMAND_MEMORY`.
const OUT_OF_COMMAND_MEMORY: c_int = 0;

type FaultHook = extern "C" fn(at: *mut c_void, is_write: c_int, context: *mut c_void) -> c_int;

unsafe extern "C" {
    // crash.c
    pub(super) safe fn dm_guest_write_prepare(at: *mut c_void, len: usize);
    safe fn dm_fault_hook_register(hook: FaultHook);
    // rt-horizon ue_malloc/heap.rs, or the program's own
    safe fn dm_ue_malloc_ue4_20() -> c_int;
    // plat_android.c
    #[cfg(target_arch = "aarch64")]
    fn plat_mem_read(at: u64, to: *mut c_void, len: usize) -> c_int;
    fn pthread_key_create(key: *mut c_int, end: *const c_void) -> c_int;
    fn pthread_getspecific(key: c_int) -> *mut c_void;
    fn pthread_setspecific(key: c_int, value: *const c_void) -> c_int;
}

/// `DM_NVN_CBLOG`.
fn logged() -> bool {
    static LOGGED: OnceLock<bool> = OnceLock::new();
    *LOGGED.get_or_init(callbacks_logged)
}

/// `DM_NVN_CMDSTAT`: whether what recording takes is counted.
pub(super) fn counted() -> bool {
    static COUNTED: OnceLock<bool> = OnceLock::new();
    *COUNTED.get_or_init(|| {
        let on = commands_counted();
        pn_nvn_cs_setup(on);
        on
    })
}

/// At each present.
pub(super) fn frame_ended() {
    if counted() {
        pn_nvn_cs_frame(frames());
    }
}

fn lent(ok: bool) {
    if !ok {
        die(format_args!(
            "NVN command memory: the game's pool is empty and host-lent segments reached 1024 MB without being reclaimed by the game's blocks"
        ));
    }
}

unsafe extern "C" fn initialize(c: *mut PnNvnCommandBuffer, device: *mut c_void) -> u8 {
    // SAFETY: the game's object.
    unsafe {
        c.write_bytes(0, 1);
        (*c).magic = MAGIC;
        (*c).dev = device;
    }
    1
}

unsafe extern "C" fn finalize(c: &mut PnNvnCommandBuffer) {
    c.magic = 0;
}

unsafe extern "C" fn set_callback(c: &mut PnNvnCommandBuffer, callback: *mut c_void) {
    c.cb = callback;
}

unsafe extern "C" fn set_callback_data(c: &mut PnNvnCommandBuffer, data: *mut c_void) {
    c.cb_data = data;
}

unsafe extern "C" fn set_callback_enabled(c: &mut PnNvnCommandBuffer, enabled: u32) {
    c.cb_disabled = (!on(enabled)).into();
}

unsafe extern "C" fn add_command_memory(
    c: *mut PnNvnCommandBuffer,
    pool: *const PnNvnMemoryPool,
    offset: i64,
    size: usize,
) {
    counted();
    // SAFETY: the game's objects.
    let ok = unsafe {
        if let Some(pool) = pool.as_ref()
            && !pool.mem.is_null()
            && size >= 64
        {
            dm_guest_write_prepare(pool.mem.wrapping_offset(offset as isize).cast(), size);
        }
        let reuse_old = dm_ue_malloc_ue4_20() != 0;
        pn_nvn_cmd_add(c, pool, offset, size, frames(), reuse_old, logged())
    };
    lent(ok);
}

/// The host records nothing into control memory: all of the last block stays free.
unsafe extern "C" fn add_control_memory(c: &mut PnNvnCommandBuffer, _: *mut c_void, size: usize) {
    c.ctl_size = size;
}

type Callback = unsafe extern "C" fn(*mut PnNvnCommandBuffer, c_int, usize, *mut c_void);

/// The callback a thread is in.
///
/// A null call the callback itself makes is a callback that added nothing. nn::gfx gives NVN one dispatcher for every command
/// buffer, and it calls the out-of-command-memory handler the game set on the nn::gfx command buffer without checking it; a
/// buffer sized for hardware commands gets none. The host's records are larger, so it calls the dispatcher where the hardware
/// never would: Super Smash Bros. Ultimate's texture uploads in Adventure (256 bytes, dispatcher main+0x31be0) and Mario
/// Tennis Aces' first match frame jumped to 0. The fault hook sends a branch to 0 from a call within the first 0x100 bytes of
/// the callback back to the instruction after that call, and the host lends a segment. A null call deeper down, or outside
/// the callback, still crashes.
struct InCallback {
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    callback: usize,
    called_null: AtomicBool,
}

/// The thread's [`InCallback`]. A key, not `thread_local!`, which could allocate in the signal handler.
static IN_CALLBACK: OnceLock<c_int> = OnceLock::new();

/// The registers of the interrupted code in an arm64 Linux `ucontext_t`.
#[cfg(target_arch = "aarch64")]
#[repr(C)]
struct Context {
    before: [u64; 23],
    x: [u64; 31],
    sp: u64,
    pc: u64,
}
#[cfg(target_arch = "aarch64")]
const _: () =
    assert!(std::mem::offset_of!(Context, x) == 184 && std::mem::offset_of!(Context, pc) == 440);

/// In the fault signal.
#[cfg(target_arch = "aarch64")]
extern "C" fn on_fault(at: *mut c_void, is_write: c_int, context: *mut c_void) -> c_int {
    // SAFETY: the context the kernel gave the signal handler.
    let context = unsafe { &mut *context.cast::<Context>() };
    if !at.is_null() || is_write != 0 || context.pc != 0 {
        return 0;
    }
    let Some(&key) = IN_CALLBACK.get() else {
        return 0;
    };
    // SAFETY: null, or the value this thread's `call` keeps on its stack until it takes it back.
    let Some(inside) = (unsafe { pthread_getspecific(key).cast::<InCallback>().as_ref() }) else {
        return 0;
    };
    let lr = context.x[30];
    let read = |at| {
        let mut code = 0u32;
        // SAFETY: a read that fails where nothing is mapped.
        let failed = unsafe { plat_mem_read(at, (&raw mut code).cast(), 4) };
        (failed == 0).then_some(code)
    };
    if !called_by_the_callback(inside.callback as u64, lr, read) {
        return 0;
    }
    context.pc = lr;
    inside.called_null.store(true, Relaxed);
    1
}

/// Only an arm64 game has such calls.
#[cfg(not(target_arch = "aarch64"))]
extern "C" fn on_fault(_: *mut c_void, _: c_int, _: *mut c_void) -> c_int {
    0
}

/// Asks the game for command memory. 1: its callback called a null function.
unsafe extern "C" fn call(o: *mut PnNvnCommandBuffer, need: u32) -> c_int {
    let key = *IN_CALLBACK.get_or_init(|| {
        let mut key = 0;
        // SAFETY: a new key, whose values need no end.
        if unsafe { pthread_key_create(&mut key, std::ptr::null()) } != 0 {
            die(format_args!("NVN command memory: no thread key"));
        }
        key
    });
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| dm_fault_hook_register(on_fault));
    // SAFETY: the game's command buffer, whose callback `pn_nvn_cmd_ask_for_room` found set. A callback that records into another
    // command buffer comes here again and puts the outer one back.
    let (callback, data) = unsafe { ((*o).cb, (*o).cb_data) };
    let inside = InCallback {
        callback: callback.addr(),
        called_null: AtomicBool::new(false),
    };
    // SAFETY: as above.
    unsafe {
        let outer = pthread_getspecific(key);
        pthread_setspecific(key, (&raw const inside).cast());
        transmute::<*mut c_void, Callback>(callback)(o, OUT_OF_COMMAND_MEMORY, need as usize, data);
        pthread_setspecific(key, outer);
    }
    let null = inside.called_null.load(Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if null && !SAID.swap(true, Relaxed) {
        let at = callback.addr() as u64;
        let (module, offset) = code_place(at).unwrap_or(("?".into(), at));
        log(format_args!(
            "[nvn] command memory: the game's memory callback {module}+{} called a null function (no out-of-memory handler set) for {need} bytes: taken as adding none, the host lends a segment (logged once)",
            Hex(offset)
        ));
    }
    null.into()
}

/// Room for a record of `need` bytes with what is kept after it: the game is asked as NVN does, and the host lends some when that
/// is not enough.
pub(super) unsafe extern "C" fn room(o: *mut PnNvnCommandBuffer, need: u32) {
    // SAFETY: the game's command buffer.
    unsafe {
        if !pn_nvn_cmd_ask_for_room(o, need, logged(), call) {
            lent(pn_nvn_cmd_lend(
                o,
                need,
                frames(),
                dm_ue_malloc_ue4_20() != 0,
            ));
        }
    }
}

/// The bytes recorded since the game last added command memory, across segments.
///
/// It was `cur - begin` once: when a recording went on in a host segment, `cur` was in host memory and it answered 0. Super
/// Mario Bros. Wonder asks after recording each material setup handle, and on 0 (with control memory also 0) takes the
/// recording as empty and marks the handle invalid (from main+0x4bb6c it clears bit 0 of the material entry +0x50); later draws
/// no longer called it and inherited the previous object's vertex buffers and textures: huge triangles, a black band and grey
/// stripes on odd frames of the opening course.
///
/// As in NVN, the count runs from the start of the command memory the game last added, not from `BeginRecording`: Fire Emblem:
/// Three Houses adds one 16 MB chunk of a ring to its main command buffer and records every frame into it; its callback
/// (main+0x9ca960) takes chunk start + used as the position the GPU has reached and frees the ring up to there when the frame's
/// fence signals. Counted per recording, the position stayed at one frame's size (about 18 KB), and after the first 16 MB
/// (about 15 s) the callback waited for ring space forever.
unsafe extern "C" fn command_memory_used(c: &PnNvnCommandBuffer) -> usize {
    if c.begin.is_null() {
        0
    } else {
        c.used as usize
    }
}

/// What is left in the current segment (DRAGON QUEST XI S, Unreal Engine 4.18).
unsafe extern "C" fn command_memory_free(c: &PnNvnCommandBuffer) -> usize {
    if c.cur.is_null() {
        0
    } else {
        c.end.addr().saturating_sub(c.cur.addr())
    }
}

/// As in NVN, used + free, and the same until memory is added: the value stored at the last segment switch, not a sum made at the
/// call. Recording a command moves `cur` and `used` in two stores, so a thread reading both while another recorded saw the size
/// drop by that command's size and come back. Super Smash Bros. Ultimate sorts objects by their command buffer's size
/// (main+0x3851e80, a `std::sort` whose comparator calls this) while its worker threads record into those buffers; the unguarded
/// partition walked off the array's front on a size that changed mid-sort and read 0x40 + 0x10 (SIGSEGV at main+0x385201c, 19 s
/// in, at the menus).
unsafe extern "C" fn command_memory_size(c: *const PnNvnCommandBuffer) -> usize {
    // SAFETY: the game's object; an aligned word, which another thread may store.
    unsafe { AtomicU64::from_ptr(&raw const (*c).mem_size as *mut u64) }.load(Relaxed) as usize
}

unsafe extern "C" fn control_memory_used(_: *const PnNvnCommandBuffer) -> usize {
    0
}

unsafe extern "C" fn control_memory_size(c: &PnNvnCommandBuffer) -> usize {
    c.ctl_size
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferInitialize" => initialize,
    c"nvnCommandBufferFinalize" => finalize,
    c"nvnCommandBufferSetMemoryCallback" => set_callback,
    c"nvnCommandBufferSetMemoryCallbackData" => set_callback_data,
    c"nvnCommandBufferSetCommandMemoryCallbackEnabled" => set_callback_enabled,
    c"nvnCommandBufferAddCommandMemory" => add_command_memory,
    c"nvnCommandBufferAddControlMemory" => add_control_memory,
    c"nvnCommandBufferGetCommandMemoryUsed" => command_memory_used,
    c"nvnCommandBufferGetCommandMemoryFree" => command_memory_free,
    c"nvnCommandBufferGetCommandMemorySize" => command_memory_size,
    c"nvnCommandBufferGetControlMemoryUsed" => control_memory_used,
    c"nvnCommandBufferGetControlMemoryFree" => control_memory_size,
    c"nvnCommandBufferGetControlMemorySize" => control_memory_size,
};
