// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_capture.c.
//! The command segments a submission reaches and the objects their records point to. An object is known by what it holds, not
//! by its address alone: a game changes one between two submissions, or another takes its place.

use super::{Capture, Plain, Table, plain};
use rt_ir::objects::{PnNvnMemoryPool, PnNvnProgram, PnNvnTexture};
use rt_ir::{
    MAX_CALL_DEPTH, OP_CALL, OP_COUNT, OP_DRAW, OP_DRAW_IDX, OP_DRAW_TEX, OP_END, OP_JUMP,
};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::mem::offset_of;
use std::ptr::{from_mut, without_provenance_mut};

/// What a pointer in a record points to (`PnNvnCapKind` of `rt-nvn`).
pub const PN_VKB_CAP_TEXTURE: c_int = 1;
pub const PN_VKB_CAP_TEXTURE_IN_RECORD: c_int = 2;
pub const PN_VKB_CAP_PROGRAM: c_int = 3;
pub const PN_VKB_CAP_DESC_POOL: c_int = 4;
pub const PN_VKB_CAP_SYNC: c_int = 5;
pub const PN_VKB_CAP_SEGMENT: c_int = 6;
pub const PN_VKB_CAP_MEMORY_POOL: c_int = 7;

/// The longest record, and the longest segment.
const RECORD: u32 = 64 << 20;
const SEGMENT: usize = 256 << 20;
/// A record's header: its op and its size.
const HEADER: usize = 8;
const TEXTURE: usize = size_of::<PnNvnTexture>();

/// The file's `CAP_OBJ`.
fn encoded(kind: c_int, index: u64) -> u64 {
    (0xC0 + kind as u64) << 56 | index
}

/// `NVNtexturePool`, `NVNsamplerPool` (`dpool_t` in `nvn_obj.h`).
#[repr(C)]
#[derive(Clone, Copy)]
struct DescPool {
    pool: *const PnNvnMemoryPool,
    offset: i64,
    n: i32,
}

/// The objects as the file has them: `cap_pobj`, `cap_prog`, `cap_dpol`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct PoolRow {
    pub index: u32,
    pub flags: u32,
    pub mem: u64,
    pub size: u64,
    pub vmode: i32,
    pub pad: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct ProgramRow {
    pub index: u32,
    pub stages: u32,
    pub serial: u64,
    pub key: [[u8; 8]; 6],
    pub ok: u8,
    pub pad: [u8; 7],
    pub iface: [u64; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct DescPoolRow {
    pub index: u32,
    pub n: i32,
    pub pool: u64,
    pub offset: i64,
    pub texture_base: i32,
    pub sampler_base: i32,
}

// SAFETY: no gap between the fields.
unsafe impl Plain for PoolRow {}
// SAFETY: as above.
unsafe impl Plain for ProgramRow {}
// SAFETY: as above.
unsafe impl Plain for DescPoolRow {}

/// The segments of one submission in the order they are met.
#[derive(Default)]
pub(super) struct Segments {
    index: HashMap<u64, u32>,
    addresses: Vec<u64>,
}

impl Segments {
    pub fn clear(&mut self) {
        self.index.clear();
        self.addresses.clear();
    }

    pub fn index(&mut self, addr: u64) -> u32 {
        *self.index.entry(addr).or_insert_with(|| {
            self.addresses.push(addr);
            self.addresses.len() as u32 - 1
        })
    }
}

/// The record that is being written.
#[derive(Clone, Copy)]
struct InRecord {
    op: u32,
    size: u32,
    offset: usize,
    segment: u32,
    /// Its payload in the game's memory, and the copy that goes into the file.
    source: u64,
    copy: u64,
}

/// A texture whose storage and pool are being written.
#[derive(Clone, Copy)]
pub(super) enum TextureOf {
    Object,
    Record,
    Contents,
    Kind,
    Entry(i32),
}

#[derive(Default)]
pub(super) struct Objects {
    pub segments: Segments,
    pub textures: Table<[u8; TEXTURE]>,
    pub syncs: Table<u64>,
    /// An object's address and what it holds; a program's serial.
    programs: Table<(u64, u64)>,
    pools: Table<(u64, u32, u64, u64, i32)>,
    desc_pools: Table<(u64, u64, i64, i32)>,
    /// The rows that are not in the file yet.
    pool_rows: Vec<u8>,
    texture_rows: Vec<u8>,
    program_rows: Vec<u8>,
    desc_pool_rows: Vec<u8>,
    pub kind_rows: Vec<u8>,
    record: Option<InRecord>,
    texture: Option<(TextureOf, u64)>,
}

impl Objects {
    /// For the log: where the address is that is being written, `field` bytes into it.
    pub fn place(&self, field: Option<u64>) -> String {
        let record = self.record.as_ref().map(|r| {
            let (op, size, at, segment) = (r.op, r.size, r.offset, r.segment);
            format!("op {op} ({size} bytes) at +{at} of segment {segment}")
        });
        let texture = self.texture.map(|(of, serial)| {
            let what = match of {
                TextureOf::Object => "texture object",
                TextureOf::Record => "texture snapshot",
                TextureOf::Contents => "texture contents",
                TextureOf::Kind => "texture kind",
                TextureOf::Entry(id) => &format!("texture registry entry {id}"),
            };
            format!("{what} ser={serial}")
        });
        let place: Vec<_> = texture.into_iter().chain(record).collect();
        let field = field.map_or(String::new(), |f| format!(", field +{f}"));
        match place.is_empty() {
            true => "-".into(),
            false => place.join(" in ") + &field,
        }
    }
}

/// Whether the submission of these segments has `most` draws or more, its jumps and calls followed as the replay does. A list
/// ends where the replay's would, at a record that cannot be one or a target that is none.
pub(super) fn draws(
    readable: unsafe extern "C" fn(addr: u64, n: u64) -> c_int,
    segments: &[u64],
    most: u32,
) -> bool {
    let record = |at: u64| {
        // SAFETY: it takes any address.
        let there = at % 8 == 0 && unsafe { readable(at, HEADER as u64) } != 0;
        there.then(|| std::ptr::with_exposed_provenance::<u8>(at as usize))
    };
    // (more records than a submission has: a list that jumps in a circle)
    let mut left = 1u32 << 26;
    let mut draws = 0;
    for &segment in segments {
        let mut back = Vec::new();
        let mut at = record(segment);
        while let Some(p) = at {
            // SAFETY: a record, by `readable` or as the one behind another.
            let [op, size] = unsafe { p.cast::<[u32; 2]>().read_unaligned() };
            if size < HEADER as u32 || size % 8 != 0 || op >= OP_COUNT {
                break;
            }
            if left == 0 {
                return false;
            }
            left -= 1;
            // SAFETY: a JUMP and a CALL hold an address.
            let target = || record(unsafe { p.add(HEADER).cast::<u64>().read_unaligned() });
            // SAFETY: the segment goes on behind every record but its last.
            let next = || unsafe { p.add(size as usize) };
            at = match op {
                OP_END => back.pop(),
                OP_JUMP => target(),
                OP_CALL if back.len() < MAX_CALL_DEPTH => {
                    back.push(next());
                    target()
                }
                OP_CALL => None,
                _ => {
                    draws += u32::from(matches!(op, OP_DRAW | OP_DRAW_IDX | OP_DRAW_TEX));
                    if draws >= most {
                        return true;
                    }
                    Some(next())
                }
            };
        }
    }
    false
}

impl Capture {
    /// The segments of the submission, and those they jump to or call.
    pub(super) fn write_segments(&mut self) {
        let mut i = 0;
        while let Some(addr) = self.objects.segments.addresses.get(i) {
            self.write_segment(i as u32, *addr);
            i += 1;
        }
    }

    /// A segment's bytes, up to and with its last record.
    fn segment_size(&mut self, addr: u64) -> usize {
        let segment = std::ptr::with_exposed_provenance::<u8>(addr as usize);
        let mut n = 0;
        loop {
            // SAFETY: the replay reads the segment up to its last record too.
            let [op, size] = unsafe { segment.add(n).cast::<[u32; 2]>().read_unaligned() };
            if size < HEADER as u32 || size % 8 != 0 || size > RECORD || op >= OP_COUNT {
                self.fail("a corrupt record in a submitted segment");
                self.red(&format!(
                    "segment {addr:#x} offset {n}: op {op} size {size}"
                ));
                return n;
            }
            n += size as usize;
            if op == OP_END || op == OP_JUMP {
                return n;
            }
            if n > SEGMENT {
                self.fail("a segment longer than 256 MiB without END");
                return n;
            }
        }
    }

    fn write_segment(&mut self, index: u32, addr: u64) {
        let n = self.segment_size(addr);
        let source = std::ptr::with_exposed_provenance::<u8>(addr as usize);
        let mut out = Vec::with_capacity(HEADER + n);
        out.extend_from_slice(plain(&[index, n as u32]));
        // SAFETY: the bytes `segment_size` walked.
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(source, n) });
        let bytes = &mut out[HEADER..];
        let mut at = 0;
        while at < n {
            let word = |o: usize| u32::from_ne_bytes([0, 1, 2, 3].map(|b| bytes[o + b]));
            let (op, size) = (word(at), word(at + 4));
            let payload = &mut bytes[at + HEADER..at + size as usize];
            self.objects.record = Some(InRecord {
                op,
                size,
                offset: at,
                segment: index,
                source: addr + (at + HEADER) as u64,
                copy: payload.as_ptr().addr() as u64,
            });
            let record = self.h.record;
            // SAFETY: the record's payload; the callbacks get this capture, which is not used here meanwhile.
            let known = unsafe { record(op, payload.as_mut_ptr(), size, from_mut(self).cast()) };
            if known == 0 {
                self.fail("a record the capture walk does not know");
                self.red(&format!("op {op} size {size} not walked"));
            }
            at += size as usize;
        }
        self.objects.record = None;
        self.put(b"SEGM", &out);
        self.counts.segments += 1;
    }

    /// The objects met since the last call.
    pub(super) fn write_objects(&mut self) {
        use std::mem::take;
        let o = &mut self.objects;
        let rows = [
            (b"POBJ", take(&mut o.pool_rows)),
            (b"TOBJ", take(&mut o.texture_rows)),
            (b"PROG", take(&mut o.program_rows)),
            (b"DPOL", take(&mut o.desc_pool_rows)),
            (b"TKND", take(&mut o.kind_rows)),
        ];
        for (tag, rows) in rows {
            self.put_some(tag, &rows);
        }
    }

    /// Puts a region and an index in the place of a texture's storage and pool. Storage outside every live pool (a pool that was
    /// finalized while the texture stays registered, a render target whose storage was given back) is written as none: its image
    /// is found by its serial and read back like any other, while the address would name memory the replayer does not have.
    pub(super) fn encode_texture(&mut self, t: &mut PnNvnTexture, of: TextureOf) {
        if !self.in_pool(t) {
            t.mem = std::ptr::null_mut();
            t.pool = std::ptr::null_mut();
            self.counts.without_storage += 1;
        }
        let outer = self.objects.texture.replace((of, t.serial));
        let field = offset_of!(PnNvnTexture, mem) as u64;
        let mem = self.address(t.mem.addr() as u64, t.L.size, Some(field));
        t.mem = without_provenance_mut(mem as usize);
        t.pool = without_provenance_mut(self.memory_pool(t.pool) as usize);
        self.objects.texture = outer;
    }

    pub(super) fn in_pool(&self, t: &PnNvnTexture) -> bool {
        t.mem.is_null() || self.memory.in_pool(t.mem.addr() as u64, t.L.size)
    }

    fn memory_pool(&mut self, p: *const PnNvnMemoryPool) -> u64 {
        // SAFETY: null or a pool object the replay would read.
        let Some(p) = (unsafe { p.as_ref() }) else {
            return 0;
        };
        let (at, mem) = (std::ptr::from_ref(p).addr() as u64, p.mem.addr() as u64);
        let (index, new) = self.objects.pools.add((at, p.flags, mem, p.size, p.vmode));
        if new {
            if p.vmode == 2 {
                self.fail("a sparse virtual pool (page tables are not captured)");
            }
            let row = PoolRow {
                index,
                flags: p.flags,
                mem: self.address(mem, 0, None),
                size: p.size,
                vmode: p.vmode,
                pad: 0,
            };
            self.objects.pool_rows.extend_from_slice(plain(&[row]));
        }
        encoded(PN_VKB_CAP_MEMORY_POOL, index.into())
    }

    /// The texture object at `t`, with its image.
    pub(super) fn texture_object(&mut self, t: *const PnNvnTexture) -> u64 {
        // SAFETY: a texture object the replay would read.
        let mut t = unsafe { t.read_unaligned() };
        let mut key = [0; TEXTURE];
        key.copy_from_slice(plain(&[t]));
        let (index, new) = self.objects.textures.add(key);
        if new {
            self.read_texture(&t, true);
            self.encode_texture(&mut t, TextureOf::Object);
            let rows = &mut self.objects.texture_rows;
            rows.extend_from_slice(plain(&[index, 0]));
            rows.extend_from_slice(plain(&[t]));
        }
        encoded(PN_VKB_CAP_TEXTURE, index.into())
    }

    /// The offset of a texture that the record names inside itself.
    fn texture_in_record(&self, v: u64) -> Option<usize> {
        let r = self.objects.record?;
        let at = v.checked_sub(r.source)? as usize;
        (at + TEXTURE <= r.size as usize - HEADER).then_some(at)
    }

    fn program(&mut self, p: *const PnNvnProgram) -> u64 {
        // SAFETY: a program object, or a record's copy of one.
        let (magic, serial, stages) = unsafe { ((*p).magic, (*p).serial, (*p).nstage) };
        // a record's copy: one entry per serial
        let copy = magic == PnNvnProgram::COPY_MAGIC;
        let at = if copy { 0 } else { p.addr() as u64 };
        let (index, new) = self.objects.programs.add((at, serial));
        if new {
            let mut row = ProgramRow {
                index,
                stages,
                serial,
                key: [[0; 8]; 6],
                ok: 0,
                pad: [0; 7],
                iface: [0; 6],
            };
            // SAFETY: the program, and places for its answers.
            row.ok = unsafe { (self.h.program)(p, &mut row.key, &mut row.iface) };
            self.objects.program_rows.extend_from_slice(plain(&[row]));
        }
        encoded(PN_VKB_CAP_PROGRAM, index.into())
    }

    fn desc_pool(&mut self, p: *const DescPool) -> u64 {
        // SAFETY: a descriptor pool object the replay would read.
        let d = unsafe { p.read() };
        let key = (p.addr() as u64, d.pool.addr() as u64, d.offset, d.n);
        let (index, new) = self.objects.desc_pools.add(key);
        if new {
            // SAFETY: a query by the object's address.
            let base = |texture| unsafe { (self.h.desc_base)(p.cast(), texture) };
            let (texture_base, sampler_base) = (base(1), base(0));
            let row = DescPoolRow {
                index,
                n: d.n,
                pool: self.memory_pool(d.pool),
                offset: d.offset,
                texture_base,
                sampler_base,
            };
            self.objects.desc_pool_rows.extend_from_slice(plain(&[row]));
        }
        encoded(PN_VKB_CAP_DESC_POOL, index.into())
    }

    /// A pointer in a record as the file has it; `payload` is the record in the file. None: a kind it does not know.
    fn object(&mut self, kind: c_int, v: u64, payload: *mut u8) -> Option<u64> {
        if v == 0 && kind != PN_VKB_CAP_SEGMENT {
            return Some(0);
        }
        let at = v as usize;
        Some(match kind {
            PN_VKB_CAP_SEGMENT => encoded(kind, self.objects.segments.index(v).into()),
            PN_VKB_CAP_MEMORY_POOL => self.memory_pool(std::ptr::with_exposed_provenance(at)),
            PN_VKB_CAP_TEXTURE => match self.texture_in_record(v) {
                Some(offset) => {
                    // SAFETY: inside the payload.
                    let copy = unsafe { payload.add(offset) }.cast::<PnNvnTexture>();
                    // SAFETY: as above.
                    let mut t = unsafe { copy.read_unaligned() };
                    self.read_texture(&t, true);
                    self.encode_texture(&mut t, TextureOf::Record);
                    // SAFETY: as above.
                    unsafe { copy.write_unaligned(t) };
                    encoded(PN_VKB_CAP_TEXTURE_IN_RECORD, offset as u64)
                }
                None => self.texture_object(std::ptr::with_exposed_provenance(at)),
            },
            PN_VKB_CAP_PROGRAM => self.program(std::ptr::with_exposed_provenance(at)),
            PN_VKB_CAP_DESC_POOL => self.desc_pool(std::ptr::with_exposed_provenance(at)),
            PN_VKB_CAP_SYNC => encoded(kind, self.objects.syncs.add(v).0.into()),
            _ => return None,
        })
    }
}

/// An address in a record: a region and an offset take its place. `len`: the bytes the record uses there, 0 when not known.
/// Always 1.
///
/// # Safety
///
/// Only from [`super::PnVkbCapHost::record`], with its `capture`; `field` is in its payload.
pub unsafe extern "C" fn pn_vkb_cap_addr(
    capture: *mut c_void,
    field: *mut u64,
    len: u64,
    _writable: c_int,
) -> c_int {
    // SAFETY: the capture that made the call and waits for it.
    let c = unsafe { &mut *capture.cast::<Capture>() };
    let start = c.objects.record.map_or(0, |r| r.copy);
    let at = (field.addr() as u64).wrapping_sub(start);
    // SAFETY: as documented.
    unsafe { field.write_unaligned(c.address(field.read_unaligned(), len, Some(at))) };
    1
}

/// A pointer in a record to an object of a kind (`PN_VKB_CAP_*`): the object's index takes its place. 0 = a kind that is not
/// known.
///
/// # Safety
///
/// As [`pn_vkb_cap_addr`]; `payload` is the record's.
pub unsafe extern "C" fn pn_vkb_cap_obj(
    capture: *mut c_void,
    kind: c_int,
    field: *mut u64,
    payload: *mut u8,
    _size: u32,
) -> c_int {
    // SAFETY: as in `pn_vkb_cap_addr`.
    let c = unsafe { &mut *capture.cast::<Capture>() };
    // SAFETY: as documented.
    let Some(v) = c.object(kind, unsafe { field.read_unaligned() }, payload) else {
        return 0;
    };
    // SAFETY: as documented.
    unsafe { field.write_unaligned(v) };
    1
}
