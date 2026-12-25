// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The conformance suite's checks that draw through the replay and read every texel back (`vka_conformance.c`). Each says what
//! it needs (`pn_vkb_conf_draws`): C makes the textures and the programs, `pn_vkb_conf_draw` records, submits and judges.
//!
//! - **`tex.layers`:** a colour table whose planes one draw fills, an instance each, as Pokémon Legends: Z-A does.
//! - **`tex.lone_rt`:** passes into one R11G11B10F, RGBA32F or RG8 image without a depth buffer. Arm's driver (Mali-G615, r44p1)
//!   at times leaves such a target empty, damaged or without a channel (`DM_VK_SCRATCH_DEPTH`).
//! - **`gfx.depth_equal`:** the same triangles from two vertex shaders, the second time where the depth is `EQUAL`. Arm's and
//!   Samsung's drivers fuse the multiplies and adds of two programs differently, and texels are left out
//!   (`DM_VK_PRECISE_POS`).

use super::conf_submit::{List, PnVkbConfHost};
use super::conformance::put_text;
use rt_ir::{
    OP_BIND_PROGRAM, OP_BIND_STATE, OP_CLEAR_COLOR, OP_CLEAR_DS, OP_COPY_T2B, OP_DRAW, OP_SCISSOR,
    OP_SET_RT, OP_VIEWPORTS, PBindProgram, PBindState, PClearColor, PClearDs, PCopyB2t, PDraw,
    PScissor, PSetRt, PViewports,
};
use rt_pso::module::library::{Entry, FS};
use std::ffi::{CStr, c_char};

/// The checks.
pub const PN_CONF_DRAW_LAYERS: u32 = 0;
pub const PN_CONF_DRAW_LONE: u32 = 1;
pub const PN_CONF_DRAW_EQUAL: u32 = 2;

/// A 2D or 3D texture of a check (`NVNtextureTarget`, `NVNformat`), `at` bytes into the check's memory; no format: none.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbConfTex {
    pub target: i32,
    pub format: i32,
    pub size: [i32; 3],
    pub at: u32,
}

/// What a check needs: its memory, its textures and, by their library keys, the vertex and the pixel shader of its programs
/// (0: none).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbConfDraws {
    pub bytes: u32,
    pub tex: [PnVkbConfTex; 3],
    pub shaders: [[u64; 2]; 2],
}

const LAYERS: i32 = 32;
const W: i32 = 512;
const H: i32 = 288;
const MIB: u32 = 1 << 20;
const TIMEOUT: u64 = 3_000_000_000;
const TURNS: i32 = 12;
const TRIANGLES: i32 = 400;
/// Of `NVNtextureTarget`, `NVNformat`, `NVNdrawPrimitive`, `NVNdepthFunc` and `p_bind_state`'s kinds.
const TARGET_2D: i32 = 1;
const TARGET_3D: i32 = 2;
const RG8: i32 = 0xd;
const RGBA8: i32 = 0x25;
const RGBA32F: i32 = 0x2e;
const DEPTH32F: i32 = 0x34;
const R11G11B10F: i32 = 0x3f;
const TRIANGLE_LIST: i32 = 4;
const LESS: u64 = 2;
const EQUAL: u64 = 3;
const STATE_DEPTH_STENCIL: i32 = 5;

const KEY: u64 = 0x5e1f_7e57_0000_0010;
/// The modules of the library and their stages (0: vertex); the key is `KEY` + 1 + its place.
const MODULES: [(&[u8], u8); 8] = [
    (include_bytes!("draw/layers.vert.spv"), 0),
    (include_bytes!("draw/layers.frag.spv"), FS),
    (include_bytes!("draw/lone.vert.spv"), 0),
    (include_bytes!("draw/lone.frag.spv"), FS),
    (include_bytes!("draw/equal.vert.spv"), 0),
    (include_bytes!("draw/depth.frag.spv"), FS),
    (include_bytes!("draw/equal_lit.vert.spv"), 0),
    (include_bytes!("draw/light.frag.spv"), FS),
];

const fn key(module: u64) -> u64 {
    KEY + 1 + module
}

/// The shader library of the checks (dmsh_abi_vk.h): `chains` are the build's two, 16 bytes each.
fn library(chains: [[u8; 16]; 2]) -> Vec<u8> {
    const HEAD: usize = 128;
    let entry = |(i, (_, stage)): (usize, &(&[u8], u8))| Entry {
        key: key(i as u64),
        stage: *stage,
        mod_count: 1,
        module: i as u32,
        fout_mask: u8::from(*stage != 0),
        ..Default::default()
    };
    let entries: Vec<Entry> = MODULES.iter().enumerate().map(entry).collect();
    let n = MODULES.len();
    let records = HEAD + size_of_val(&entries[..]);
    let blob = records + 16 * n;
    let size: usize = MODULES.iter().map(|m| m.0.len().next_multiple_of(16)).sum();
    let mut o = Vec::with_capacity(blob + size);
    let name = |s: &[u8]| {
        let mut field = [0; 16];
        field[..s.len()].copy_from_slice(s);
        field
    };
    let words = |o: &mut Vec<u8>, w: &[u32]| o.extend(w.iter().flat_map(|w| w.to_le_bytes()));
    o.extend_from_slice(b"MSVK");
    words(&mut o, &[1]);
    for field in [chains[0], chains[1], name(b"conform"), name(b"conform")] {
        o.extend(field);
    }
    words(
        &mut o,
        &[
            n as u32,
            HEAD as u32,
            0,
            records as u32,
            n as u32,
            records as u32,
        ],
    );
    o.extend((blob as u64).to_le_bytes());
    o.extend((size as u64).to_le_bytes());
    o.resize(HEAD, 0);
    for e in &entries {
        // SAFETY: integers without a gap between them.
        let bytes = unsafe { &*std::ptr::from_ref(e).cast::<[u8; size_of::<Entry>()]>() };
        o.extend_from_slice(bytes);
    }
    let mut at = 0;
    for (m, _) in MODULES {
        words(&mut o, &[at as u32, m.len() as u32, m.len() as u32, 0]);
        at += m.len().next_multiple_of(16);
    }
    for (m, _) in MODULES {
        o.extend_from_slice(m);
        o.resize(o.len().next_multiple_of(16), 0);
    }
    o
}

/// The library the checks draw with, for good; its length goes to `size`.
///
/// # Safety
/// `chain` and `vk_chain` are strings, `size` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_library(
    chain: *const c_char,
    vk_chain: *const c_char,
    size: *mut usize,
) -> *const u8 {
    // SAFETY: the caller's strings.
    let chains = unsafe { [chain, vk_chain].map(|s| CStr::from_ptr(s).to_bytes()) };
    let chains = chains.map(|s| std::array::from_fn(|i| s.get(i).copied().unwrap_or(0)));
    // words of 8 bytes: the reader's records are aligned
    let image = library(chains);
    let mut words = vec![0u64; image.len().div_ceil(8)];
    // SAFETY: as many bytes as there are, and the caller's place.
    unsafe {
        let to = words.as_mut_ptr().cast::<u8>();
        to.copy_from_nonoverlapping(image.as_ptr(), image.len());
        size.write(image.len());
    }
    words.leak().as_ptr().cast()
}

/// What the check `which` needs.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_draws(which: u32) -> PnVkbConfDraws {
    let image = |format, at| PnVkbConfTex {
        target: TARGET_2D,
        format,
        size: [W, H, 1],
        at,
    };
    match which {
        PN_CONF_DRAW_LAYERS => PnVkbConfDraws {
            bytes: 4 * MIB,
            tex: [
                PnVkbConfTex {
                    target: TARGET_3D,
                    format: RGBA8,
                    size: [LAYERS; 3],
                    at: 0,
                },
                PnVkbConfTex::default(),
                PnVkbConfTex::default(),
            ],
            shaders: [[key(0), key(1)], [0; 2]],
        },
        PN_CONF_DRAW_LONE => PnVkbConfDraws {
            bytes: 9 * MIB,
            tex: [
                image(R11G11B10F, 0),
                image(RGBA32F, MIB),
                image(RG8, 4 * MIB),
            ],
            shaders: [[key(2), key(3)], [0; 2]],
        },
        PN_CONF_DRAW_EQUAL => PnVkbConfDraws {
            bytes: 9 * MIB,
            tex: [
                image(RGBA8, 0),
                image(DEPTH32F, MIB),
                PnVkbConfTex::default(),
            ],
            shaders: [[key(4), key(5)], [key(6), key(7)]],
        },
        _ => PnVkbConfDraws::default(),
    }
}

/// Where a check reads its texels back to: behind its textures.
fn texels_at(which: u32) -> usize {
    MIB as usize * if which == PN_CONF_DRAW_LAYERS { 2 } else { 5 }
}

struct Draws<'a> {
    host: &'a PnVkbConfHost,
    tex: [u64; 3],
    prog: [u64; 2],
    texels: *mut u8,
}

impl Draws<'_> {
    /// A pass of the size into `colour`, with `depth` when it is not 0, and all of it to be drawn to.
    fn pass(&self, colour: u64, depth: u64, [w, h]: [i32; 2]) -> List {
        let target = PSetRt {
            n: 1,
            color: [colour, 0, 0, 0, 0, 0, 0, 0],
            cview: [[0; 8]; 8],
            has_cview: [0; 8],
            depth,
            dview: [0; 8],
            has_dview: 0,
        };
        let mut view = PViewports {
            first: 0,
            n: 1,
            v: [[0.0; 6]; 16],
        };
        view.v[0] = [0.0, 0.0, w as f32, h as f32, 0.0, 1.0];
        List::default()
            .put(OP_SET_RT, target)
            .put(OP_SCISSOR, PScissor { x: 0, y: 0, w, h })
            .put(OP_VIEWPORTS, view)
    }

    fn draw(&self, list: List, program: usize, count: i32, instances: i32, first: i32) -> List {
        let bind = PBindProgram {
            prog: self.prog[program],
            stages: 3,
        };
        let draw = PDraw {
            prim: TRIANGLE_LIST,
            first: 0,
            count,
            instances,
            base_instance: first,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        };
        list.put(OP_BIND_PROGRAM, bind).put(OP_DRAW, draw)
    }

    /// Replays `list` and reads the texture back behind it, without gaps between the rows.
    fn read(&self, list: List, tex: u64, size: [i32; 3], texel: usize) -> Result<&[u8], String> {
        let bytes = size.iter().map(|n| *n as usize).product::<usize>() * texel;
        // SAFETY: the read-back's room (`pn_vkb_conf_draws`); no list that writes it runs.
        unsafe { self.texels.write_bytes(0xa5, bytes) };
        let back = PCopyB2t {
            src: self.texels.addr() as u64,
            tex,
            view: [0; 8],
            has_view: 0,
            r: [0, 0, 0, size[0], size[1], size[2]],
            flags: 0,
        };
        let list = list.put(OP_COPY_T2B, back).end();
        if !self.host.wait(self.host.submit(0, &list), TIMEOUT) {
            std::mem::forget(list); // the replay may still read it
            return Err("timed out".into());
        }
        // SAFETY: as above, and the GPU is done with it.
        Ok(unsafe { std::slice::from_raw_parts(self.texels, bytes) })
    }

    fn layers(&self) -> Result<(bool, String), String> {
        let n = LAYERS as usize;
        let list = self.draw(self.pass(self.tex[0], 0, [LAYERS; 2]), 0, 3, LAYERS, 0);
        let texels = self.read(list, self.tex[0], [LAYERS; 3], 4)?;
        let right = |plane: usize, t: &[u8]| {
            let want = [8 * plane as i32 + 1, 255 - 8 * plane as i32, 128, 255];
            t.iter()
                .zip(want)
                .all(|(a, b)| (i32::from(*a) - b).abs() <= 1)
        };
        let planes = texels.chunks_exact(4 * n * n).enumerate();
        let wrong: Vec<usize> = planes
            .filter(|(i, p)| !p.chunks_exact(4).all(|t| right(*i, t)))
            .map(|p| p.0)
            .collect();
        let first = wrong.first().map_or(-1, |i| *i as i32);
        let said = format!("{} of {n} planes wrong, the first {first}", wrong.len());
        Ok((wrong.is_empty(), said))
    }

    fn lone(&self) -> Result<(bool, String), String> {
        let formats = [
            ("R11G11B10F", R11G11B10F, 4),
            ("RGBA32F", RGBA32F, 16),
            ("RG8", RG8, 2),
        ];
        let mut bad = [(0, 0); 3];
        for turn in 0..TURNS {
            for (i, (name, format, texel)) in formats.into_iter().enumerate() {
                let list = self.draw(self.pass(self.tex[i], 0, [W, H]), 0, 3, 1, turn);
                let texels = self
                    .read(list, self.tex[i], [W, H, 1], texel)
                    .map_err(|e| format!("{name}, pass {turn}: {e}"))?;
                let wrong = texels.chunks_exact(texel).enumerate().filter(|(at, t)| {
                    let x = (*at % W as usize) as i32;
                    !holds(format, sixteenths(x, turn), t)
                });
                let wrong = wrong.count();
                bad[i].0 += usize::from(wrong != 0);
                bad[i].1 = bad[i].1.max(wrong);
            }
        }
        let said: Vec<String> = formats
            .iter()
            .zip(bad)
            .map(|((name, ..), (passes, most))| {
                format!("{name}: {passes} of {TURNS} passes wrong (at most {most} texels)")
            })
            .collect();
        Ok((bad.iter().all(|b| b.0 == 0), said.join(", ")))
    }

    fn equal(&self) -> Result<(bool, String), String> {
        let clear = PClearColor {
            index: 0,
            mask: 0xf,
            rgba: [0.0; 4],
        };
        let far = PClearDs {
            depth: 1.0,
            depth_mask: 1,
            stencil: 0,
            stencil_mask: 0,
        };
        let (mut left, mut covered, mut passes) = (0, 0, 0);
        for turn in 0..TURNS {
            let [colour, depth, _] = self.tex;
            let mut list = self
                .pass(colour, depth, [W, H])
                .put(OP_CLEAR_COLOR, clear)
                .put(OP_CLEAR_DS, far);
            for (program, state) in [depth_state(LESS, true), depth_state(EQUAL, false)]
                .into_iter()
                .enumerate()
            {
                list = list.put(OP_BIND_STATE, state);
                list = self.draw(list, program, 3 * TRIANGLES, 1, turn);
            }
            let texels = self
                .read(list, colour, [W, H, 1], 4)
                .map_err(|e| format!("pass {turn}: {e}"))?;
            // black: nothing there; white: drawn twice; grey, the first program's: left out the second time
            let red = texels.chunks_exact(4).map(|t| t[0]);
            let here = red.clone().filter(|r| *r > 8 && *r < 247).count();
            covered += red.filter(|r| *r > 8).count();
            left += here;
            passes += usize::from(here != 0);
        }
        let all = (W * H * TURNS) as usize;
        let said = format!(
            "{left} of {covered} covered texels left out by EQUAL, in {passes} of {TURNS} passes"
        );
        if covered < all / 4 {
            return Err(format!("too little drawn to judge: {said}"));
        }
        Ok((left == 0, said))
    }
}

/// What `lone.frag` writes to column `x`, in sixteenths.
fn sixteenths(x: i32, turn: i32) -> [i32; 3] {
    [(x + turn) & 15, (x / 16 + 2 * turn) & 15, turn & 15]
}

/// Whether the texel of the format holds the colour.
fn holds(format: i32, colour: [i32; 3], texel: &[u8]) -> bool {
    let colour = colour.map(|k| k as f32 / 16.0);
    let word = |i: usize| u32::from_le_bytes(texel[4 * i..4 * i + 4].try_into().unwrap());
    match format {
        R11G11B10F => {
            // five bits of exponent and `m` of mantissa: a sixteenth fits
            let small = |v: f32, m: u32| match v.to_bits() {
                0 => 0,
                b => (((b >> 23) - 112) << m) | ((b >> (23 - m)) & ((1 << m) - 1)),
            };
            let [r, g, b] = colour;
            word(0) == small(r, 6) | small(g, 6) << 11 | small(b, 5) << 22
        }
        RGBA32F => (0..3).all(|i| f32::from_bits(word(i)) == colour[i]),
        _ => (0..2).all(|i| (f32::from(texel[i]) - colour[i] * 255.0).abs() <= 1.0),
    }
}

/// An `NVNdepthStencilState` with the depth test on and no stencil test.
fn depth_state(func: u64, write: bool) -> PBindState {
    const ALWAYS: u64 = 8;
    const KEEP: u64 = 1;
    let stencil = ALWAYS << 7 | ALWAYS << 11;
    let keep = [15, 19, 23, 27, 31, 35]
        .map(|at| KEEP << at)
        .iter()
        .sum::<u64>();
    let state = 1 | u64::from(write) << 1 | func << 2 | stencil | keep;
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&state.to_le_bytes());
    PBindState {
        kind: STATE_DEPTH_STENCIL,
        bytes,
    }
}

/// The check `which`: whether every texel is right; the text says what was wrong.
///
/// # Safety
/// `host`'s functions are the replay's; `tex` and `prog` have three and two addresses, those of the textures and the programs
/// `pn_vkb_conf_draws` asks for; `base` is its memory, a pool of the game's; `text` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_draw(
    which: u32,
    host: &PnVkbConfHost,
    tex: *const u64,
    prog: *const u64,
    base: *mut u8,
    text: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: the caller's addresses, and a place inside the memory.
    let draws = unsafe {
        Draws {
            host,
            tex: tex.cast::<[u64; 3]>().read(),
            prog: prog.cast::<[u64; 2]>().read(),
            texels: base.add(texels_at(which)),
        }
    };
    let (right, said) = match which {
        PN_CONF_DRAW_LAYERS => draws.layers(),
        PN_CONF_DRAW_LONE => draws.lone(),
        PN_CONF_DRAW_EQUAL => draws.equal(),
        _ => Err("no such check".into()),
    }
    .unwrap_or_else(|e| (false, e));
    // SAFETY: the caller's room.
    unsafe { put_text(&said, text, cap) };
    right
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::OP_END;
    use std::cell::Cell;
    use std::ptr::null;

    /// How the replay is wrong.
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        /// All instances go to the first plane.
        FirstPlane,
        /// A pass now and then leaves the target empty.
        Empty,
        /// The image keeps what the pass before drew.
        Stale,
        /// RG8 loses its second channel.
        NoGreen,
        /// `EQUAL` leaves out some texels.
        LeftOut,
        /// Nothing is drawn at all.
        Nothing,
        Hangs,
    }
    thread_local!(static FAULT: Cell<Fault> = const { Cell::new(Fault::None) });

    const TEX: [[u64; 3]; 3] = [[1, 0, 0], [2, 3, 4], [5, 6, 0]];

    /// Draws a list's last pass into the memory its copy names.
    unsafe extern "C" fn submit(_: u64, list: *const u8) -> u64 {
        let fault = FAULT.get();
        let (mut at, mut draws, mut turn) = (0, 0, 0);
        loop {
            // SAFETY: a list made by `List`: an op and its length, then the payload.
            let word = unsafe { list.add(at).cast::<u64>().read() };
            let payload = at + 8;
            at += (word >> 32) as usize;
            match word as u32 {
                OP_END => return 1,
                OP_DRAW => {
                    draws += 1;
                    // SAFETY: as above.
                    turn =
                        unsafe { list.add(payload).cast::<PDraw>().read_unaligned() }.base_instance;
                }
                OP_COPY_T2B => {
                    // SAFETY: as above.
                    let copy = unsafe { list.add(payload).cast::<PCopyB2t>().read_unaligned() };
                    // SAFETY: the check's read-back.
                    unsafe { paint(fault, copy, turn, draws) };
                }
                _ => (),
            }
        }
    }

    /// # Safety
    /// `copy.src` has room for the texture.
    unsafe fn paint(fault: Fault, copy: PCopyB2t, mut turn: i32, draws: i32) {
        let [w, h, d] = [copy.r[3], copy.r[4], copy.r[5]];
        let to = copy.src as *mut u8;
        if fault == Fault::Stale && turn == 7 {
            turn = 6;
        }
        for i in 0..w * h * d {
            let (x, y, z) = (i % w, i / w % h, i / (w * h));
            let c = sixteenths(x, turn).map(|k| k as f32 / 16.0);
            let empty = fault == Fault::Nothing || fault == Fault::Empty && turn == 3;
            let texel: Vec<u8> = match copy.tex {
                1 if fault == Fault::FirstPlane && z > 0 => vec![0; 4],
                1 => vec![8 * z as u8 + 1, 255 - 8 * z as u8, 128, 255],
                2 if empty => vec![0; 4],
                2 => {
                    // through integers: 1/16 is 2^-4, an exponent of 11
                    let small = |k: f32, m: u32| {
                        let k = (k * 16.0) as u32;
                        if k == 0 {
                            return 0;
                        }
                        let e = k.ilog2();
                        (11 + e) << m | (k - (1 << e)) << (m - e)
                    };
                    (small(c[0], 6) | small(c[1], 6) << 11 | small(c[2], 5) << 22)
                        .to_le_bytes()
                        .to_vec()
                }
                3 if empty => vec![0; 16],
                3 => [c[0], c[1], c[2], 1.0]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect(),
                4 if empty => vec![0; 2],
                4 => {
                    let green = if fault == Fault::NoGreen { 0.0 } else { c[1] };
                    [c[0], green].map(|v| (v * 255.0).round() as u8).to_vec()
                }
                _ if fault == Fault::Nothing || y > h / 2 => vec![0; 4],
                _ if fault == Fault::LeftOut && turn > 9 && x == 9 || draws < 2 => vec![64; 4],
                _ => vec![255; 4],
            };
            // SAFETY: the caller's room.
            unsafe {
                to.add(i as usize * texel.len())
                    .copy_from_nonoverlapping(texel.as_ptr(), texel.len());
            }
        }
    }

    unsafe extern "C" fn wait(_: u64, _: u64) -> bool {
        FAULT.get() != Fault::Hangs
    }
    unsafe extern "C" fn count() -> u64 {
        0
    }
    unsafe extern "C" fn signalled() {}

    fn run(which: u32, fault: Fault) -> (bool, String) {
        FAULT.set(fault);
        let mut pool = vec![0u64; pn_vkb_conf_draws(which).bytes as usize / 8];
        let host = PnVkbConfHost {
            submit,
            wait,
            queued: count,
            done: count,
            signalled,
            sched: null(),
            queues: [1, 2, 3],
        };
        let mut text = [0; 256];
        // SAFETY: the check's memory, and room for the text.
        let right = unsafe {
            pn_vkb_conf_draw(
                which,
                &host,
                TEX[which as usize].as_ptr(),
                [7, 8].as_ptr(),
                pool.as_mut_ptr().cast(),
                text.as_mut_ptr(),
                text.len(),
            )
        };
        // SAFETY: `put_text` ends it.
        let said = unsafe { CStr::from_ptr(text.as_ptr()) };
        (right, said.to_string_lossy().into_owned())
    }

    #[test]
    fn a_right_replay_passes_and_every_fault_is_told() {
        for which in [PN_CONF_DRAW_LAYERS, PN_CONF_DRAW_LONE, PN_CONF_DRAW_EQUAL] {
            let (right, said) = run(which, Fault::None);
            assert!(right, "{which}: {said}");
            assert!(!run(which, Fault::Hangs).0);
        }
        for (which, fault, says) in [
            (
                PN_CONF_DRAW_LAYERS,
                Fault::FirstPlane,
                "31 of 32 planes wrong, the first 1",
            ),
            (
                PN_CONF_DRAW_LONE,
                Fault::Empty,
                "R11G11B10F: 1 of 12 passes wrong",
            ),
            (
                PN_CONF_DRAW_LONE,
                Fault::Stale,
                "RGBA32F: 1 of 12 passes wrong (at most 147456",
            ),
            (PN_CONF_DRAW_LONE, Fault::NoGreen, "RG8: 12 of 12"),
            (PN_CONF_DRAW_EQUAL, Fault::LeftOut, "in 2 of 12 passes"),
            (PN_CONF_DRAW_EQUAL, Fault::Nothing, "too little drawn"),
        ] {
            let (right, said) = run(which, fault);
            assert!(!right && said.contains(says), "{which}: {said}");
        }
    }

    #[test]
    fn the_textures_and_the_read_back_have_room() {
        for which in [PN_CONF_DRAW_LAYERS, PN_CONF_DRAW_LONE, PN_CONF_DRAW_EQUAL] {
            let need = pn_vkb_conf_draws(which);
            let texel = |f| match f {
                RG8 => 2,
                RGBA32F => 16,
                _ => 4,
            };
            let used = need.tex.iter().filter(|t| t.format != 0);
            let mut spans: Vec<(usize, usize)> = used
                // block-linear storage: rows of blocks of up to 128 lines
                .map(|t| {
                    let lines = (t.size[1] as usize).next_multiple_of(128);
                    let bytes = t.size[0] as usize * lines * t.size[2] as usize * texel(t.format);
                    (t.at as usize, bytes)
                })
                .collect();
            let most = need
                .tex
                .iter()
                .map(|t| t.size.iter().map(|n| *n as usize).product::<usize>() * texel(t.format));
            spans.push((texels_at(which), most.max().unwrap()));
            spans.push((need.bytes as usize, 0));
            for pair in spans.windows(2) {
                assert!(pair[0].0 + pair[0].1 <= pair[1].0, "{which}: {spans:?}");
            }
        }
    }

    #[test]
    fn the_library_is_one_the_reader_takes() {
        let mut size = 0;
        // SAFETY: strings, and a place for the length.
        let at = unsafe { pn_vkb_conf_library(c"chain".as_ptr(), c"vk".as_ptr(), &mut size) };
        // SAFETY: that many bytes, kept for good.
        let image = unsafe { std::slice::from_raw_parts(at, size) };
        assert_eq!(
            (image.len(), &image[8..13], &image[24..26]),
            (size, &b"chain"[..], &b"vk"[..])
        );
        let word = |at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize;
        let n = MODULES.len();
        let records = 128 + n * size_of::<Entry>();
        assert_eq!(
            [word(72), word(76), word(84), word(88)],
            [n, 128, records, n]
        );
        for i in 0..n {
            assert_eq!(
                word(word(96) + word(records + 16 * i)),
                0x0723_0203,
                "module {i}"
            );
        }
    }
}
