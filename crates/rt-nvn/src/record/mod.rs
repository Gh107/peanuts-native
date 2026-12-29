// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a command buffer records: each NVN command as a record in the format of `rt_ir` (`engine/gfx/nvn/ir/ops.toml`), for the
//! replay at submit (`engine/gfx/nvn/nvn_record.c`).
//!
//! - [`binds`]: programs, state objects, buffers, textures and images.
//! - [`draws`]: draws, dispatches and transform feedback.
//! - [`targets`]: render targets, clears and copies, with the textures they name.
//! - [`settings`]: the state set by value.
//! - [`sync`]: events, fences and reports.
//! - [`lists`]: the recording itself, and lists copied or called.
//! - [`nvn2`]: what only the second generation has.
//!
//! **Cost.** Tens of thousands of these run in a frame, on the game's threads. A command's function is what the game's call jumps
//! to ([`crate::slots`]), so nothing lies between: one bounds check, the header and the record's fields. All that is rare
//! (a new segment, counting, a shader-code pool, a log line) is in a function of its own, out of the way. No lock, no
//! allocation.
//!
//! **Bytes.** Games size command memory by `GetCommandMemoryUsed`, so a record is no longer than it must be, and arrays are
//! recorded by their count: at the maximum count (vertex buffers 272 bytes, texture and sampler binds 280, for 1 or 2 in
//! practice) the empty tails were 40 to 50 % of a frame's command bytes, and the advanced stats page of Super Mario Bros.
//! Wonder's level 88 sorceress recorded 12.5 MB a frame, which used up the game's own pool. Every byte of a record is written,
//! padding too: command memory holds whatever was there before.
//!
//! The address of the game's call is the return address of the C entry (`nvn_record.c`), for the commands that keep or log it.

mod binds;
mod draws;
mod lists;
mod nvn2;
mod settings;
mod sync;
mod targets;

pub use draws::*;
pub use nvn2::*;
pub use sync::*;
pub use targets::*;

use crate::shader_pools::live_count;
use crate::{desc_pools, device_info, queues, samplers, state_objects, syncs, textures, window};
use rt_ir::objects::PnNvnCommandBuffer;
use rt_ir::{OP_END, Payload};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// An NVN name and the function the game gets for it.
#[repr(C)]
pub struct PnNvnImpl {
    pub name: *const c_char,
    pub call: *const c_void,
}
// SAFETY: names and functions of the program, which stay.
unsafe impl Sync for PnNvnImpl {}

/// A table of implementations: the NVN names and their functions.
macro_rules! implementations {
    ($($name:literal => $call:path,)*) => {
        &[$($crate::record::PnNvnImpl { name: $name.as_ptr(), call: $call as *const std::ffi::c_void }),*]
    };
}
pub(crate) use implementations;

/// A log line for the first `$n` times only.
macro_rules! log_first {
    ($n:literal, $($line:tt)*) => {{
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.load(std::sync::atomic::Ordering::Relaxed) < $n
            && SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < $n
        {
            rt_config::log::log(format_args!($($line)*));
        }
    }};
}
pub(crate) use log_first;

/// The implementations of this crate.
pub(crate) static TABLES: [&[PnNvnImpl]; 15] = [
    binds::TABLE,
    desc_pools::TABLE,
    draws::TABLE,
    lists::TABLE,
    nvn2::TABLE,
    settings::TABLE,
    sync::TABLE,
    targets::TABLE,
    state_objects::TABLE,
    samplers::TABLE,
    syncs::TABLE,
    queues::TABLE,
    device_info::TABLE,
    textures::TABLE,
    window::TABLE,
];

/// What a switch says, asked when a command first needs it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnRecSwitch {
    /// `DM_NVN_CMDSTAT`. The answer has called `pn_nvn_cs_setup`.
    Counted,
    /// `DM_NVN_REPORT_VALUE_TS`
    ReportTime,
    /// `DM_VK_B2T_MIRROR`
    MirrorCopies,
    /// The game profile's `render_cond`; asked every time.
    RenderCondition,
}

/// What recording needs of the host, all of it out of the common way.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnRecHost {
    /// Makes room for `need` bytes at the write position: asks the game for command memory, or lends some.
    pub room: unsafe extern "C" fn(c: *mut PnNvnCommandBuffer, need: u32),
    /// A command names `size` bytes at `at` while there are shader-code pools ([`crate::shader_pools`]); `kind` is a `SHK_*`.
    pub named: extern "C" fn(kind: c_int, at: u64, size: u64),
    /// The GPU needs the memory (`gpb_pool_need`).
    pub place: extern "C" fn(at: *const c_void, size: u64, why: *const c_char),
    /// Writes a code address of the game as module and offset.
    pub call_site: unsafe extern "C" fn(at: u64, to: *mut c_char, size: usize),
    /// Whether the guest has not mapped some of `size` bytes.
    pub unmapped: unsafe extern "C" fn(at: usize, size: usize) -> u64,
    pub switch: extern "C" fn(which: PnNvnRecSwitch) -> c_int,
}

static HOST: OnceLock<PnNvnRecHost> = OnceLock::new();

/// Before the game's first command.
///
/// # Safety
/// `host` must point to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_setup(host: *const PnNvnRecHost) {
    // SAFETY: the caller's contract.
    let _ = HOST.set(unsafe { *host });
}

/// A code address of the game as module and offset, for the log.
pub(crate) fn call_site(caller: u64) -> String {
    let mut site = [0u8; 128];
    // SAFETY: room for the text.
    unsafe { (host().call_site)(caller, site.as_mut_ptr().cast(), site.len()) };
    let site = CStr::from_bytes_until_nul(&site).unwrap_or_default();
    site.to_string_lossy().into_owned()
}

fn host() -> &'static PnNvnRecHost {
    HOST.get().expect("pn_nvn_rec_setup comes first")
}

/// An answer of [`PnNvnRecHost::switch`], kept.
struct Switch(PnNvnRecSwitch, AtomicI32);

impl Switch {
    const fn new(which: PnNvnRecSwitch) -> Self {
        Self(which, AtomicI32::new(-1))
    }

    fn on(&self) -> bool {
        let mut on = self.1.load(Relaxed);
        if on < 0 {
            on = i32::from((host().switch)(self.0) != 0);
            self.1.store(on, Relaxed);
        }
        on != 0
    }
}

static COUNTED: Switch = Switch::new(PnNvnRecSwitch::Counted);

#[cold]
#[inline(never)]
fn counted(op: u32, size: usize) {
    if COUNTED.on() {
        crate::cmd_stats::record(size as u32);
        if op != OP_END {
            crate::cmd_stats::op(op, size as u32);
        }
    }
}

#[cold]
#[inline(never)]
fn room(c: &mut PnNvnCommandBuffer, need: usize) {
    // SAFETY: the game's command buffer.
    unsafe { (host().room)(c, need as u32) };
}

/// After every record but the END a segment keeps room for one JUMP ([`crate::cmd_memory`] has the why).
const JUMP: usize = 16;

/// `size` bytes at the write position, with `keep` more after them. Every recorded command comes through here.
///
/// The bytes are a multiple of 8, aligned to 8 (segments start so).
#[inline(always)]
fn bytes(c: &mut PnNvnCommandBuffer, size: usize, keep: usize) -> *mut u8 {
    if c.cur.is_null() || c.cur.addr() + size + keep > c.end.addr() {
        room(c, size + keep);
    }
    let at = c.cur;
    c.cur = at.wrapping_add(size);
    c.used = c.used.wrapping_add(size as u64);
    // The recording's first record is its handle.
    if c.recording == 2 {
        c.begin = at;
        c.recording = 1;
    }
    at
}

#[inline(always)]
fn count(op: u32, size: usize) {
    if COUNTED.1.load(Relaxed) != 0 {
        counted(op, size);
    }
}

/// A record with room for `payload` bytes, which it returns: they are for the caller to write, all but the ones that round the
/// record up to a multiple of 8, which are 0.
#[inline(always)]
fn start(c: &mut PnNvnCommandBuffer, op: u32, payload: usize) -> *mut u8 {
    let size = (8 + payload).next_multiple_of(8);
    let at = bytes(c, size, JUMP);
    // SAFETY: `size` bytes, aligned to 8, are this record's.
    unsafe {
        if payload % 8 != 0 {
            at.add(size - 8).cast::<u64>().write(0);
        }
        at.cast::<u64>().write((size as u64) << 32 | u64::from(op));
        count(op, size);
        at.add(8)
    }
}

/// A record of a whole payload, zeroed: the caller sets its fields.
#[inline(always)]
fn record<T: Payload>(c: &mut PnNvnCommandBuffer, op: u32) -> &mut T {
    let at = start(c, op, size_of::<T>()).cast::<T>();
    // SAFETY: room for a `T`, which any bytes are.
    unsafe {
        at.write_bytes(0, 1);
        &mut *at
    }
}

/// The game gives `n` items at `from`.
///
/// # Safety
/// It must, unless `n` is 0 or less.
#[inline(always)]
pub(crate) unsafe fn given<'a, T>(from: *const T, n: c_int) -> &'a [T] {
    if n <= 0 {
        return &[];
    }
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(from, n as usize) }
}

/// The ways a command names an address, as [`crate::shader_pools`] counts them.
#[derive(Clone, Copy)]
enum Named {
    VertexBuffer = 4,
    IndexBuffer,
    Uniform,
    Storage,
    Indirect,
    Copy,
    Update,
    Clear,
    Report,
    TransformFeedback,
    Condition,
}

#[cold]
#[inline(never)]
fn named_slow(kind: Named, at: u64, size: u64) {
    (host().named)(kind as c_int, at, size);
}

/// A command names `size` bytes at `at` (0: to the end of their pool).
#[inline(always)]
fn named(kind: Named, at: u64, size: u64) {
    if at != 0 && live_count().load(Relaxed) != 0 {
        named_slow(kind, at, size);
    }
}

/// An `NVNboolean`: the game does not extend it, only its low 8 bits count.
#[inline(always)]
pub(crate) const fn on(boolean: u32) -> bool {
    boolean & 0xff != 0
}

/// `NVNbufferRange`.
#[repr(C)]
#[derive(Clone, Copy)]
struct BufferRange {
    address: u64,
    size: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The records `call` makes in a command buffer with room for them: op and payload.
    pub(super) fn commands(call: impl Fn(&mut PnNvnCommandBuffer)) -> Vec<(u32, Vec<u64>)> {
        extern "C" fn named(_: c_int, _: u64, _: u64) {}
        extern "C" fn place(_: *const c_void, _: u64, _: *const c_char) {}
        extern "C" fn off(_: PnNvnRecSwitch) -> c_int {
            0
        }
        unsafe extern "C" fn room(_: *mut PnNvnCommandBuffer, _: u32) {
            unreachable!("there is room");
        }
        unsafe extern "C" fn call_site(_: u64, _: *mut c_char, _: usize) {}
        unsafe extern "C" fn unmapped(_: usize, _: usize) -> u64 {
            0
        }
        let host = PnNvnRecHost {
            room,
            named,
            place,
            call_site,
            unmapped,
            switch: off,
        };
        let mut memory = vec![0u64; 4096];
        // SAFETY: zeros, as an Initialize leaves it; the host above.
        let mut c = unsafe {
            pn_nvn_rec_setup(&host);
            std::mem::zeroed::<PnNvnCommandBuffer>()
        };
        let all = memory.as_mut_ptr_range();
        (c.cur, c.end, c.recording) = (all.start.cast(), all.end.cast(), 2);
        call(&mut c);
        let words = (c.cur.addr() - all.start.addr()) / 8;
        let (mut at, mut records) = (0, Vec::new());
        while at < words {
            let size = (memory[at] >> 32) as usize / 8;
            records.push((memory[at] as u32, memory[at + 1..at + size].to_vec()));
            at += size;
        }
        records
    }
}
