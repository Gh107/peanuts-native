// SPDX-License-Identifier: GPL-3.0-only
//! The draw call itself, once the pass, the pipeline, the bindings and the dynamic state are the draw's: its index buffer
//! ([`crate::index`]), the indices the CPU makes for what Vulkan has no draw for (quads, line loops, triangle lists it does
//! not restart, 8-bit indices), its indirect arguments, and the `vkCmdDraw*` that fits.
//!
//! Mesh draws the replay records itself; one made through compute ends in [`pn_vkb_draw_arena`].

use crate::diag::{self, PN_VKB_DIAG_TAIL, PN_VKB_READ_INDEX};
use crate::dynamic::list_restart_on_cpu;
use crate::exec::copies::PnVkbScratch;
use crate::exec::queries::{pn_vkb_proof_begin, pn_vkb_proof_end};
use crate::facts::*;
use crate::index::*;
use crate::tail::{PnVkbCopy, pn_vkb_tail_bind};
use crate::texture::PnVkbFn;
use rt_rendergraph::helpers::{pn_rg_arg_span, pn_rg_expand_indices, pn_rg_expanded_count};
use std::ffi::{c_int, c_void};
use std::mem::transmute_copy;
use std::ptr::{null_mut, without_provenance_mut};
use std::sync::atomic::AtomicI32;

/// The draw is recorded.
pub const PN_VKB_CALL_DRAWN: u32 = 0;
/// There is nothing to draw, or no scratch memory for it: not counted as skipped.
pub const PN_VKB_CALL_NOTHING: u32 = 1;
/// It cannot be drawn, which is logged.
pub const PN_VKB_CALL_SKIPPED: u32 = 2;
/// The device lacks what it needs, which is logged.
pub const PN_VKB_CALL_NO_FEATURE: u32 = 3;
/// Its indices are not in placed guest memory, which is logged.
pub const PN_VKB_CALL_NO_INDICES: u32 = 4;
/// Its indirect arguments are not in placed guest memory, which is logged.
pub const PN_VKB_CALL_NO_ARGUMENTS: u32 = 5;

const VK_UINT16: i32 = 0;
const VK_UINT32: i32 = 1;
const VK_WHOLE_SIZE: u64 = !0;

/// The bytes of `VkDrawIndirectCommand` and `VkDrawIndexedIndirectCommand`.
const RECORD: u32 = 16;
const RECORD_INDEXED: u32 = 20;

type Cmd = *mut c_void;
type Buffer = *mut c_void;
type BindIndex = unsafe extern "C" fn(Cmd, Buffer, u64, i32);
type BindIndexRange = unsafe extern "C" fn(Cmd, Buffer, u64, u64, i32);
type DrawVertices = unsafe extern "C" fn(Cmd, u32, u32, u32, u32);
type DrawIndexed = unsafe extern "C" fn(Cmd, u32, u32, u32, i32, u32);
type DrawIndirect = unsafe extern "C" fn(Cmd, Buffer, u64, u32, u32);
type DrawIndirectCount = unsafe extern "C" fn(Cmd, Buffer, u64, Buffer, u64, u32, u32);

/// What the replay does for a draw call. The Vulkan functions are places in the replay's own table (`vka.h` `vk`), read at
/// each call: what is put around the driver's functions may change while a game runs.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbCallHost {
    pub bind_index: *const PnVkbFn,
    /// Empty where the device lacks it ([`PN_VKB_DRAW_INDEX_RANGE`]).
    pub bind_index_range: *const PnVkbFn,
    pub draw: *const PnVkbFn,
    pub draw_indexed: *const PnVkbFn,
    pub draw_indirect: *const PnVkbFn,
    pub draw_indexed_indirect: *const PnVkbFn,
    /// These two are empty where the device lacks them: no draw has a [`PnVkbCall::most`] then.
    pub draw_indirect_count: *const PnVkbFn,
    pub draw_indexed_indirect_count: *const PnVkbFn,
    /// Where `len` bytes of guest memory are for the GPU: how many of them follow each other there, 0 = not placed.
    pub place:
        unsafe extern "C" fn(addr: u64, len: u64, buf: *mut *mut c_void, at: *mut u64) -> u64,
    /// Guest memory as the CPU sees it, with the updates still to be made; 0 = not readable.
    pub read: unsafe extern "C" fn(addr: u64, out: *mut c_void, len: usize) -> c_int,
    /// Scratch memory of the submission; 0 = none.
    pub scratch: unsafe extern "C" fn(len: u64, align: u64, out: *mut PnVkbScratch) -> c_int,
    /// Notes a range the GPU reads (`PN_VKB_READ_*`).
    pub reads: unsafe extern "C" fn(kind: u32, addr: u64, len: u64),
    /// Around a draw that captures transform feedback.
    pub capture_begin: unsafe extern "C" fn(cmd: *mut c_void),
    pub capture_end: unsafe extern "C" fn(cmd: *mut c_void),
}

/// A draw's own numbers. The type of its indices and its state are in [`PnVkbFacts`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbCall {
    pub cmd: *mut c_void,
    /// The guest address of its indices.
    pub indices: u64,
    /// The guest address of its arguments, 0 = a direct draw.
    pub args: u64,
    /// The guest address of how many draws an indirect multi-draw is, which the GPU reads; with `most` and `stride`.
    pub draws: u64,
    /// The most draws it can be, 0 = no multi-draw.
    pub most: u32,
    /// The bytes from one draw's arguments to the next.
    pub stride: u32,
    /// Vertices, or indices.
    pub count: u32,
    /// The first vertex, without indices.
    pub first: u32,
    pub base_vertex: i32,
    pub instances: u32,
    pub base_instance: u32,
    /// Indices to make: 1 quads, 2 a line loop, 0 none (`PnDrawTopology`).
    pub expand: i32,
    /// The device has 8-bit indices.
    pub bytes: bool,
    /// The command buffer restarts primitives.
    pub restarts: bool,
    /// A query proves what it draws (rule L6).
    pub proof: bool,
    /// It captures transform feedback.
    pub capture: bool,
    /// It is one record of a multi-draw whose count the CPU read.
    pub part: bool,
}

/// An address as C's `%#llx`.
fn hex(addr: u64) -> String {
    if addr == 0 {
        "0".into()
    } else {
        format!("{addr:#x}")
    }
}

/// A draw that is not made: its first four are logged, for each place in the code.
macro_rules! skip {
    ($why:expr, $($line:tt)*) => {{
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red(&SAID, 4, || format!($($line)*));
        return $why;
    }};
}

/// The Vulkan function in a place of the replay's table.
///
/// # Safety
///
/// `at` is a place in the table, and `F` the type of the function it is for.
unsafe fn function<F: Copy>(at: *const PnVkbFn) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<unsafe extern "C" fn()>()) };
    // SAFETY: as documented; both are plain function pointers.
    unsafe { at.read().map(|f| transmute_copy(&f)) }
}

/// Writes the triangles of a list that restarts at the index `restart` as 32-bit indices; how many indices they are. It ends
/// the triangle begun before it and is no corner itself; a triangle cut short by it or by the list's end is left out.
///
/// # Safety
///
/// `out` has room for as many indices as `src` has.
unsafe fn restarted<const N: usize>(
    src: &[u8],
    restart: u32,
    out: *mut u32,
    index: impl Fn([u8; N]) -> u32,
) -> u32 {
    let (mut corners, mut have, mut written) = ([0; 3], 0, 0);
    for bytes in src.chunks_exact(N) {
        let mut b = [0; N];
        b.copy_from_slice(bytes);
        let v = index(b);
        if v == restart {
            have = 0;
            continue;
        }
        corners[have] = v;
        have += 1;
        if have == 3 {
            // SAFETY: no more indices are written than were read.
            unsafe { out.add(written).cast::<[u32; 3]>().write(corners) };
            written += 3;
            have = 0;
        }
    }
    written as u32
}

/// Whether one of the indices of `size` bytes in `src` is `index`, which is one of that size.
fn holds(src: &[u8], size: u32, index: u32) -> bool {
    match size {
        1 => src.contains(&(index as u8)),
        2 => {
            let at = (index as u16).to_ne_bytes();
            src.chunks_exact(2).any(|i| i == at)
        }
        _ => {
            let at = index.to_ne_bytes();
            src.chunks_exact(4).any(|i| i == at)
        }
    }
}

/// The bytes of an index of a type (`NVNindexType`).
fn width(index_type: i32) -> u32 {
    match index_type {
        0 => 1,
        1 => 2,
        _ => 4,
    }
}

/// A draw being recorded.
struct Recorder<'a> {
    host: &'a PnVkbCallHost,
    held: &'a mut PnVkbIndex,
    cmd: Cmd,
    /// `PN_VKB_DRAW_*`.
    flags: u32,
}

// SAFETY of the calls below: the host's functions take what they are given here, by the contract of [`PnVkbCallHost`].
impl Recorder<'_> {
    /// All `len` bytes at a guest address in one buffer, at a multiple of four in it.
    fn arguments(&self, addr: u64, len: u64) -> Option<(Buffer, u64)> {
        let (mut buf, mut at) = (null_mut(), 0);
        // SAFETY: as above.
        let run = unsafe { (self.host.place)(addr, len, &mut buf, &mut at) };
        (len != 0 && run == len && at & 3 == 0).then_some((buf, at))
    }

    fn scratch(&self, len: u64) -> Option<PnVkbScratch> {
        let mut span = PnVkbScratch {
            buffer: 0,
            bytes: null_mut(),
            offset: 0,
        };
        // SAFETY: as above.
        (unsafe { (self.host.scratch)(len, 4, &mut span) } != 0).then_some(span)
    }

    /// The draw's indices as the CPU sees them.
    fn read(&self, addr: u64, len: u64) -> Option<Vec<u8>> {
        let len = usize::try_from(len).ok()?;
        let mut bytes = Vec::<u8>::new();
        bytes.try_reserve_exact(len.max(1)).ok()?;
        // SAFETY: the host writes `len` bytes, for which there is room, when it says that it could read them.
        unsafe {
            if (self.host.read)(addr, bytes.as_mut_ptr().cast(), len) == 0 {
                return None;
            }
            bytes.set_len(len);
        }
        Some(bytes)
    }

    /// The call for a new index buffer ([`PnVkbIndex`]).
    fn bind(&self, how: u32) {
        let i = &*self.held;
        // SAFETY: as above.
        unsafe {
            match how {
                PN_VKB_INDEX_BIND => {
                    if let Some(bind) = function::<BindIndex>(self.host.bind_index) {
                        bind(self.cmd, i.buf, i.at, i.ty);
                    }
                }
                PN_VKB_INDEX_BIND_RANGE => {
                    if let Some(bind) = function::<BindIndexRange>(self.host.bind_index_range) {
                        bind(self.cmd, i.buf, i.at, i.size, i.ty);
                    }
                }
                _ => {}
            }
        }
    }

    /// Indices the CPU made.
    fn bind_made(&mut self, made: &PnVkbScratch, size: u64, ty: i32) {
        let buf = without_provenance_mut(made.buffer as usize);
        self.bind_own(buf, made.offset, size, ty);
    }

    /// Indices of the replay's own.
    fn bind_own(&mut self, buf: Buffer, at: u64, size: u64, ty: i32) {
        let how = self.held.bind(buf, at, size, ty, self.flags);
        self.bind(how);
    }

    fn indirect(&self, indexed: bool, buf: Buffer, at: u64) {
        let (place, stride) = if indexed {
            (self.host.draw_indexed_indirect, RECORD_INDEXED)
        } else {
            (self.host.draw_indirect, RECORD)
        };
        // SAFETY: as above; both have one type.
        unsafe {
            if let Some(draw) = function::<DrawIndirect>(place) {
                draw(self.cmd, buf, at, 1, stride);
            }
        }
    }

    /// The indirect draw or multi-draw; false: its arguments are not placed.
    fn draw_indirect(&self, c: &PnVkbCall, indexed: bool) -> bool {
        let record = if indexed { RECORD_INDEXED } else { RECORD };
        if c.most == 0 {
            let found = self.arguments(c.args, record.into());
            if let Some((buf, at)) = found {
                self.indirect(indexed, buf, at);
            }
            return found.is_some();
        }
        // the GPU reads the count, and at most `most` records: each in one buffer range
        let records = self.arguments(c.args, pn_rg_arg_span(c.most, c.stride, record));
        let ranges = records.and_then(|r| Some((r, self.arguments(c.draws, 4)?)));
        let Some(((buf, at), (count, count_at))) = ranges else {
            self.draw_counted(c, indexed, record);
            return true;
        };
        let place = if indexed {
            self.host.draw_indexed_indirect_count
        } else {
            self.host.draw_indirect_count
        };
        // SAFETY: as above; both have one type.
        unsafe {
            if let Some(draw) = function::<DrawIndirectCount>(place) {
                draw(self.cmd, buf, at, count, count_at, c.most, c.stride);
            }
        }
        true
    }

    /// The multi-draw as a draw for each record below its count, as the CPU reads it now.
    fn draw_counted(&self, c: &PnVkbCall, indexed: bool, record: u32) {
        let mut count = 0u32;
        // SAFETY: as above.
        if unsafe { (self.host.read)(c.draws, (&raw mut count).cast(), 4) } == 0 {
            return;
        }
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red_once(&SAID, || {
            "indirect-count multi-draw whose records or count are not one buffer range each: its count read on the CPU at replay".into()
        });
        for i in 0..count.min(c.most) {
            let addr = c.args.wrapping_add(u64::from(i) * u64::from(c.stride));
            if let Some((buf, at)) = self.arguments(addr, record.into()) {
                self.indirect(indexed, buf, at);
            }
        }
    }

    /// A direct draw, in its query and its capture.
    fn direct(&self, c: &PnVkbCall, capture: bool, draw: impl FnOnce()) {
        // SAFETY: as above.
        unsafe {
            if capture {
                (self.host.capture_begin)(self.cmd);
            }
            let query = if c.proof {
                pn_vkb_proof_begin(self.cmd)
            } else {
                -1
            };
            draw();
            if query >= 0 {
                pn_vkb_proof_end(self.cmd, query);
            }
            if capture {
                (self.host.capture_end)(self.cmd);
            }
        }
    }

    fn draw_indexed(&self, c: &PnVkbCall, count: u32, base_vertex: i32, capture: bool) {
        self.direct(c, capture, || {
            // SAFETY: as above.
            unsafe {
                if let Some(draw) = function::<DrawIndexed>(self.host.draw_indexed) {
                    draw(
                        self.cmd,
                        count,
                        c.instances,
                        0,
                        base_vertex,
                        c.base_instance,
                    );
                }
            }
        });
    }

    /// A draw whose 32-bit indices the CPU makes in scratch memory: quads and line loops, or with `restart` a triangle list
    /// that restarts there. None: the list holds no such index and can be drawn where it is, which leaves the GPU's own writes
    /// into it to the GPU (8-bit indices the device lacks are made anyway).
    fn draw_made(&mut self, c: &PnVkbCall, f: &PnVkbFacts, restart: Option<u32>) -> Option<u32> {
        let most = match restart {
            Some(_) => c.count,
            None => pn_rg_expanded_count(c.expand, c.count),
        };
        if most == 0 {
            if restart.is_some() || (c.expand == 1 && c.count < 4) {
                return Some(PN_VKB_CALL_NOTHING);
            }
            skip!(
                Some(PN_VKB_CALL_SKIPPED),
                "expanded draw of {} elements exceeds the Vulkan index count",
                c.count
            );
        }
        let indexed = f.index_type >= 0;
        let size = if indexed { width(f.index_type) } else { 0 };
        let src = if indexed {
            let Some(src) = self.read(c.indices, u64::from(c.count) * u64::from(size)) else {
                skip!(
                    Some(PN_VKB_CALL_SKIPPED),
                    "indices at {} are not readable: the draw is skipped",
                    hex(c.indices)
                );
            };
            Some(src)
        } else {
            None
        };
        if let (Some(at), Some(src)) = (restart, &src)
            && (size != 1 || c.bytes)
            && !holds(src, size, at)
        {
            return None;
        }
        let Some(span) = self.scratch(4 * u64::from(most)) else {
            return Some(PN_VKB_CALL_NOTHING);
        };
        let out = span.bytes.cast::<u32>();
        // SAFETY: `src` holds the draw's indices, and the scratch memory `most` of 32 bits, at a multiple of four.
        let count = unsafe {
            match (restart, &src) {
                (Some(at), Some(src)) => match size {
                    1 => restarted(src, at, out, |[b]| b.into()),
                    2 => restarted(src, at, out, |b| u16::from_ne_bytes(b).into()),
                    _ => restarted(src, at, out, u32::from_ne_bytes),
                },
                _ => {
                    let src = src.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
                    pn_rg_expand_indices(c.expand, src, size, c.first, c.count, out);
                    most
                }
            }
        };
        if count == 0 {
            return Some(PN_VKB_CALL_NOTHING); // no whole triangle between the restarts
        }
        self.bind_made(&span, 4 * u64::from(count), VK_UINT32);
        let base_vertex = if indexed { c.base_vertex } else { 0 };
        self.draw_indexed(c, count, base_vertex, false);
        Some(PN_VKB_CALL_DRAWN)
    }

    /// 8-bit indices on a device without them: made 16-bit in scratch memory. Their bytes there, or why not.
    fn widen(&mut self, c: &PnVkbCall) -> Result<u64, u32> {
        let bytes = 2 * u64::from(c.count);
        let src = self.read(c.indices, c.count.into());
        let made = src.and_then(|src| Some((src, self.scratch(bytes + 4)?)));
        let Some((src, span)) = made else {
            return Err((|| {
                skip!(
                    PN_VKB_CALL_SKIPPED,
                    "8-bit indices at {} not readable: skipped",
                    hex(c.indices)
                )
            })());
        };
        let out = span.bytes.cast::<u16>();
        for (i, v) in src.into_iter().enumerate() {
            // SAFETY: the scratch memory has room for as many of 16 bits, at a multiple of four.
            unsafe { out.add(i).write(v.into()) };
        }
        if c.restarts {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red_once(&SAID, || {
                "primitive restart with widened 8-bit indices".into()
            });
        }
        self.bind_made(&span, bytes, VK_UINT16);
        Ok(bytes)
    }

    /// Binds the draw's indices where they are in guest memory; how many bytes the GPU is given, or why not.
    fn bind_guest(&mut self, c: &PnVkbCall, f: &PnVkbFacts, diagnostics: u32) -> Result<u64, u32> {
        let want = if c.args != 0 {
            u64::MAX
        } else {
            u64::from(c.count) << f.index_type
        };
        let (mut buf, mut at) = (null_mut(), 0);
        // SAFETY: as above.
        let run = unsafe { (self.host.place)(c.indices, want, &mut buf, &mut at) };
        if c.args == 0 && run >= want && diagnostics & PN_VKB_DIAG_TAIL != 0 {
            let mut copy = PnVkbCopy::default();
            let align = width(f.index_type).into();
            // SAFETY: a valid pointer.
            if unsafe { pn_vkb_tail_bind(PN_VKB_READ_INDEX, c.indices, want, 0, align, &mut copy) }
            {
                (buf, at) = (without_provenance_mut(copy.buffer as usize), copy.offset);
            }
        }
        let how = self.held.draw(f, run, buf, at);
        if how == PN_VKB_INDEX_UNPLACED {
            return Err((|| {
                skip!(
                    PN_VKB_CALL_NO_INDICES,
                    "index buffer at {} has no aligned, fully placed index range: skipped",
                    hex(c.indices)
                )
            })());
        }
        self.bind(how);
        Ok(self.held.bytes)
    }

    fn record(&mut self, c: &PnVkbCall, f: &PnVkbFacts, diagnostics: u32) -> u32 {
        let indexed = f.index_type >= 0;
        let widened = f.index_type == 0 && !c.bytes;
        // SAFETY: the draw's state, by the contract of the facts.
        let restart = unsafe { f.state.as_ref() }
            .filter(|s| c.expand == 0 && list_restart_on_cpu(s, f, widened, c.part))
            .map(|s| s.restart[1]);
        // (drawn in place, such a list cannot restart elsewhere: `restarts` left Vulkan's own off for it)
        if (c.expand != 0 || restart.is_some())
            && let Some(how) = self.draw_made(c, f, restart)
        {
            return how;
        }
        if indexed {
            if widened && c.args != 0 {
                skip!(
                    PN_VKB_CALL_NO_FEATURE,
                    "an indirect draw of 8-bit indices on a device without them: skipped"
                );
            }
            let bound = if widened {
                self.widen(c)
            } else {
                self.bind_guest(c, f, diagnostics)
            };
            let bytes = match bound {
                Ok(bytes) => bytes,
                Err(why) => return why,
            };
            if c.indices != 0 && bytes != 0 {
                // SAFETY: as above.
                unsafe { (self.host.reads)(PN_VKB_READ_INDEX, c.indices, bytes) };
            }
        } else if c.args != 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red_once(&SAID, || {
                "indirect draws: outside vertex shaders, the driver segment's base instance (c0 + 0x644) reads the record's, not the GPU's".into()
            });
        }
        if c.args != 0 {
            if !self.draw_indirect(c, indexed) {
                static SAID: [AtomicI32; 2] = [const { AtomicI32::new(0) }; 2];
                diag::red(&SAID[usize::from(indexed)], 4, || {
                    let at = hex(c.args);
                    format!("indirect draw arguments at {at} are not in placed guest RAM: skipped")
                });
                return PN_VKB_CALL_NO_ARGUMENTS;
            }
        } else if indexed {
            self.draw_indexed(c, c.count, c.base_vertex, c.capture);
        } else {
            self.direct(c, c.capture, || {
                // SAFETY: as above.
                unsafe {
                    if let Some(draw) = function::<DrawVertices>(self.host.draw) {
                        draw(self.cmd, c.count, c.instances, c.first, c.base_instance);
                    }
                }
            });
        }
        PN_VKB_CALL_DRAWN
    }
}

/// Records the draw call of a draw that is no mesh draw, `PN_VKB_CALL_*`. `held` is the index buffer the command buffer
/// holds, `diagnostics` the `PN_VKB_DIAG_*` that are on.
///
/// # Safety
///
/// `host` holds functions that do what its fields say, for as long as the process runs. `held` is used by nothing else during
/// the call; `f` are the draw's facts as `pn_vkb_dyn_draw` had them, and `c` its numbers, with a command buffer in a pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_call(
    host: *const PnVkbCallHost,
    held: *mut PnVkbIndex,
    f: *const PnVkbFacts,
    c: *const PnVkbCall,
    diagnostics: u32,
) -> u32 {
    // SAFETY: as documented.
    let (host, held, f, c) = unsafe { (&*host, &mut *held, &*f, &*c) };
    let mut r = Recorder {
        host,
        held,
        cmd: c.cmd,
        flags: f.flags,
    };
    r.record(c, f, diagnostics)
}

/// Records a mesh draw made through compute (`vka_memu_draw.inc`): its arguments at `at` of `args`, and with `arena` its
/// 32-bit indices from that buffer's start (null = without indices). `flags` are `PN_VKB_DRAW_*`.
///
/// # Safety
///
/// As [`pn_vkb_draw_call`]; the buffers hold what the draw reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_arena(
    host: *const PnVkbCallHost,
    held: *mut PnVkbIndex,
    cmd: *mut c_void,
    flags: u32,
    arena: *mut c_void,
    args: *mut c_void,
    at: u64,
) {
    // SAFETY: as documented.
    let (host, held) = unsafe { (&*host, &mut *held) };
    let mut r = Recorder {
        host,
        held,
        cmd,
        flags,
    };
    if !arena.is_null() {
        r.bind_own(arena, 0, VK_WHOLE_SIZE, VK_UINT32);
    }
    r.indirect(!arena.is_null(), args, at);
}

/// Draw a non-indexed quad record converted to indexed arguments by quadind.comp.
///
/// # Safety
/// As [`pn_vkb_draw_arena`]. The shared index list occupies `size` bytes from `offset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_quads(
    host: *const PnVkbCallHost,
    held: *mut PnVkbIndex,
    cmd: *mut c_void,
    flags: u32,
    indices: *mut c_void,
    offset: u64,
    size: u64,
    args: *mut c_void,
    at: u64,
) {
    // SAFETY: as documented.
    let (host, held) = unsafe { (&*host, &mut *held) };
    let mut r = Recorder {
        host,
        held,
        cmd,
        flags,
    };
    r.bind_own(indices, offset, size, VK_UINT32);
    r.indirect(true, args, at);
}

// What the C of vka_draw.c did with random draws is compared in tests/old_c/compare_drawcall.c.
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::mem::transmute;

    thread_local! {
        static DONE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static SCRATCH: RefCell<[u32; 64]> = const { RefCell::new([0; 64]) };
    }

    fn did(what: String) {
        DONE.with_borrow_mut(|d| d.push(what));
    }

    unsafe extern "C" fn bind_index(_: Cmd, buf: Buffer, at: u64, ty: i32) {
        did(format!("bind {:x} {at} type {ty}", buf.addr()));
    }
    unsafe extern "C" fn draw(_: Cmd, n: u32, i: u32, first: u32, base: u32) {
        did(format!("draw {n} {i} {first} {base}"));
    }
    unsafe extern "C" fn draw_indexed(_: Cmd, n: u32, i: u32, first: u32, vertex: i32, base: u32) {
        did(format!("indexed {n} {i} {first} {vertex} {base}"));
    }
    unsafe extern "C" fn indirect(_: Cmd, _: Buffer, at: u64, n: u32, stride: u32) {
        did(format!("indirect {at} {n} {stride}"));
    }
    unsafe extern "C" fn counted(_: Cmd, _: Buffer, at: u64, _: Buffer, c: u64, n: u32, s: u32) {
        did(format!("counted {at} {c} {n} {s}"));
    }

    /// Guest memory is placed from 0x1000 to 0x2000.
    unsafe extern "C" fn place(addr: u64, len: u64, buf: *mut *mut c_void, at: *mut u64) -> u64 {
        if !(0x1000..0x2000).contains(&addr) {
            return 0;
        }
        // SAFETY: the caller's two variables.
        unsafe {
            *buf = without_provenance_mut(0x10);
            *at = addr - 0x1000;
        }
        len.min(0x2000 - addr)
    }
    /// It reads as 0, 1, 2, ..., 6, 0xff, 0, ... below 0x3000; as a count, 0x3000 holds 2.
    unsafe extern "C" fn read(addr: u64, out: *mut c_void, len: usize) -> c_int {
        if addr == 0x3000 {
            // SAFETY: the room of a count.
            unsafe { out.cast::<u32>().write(2) };
            return 1;
        }
        for i in 0..len {
            let v = if i % 8 == 7 { 0xff } else { i as u8 % 8 };
            // SAFETY: below the length given.
            unsafe { out.cast::<u8>().add(i).write(v) };
        }
        (addr < 0x3000).into()
    }
    unsafe extern "C" fn scratch(len: u64, _: u64, out: *mut PnVkbScratch) -> c_int {
        let ptr = SCRATCH.with_borrow_mut(|s| s.as_mut_ptr().cast());
        // SAFETY: the caller's variable.
        unsafe {
            *out = PnVkbScratch {
                buffer: 0x20,
                bytes: ptr,
                offset: 0,
            }
        };
        (len <= 256).into()
    }
    unsafe extern "C" fn reads(_: u32, addr: u64, len: u64) {
        did(format!("reads {addr:x} {len}"));
    }
    unsafe extern "C" fn capture_begin(_: *mut c_void) {
        did("capture".into());
    }
    unsafe extern "C" fn capture_end(_: *mut c_void) {
        did("captured".into());
    }

    /// The draw's answer and what the replay did for it.
    fn make(d: &mut Draw, c: &PnVkbCall) -> (u32, Vec<String>) {
        // SAFETY: a function pointer as another.
        let f = |f: *const ()| unsafe { transmute::<*const (), PnVkbFn>(f) };
        let table = [
            f(bind_index as *const ()),
            None,
            f(draw as *const ()),
            f(draw_indexed as *const ()),
            f(indirect as *const ()),
            f(counted as *const ()),
        ];
        let host = PnVkbCallHost {
            bind_index: &table[0],
            bind_index_range: &table[1],
            draw: &table[2],
            draw_indexed: &table[3],
            draw_indirect: &table[4],
            draw_indexed_indirect: &table[4],
            draw_indirect_count: &table[5],
            draw_indexed_indirect_count: &table[5],
            place,
            read,
            scratch,
            reads,
            capture_begin,
            capture_end,
        };
        DONE.take();
        // SAFETY: zeros are a valid value; valid pointers.
        let how = unsafe {
            let mut held = std::mem::zeroed();
            pn_vkb_draw_call(&host, &mut held, &d.facts(), c, 0)
        };
        (how, DONE.take())
    }

    fn call(count: u32) -> PnVkbCall {
        PnVkbCall {
            cmd: null_mut(),
            indices: 0x1010,
            args: 0,
            draws: 0,
            most: 0,
            stride: 0,
            count,
            first: 5,
            base_vertex: 7,
            instances: 2,
            base_instance: 3,
            expand: 0,
            bytes: true,
            restarts: false,
            proof: false,
            capture: false,
            part: false,
        }
    }

    fn scratch_holds(n: usize) -> Vec<u32> {
        SCRATCH.with_borrow(|s| s[..n].to_vec())
    }

    #[test]
    fn a_draw_is_made_as_the_device_can() {
        let mut d = Draw::new();
        d.facts.topology = 3;
        d.facts.flags = 0;
        d.facts.index_type = -1;
        let c = PnVkbCall {
            capture: true,
            ..call(6)
        };
        assert_eq!(make(&mut d, &c).1, ["capture", "draw 6 2 5 3", "captured"]);
        (d.facts.index_type, d.facts.index_count) = (1, 6);
        let guest = ["bind 10 16 type 0", "reads 1010 12", "indexed 6 2 0 7 3"];
        assert_eq!(make(&mut d, &call(6)).1, guest);
        // not placed
        let away = PnVkbCall {
            indices: 0x2800,
            ..call(6)
        };
        assert_eq!(make(&mut d, &away), (PN_VKB_CALL_NO_INDICES, vec![]));
        // 8-bit indices made 16-bit
        (d.facts.index_type, d.facts.index_count) = (0, 4);
        let bytes = PnVkbCall {
            bytes: false,
            ..call(4)
        };
        let wide = ["bind 20 0 type 0", "reads 1010 8", "indexed 4 2 0 7 3"];
        assert_eq!(make(&mut d, &bytes).1, wide);
        assert_eq!(scratch_holds(2), [0x1_0000, 0x3_0002]);
        // a quad
        let quad = PnVkbCall {
            expand: 1,
            ..call(4)
        };
        assert_eq!(
            make(&mut d, &quad).1,
            ["bind 20 0 type 1", "indexed 6 2 0 7 3"]
        );
        assert_eq!(scratch_holds(6), [0, 1, 2, 0, 2, 3]);
        let few = PnVkbCall {
            expand: 1,
            ..call(3)
        };
        assert_eq!(make(&mut d, &few), (PN_VKB_CALL_NOTHING, vec![]));
        // a list cut by the restart index 0xff: 6 goes with it
        d.state.restart = [1, 0xff];
        d.facts.index_count = 11;
        let list = ["bind 20 0 type 1", "indexed 9 2 0 7 3"];
        assert_eq!(make(&mut d, &call(11)).1, list);
        assert_eq!(scratch_holds(9), [0, 1, 2, 3, 4, 5, 0, 1, 2]);
        d.facts.flags = PN_VKB_DRAW_LIST_RESTART;
        assert_eq!(make(&mut d, &call(11)).1[0], "bind 10 16 type 1000265000");
    }

    #[test]
    fn a_list_without_its_restart_index_is_drawn_where_it_is() {
        // the guest's bytes are 0 to 6 and 0xff, and again: of each width, an index there and one that is not
        for (ty, there, not, kept) in [
            (0, 0xff, 0x80, 9),
            (1, 0xff06, 0xffff, 9),
            (2, 0xff06_0504, 0xffff, 0), // every other index
        ] {
            let mut d = Draw::new();
            d.facts.topology = 3;
            d.facts.flags = 0;
            d.facts.index_type = ty;
            d.facts.index_count = 11;
            d.state.restart = [1, not];
            let bytes = 11 << ty;
            let vulkan = [1_000_265_000, 0, 1][ty as usize];
            let in_place = [
                format!("bind 10 16 type {vulkan}"),
                format!("reads 1010 {bytes}"),
                "indexed 11 2 0 7 3".into(), // two corners are left over, which Vulkan does not draw
            ];
            let drawn = (PN_VKB_CALL_DRAWN, in_place.to_vec());
            assert_eq!(make(&mut d, &call(11)), drawn, "type {ty}");
            d.state.restart = [1, there];
            let made = ["bind 20 0 type 1".into(), format!("indexed {kept} 2 0 7 3")];
            let drawn = match kept {
                0 => (PN_VKB_CALL_NOTHING, vec![]),
                _ => (PN_VKB_CALL_DRAWN, made.to_vec()),
            };
            assert_eq!(make(&mut d, &call(11)), drawn, "type {ty}");
            // it cannot be told
            let unreadable = PnVkbCall {
                indices: 0x3010,
                ..call(11)
            };
            assert_eq!(make(&mut d, &unreadable), (PN_VKB_CALL_SKIPPED, vec![]));
        }
        // 8-bit indices the device lacks are made one way or the other
        let mut d = Draw::new();
        d.facts.topology = 3;
        d.facts.flags = 0;
        (d.facts.index_type, d.facts.index_count) = (0, 6);
        d.state.restart = [1, 0x80];
        let lacks = PnVkbCall {
            bytes: false,
            ..call(6)
        };
        assert_eq!(
            make(&mut d, &lacks).1,
            ["bind 20 0 type 1", "indexed 6 2 0 7 3"]
        );
    }

    #[test]
    fn an_indirect_draw_needs_its_arguments_placed() {
        let mut d = Draw::new();
        d.facts.flags = PN_VKB_DRAW_INDIRECT;
        d.facts.index_type = -1;
        let mut c = call(0);
        c.args = 0x1100;
        assert_eq!(make(&mut d, &c).1, ["indirect 256 1 16"]);
        c.args = 0x1102;
        assert_eq!(make(&mut d, &c), (PN_VKB_CALL_NO_ARGUMENTS, vec![]));
        // a multi-draw: the GPU reads the count, or the CPU where it is not placed
        (c.args, c.draws, c.most, c.stride, c.part) = (0x1100, 0x1200, 4, 32, true);
        assert_eq!(make(&mut d, &c).1, ["counted 256 512 4 32"]);
        c.draws = 0x3000;
        let each = ["indirect 256 1 16", "indirect 288 1 16"];
        assert_eq!(
            make(&mut d, &c),
            (PN_VKB_CALL_DRAWN, each.map(String::from).to_vec())
        );
    }

    #[test]
    fn a_restarted_list_keeps_its_whole_triangles() {
        const R: u32 = 0xff;
        let cases: [(&[u32], &[u32]); 9] = [
            (&[1, 2, 3, 4, 5, 6], &[1, 2, 3, 4, 5, 6]),
            (&[1, 2, 3, R, 4, 5, 6], &[1, 2, 3, 4, 5, 6]),
            (&[R, R, 1, 2, 3, R], &[1, 2, 3]),
            (&[1, R, 2, 3, 4], &[2, 3, 4]),
            (&[1, 2, R, 3, 4, 5, R, 6], &[3, 4, 5]),
            (&[1, 2, 3, 4, 5], &[1, 2, 3]),
            (&[1, 2, R, 3, 4], &[]),
            (&[R], &[]),
            (&[], &[]),
        ];
        for (list, want) in cases {
            for size in [1, 2, 4] {
                let src: Vec<u8> = list
                    .iter()
                    .flat_map(|i| i.to_le_bytes().into_iter().take(size))
                    .collect();
                let mut out = vec![0xdead; list.len() + 1];
                let to = out.as_mut_ptr();
                // SAFETY: `out` has the room.
                let n = unsafe {
                    match size {
                        1 => restarted(&src, R, to, |[b]| b.into()),
                        2 => restarted(&src, R, to, |b| u16::from_le_bytes(b).into()),
                        _ => restarted(&src, R, to, u32::from_le_bytes),
                    }
                };
                assert_eq!(&out[..n as usize], want, "{list:?}, {size} bytes");
                assert!(out[n as usize..].iter().all(|i| *i == 0xdead));
            }
        }
    }
}
