// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A queue's state, the pipeline keys and the dynamic state against what the C of `vka_draw.c` made of the same inputs
//! before they moved here: `c_state/sums.txt`, made by `c_state/generate.py` from `c_state/inputs.c`, which this file
//! repeats word by word. The sums hold every field of the state and its stamps, the bytes of each key, which modules of the
//! pixel shader were asked for, each Vulkan call with its values and its place in the order, and each log line.

use rt_config::PnLiveControls;
use rt_gpu_hal::PnBackendDefaults;
use rt_ir::*;
use rt_vk_backend::diag::{PnVkbDiagHost, pn_vkb_diag_init};
use rt_vk_backend::dynamic::*;
use rt_vk_backend::facts::*;
use rt_vk_backend::key::{PnVkbKey, pn_vkb_key};
use rt_vk_backend::state::*;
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
    put(d.bind_gen);
    put_plain(&d.ubo_dirty);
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

unsafe extern "C" fn module(_: *mut c_void, variant: u8, uint: u32, sint: u32) -> bool {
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

    /// The aspect the replay gives for the query a draw begins (`vka_oqsys.h`).
    fn query(&self) -> u32 {
        let mode = self.live.oq_sysmem.load(Relaxed);
        let on = mode == 2 || (mode == 1 && self.defaults.oq_sysmem);
        if self.caps & PN_VKB_DRAW_FEEDBACK == 0 || self.query_said || !on || !self.query_begins {
            return 0;
        }
        let r = &self.pass;
        match r.cf[..r.ncolor as usize].iter().any(|format| *format != 0) {
            true => 1,
            false if r.df != 0 => 2,
            false => 0,
        }
    }

    fn draw(&mut self) {
        let discard = self.state.rast_discard != 0;
        let runs = self.bound && !discard;
        let scissor = self.scissor.filter(|_| !discard).map(|[x, y, w, h]| {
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
            (runs && self.alpha_test, PN_VKB_DRAW_ALPHA_TEST),
            (self.scaled, PN_VKB_DRAW_SCALED),
            (scissor.is_some(), PN_VKB_DRAW_SCISSOR),
            (self.geometry, PN_VKB_DRAW_GEOMETRY),
            (self.eq_relax, PN_VKB_DRAW_EQ_RELAX),
            (self.depth_loop, PN_VKB_DRAW_DEPTH_LOOP),
        ];
        let flags = flags.into_iter().filter(|(on, _)| *on);
        let mut shader = 0u8;
        let f = PnVkbFacts {
            state: &*self.state,
            pass: &self.pass,
            live: &self.live,
            flags: flags.fold(self.caps | self.origins, |flags, (_, flag)| flags | flag),
            topology: self.topology,
            frag: if self.bound { self.frag } else { 0 },
            fcomp: self.fcomp,
            shader: if runs {
                (&raw mut shader).cast()
            } else {
                std::ptr::null_mut()
            },
            fout_mask: self.fout_mask,
            uint_mask: self.uint_mask,
            fout_types: self.fout_types,
            module: Some(module),
            defaults: &self.defaults,
            drawn: if self.followed {
                &mut self.drawn
            } else {
                std::ptr::null_mut()
            },
            scissor: scissor.unwrap_or_default(),
            scale: self.scale,
            index_type: if self.mesh { -1 } else { self.index_type },
            sampled: self.sampled,
            query: self.query(),
        };
        let mut k = PnVkbKey::default();
        // SAFETY: valid pointers.
        let m = unsafe {
            pn_vkb_key(&mut k, &f);
            put_plain(&k);
            pn_vkb_dyn_draw(&mut self.dynamic, &f)
        };
        self.calls(m);
        if m & PN_VKB_DYN_NOTHING != 0 {
            let [x, y, w, h] = self.scissor.unwrap();
            let nothing = NOTHING.replace(NOTHING.get() + 1);
            let line = format!(
                "rt log draw {nothing}: fragment {:016x} not drawn: empty scissor {x},{y} {w}x{h}",
                f.frag
            );
            say(b'L', line.as_bytes());
        } else {
            self.depth_loop |= m & PN_VKB_DYN_DEPTH_LOOP != 0;
            if f.query != 0 {
                self.query_said = true;
                self.queries += 1;
            }
        }
        put_plain(&self.drawn);
        put(self.depth_loop.into());
        put(self.query_said.into());
        put(self.queries);
        put(self.dynamic.valid as u32);
    }

    /// The Vulkan calls the replay makes of `m`: each call's number and its arguments.
    fn calls(&self, m: u32) {
        let d = &self.dynamic;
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
}

thread_local! {
    /// The draws an empty scissor ended.
    static NOTHING: Cell<u32> = const { Cell::new(0) };
}

fn draws(sums: &mut Sums) {
    Sums::begin(2);
    let live = PnLiveControls::default();
    live.blend_copy.store(true, Relaxed);
    live.oq_sysmem.store(0, Relaxed);
    let mut cf = [0; 8];
    cf[0] = COLOR_FORMAT;
    // SAFETY: zeros are a valid value of both.
    let (defaults, dynamic) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    let mut inputs = Inputs {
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
        defaults,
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
    };
    for i in 0..300_000 {
        for _ in 0..below(5) {
            inputs.change();
        }
        inputs.draw();
        sums.check("draws", i);
    }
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
    draws(&mut sums);
}
