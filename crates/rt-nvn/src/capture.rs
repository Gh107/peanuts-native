// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Frame captures (`DM_NVN_CAPTURE`, `crates/rt-vk-backend/src/diag/host/capture.rs`; the format is in `crates/rt-vk-backend/src/diag/host/frame_replay/file.rs`):
//! where a record holds an address or a pointer, and the capture's file.
//!
//! A capture holds the frame's command records, and those hold host addresses. [`pn_nvn_cap_record`] walks them: the capture
//! puts a region and an offset, or an object's index, in their place, and the replayer (`rt-vk-backend diag/host/frame_replay.rs`) the new addresses. A
//! field the walk does not name would go into the file as a host pointer, so an op it does not know fails the capture. The
//! fields are the command schema's own ([`rt_ir::gen`]), and a test holds the walk to its list of pointers.

use rt_ir::objects::{PnNvnMemoryPool, PnNvnProgram, PnNvnTexture};
use rt_ir::*;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::mem::{offset_of, size_of};
use std::sync::OnceLock;

/// What a pointer in a record points to. Its place in the file: `0xC0 + kind` in the top byte, the index below.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnCapKind {
    Texture = 1,
    /// A copy of a texture object inside the record; the index is its offset in the payload.
    TextureInRecord,
    Program,
    DescPool,
    Sync,
    /// A command segment.
    Segment,
    MemoryPool,
}

/// What is done with each field; 0 fails the walk.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnCapOps {
    /// An address. `len`: the bytes the record uses there, 0 when not known; `writable`: the replay writes there.
    pub addr:
        unsafe extern "C" fn(ctx: *mut c_void, field: *mut u64, len: u64, writable: c_int) -> c_int,
    /// A pointer to an object of `kind`. `payload` and `size`: the record's, for copies inside it.
    pub obj: unsafe extern "C" fn(
        ctx: *mut c_void,
        kind: c_int,
        field: *mut u64,
        payload: *mut u8,
        size: u32,
    ) -> c_int,
}

/// One record's payload. It may end before its type does: a plain draw has no indirect fields.
struct Walk<'a> {
    ops: &'a PnNvnCapOps,
    ctx: *mut c_void,
    payload: *mut u8,
    len: usize,
}

const READ: bool = false;
const WRITTEN: bool = true;

impl Walk<'_> {
    /// The 8 bytes at `at`, if the record has them.
    fn field(&self, at: usize) -> Option<*mut u64> {
        // SAFETY: inside the payload.
        (at + 8 <= self.len).then(|| unsafe { self.payload.add(at) }.cast())
    }

    fn u64(&self, at: usize) -> Option<u64> {
        // SAFETY: `field` checked it.
        self.field(at).map(|f| unsafe { f.read_unaligned() })
    }

    fn i32(&self, at: usize) -> Option<i32> {
        // SAFETY: the 8 bytes `at` lies in are in the payload.
        self.field(at & !7)
            .map(|_| unsafe { self.payload.add(at).cast::<i32>().read_unaligned() })
    }

    fn addr(&self, at: usize, len: u64, written: bool) -> Option<bool> {
        let field = self.field(at)?;
        // SAFETY: the caller's function, for a field of its record.
        Some(unsafe { (self.ops.addr)(self.ctx, field, len, written.into()) } != 0)
    }

    fn obj(&self, at: usize, kind: PnNvnCapKind) -> Option<bool> {
        let (field, len) = (self.field(at)?, self.len as u32);
        // SAFETY: as in `addr`.
        Some(unsafe { (self.ops.obj)(self.ctx, kind as c_int, field, self.payload, len) } != 0)
    }

    /// `None`: an op the walk does not know, or a record too short for its fields. All of a record's fields are visited, also
    /// after one that failed.
    fn record(&self, op: u32) -> Option<bool> {
        use PnNvnCapKind::*;
        Some(match op {
            // A handle of OP_BIND_TEX1 and OP_DRAW_TEX is read through the pools at replay.
            OP_END | OP_BEGIN | OP_CLEAR_COLOR | OP_CLEAR_DS | OP_VIEWPORTS | OP_SCISSOR
            | OP_DEPTH_RANGE | OP_BIND_STATE | OP_BIND_VATTR | OP_BIND_VSTREAM | OP_BIND_TEX1
            | OP_STENCIL | OP_POLY_OFFSET | OP_BARRIER | OP_COPY_STRIDE | OP_BLEND_COLOR
            | OP_RESET_COUNTER | OP_DEPTH_CLAMP | OP_RAST_DISCARD | OP_VP_SWIZZLE
            | OP_PRIM_RESTART | OP_ALPHA_REF | OP_PUSH_CONST | OP_DRAW_TEX | OP_PATCH_SIZE
            | OP_DISCARD | OP_TILED_CACHE => true,
            OP_JUMP => self.obj(offset_of!(PJump, target), Segment)?,
            OP_CALL => self.obj(offset_of!(PCall, handle), Segment)?,
            OP_SIGNAL_EVENT => self.addr(offset_of!(PSignalEvent, val), 4, WRITTEN)?,
            OP_WAIT_EVENT => self.addr(offset_of!(PWaitEvent, val), 4, READ)?,
            OP_REPORT_COUNTER => self.addr(offset_of!(PReportCounter, addr), 16, WRITTEN)?,
            OP_COPY_B2B => {
                let n = self.u64(offset_of!(PCopyB2b, size))?;
                let source = self.addr(offset_of!(PCopyB2b, src), n, READ)?;
                source & self.addr(offset_of!(PCopyB2b, dst), n, WRITTEN)?
            }
            OP_UPDATE_UB => {
                let n = self.u64(offset_of!(PUpdateUb, size))?;
                self.addr(offset_of!(PUpdateUb, dst), n, WRITTEN)?
            }
            OP_FENCE_SYNC => self.obj(offset_of!(PFenceSync, sync), Sync)?,
            OP_WAIT_SYNC => self.obj(offset_of!(PWaitSync, sync), Sync)?,
            OP_SET_RT => {
                let n = self.i32(offset_of!(PSetRt, n))?;
                let n = usize::try_from(n).ok().filter(|&n| n <= 8)?;
                let depth = offset_of!(PSetRt, depth);
                self.field(depth)?;
                self.objs(offset_of!(PSetRt, color), n, Texture)? & self.obj(depth, Texture)?
            }
            OP_BIND_PROGRAM => self.obj(offset_of!(PBindProgram, prog), Program)?,
            OP_BIND_VBUF => {
                let n = self.i32(offset_of!(PBindVbuf, n))?;
                let n = usize::try_from(n).ok().filter(|&n| n <= 16)?;
                // An address and a size each.
                let ranges = (0..n).map(|i| offset_of!(PBindVbuf, r) + 16 * i);
                let mut all = true;
                for at in ranges {
                    let size = self.u64(at + 8)?;
                    all &= self.addr(at, size, READ)?;
                }
                all
            }
            OP_BIND_VBUF1 => {
                let address = offset_of!(PBindVbuf1, addr);
                self.field(address)?;
                let n = self.i32(offset_of!(PBindVbuf1, size))? as u32;
                self.addr(address, n.into(), READ)?
            }
            OP_BIND_UBO | OP_BIND_SSBO => {
                let n = self.u64(offset_of!(PBindBuf, size))?;
                self.addr(offset_of!(PBindBuf, addr), n, op == OP_BIND_SSBO)?
            }
            OP_BIND_UBO_SMALL => {
                let address = offset_of!(PBindUboSmall, addr);
                self.field(address)?;
                let n = self.i32(offset_of!(PBindUboSmall, size))? as u32;
                self.addr(address, n.into(), READ)?
            }
            // Deferred handles are read from `src` at replay: the 8 bytes of each there are a part of the frame's input.
            OP_BIND_TEX | OP_BIND_SAMP | OP_BIND_IMG => {
                let source = self.u64(offset_of!(PBindHandles, src))?;
                let n = self.i32(offset_of!(PBindHandles, n))?;
                if self.i32(offset_of!(PBindHandles, defer))? == 0 || source == 0 {
                    return Some(true);
                }
                let n = if (1..=32).contains(&n) { n as u64 } else { 0 };
                self.addr(offset_of!(PBindHandles, src), 8 * n, READ)?
            }
            OP_DRAW => {
                let arguments = self.addr(offset_of!(PDraw, ind), 16, READ);
                let count = self.addr(offset_of!(PDraw, mdi_cnt), 4, READ);
                arguments.unwrap_or(true) & count.unwrap_or(true)
            }
            OP_DRAW_IDX => {
                let indices = self.addr(offset_of!(PDrawIdx, ibuf), 0, READ)?;
                let arguments = self.addr(offset_of!(PDrawIdx, ind), 20, READ);
                let count = self.addr(offset_of!(PDrawIdx, mdi_cnt), 4, READ);
                indices & arguments.unwrap_or(true) & count.unwrap_or(true)
            }
            // `caller` is a code address, kept as it is.
            OP_DISPATCH => {
                let arguments = self.addr(offset_of!(PDispatch, ind), 12, READ);
                arguments.unwrap_or(true)
            }
            OP_SET_TEX_POOL | OP_SET_SAMP_POOL => self.obj(offset_of!(PSetPool, pool), DescPool)?,
            // `src` is the buffer's address: what the copy to a buffer writes.
            OP_COPY_B2T | OP_COPY_T2B => {
                self.field(offset_of!(PCopyB2t, tex))?;
                let buffer = self.addr(offset_of!(PCopyB2t, src), 0, op == OP_COPY_T2B)?;
                buffer & self.obj(offset_of!(PCopyB2t, tex), Texture)?
            }
            OP_COPY_T2T => {
                self.field(offset_of!(PCopyT2t, dst))?;
                let source = self.obj(offset_of!(PCopyT2t, src), Texture)?;
                source & self.obj(offset_of!(PCopyT2t, dst), Texture)?
            }
            OP_CLEAR_TEX => self.obj(offset_of!(PClearTex, tex), Texture)?,
            OP_DLSS => {
                self.field(offset_of!(PDlss, net))?;
                self.objs(offset_of!(PDlss, tex), DLSS_TEXTURES as usize, Texture)?
            }
            OP_CLEAR_BUF => {
                let n = self.u64(offset_of!(PClearBuf, size))?;
                self.addr(offset_of!(PClearBuf, addr), n, WRITTEN)?
            }
            OP_TF_BIND => {
                let n = self.u64(offset_of!(PTfBind, size))?;
                self.addr(offset_of!(PTfBind, addr), n, WRITTEN)?
            }
            OP_TF_STATE => self.addr(offset_of!(PTfState, ctl), 32, WRITTEN)?,
            // The modes from 2 on have no counter.
            OP_RENDER_COND => {
                self.field(offset_of!(PRenderCond, addr))?;
                self.i32(offset_of!(PRenderCond, mode))? >= 2
                    || self.addr(offset_of!(PRenderCond, addr), 32, READ)?
            }
            _ => return None,
        })
    }

    fn objs(&self, first: usize, n: usize, kind: PnNvnCapKind) -> Option<bool> {
        let mut all = true;
        for i in 0..n {
            all &= self.obj(first + 8 * i, kind)?;
        }
        Some(all)
    }
}

/// Visits every address and pointer in a record's payload of `size` bytes with its header. 0: an op the walk does not know, a
/// record too short for its fields, or a field that `ops` refused.
///
/// # Safety
/// `payload` must have `size - 8` bytes, `ops` must point to the functions, which get `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_record(
    op: u32,
    payload: *mut u8,
    size: u32,
    ops: *const PnNvnCapOps,
    ctx: *mut c_void,
) -> c_int {
    let walk = Walk {
        // SAFETY: the caller's contract.
        ops: unsafe { &*ops },
        ctx,
        payload,
        len: (size as usize).saturating_sub(8),
    };
    walk.record(op).unwrap_or(false).into()
}

/// A copy of a record: the object pointers that named a copy inside the source's payload (the textures of render targets, of
/// texture copies and clears and of DLSS, `record/targets.rs` `copied`) name the same copy in the new payload. `CopyCommands`
/// copies a list record by record, and the game may record over the source as soon as the copy is made, as NVN allows; the
/// replay reads up to a frame later. A pointer elsewhere is kept: the host's copy of a program, or a texture that was invalid
/// while recording and is named itself.
///
/// # Safety
/// `payload` must have `size - 8` bytes, copied from those at `from`.
pub(crate) unsafe fn moved(op: u32, payload: *mut u8, from: *const u8, size: usize) {
    unsafe extern "C" fn addr(_: *mut c_void, _: *mut u64, _: u64, _: c_int) -> c_int {
        1
    }
    unsafe extern "C" fn obj(
        from: *mut c_void,
        _: c_int,
        field: *mut u64,
        payload: *mut u8,
        size: u32,
    ) -> c_int {
        // SAFETY: a field of the walked record.
        unsafe {
            let at = field.read_unaligned().wrapping_sub(from.addr() as u64);
            if at < size.into() {
                field.write_unaligned(payload.addr() as u64 + at);
            }
        }
        1
    }
    let ops = PnNvnCapOps { addr, obj };
    // SAFETY: the caller's contract.
    unsafe { pn_nvn_cap_record(op, payload, size as u32, &ops, from.cast_mut().cast()) };
}

/// Visits the storage's address and the pool's pointer of a texture object.
///
/// # Safety
/// `t` must point to one, `ops` as for [`pn_nvn_cap_record`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_texture(
    t: *mut PnNvnTexture,
    ops: *const PnNvnCapOps,
    ctx: *mut c_void,
) -> c_int {
    let pool = PnNvnCapKind::MemoryPool as c_int;
    // SAFETY: the caller's contract. The fields are pointers, changed as numbers.
    unsafe {
        let storage = ((*ops).addr)(ctx, (&raw mut (*t).mem).cast(), (*t).L.size, 0);
        let pool = ((*ops).obj)(
            ctx,
            pool,
            (&raw mut (*t).pool).cast(),
            std::ptr::null_mut(),
            0,
        );
        c_int::from(storage != 0 && pool != 0)
    }
}

/// The layout of all the walk knows, as text: a capture holds it, and a replayer built for another one refuses the capture. The
/// objects without a type here have their sizes as numbers in it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_cap_layout() -> *const c_char {
    static LAYOUT: OnceLock<CString> = OnceLock::new();
    macro_rules! at {
        ($type:ty $(, $field:ident)*) => {{
            #[allow(unused_mut)]
            let mut text = size_of::<$type>().to_string();
            $(text += &format!(" {} {}", stringify!($field), offset_of!($type, $field));)*
            text
        }};
    }
    let layout = || {
        let texture = at!(PnNvnTexture, mem, pool, serial);
        let lines = [
            // The records were 54 when the format began; a new op leaves older captures readable.
            "format 1\nops 54\npool-local texture and sampler handles".into(),
            format!("tex_t {texture}"),
            format!("pool_t {}", at!(PnNvnMemoryPool)),
            "dpool_t 24".into(),
            format!("prog_t {}", at!(PnNvnProgram)),
            "sync_t 16\nsamp_par 40\nview_t 16".into(),
            format!("p_set_rt {}", at!(PSetRt, color, depth)),
            format!("p_bind_program {}", at!(PBindProgram)),
            format!("p_bind_vbuf {}", at!(PBindVbuf, r)),
            format!("p_bind_vbuf1 {}", at!(PBindVbuf1, addr)),
            format!("p_bind_buf {}", at!(PBindBuf, addr)),
            format!("p_bind_ubo_small {}", at!(PBindUboSmall, addr)),
            format!("p_bind_handles {}", at!(PBindHandles, src)),
            format!("p_bind_tex1 {} nobase 0x100 short 16", at!(PBindTex1)),
            "p_bind_state short".into(),
            format!("p_draw {}", at!(PDraw, ind, mdi_cnt)),
            format!("p_draw_idx {}", at!(PDrawIdx, ibuf, ind, mdi_cnt)),
            format!("p_dispatch {}", at!(PDispatch, ind)),
            format!("p_set_pool {}", at!(PSetPool)),
            format!("p_copy_b2t {}", at!(PCopyB2t, src, tex)),
            format!("p_copy_t2t {}", at!(PCopyT2t, src, dst)),
            format!("p_clear_tex {}", at!(PClearTex, tex)),
            format!("p_clear_buf {}", at!(PClearBuf, addr)),
            format!("p_tf_bind {}", at!(PTfBind, addr)),
            format!("p_tf_state {}", at!(PTfState, ctl)),
            format!("p_render_cond {}", at!(PRenderCond, addr)),
            format!("signal_event {}", at!(PSignalEvent, val)),
            format!("report_counter {}", at!(PReportCounter, addr)),
            format!("copy_b2b {}", at!(PCopyB2b, src, dst)),
            format!("update_ub dst {}", offset_of!(PUpdateUb, dst)),
            format!("fence_sync {}", at!(PFenceSync, sync)),
            format!("jump {}\ncall {}\n", at!(PJump), at!(PCall)),
        ];
        CString::new(lines.join("\n")).unwrap_or_default()
    };
    LAYOUT.get_or_init(layout).as_ptr()
}

/// The file's format.
pub const PN_NVN_CAP_VERSION: u32 = 1;
const MAGIC: [u8; 8] = *b"NVNCAP\0\0";
const END: u32 = u32::from_le_bytes(*b"END ");

/// A chunk's header. The host writes all of them as they are; `codec` is 0 and `stored` is `raw`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnCapChunk {
    /// Four characters.
    pub tag: u32,
    pub codec: u32,
    pub raw: u64,
    pub stored: u64,
    /// 0: the state at the frame's first submission; k: what changed before the k-th, and its commands.
    pub submit: u32,
    pub pad: u32,
}

/// A capture's file. All zero: none.
#[repr(C)]
pub struct PnNvnCapWriter {
    file: *mut c_void,
    /// The bytes of its chunks, without their headers.
    pub raw: u64,
    failed: bool,
}

type Output = BufWriter<File>;

impl PnNvnCapWriter {
    fn write(&mut self, bytes: &[u8]) {
        // SAFETY: null, or the file `pn_nvn_cap_open` boxed.
        if let Some(file) = unsafe { self.file.cast::<Output>().as_mut() } {
            self.failed |= file.write_all(bytes).is_err();
        }
    }
}

/// `n` bytes at `p`; none for a null `p`.
///
/// # Safety
/// `p` must be null or have them for as long as `'a`.
unsafe fn bytes<'a>(p: *const c_void, n: usize) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(p.cast(), n) }
}

/// Starts the file at `path`. False: it cannot be written, and `errno` says why.
///
/// # Safety
/// `w` must be writable, `path` a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_open(w: *mut PnNvnCapWriter, path: *const c_char) -> bool {
    // SAFETY: the caller's contract.
    let path = unsafe { CStr::from_ptr(path) }.to_str().ok();
    let file = path.and_then(|p| File::create(p).ok());
    // Captures are gigabytes: large pieces.
    let file = file.map(|f| Output::with_capacity(8 << 20, f));
    let started = file.is_some();
    let mut writer = PnNvnCapWriter {
        file: file.map_or(std::ptr::null_mut(), |f| Box::into_raw(Box::new(f)).cast()),
        raw: 0,
        failed: false,
    };
    writer.write(&MAGIC);
    writer.write(&PN_NVN_CAP_VERSION.to_le_bytes());
    writer.write(&[0; 4]);
    // SAFETY: the caller's contract.
    unsafe { w.write(writer) };
    started
}

/// Starts a chunk of `n` bytes, which follow with [`pn_nvn_cap_bytes`].
///
/// # Safety
/// `w` must be from [`pn_nvn_cap_open`], or all zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_begin(w: *mut PnNvnCapWriter, tag: u32, submit: u32, n: u64) {
    let head = PnNvnCapChunk {
        tag,
        codec: 0,
        raw: n,
        stored: n,
        submit,
        pad: 0,
    };
    // SAFETY: the caller's contract; the header is integers without a gap.
    let (w, head) = unsafe {
        let head = bytes((&raw const head).cast(), size_of::<PnNvnCapChunk>());
        (&mut *w, head)
    };
    w.write(head);
    w.raw += n;
}

/// Bytes of the chunk begun last.
///
/// # Safety
/// As for [`pn_nvn_cap_begin`]; `data` must have `n` bytes (null: none).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_bytes(w: *mut PnNvnCapWriter, data: *const c_void, n: usize) {
    // SAFETY: the caller's contract.
    unsafe { (*w).write(bytes(data, n)) };
}

/// A whole chunk.
///
/// # Safety
/// As for [`pn_nvn_cap_bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_put(
    w: *mut PnNvnCapWriter,
    tag: u32,
    submit: u32,
    data: *const c_void,
    n: usize,
) {
    // SAFETY: the caller's contract.
    unsafe {
        pn_nvn_cap_begin(w, tag, submit, n as u64);
        pn_nvn_cap_bytes(w, data, n);
    }
}

/// Ends the file. False: there is none, or not all of it was written.
///
/// # Safety
/// As for [`pn_nvn_cap_begin`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_close(w: *mut PnNvnCapWriter) -> bool {
    // SAFETY: the caller's contract; the file is the one that was boxed, and taken out.
    unsafe {
        if (*w).file.is_null() {
            return false;
        }
        pn_nvn_cap_begin(w, END, 0, 0);
        let file = std::mem::replace(&mut (*w).file, std::ptr::null_mut());
        let written = Box::from_raw(file.cast::<Output>()).into_inner().is_ok();
        written && !(*w).failed
    }
}

/// Bytes that grow, for a chunk's content. All zero: empty.
#[repr(C)]
pub struct PnNvnCapBuf {
    pub p: *mut u8,
    /// How many there are; the C side may set it back.
    pub n: usize,
    room: usize,
}

impl PnNvnCapBuf {
    fn take(&mut self) -> Vec<u8> {
        let p = std::mem::replace(&mut self.p, std::ptr::null_mut());
        if p.is_null() {
            return Vec::new();
        }
        // SAFETY: a vector's parts, from `pn_nvn_cap_buf_put`, and `n` was its length or less.
        unsafe { Vec::from_raw_parts(p, self.n, self.room) }
    }
}

/// Adds `n` bytes.
///
/// # Safety
/// `b` must be all zero or from here, `data` must have `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_buf_put(b: *mut PnNvnCapBuf, data: *const c_void, n: usize) {
    // SAFETY: the caller's contract.
    let (b, data) = unsafe { (&mut *b, bytes(data, n)) };
    let mut all = std::mem::ManuallyDrop::new(b.take());
    all.extend_from_slice(data);
    (b.p, b.n, b.room) = (all.as_mut_ptr(), all.len(), all.capacity());
}

/// Empties it, with its memory.
///
/// # Safety
/// `b` must be all zero or from here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cap_buf_free(b: *mut PnNvnCapBuf) {
    // SAFETY: the caller's contract.
    let b = unsafe { &mut *b };
    drop(b.take());
    (b.n, b.room) = (0, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The offsets visited, and those answered with a refusal.
    #[derive(Default)]
    struct Seen {
        payload: usize,
        addresses: BTreeSet<usize>,
        objects: BTreeSet<usize>,
        refused: Option<usize>,
    }

    impl Seen {
        fn answer(&self, at: usize) -> c_int {
            (self.refused != Some(at)).into()
        }
    }

    const OPS: PnNvnCapOps = {
        unsafe extern "C" fn addr(ctx: *mut c_void, f: *mut u64, _: u64, _: c_int) -> c_int {
            // SAFETY: the test's own.
            let seen = unsafe { &mut *ctx.cast::<Seen>() };
            let at = f.addr() - seen.payload;
            assert!(seen.addresses.insert(at));
            seen.answer(at)
        }
        unsafe extern "C" fn obj(
            ctx: *mut c_void,
            _: c_int,
            f: *mut u64,
            _: *mut u8,
            _: u32,
        ) -> c_int {
            // SAFETY: the test's own.
            let seen = unsafe { &mut *ctx.cast::<Seen>() };
            let at = f.addr() - seen.payload;
            assert!(seen.objects.insert(at));
            seen.answer(at)
        }
        PnNvnCapOps { addr, obj }
    };

    /// A record of the op with every count at its most, `len` bytes long.
    fn walk(op: u32, len: usize, refused: Option<usize>) -> (bool, Seen) {
        let mut payload = [0u64; 64];
        let base = payload.as_mut_ptr().cast::<u8>();
        let set = |at: usize, v: i32| {
            // SAFETY: inside the array.
            unsafe { base.add(at).cast::<i32>().write(v) };
        };
        match op {
            OP_SET_RT => set(offset_of!(PSetRt, n), 8),
            OP_BIND_VBUF => set(offset_of!(PBindVbuf, n), 16),
            OP_BIND_TEX | OP_BIND_SAMP | OP_BIND_IMG => {
                set(offset_of!(PBindHandles, defer), 1);
                set(offset_of!(PBindHandles, src), 1);
            }
            _ => {}
        }
        let mut seen = Seen {
            payload: base.addr(),
            refused,
            ..Seen::default()
        };
        // SAFETY: the payload has the bytes.
        let done =
            unsafe { pn_nvn_cap_record(op, base, len as u32 + 8, &OPS, (&raw mut seen).cast()) };
        (done != 0, seen)
    }

    #[test]
    fn the_walk_names_every_pointer_of_the_schema() {
        for op in 0..OP_COUNT {
            let (done, seen) = walk(op, 512, None);
            let name = OP_NAMES[op as usize];
            assert!(done, "{name} has no case");
            let payload = OP_PAYLOAD[op as usize];
            let fields = PTR_FIELDS.iter().filter(|(p, ..)| *p == payload);
            let pointers = fields.flat_map(|&(_, at, n)| (0..n).map(move |i| at + 8 * i));
            let pointers: BTreeSet<_> = pointers.collect();
            match op {
                // A pointer to a word of the game's memory is an address, and a segment's address an object.
                OP_SIGNAL_EVENT | OP_WAIT_EVENT => assert_eq!(seen.addresses, pointers, "{name}"),
                OP_JUMP | OP_CALL => assert_eq!(seen.objects, [0].into(), "{name}"),
                _ => assert_eq!(seen.objects, pointers, "{name}"),
            }
        }
        assert!(!walk(OP_COUNT, 512, None).0);
    }

    #[test]
    fn a_short_record_or_a_refused_field_fails() {
        for op in 0..OP_COUNT {
            let name = OP_NAMES[op as usize];
            let shortest = OP_MIN_SIZE[op as usize] as usize - 8;
            let (_, whole) = walk(op, 512, None);
            for &at in whole.addresses.iter().chain(&whole.objects) {
                let (done, seen) = walk(op, 512, Some(at));
                assert!(!done, "{name} +{at}");
                let visited = (&seen.addresses, &seen.objects);
                assert_eq!(
                    visited,
                    (&whole.addresses, &whole.objects),
                    "{name}: all are visited"
                );
            }
            for len in (0..512).step_by(8) {
                let (done, seen) = walk(op, len, None);
                let last = seen.addresses.iter().chain(&seen.objects).max();
                assert!(last.is_none_or(|at| at + 8 <= len), "{name}: {len} bytes");
                assert!(
                    done || len < whole_size(op).max(shortest),
                    "{name}: {len} bytes"
                );
            }
        }
    }

    /// The bytes a record needs for the counts `walk` gives it.
    fn whole_size(op: u32) -> usize {
        match op {
            OP_BIND_VBUF => size_of::<PBindVbuf>(),
            OP_SET_RT => size_of::<PSetRt>(),
            _ => 0,
        }
    }

    #[test]
    fn the_file_has_its_chunks_one_after_the_other() {
        let path = std::env::temp_dir().join(format!("pn_nvn_cap_{}", std::process::id()));
        let name = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: a writer and a buffer of the test's own.
        unsafe {
            let mut w: PnNvnCapWriter = std::mem::zeroed();
            assert!(!pn_nvn_cap_close(&mut w), "no file");
            assert!(pn_nvn_cap_open(&mut w, name.as_ptr()));
            let mut b: PnNvnCapBuf = std::mem::zeroed();
            for part in ["ab", "", "cde"] {
                pn_nvn_cap_buf_put(&mut b, part.as_ptr().cast(), part.len());
            }
            pn_nvn_cap_put(&mut w, 7, 1, b.p.cast(), b.n);
            b.n = 1;
            pn_nvn_cap_buf_put(&mut b, c"x".as_ptr().cast(), 1);
            pn_nvn_cap_begin(&mut w, 8, 2, 3);
            pn_nvn_cap_bytes(&mut w, b.p.cast(), b.n);
            pn_nvn_cap_bytes(&mut w, c"y".as_ptr().cast(), 1);
            pn_nvn_cap_buf_free(&mut b);
            assert!(b.p.is_null() && b.n == 0 && w.raw == 8);
            assert!(pn_nvn_cap_close(&mut w) && !pn_nvn_cap_close(&mut w));
            assert!(!pn_nvn_cap_open(&mut w, c"/no/such/folder/x".as_ptr()));
        }
        let made = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let chunk = |tag: u32, submit: u32, content: &str| {
            let n = content.len() as u32;
            let head = [tag, 0, n, 0, n, 0, submit, 0].map(u32::to_le_bytes);
            [head.as_flattened(), content.as_bytes()].concat()
        };
        let head = [&b"NVNCAP\0\0"[..], &[1, 0, 0, 0, 0, 0, 0, 0]].concat();
        let all = [
            head,
            chunk(7, 1, "abcde"),
            chunk(8, 2, "axy"),
            chunk(END, 0, ""),
        ];
        assert_eq!(made, all.concat());
    }
}
