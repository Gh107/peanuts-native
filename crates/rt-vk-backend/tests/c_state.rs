// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A queue's state, the pipeline keys and the dynamic state against what the C of `vka_draw.c` made of the same inputs
//! before they moved here: `c_state/sums.txt`, made by `c_state/generate.py` from `c_state/inputs.c`, which this file
//! repeats word by word. The sums hold every field of the state and its stamps, the bytes of each key, which modules of the
//! pixel shader were asked for, each Vulkan call with its values and its place in the order, each lookup of a guest address
//! and each log line.

use rt_config::PnLiveControls;
use rt_gpu_hal::PnBackendDefaults;
use rt_ir::*;
use rt_vk_backend::diag::{PnVkbDiagHost, pn_vkb_diag_init};
use rt_vk_backend::dynamic::*;
use rt_vk_backend::exec::queries::pn_vkb_oq_sysmem_aspect;
use rt_vk_backend::facts::*;
use rt_vk_backend::index::*;
use rt_vk_backend::key::{PnVkbKey, pn_vkb_key};
use rt_vk_backend::state::*;
use rt_vk_backend::vertex::*;
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::Ordering::Relaxed;

const COLOR_FORMAT: u32 = 37;
const START: u64 = 0xcbf2_9ce4_8422_2325;

thread_local! {
    static SUM: Cell<u64> = const { Cell::new(START) };
    static SAID: Cell<u64> = const { Cell::new(0) };
    static SEED: Cell<u64> = const { Cell::new(1) };
    static MODULES: Cell<u32> = const { Cell::new(0) };
    static SEGMENTS: Cell<[Segment; 4]> = const { Cell::new([Segment::NONE; 4]) };
    static PLACES: Cell<PnVkbPlaces> = const { Cell::new(PnVkbPlaces { segments: 0, sparse: 0 }) };
    static UNPLACED_SAID: Cell<u32> = const { Cell::new(0) };
}

/// Guest memory at `addr`, placed at `at` of a buffer of its own; a lazy one when it is first looked up.
#[derive(Clone, Copy)]
struct Segment {
    addr: u64,
    len: u64,
    at: u64,
    placed: bool,
    lazy: bool,
}

impl Segment {
    const NONE: Segment = Segment {
        addr: 0,
        len: 0,
        at: 0,
        placed: false,
        lazy: false,
    };
}

/// An address as `%#llx` prints it.
fn hex(addr: u64) -> String {
    if addr == 0 {
        "0".into()
    } else {
        format!("{addr:#x}")
    }
}

/// The first three times.
fn say_once(said: &Cell<u32>, line: &str) {
    if said.replace(said.get() + 1) < 3 {
        say(b'R', line.as_bytes());
    }
}

fn lookup(addr: u64, len: u64) -> Option<(usize, u64, u64)> {
    say(b'A', format!("{addr:x} {len:x}").as_bytes());
    let mut segments = SEGMENTS.get();
    let holds = |s: &Segment| s.placed && addr >= s.addr && addr - s.addr < s.len;
    let i = segments.iter().position(holds)?;
    let s = &mut segments[i];
    let found = (i, addr - s.addr + s.at, len.min(s.addr + s.len - addr));
    if s.lazy {
        s.lazy = false;
        let places = PLACES.get();
        PLACES.set(PnVkbPlaces {
            segments: places.segments + 1,
            ..places
        });
    }
    SEGMENTS.set(segments);
    Some(found)
}

/// The replay's `vtx_place`.
unsafe extern "C" fn place(addr: u64, size: u64, buf: *mut *mut c_void, at: *mut u64) -> u64 {
    if let Some((i, offset, run)) = lookup(addr, size) {
        // SAFETY: the caller's two variables.
        unsafe {
            *buf = std::ptr::without_provenance_mut(0x100 + i);
            *at = offset;
        }
        return run;
    }
    say(b'U', format!("2 {addr:x}").as_bytes());
    let line = format!(
        "vertex stream at {} is not in placed guest RAM: it reads zeros",
        hex(addr)
    );
    UNPLACED_SAID.with(|said| say_once(said, &line));
    0
}

/// A `vka_gkey`.
#[repr(C)]
#[derive(Default)]
struct WholeKey {
    key: PnVkbKey,
    vertex: PnVkbKeyVertex,
}

fn put(w: u32) {
    let sum = (SUM.get() ^ u64::from(w)).wrapping_mul(0x100_0000_01b3);
    SUM.set(sum ^ sum >> 32);
}

fn put_bytes(bytes: &[u8]) {
    for word in bytes.chunks(4) {
        let mut w = [0; 4];
        w[..word.len()].copy_from_slice(word);
        put(u32::from_le_bytes(w));
    }
}

/// The bytes of a value without padding.
fn put_plain<T: ?Sized>(value: &T) {
    // SAFETY: arrays and structs of integers and floats without padding.
    put_bytes(unsafe {
        std::slice::from_raw_parts(std::ptr::from_ref(value).cast(), size_of_val(value))
    });
}

fn put_float(f: f32) {
    put(if f.is_nan() { 0x7fc0_0000 } else { f.to_bits() });
}

/// The log lines have a sum of their own: they are in order among themselves, not among the Vulkan calls.
fn say(kind: u8, line: &[u8]) {
    let calls = SUM.replace(SAID.get());
    put(kind.into());
    put_bytes(line);
    SAID.set(SUM.replace(calls));
}

unsafe extern "C" fn log(line: *const c_char) {
    // SAFETY: a NUL-terminated line.
    say(b'L', unsafe { CStr::from_ptr(line) }.to_bytes());
}

unsafe extern "C" fn red(line: *const c_char) {
    // SAFETY: as above.
    say(b'R', unsafe { CStr::from_ptr(line) }.to_bytes());
}

unsafe extern "C" fn red_repeat() -> c_int {
    3
}

fn rnd() -> u32 {
    let mut s = SEED.get();
    s ^= s << 13;
    s ^= s >> 7;
    s ^= s << 17;
    SEED.set(s);
    (s.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
}

fn below(n: u32) -> u32 {
    rnd() % n
}

fn index(n: u32) -> usize {
    below(n) as usize
}

fn word() -> u32 {
    let edges = [
        0,
        1,
        2,
        3,
        15,
        16,
        17,
        31,
        32,
        0xff,
        0x100,
        0xffff,
        0x3f80_0000,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_ffff,
    ];
    let r = index(20);
    if r < 16 { edges[r] } else { rnd() }
}

fn real() -> f32 {
    let edges = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        0.25,
        2.0,
        640.0,
        1080.0,
        1920.5,
        -32768.5,
        1e9,
        1e-40,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];
    let r = index(24);
    if r < 16 {
        edges[r]
    } else {
        below(8000) as f32 * 0.37 - 900.0
    }
}

struct Sums<'a> {
    lines: std::str::Lines<'a>,
}

impl Sums<'_> {
    fn begin(seed: u64) {
        SEED.set(seed);
        SUM.set(START);
        SAID.set(0);
    }

    fn check(&mut self, what: &str, i: usize) {
        put(SAID.get() as u32);
        put((SAID.get() >> 32) as u32);
        if i % 1000 == 999 {
            let made = format!("{what} {} {:016x}", i / 1000, SUM.get());
            assert_eq!(Some(made.as_str()), self.lines.next());
        }
    }
}

fn state() -> Box<PnVkbState> {
    let mut d = Box::<PnVkbState>::new_uninit();
    // SAFETY: zeros are a valid state, and what the defaults start from.
    unsafe {
        d.as_mut_ptr().write_bytes(0, 1);
        let mut d = d.assume_init();
        pn_vkb_state_defaults(&mut *d);
        d
    }
}

fn put_state(d: &PnVkbState) {
    let b = &d.b;
    put_plain(&b.ubo);
    put_plain(&b.ssbo);
    put_plain(&b.tex);
    put_plain(&b.samp);
    put_plain(&b.img);
    put_plain(&b.push);
    put_plain(&[b.tex_base, b.samp_base, b.tex_first, b.samp_first]);
    put(b.base_instance);
    put_plain(&b.dispatch);
    put_plain(&[b.nvn2, b.samples]);
    put_plain(&d.blend);
    put_plain(&[d.color, d.chmask]);
    put_plain(&d.ms);
    put(d.poly);
    put_plain(&d.ds);
    put_plain(&d.attr);
    put_plain(&d.nattr);
    put_plain(&d.stream);
    put_plain(&d.nstream);
    put_plain(&d.vbuf);
    put_plain(&[d.st_vmask, d.st_wmask, d.st_ref]);
    put_plain(&d.po);
    put_plain(&d.vp);
    put_plain(&d.dr);
    put_plain(&[d.has_vp, d.depth_clamp]);
    put_plain(&d.vp_sw);
    put_plain(&d.blend_color);
    put_plain(&d.alpha_ref);
    put_plain(&d.restart);
    put_plain(&[d.rast_discard, d.tf_on, d.patch]);
    put_plain(&d.tf);
    put_plain(&d.inited);
}

fn put_stamps(d: &PnVkbState) {
    put_plain(&[d.s_vfmt, d.s_vbuf]);
    put_plain(&[d.s_ssbo, d.s_tex]);
    put_plain(&d.s_push);
    put_plain(&[d.nattr, d.nstream]);
}

/// An index around `n`, sometimes far outside.
fn slot(n: u32) -> u32 {
    if below(6) != 0 {
        below(n)
    } else if below(2) != 0 {
        !0
    } else {
        1000
    }
}

/// A record's words, 8-byte aligned.
#[repr(align(8))]
struct Words([u32; 300]);

fn record(words: &mut Words) -> u32 {
    const OPS: [u32; 30] = [
        OP_BIND_STATE,
        OP_BIND_STATE,
        OP_BIND_VATTR,
        OP_BIND_VSTREAM,
        OP_BIND_VBUF,
        OP_BIND_VBUF1,
        OP_BIND_UBO,
        OP_BIND_UBO_SMALL,
        OP_BIND_SSBO,
        OP_BIND_TEX,
        OP_BIND_TEX1,
        OP_BIND_SAMP,
        OP_BIND_IMG,
        OP_STENCIL,
        OP_POLY_OFFSET,
        OP_VIEWPORTS,
        OP_DEPTH_RANGE,
        OP_DEPTH_CLAMP,
        OP_VP_SWIZZLE,
        OP_BLEND_COLOR,
        OP_ALPHA_REF,
        OP_PUSH_CONST,
        OP_TF_BIND,
        OP_TF_STATE,
        OP_PRIM_RESTART,
        OP_PATCH_SIZE,
        OP_RAST_DISCARD,
        OP_DRAW,
        OP_END,
        99,
    ];
    let op = OPS[index(30)];
    let rec = &mut words.0;
    rec.fill_with(word);
    match op {
        OP_BIND_STATE => rec[0] = below(7),
        OP_BIND_VATTR | OP_BIND_VSTREAM | OP_BIND_VBUF | OP_VIEWPORTS | OP_VP_SWIZZLE => {
            rec[0] = slot(18);
            rec[1] = slot(18);
        }
        OP_BIND_VBUF1 => rec[0] = slot(18),
        OP_BIND_UBO | OP_BIND_SSBO => {
            rec[0] = slot(9);
            rec[1] = slot(18);
        }
        OP_BIND_UBO_SMALL => {
            rec[0] = slot(9) & 0xffff;
            rec[0] |= slot(18) << 16;
        }
        OP_BIND_TEX | OP_BIND_SAMP | OP_BIND_IMG => {
            let table = match op {
                OP_BIND_TEX => 256,
                OP_BIND_SAMP => 128,
                _ => 32,
            };
            rec[0] = slot(9);
            rec[1] = slot(table + 2);
            rec[2] = if below(3) != 0 {
                below(4)
            } else {
                slot(if op == OP_BIND_SAMP { 131 } else { 35 })
            };
            rec[3] = 0;
        }
        OP_BIND_TEX1 => {
            rec[0] = slot(9);
            rec[1] = slot(258);
            if below(2) != 0 {
                rec[0] |= 0x100;
            }
            if below(4) == 0 {
                rec[2] &= 0xfffff;
            }
            if below(4) == 0 {
                rec[2] &= 0xfff0_0000;
            }
            rec[4] = below(5000);
            rec[5] = below(5000);
        }
        OP_STENCIL => {
            rec[0] = below(5);
            rec[4] = below(4);
        }
        OP_PUSH_CONST => {
            rec[0] = below(2);
            rec[0] |= below(300) << 16;
            rec[1] = if below(3) != 0 { below(40) } else { below(300) };
        }
        OP_TF_BIND => rec[0] = below(6).wrapping_sub(1),
        OP_TF_STATE => rec[0] = below(5),
        _ => {}
    }
    op
}

fn records(sums: &mut Sums) {
    Sums::begin(1);
    let mut whole_attributes = true;
    let mut d = state();
    put_state(&d);
    put_stamps(&d);
    let mut words = Words([0; 300]);
    let mut op = record(&mut words);
    for i in 0..200_000 {
        match below(6) {
            0 => {}
            1 => {
                let at = index(8);
                words.0[6 + at] = word();
            }
            _ => op = record(&mut words),
        }
        if below(100) == 0 {
            whole_attributes = !whole_attributes;
        }
        let a = words.0.as_ptr().cast();
        // SAFETY: a state, and a record as large as any.
        put(unsafe { pn_vkb_state_op(&mut *d, op, a, whole_attributes) } as u32);
        put_stamps(&d);
        if i % 100 == 0 {
            put_state(&d);
        }
        sums.check("records", i);
    }
}

unsafe extern "C" fn module(_: *const PnVkbShader, variant: u8, uint: u32, sint: u32) -> bool {
    if variant == 4 {
        put(uint);
        put(sint);
    } else {
        put(0x4d00_0000 + u32::from(variant));
    }
    MODULES.get() >> variant & 1 != 0
}

/// What a draw is made from.
struct Inputs {
    state: Box<PnVkbState>,
    pass: PnVkbPass,
    drawn: PnVkbDrawn,
    live: PnLiveControls,
    defaults: PnBackendDefaults,
    dynamic: PnVkbDyn,
    /// The pixel shader.
    bound: bool,
    moved: bool,
    alpha_test: bool,
    frag: u64,
    fcomp: [u8; 8],
    fout_mask: u8,
    uint_mask: u8,
    fout_types: u16,
    caps: u32,
    mesh: bool,
    topology: i32,
    index_type: i32,
    eq_relax: bool,
    origins: u32,
    claim: bool,
    geometry: bool,
    scissor: Option<[i32; 4]>,
    sampled: u32,
    scaled: bool,
    scale: f32,
    followed: bool,
    depth_loop: bool,
    query_said: bool,
    query_begins: bool,
    queries: u32,
    filter: bool,
    buffers: Buffers,
}

/// The vertex input and the buffers of a draw.
struct Buffers {
    /// The draws have them.
    on: bool,
    input: Box<PnVkbVertex>,
    index: PnVkbIndex,
    host: PnVkbVertexHost,
    /// `PN_VKB_DRAW_*` of the device and the switches.
    flags: u32,
    /// The inputs each vertex shader reads, and their types.
    shaders: [(u32, u64); 4],
    vertex: Box<[PnVkbShader; 4]>,
    entries: Box<[PnVkbEntry; 4]>,
    shader: usize,
    pipe: usize,
    index_type: i32,
    index_addr: u64,
    index_u8: bool,
    index_count: u32,
    indirect: bool,
    scratch: u32,
    widened_said: Cell<u32>,
    stamp: u64,
}

fn put_u64(v: u64) {
    put_plain(&v);
}

impl Buffers {
    fn new() -> Self {
        Buffers {
            on: false,
            input: Default::default(),
            // SAFETY: zeros are a valid value.
            index: unsafe { std::mem::zeroed() },
            host: PnVkbVertexHost {
                max_bindings: 0,
                zeros: std::ptr::without_provenance_mut(0x200),
                zeros_at: 256,
                unfed: std::ptr::without_provenance_mut(0x201),
                unfed_at: 64,
                place: Some(place),
            },
            flags: 0,
            shaders: [(0, 0); 4],
            // SAFETY: zeros are a valid value.
            vertex: unsafe { std::mem::zeroed::<[PnVkbShader; 4]>() }.into(),
            entries: Default::default(),
            shader: 0,
            pipe: 0,
            index_type: 0,
            index_addr: 0,
            index_u8: true,
            index_count: 0,
            indirect: false,
            scratch: 0,
            widened_said: Cell::new(0),
            stamp: 1 << 40,
        }
    }

    fn set(&mut self, flag: u32, on: bool) {
        self.flags = self.flags & !flag | if on { flag } else { 0 };
    }

    fn stamp(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }

    /// The Vulkan calls the replay makes of `m`, then its note of what the GPU reads.
    fn vertex_calls(&self, m: u32, state: &PnVkbState) {
        let v = &*self.input;
        if m & PN_VKB_DYN_VERTEX_INPUT != 0 {
            put(22);
            put(v.nbindings);
            put(v.nattributes);
            for b in &v.bindings[..v.nbindings as usize] {
                let next = u32::from(!b.next.is_null());
                put_plain(&[b.s_type as u32, next, b.binding, b.stride, b.rate as u32]);
                put(b.divisor);
            }
            for a in &v.attributes[..v.nattributes as usize] {
                let next = u32::from(!a.next.is_null());
                put_plain(&[a.s_type as u32, next, a.location, a.binding, a.format]);
                put(a.offset);
            }
        }
        if m & PN_VKB_DYN_VERTEX_BUFFERS != 0 {
            let mut n = 0;
            for run in &v.runs[..v.nruns as usize] {
                put_plain(&[23, run.first, run.count, 0]);
                for i in n..n + run.count as usize {
                    put_plain(&[v.bufs[i].addr() as u64, v.offsets[i], v.sizes[i]]);
                }
                n += run.count as usize;
            }
        }
        for (stream, range) in state.vbuf.iter().enumerate() {
            if v.used >> stream & 1 != 0 && range.addr != 0 && range.size != 0 {
                reads(range.addr, range.size);
            }
        }
    }

    fn index_calls(&self, how: u32) {
        let i = &self.index;
        let (buf, ty) = (i.buf.addr() as u64, i.ty as u32);
        match how {
            PN_VKB_INDEX_BIND => {
                put(24);
                put_plain(&[buf, i.at]);
                put(ty);
            }
            PN_VKB_INDEX_BIND_RANGE => {
                put(25);
                put_plain(&[buf, i.at, i.size]);
                put(ty);
            }
            _ => {}
        }
    }

    /// An index buffer of the replay's own, in its scratch memory.
    fn bind_own(&mut self, at: u64, size: u64, ty: i32) {
        let buf = std::ptr::without_provenance_mut(0x202);
        // SAFETY: a valid pointer.
        let how = unsafe { pn_vkb_index_bind(&mut self.index, buf, at, size, ty, self.flags) };
        self.index_calls(how);
    }

    fn draw_indices(&mut self, f: &PnVkbFacts, restart: bool) {
        let (addr, count) = (self.index_addr, f.index_count);
        let red = |line: &str| say(b'R', line.as_bytes());
        let bytes;
        if f.index_type == 0 && !self.index_u8 {
            if self.indirect {
                red("an indirect draw of 8-bit indices on a device without them: skipped");
                return;
            }
            say(b'I', format!("{addr:x} 0 {count:x}").as_bytes());
            let mut read = addr % 8 != 0;
            let at = 256 * u64::from(self.scratch);
            bytes = 2 * u64::from(count);
            if read {
                say(b'S', format!("{:x} 4", bytes + 4).as_bytes());
                self.scratch += 1;
                read = self.scratch % 8 != 0;
            }
            if !read {
                red(&format!(
                    "8-bit indices at {} not readable: skipped",
                    hex(addr)
                ));
                return;
            }
            if restart {
                let line = "primitive restart with widened 8-bit indices";
                say_once(&self.widened_said, line);
            }
            self.bind_own(at, bytes, 0);
        } else {
            let size = u64::from(count) << f.index_type;
            let found = lookup(addr, if self.indirect { !0 } else { size });
            let (i, at, run) = found.unwrap_or_default();
            let buf = std::ptr::without_provenance_mut(0x100 + i);
            // SAFETY: valid pointers.
            let how = unsafe { pn_vkb_index_draw(&mut self.index, f, run, buf, at) };
            if how == PN_VKB_INDEX_UNPLACED {
                say(b'U', format!("0 {addr:x}").as_bytes());
                red(&format!(
                    "index buffer at {} has no aligned, fully placed index range: skipped",
                    hex(addr)
                ));
                return;
            }
            self.index_calls(how);
            bytes = self.index.bytes;
        }
        if addr != 0 && bytes != 0 {
            reads(addr, bytes);
        }
    }

    fn change(&mut self, d: &mut PnVkbState) {
        let what = below(40);
        let stamped = below(16) != 0;
        match what {
            0..=3 => {
                let i = index(16);
                d.attr[i] = attribute();
            }
            4 => d.nattr = below(18) as i32,
            5..=7 => {
                let i = index(16);
                d.stream[i][0] = word();
                d.stream[i][1] = if below(2) != 0 { 0 } else { word() };
            }
            8..=13 => {
                let i = index(16);
                d.vbuf[i] = guest_range();
            }
            14 => d.vbuf.fill_with(guest_range),
            15 => d.attr.fill_with(attribute),
            16 | 17 => {
                remap(index(4));
                remapped();
            }
            18 => remap(index(4)),
            19 => remapped(),
            20..=22 => self.shader = index(4),
            23 | 24 => {
                let i = index(4);
                let mask = match below(3) {
                    0 => rnd(),
                    1 => rnd() & 0xffff,
                    _ => rnd() & 0xf,
                };
                let types = if below(3) != 0 { 0 } else { rnd() };
                self.shaders[i] = (mask, u64::from(types) * 0x1_0000_0001);
            }
            25 => {
                self.set(PN_VKB_DRAW_DIVISOR, below(2) != 0);
                self.set(PN_VKB_DRAW_VERTEX_CONVERT, below(2) != 0);
            }
            26 => {
                self.index_u8 = below(2) != 0;
                self.set(PN_VKB_DRAW_INDEX_RANGE, below(2) != 0);
            }
            27 => self.host.max_bindings = [8, 16, 17, 20, 32, 33, 64, 4096][index(8)],
            28 => {
                self.set(PN_VKB_DRAW_VERTEX_KEEP, below(4) != 0);
                self.set(PN_VKB_DRAW_BUFFER_FILTER, below(4) != 0);
            }
            31 | 32 => self.pipe = 1 + index(3),
            33 | 34 => self.index_addr = guest_addr(),
            35 | 36 => {
                self.index_count = if below(4) == 0 {
                    word()
                } else {
                    1 + below(0x900)
                };
            }
            37 => self.index_type = below(3) as i32,
            38 => self.indirect = below(3) == 0,
            _ => {}
        }
        match what {
            0..=7 if stamped => d.s_vfmt = self.stamp(),
            15 => d.s_vfmt = self.stamp(),
            8..=13 if stamped => d.s_vbuf = self.stamp(),
            14 => d.s_vbuf = self.stamp(),
            _ => {}
        }
    }
}

/// The replay notes a range the GPU reads.
fn reads(addr: u64, size: u64) {
    put(0x55);
    put_u64(addr);
    put_u64(size);
}

/// An address in or near a segment, or in none.
fn guest_addr() -> u64 {
    let mut a = match index(5) {
        4 if below(2) != 0 => 0,
        4 => 0xffff_ff00_0000_0000,
        s => SEGMENTS.get()[s].addr,
    };
    a += [0, 0, 1, 2, 4, 6, 0x40, 0x100][index(8)];
    if below(3) == 0 {
        a += u64::from(below(0x5000));
    }
    a
}

fn guest_range() -> PnVkbRange {
    let addr = guest_addr();
    let size = match below(8) {
        0 => 0,
        1 => u64::MAX,
        2 => rnd().into(),
        _ => below(0x3000).into(),
    };
    PnVkbRange { addr, size }
}

fn attribute() -> u32 {
    let format = match below(8) {
        0..=2 => 1 + below(0x30),
        3 | 4 => 0x51 + below(0x18),
        5 => [0x3d, 0x69, 0x3f, 0x9a][index(4)],
        6 => 0,
        _ => below(256),
    };
    let offset = if below(4) != 0 {
        below(64)
    } else {
        rnd() & 0x7ffff
    };
    let stream = if below(2) != 0 { below(4) } else { below(32) };
    format | offset << 8 | stream << 27
}

fn remap(i: usize) {
    let mut segments = SEGMENTS.get();
    segments[i] = Segment {
        addr: 0x10_0000 + 0x2000 * i as u64,
        len: if below(3) != 0 {
            0x2000
        } else {
            u64::from(below(0x2000)) + 1
        },
        at: u64::from(if below(3) != 0 {
            0x1000 * below(4)
        } else {
            below(64)
        }),
        placed: below(6) != 0,
        lazy: below(4) == 0,
    };
    SEGMENTS.set(segments);
}

fn remapped() {
    let mut places = PLACES.get();
    if below(2) != 0 {
        places.segments += 1;
    } else {
        places.sparse += 1;
    }
    PLACES.set(places);
}

fn blend_state(target: usize) -> u64 {
    const FUNCS: [u8; 25] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0x10, 0x11, 0x12, 0x13, 0x61, 0x62, 0x63, 0x64, 0, 12,
        0x14, 0x60, 0x65, 0x7f,
    ];
    let mut s = target as u64;
    for i in 0..4 {
        let func = if below(3) != 0 {
            u64::from(below(2) + 1)
        } else {
            FUNCS[index(25)].into()
        };
        s |= func << (3 + 7 * i);
    }
    for i in 0..2 {
        let equation = if below(3) != 0 { 1 } else { below(8) };
        s |= u64::from(equation) << (31 + 3 * i);
    }
    if below(3) == 0 {
        s |= u64::from(below(64)) << 37;
    }
    if below(3) == 0 {
        s |= 1 << 43;
    }
    if below(8) == 0 {
        s |= u64::from(below(4)) << 44;
    }
    s
}

impl Inputs {
    fn change(&mut self) {
        let (d, r, live) = (&mut *self.state, &mut self.pass, &self.live);
        match below(64) {
            0..=5 => {
                let i = index(8);
                d.blend[i] = blend_state(i);
            }
            6 => d.color = rnd() & 0xffff,
            7 => d.chmask = if below(3) != 0 { !0 } else { rnd() },
            8 => d.poly = rnd() & 0xff,
            9 | 10 => {
                let mut q = u64::from(rnd());
                q |= u64::from(rnd() & 0x7f) << 32;
                if below(3) == 0 {
                    q = q & !0x3c | 3 << 2;
                }
                d.ds = q;
            }
            11 => d.ms[2] = below(3) as u8,
            12 => d.patch = below(40) as i32,
            13 => d.depth_clamp = below(2) as i32,
            14 => r.ncolor = below(9),
            15 | 16 => {
                let i = index(8);
                r.cf[i] = if below(4) != 0 { COLOR_FORMAT } else { 0 };
            }
            17 | 18 => {
                let i = index(8);
                r.ckind[i] = below(4) as u8;
            }
            19 => r.samples = 1 << below(4),
            20 => {
                r.df = if below(3) != 0 { 126 } else { 0 };
                r.sf = if below(2) != 0 { 130 } else { 0 };
            }
            21 => self.fout_mask = rnd() as u8,
            22 => {
                self.uint_mask = if below(2) != 0 {
                    rnd() as u8
                } else {
                    self.fout_mask
                };
            }
            23 => self.fout_types = if below(2) != 0 { 0 } else { rnd() as u16 },
            24 => self.alpha_test = rnd() & 2048 != 0,
            25 => {
                let i = index(8);
                self.fcomp[i] = if below(3) != 0 { 0xf } else { below(16) as u8 };
            }
            26 => MODULES.set(rnd() & 0x1f),
            27 => self.bound = below(8) != 0,
            28 => self.mesh = below(6) == 0,
            29 => self.topology = below(11) as i32,
            30 => {
                let w = rnd();
                self.caps = [
                    PN_VKB_DRAW_FILL_LINES,
                    PN_VKB_DRAW_DEPTH_CLAMP,
                    PN_VKB_DRAW_LOGIC_OP,
                    PN_VKB_DRAW_DUAL_SRC,
                    PN_VKB_DRAW_BIAS_CLAMP,
                    PN_VKB_DRAW_FEEDBACK,
                ]
                .into_iter()
                .enumerate()
                .filter(|(i, _)| w >> i & 1 != 0)
                .fold(0, |caps, (_, cap)| caps | cap);
            }
            31 => {
                let w = rnd();
                self.origins = [
                    PN_VKB_DRAW_DEPTH_ZERO,
                    PN_VKB_DRAW_ORIGIN_LL,
                    PN_VKB_DRAW_QUEUE_ORIGIN_LL,
                ]
                .into_iter()
                .enumerate()
                .filter(|(i, _)| w >> i & 1 != 0)
                .fold(0, |flags, (_, flag)| flags | flag);
            }
            32 => live.blend_copy.store(below(4) != 0, Relaxed),
            33 => {
                self.claim = below(2) != 0;
                self.moved = below(10) == 0;
            }
            34 => {
                d.has_vp = i32::from(below(8) != 0);
                d.vp[0].fill_with(real);
            }
            35 => {
                let i = index(4);
                d.vp[0][i] = real();
            }
            36 => {
                let kind = below(3);
                for (i, swizzle) in d.vp_sw[0].iter_mut().enumerate() {
                    *swizzle = match kind {
                        2 => below(8) as u8,
                        1 => u8::from(i == 1),
                        _ => 0,
                    };
                }
            }
            37 => d.dr.fill_with(real),
            38 => {
                r.area.x = below(64) as i32;
                r.area.y = below(64) as i32;
                r.area.width = below(5000);
                r.area.height = below(5000);
            }
            39 => {
                r.full_w = below(5000);
                r.full_h = below(5000);
            }
            40 => {
                self.scaled = below(3) == 0;
                self.scale = 0.25 * (1 + below(12)) as f32;
            }
            41 => {
                let has = below(4) != 0;
                let sc = [500, 500, 200, 200].map(|by| below(6000) as i32 - by);
                self.scissor = has.then_some(sc);
            }
            42 => self.geometry = below(6) == 0,
            43 => self.followed = below(4) != 0,
            44 => d.rast_discard = i32::from(below(8) == 0),
            45 => {
                let i = index(2);
                d.st_vmask[i] = rnd() & 0xff;
            }
            46 => {
                let i = index(2);
                d.st_wmask[i] = rnd() & 0xff;
            }
            47 => {
                let i = index(2);
                d.st_ref[i] = rnd() & 0xff;
            }
            48 => d.po.fill_with(real),
            49 => {
                let i = index(4);
                d.blend_color[i] = real();
            }
            50 => {
                d.restart[0] = below(2);
                d.restart[1] = [0xff, 0xffff, !0, 5][index(4)];
            }
            51 => self.index_type = below(4) as i32 - 1,
            52 => {
                live.depth_eq_relax.store(below(3) as i32 - 1, Relaxed);
                self.defaults.depth_eq_relax = below(2) != 0;
                self.eq_relax = below(4) == 0;
            }
            53 => live.depth_off_op.store(below(3) as i32 - 1, Relaxed),
            54 => self.sampled = below(8),
            55 => self.depth_loop = false,
            56 => {
                live.oq_sysmem.store(below(4), Relaxed);
                self.defaults.oq_sysmem = below(2) != 0;
                self.query_begins = below(2) != 0;
                self.query_said = false;
            }
            57 => self.filter = below(6) != 0,
            58 => self.dynamic.valid = 0,
            // SAFETY: a valid pointer.
            59 => unsafe { pn_vkb_dyn_forget_depth(&mut self.dynamic) },
            60 => self.dynamic.fbl = !0,
            61 => {
                self.drawn = PnVkbDrawn {
                    bc_x0: r.full_w,
                    bc_y0: r.full_h,
                    ..Default::default()
                };
            }
            62 => self.frag = rnd().into(),
            _ => {}
        }
    }

    /// The aspect the replay gives for the query a draw begins (`pn_vkb_oq_sysmem_aspect`).
    fn query(&self) -> u32 {
        let r = &self.pass;
        let has_color = r.cf[..r.ncolor as usize].iter().any(|&format| format != 0);
        pn_vkb_oq_sysmem_aspect(
            self.live.oq_sysmem.load(Relaxed),
            self.defaults.oq_sysmem,
            self.caps & PN_VKB_DRAW_FEEDBACK != 0,
            self.query_begins,
            self.query_said,
            has_color,
            r.df != 0,
        )
    }

    fn draw(&mut self) {
        let query = self.query();
        let buffers = &mut self.buffers;
        let scissor = self.scissor.filter(|_| self.state.rast_discard == 0);
        let scissor = scissor.map(|[x, y, w, h]| {
            let edges = [x.max(0), y.max(0), x + w, y + h].map(i64::from);
            if self.scaled {
                edges.map(|e| 2 * e)
            } else {
                edges
            }
        });
        let flags = [
            (self.filter, PN_VKB_DRAW_FILTER),
            (self.mesh, PN_VKB_DRAW_MESH),
            (self.claim, PN_VKB_DRAW_GS_CLAIM),
            (self.moved, PN_VKB_DRAW_FRAG_MOVED),
            (self.followed, PN_VKB_DRAW_FOLLOWED),
            (self.scaled, PN_VKB_DRAW_SCALED),
            (scissor.is_some(), PN_VKB_DRAW_SCISSOR),
            (self.geometry, PN_VKB_DRAW_GEOMETRY),
            (self.eq_relax, PN_VKB_DRAW_EQ_RELAX),
            (self.depth_loop, PN_VKB_DRAW_DEPTH_LOOP),
            (buffers.indirect, PN_VKB_DRAW_INDIRECT),
        ];
        let flags = flags.into_iter().filter(|(on, _)| *on);
        let indexed = !self.mesh && self.index_type >= 0;
        let index_type = if buffers.on {
            buffers.index_type
        } else {
            self.index_type
        };
        let shader = |key, entry| PnVkbShader {
            key,
            entry,
            binds: std::ptr::null(),
            lib: std::ptr::null(),
            fcomp: self.fcomp,
        };
        let entry = PnVkbEntry {
            flags: if self.alpha_test {
                PN_VKB_ENTRY_ALPHA_TEST
            } else {
                0
            },
            fout_mask: self.fout_mask,
            uint_mask: self.uint_mask,
            fout_types: self.fout_types,
            ..Default::default()
        };
        let pixel = shader(self.frag, &entry);
        // (each at an address of its own, which says which it is)
        for (i, (mask, types)) in buffers.shaders.iter().enumerate() {
            buffers.entries[i].vin_mask = *mask;
            buffers.entries[i].vin_types = *types;
            buffers.vertex[i] = shader(0x1000 + i as u64, &buffers.entries[i]);
        }
        let f = PnVkbFacts {
            pass: &self.pass,
            live: &self.live,
            defaults: &self.defaults,
            vertex_host: &buffers.host,
            module: Some(module),
            drawn: &mut self.drawn,
            state: &*self.state,
            vertex: &buffers.vertex[buffers.shader],
            pixel: if self.bound { &pixel } else { std::ptr::null() },
            flags: flags.fold(
                self.caps | self.origins | buffers.flags,
                |flags, (_, flag)| flags | flag,
            ),
            topology: self.topology,
            index_type: if indexed { index_type } else { -1 },
            index_count: buffers.index_count,
            places: PLACES.get(),
            sampled: self.sampled,
            query,
            scale: self.scale,
            scissor: scissor.unwrap_or_default(),
        };
        let mut k = WholeKey::default();
        // SAFETY: valid pointers, the key's to a whole one.
        unsafe { pn_vkb_key((&raw mut k).cast(), &mut *buffers.input, &f) };
        put_plain(&k.key);
        if buffers.on {
            put_plain(&k.vertex);
        }
        let pipe = std::ptr::without_provenance_mut(buffers.pipe);
        if self.dynamic.valid == 0 || !self.filter || self.dynamic.pipe != pipe {
            if buffers.on {
                put(26);
                put_u64(buffers.pipe as u64);
            }
            self.dynamic.pipe = pipe;
            buffers.input.stale = 1;
        }
        // SAFETY: valid pointers.
        let m = unsafe { pn_vkb_dyn_draw(&mut self.dynamic, &mut *buffers.input, &f) };
        if !self.mesh {
            buffers.vertex_calls(m, &self.state);
        }
        calls(&self.dynamic, m);
        if m & PN_VKB_DYN_NOTHING != 0 {
            let [x, y, w, h] = self.scissor.unwrap();
            let nothing = NOTHING.replace(NOTHING.get() + 1);
            let line = format!(
                "rt log draw {nothing}: fragment {:016x} not drawn: empty scissor {x},{y} {w}x{h}",
                if self.bound { self.frag } else { 0 }
            );
            say(b'L', line.as_bytes());
        } else {
            self.depth_loop |= m & PN_VKB_DYN_DEPTH_LOOP != 0;
            if f.query != 0 {
                self.query_said = true;
                self.queries += 1;
            }
            if buffers.on && indexed {
                buffers.draw_indices(&f, self.dynamic.pr != 0);
            }
        }
    }

    fn put_draw(&self) {
        put_plain(&self.drawn);
        put(self.depth_loop.into());
        put(self.query_said.into());
        put(self.queries);
        put(self.dynamic.valid as u32);
    }
}

/// The Vulkan calls the replay makes of `m`: each call's number and its arguments.
fn calls(d: &PnVkbDyn, m: u32) {
    let floats = |call: u32, values: &[f32]| {
        put(call);
        values.iter().copied().for_each(put_float);
    };
    let words = |values: &[u32]| values.iter().copied().for_each(put);
    for bit in (0..19).map(|i| 1 << i).filter(|bit| m & bit != 0) {
        match bit {
            PN_VKB_DYN_VIEWPORT => floats(1, &d.vp),
            PN_VKB_DYN_SCISSOR => {
                put(2);
                put_plain(&d.sc);
            }
            PN_VKB_DYN_CULL => words(&[3, d.cull]),
            PN_VKB_DYN_FRONT => words(&[4, d.ff]),
            PN_VKB_DYN_TOPOLOGY => words(&[5, d.topo]),
            PN_VKB_DYN_DEPTH_TEST => words(&[6, d.dt]),
            PN_VKB_DYN_DEPTH_WRITE => words(&[7, d.dw]),
            PN_VKB_DYN_DEPTH_OP => words(&[8, d.dc]),
            PN_VKB_DYN_DEPTH_BOUNDS => words(&[9, d.dbt]),
            PN_VKB_DYN_STENCIL_TEST => words(&[10, d.stt]),
            PN_VKB_DYN_STENCIL_OP => {
                words(&[11, 1]);
                words(&d.sop[..4]);
                words(&[11, 2]);
                words(&d.sop[4..]);
            }
            PN_VKB_DYN_STENCIL_MASK => {
                for (i, mask) in d.smask.into_iter().enumerate() {
                    words(&[12 + i as u32 / 2, 1 + i as u32 % 2, mask]);
                }
            }
            PN_VKB_DYN_BIAS_TEST => words(&[15, d.dbe]),
            PN_VKB_DYN_BIAS => floats(16, &d.db),
            PN_VKB_DYN_DISCARD => words(&[17, d.rd]),
            PN_VKB_DYN_BLEND => floats(18, &d.bc),
            PN_VKB_DYN_LINE_WIDTH => floats(19, &[1.0]),
            PN_VKB_DYN_RESTART => words(&[20, d.pr]),
            _ => words(&[21, d.fbl]),
        }
    }
}

thread_local! {
    /// The draws an empty scissor ended.
    static NOTHING: Cell<u32> = const { Cell::new(0) };
}

/// The first draw's inputs, with what the command buffer holds.
fn inputs(dynamic: PnVkbDyn, buffers: Buffers) -> Inputs {
    let live = PnLiveControls::default();
    live.blend_copy.store(true, Relaxed);
    live.oq_sysmem.store(0, Relaxed);
    let mut cf = [0; 8];
    cf[0] = COLOR_FORMAT;
    MODULES.set(0);
    Inputs {
        state: state(),
        pass: PnVkbPass {
            area: PnVkbRect {
                width: 1920,
                height: 1080,
                ..Default::default()
            },
            full_w: 1920,
            full_h: 1080,
            samples: 1,
            ncolor: 1,
            cf,
            ..Default::default()
        },
        drawn: PnVkbDrawn::default(),
        live,
        // SAFETY: zeros are a valid value.
        defaults: unsafe { std::mem::zeroed() },
        dynamic,
        bound: true,
        moved: false,
        alpha_test: false,
        frag: 0,
        fcomp: [0; 8],
        fout_mask: 0,
        uint_mask: 0,
        fout_types: 0,
        caps: 0,
        mesh: false,
        topology: 3,
        index_type: -1,
        eq_relax: false,
        origins: 0,
        claim: false,
        geometry: false,
        scissor: None,
        sampled: 0,
        scaled: false,
        scale: 1.0,
        followed: false,
        depth_loop: false,
        query_said: false,
        query_begins: false,
        queries: 0,
        filter: true,
        buffers,
    }
}

fn draws(sums: &mut Sums) -> Inputs {
    Sums::begin(2);
    // SAFETY: zeros are a valid value.
    let mut inputs = inputs(unsafe { std::mem::zeroed() }, Buffers::new());
    for i in 0..300_000 {
        for _ in 0..below(5) {
            inputs.change();
        }
        inputs.draw();
        inputs.put_draw();
        sums.check("draws", i);
    }
    inputs
}

/// Draws with vertices and indices, after `before`.
fn vertices(sums: &mut Sums, what: &str, vertex_dynamic: bool, before: Inputs) -> Inputs {
    Sums::begin(4 + u64::from(vertex_dynamic));
    let (mut dynamic, mut buffers) = (before.dynamic, before.buffers);
    dynamic.valid = 0;
    buffers.input.valid = 0;
    buffers.index.valid = 0;
    buffers = Buffers {
        on: true,
        flags: PN_VKB_DRAW_DIVISOR
            | PN_VKB_DRAW_INDEX_RANGE
            | PN_VKB_DRAW_VERTEX_KEEP
            | PN_VKB_DRAW_BUFFER_FILTER,
        shader: 0,
        pipe: 1,
        index_type: 0,
        index_addr: 0,
        index_u8: true,
        index_count: 3,
        indirect: false,
        ..buffers
    };
    buffers.set(PN_VKB_DRAW_VERTEX_DYNAMIC, vertex_dynamic);
    buffers.host.max_bindings = 32;
    (0..4).for_each(remap);
    buffers.shaders = [0xff, 0x7f, 0x3f, 0x1f].map(|mask| (mask, 0));
    let mut inputs = inputs(dynamic, buffers);
    inputs.index_type = 0;
    let counts = |inputs: &Inputs| {
        let v = &inputs.buffers.input;
        [v.description_kept, v.described, v.bound_kept, v.bound]
    };
    let was = counts(&inputs);
    for i in 0..100_000 {
        for _ in 0..below(4) {
            // (three of the changes are to what the command buffer holds and to the draw: they need the same number again)
            let at = SEED.get();
            let what = below(40);
            SEED.set(at);
            inputs.buffers.change(&mut inputs.state);
            match what {
                29 | 30 => {
                    inputs.dynamic.valid = 0;
                    inputs.buffers.input.valid = 0;
                    inputs.buffers.index.valid = 0;
                }
                39 => inputs.index_type = if inputs.index_type < 0 { 0 } else { -1 },
                _ => {}
            }
        }
        if below(6) == 0 {
            inputs.change();
        }
        let b = &mut inputs.buffers;
        let count = b.index_count;
        if b.index_type == 0 && !b.index_u8 && !b.indirect {
            b.index_count = 1 + (count & 0x3ff);
        }
        inputs.draw();
        inputs.buffers.index_count = count;
        if below(16) == 0 {
            let (at, n) = (below(3), below(4));
            let size = if n != 0 { 24 * u64::from(n) } else { !0 };
            inputs.buffers.bind_own(256 * u64::from(at), size, 1);
        }
        for (now, was) in counts(&inputs).into_iter().zip(was) {
            put((now - was) as u32);
        }
        sums.check(what, i);
    }
    inputs
}

// One test: the host is set once per process, and the stamps start with it.
#[test]
fn as_the_c_made_it() {
    let host = PnVkbDiagHost {
        log: Some(log),
        red: Some(red),
        red_repeat: Some(red_repeat),
        ..Default::default()
    };
    // SAFETY: callbacks of this file.
    unsafe { pn_vkb_diag_init(&host) };
    let mut sums = Sums {
        lines: include_str!("c_state/sums.txt").lines(),
    };
    records(&mut sums);
    let inputs = draws(&mut sums);
    let inputs = vertices(&mut sums, "vertex", true, inputs);
    vertices(&mut sums, "static", false, inputs);
}
