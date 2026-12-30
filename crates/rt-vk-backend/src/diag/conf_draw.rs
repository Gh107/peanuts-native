// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The conformance suite's checks that draw through the replay and read every texel back (`diag/host/conformance.rs`). Each says what
//! it needs (`pn_vkb_conf_draws`): C makes the textures and the programs, `pn_vkb_conf_draw` records, submits and judges.
//!
//! - **`tex.layers`:** a colour table whose planes one draw fills, an instance each, as Pokémon Legends: Z-A does.
//! - **`tex.lone_rt`:** passes into one R11G11B10F, RGBA32F or RG8 image without a depth buffer. Arm's driver (Mali-G615, r44p1)
//!   at times leaves such a target empty, damaged or without a channel (`DM_VK_SCRATCH_DEPTH`).
//! - **`gfx.depth_equal`:** the same triangles from two vertex shaders, the second time where the depth is `EQUAL`. Arm's and
//!   Samsung's drivers fuse the multiplies and adds of two programs differently, and texels are left out
//!   (`DM_VK_PRECISE_POS`).
//! - **`pipe.bake_once`:** a BC3 target drawn once through its RGBA32UI shadow and read in a later submission. A game keeps
//!   what it drew; with asynchronous pipelines a missing pipeline must not skip that draw (its first lookup is cold).
//!   The check forces two background pipeline threads for its own duration (`workers::force_async`).
//! - **`tex.bc5_keep`:** a BC5 texture the GPU copied into, on a device that holds it as ASTC, then a copy ASTC cannot take
//!   (EA SPORTS FC 27's normal maps): both channels of what was copied before are still there.

use super::conf_submit::{List, PnVkbConfHost};
use super::conformance::put_text;
use crate::pipeline::make::PnVkbPipelineCounts;
use crate::pipeline::{make, prewarm, workers};
use crate::texture::unmixed;
use rt_ir::objects::PnNvnTextureView;
use rt_ir::{
    OP_BIND_PROGRAM, OP_BIND_STATE, OP_CLEAR_COLOR, OP_CLEAR_DS, OP_COPY_T2B, OP_COPY_T2T, OP_DRAW,
    OP_SCISSOR, OP_SET_RT, OP_VIEWPORTS, PBindProgram, PBindState, PClearColor, PClearDs, PCopyB2t,
    PCopyT2t, PDraw, PScissor, PSetRt, PViewports,
};
use rt_pso::module::library::{Bind, Entry, FS};
use rt_texture::format::{PnFormatPlan, PnTexDecode};
use rt_texture::layout::{flag, target};
use std::ffi::{CStr, c_char};
use std::sync::atomic::{AtomicI32, Ordering};

/// The checks.
pub const PN_CONF_DRAW_LAYERS: u32 = 0;
pub const PN_CONF_DRAW_LONE: u32 = 1;
pub const PN_CONF_DRAW_EQUAL: u32 = 2;
pub const PN_CONF_DRAW_BAKE: u32 = 3;
pub const PN_CONF_DRAW_KEEP: u32 = 4;

/// A 2D or 3D texture of a check (`NVNtextureTarget`, `NVNformat`, `NVNtextureFlags`), `at` bytes into the check's memory; no format: none.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbConfTex {
    pub target: i32,
    pub format: i32,
    pub flags: i32,
    pub levels: i32,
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
const RGBA32UI: i32 = 0x2f;
const DEPTH32F: i32 = 0x34;
const R11G11B10F: i32 = 0x3f;
const BC3: i32 = 0x44;
const BC5: i32 = 0x4b;
const TRIANGLE_LIST: i32 = 4;
const LESS: u64 = 2;
const EQUAL: u64 = 3;
const STATE_DEPTH_STENCIL: i32 = 5;
// (A 256x256 BC3 target's shadow is 64x64, which the async pipeline path makes on the frame path as a
// small target; 512x512 is 128x128 blocks, past that exception.)
const BAKE_W: i32 = 512;
const BAKE_H: i32 = 512;
/// The BC5 texture is square, as large as FC 27's; every block has one colour, its G as far from its R as this.
const KEEP_SIZE: i32 = 256;
const KEEP_LEVELS: i32 = 4;
const KEEP_LAYERS: i32 = 2;
const KEEP_APART: u8 = 0x80;
/// Into a MiB: at an address where an uncompressed image of an earlier check lives on, the texture would not become ASTC.
const KEEP_AT: u32 = MIB / 2;
/// How far ASTC may be from BC5.
const KEEP_NEAR: u8 = 4;
const BAKE_BLOCKS_W: i32 = BAKE_W / 4;
const BAKE_BLOCKS: i32 = (BAKE_W / 4) * (BAKE_H / 4);
const _: () = assert!(BAKE_W / 4 > rt_pso::pso_atlas::PN_PSO_SYNC_SMALL_PX as i32);

const KEY: u64 = 0x5e1f_7e57_0000_0010;
/// Whether the last `pipe.bake_once` lookup missed while asynchronous pipelines were on: 1 missed, 0 did not,
/// -1 not measured.
static COLD_MISS: AtomicI32 = AtomicI32::new(-1);
/// The modules of the library and their stages (0: vertex); the key is `KEY` + 1 + its place.
const MODULES: [(&[u8], u8, u16); 10] = [
    (include_bytes!("draw/layers.vert.spv"), 0, 0),
    (include_bytes!("draw/layers.frag.spv"), FS, 0),
    (include_bytes!("draw/lone.vert.spv"), 0, 0),
    (include_bytes!("draw/lone.frag.spv"), FS, 0),
    (include_bytes!("draw/equal.vert.spv"), 0, 0),
    (include_bytes!("draw/depth.frag.spv"), FS, 0),
    (include_bytes!("draw/equal_lit.vert.spv"), 0, 0),
    (include_bytes!("draw/light.frag.spv"), FS, 0),
    (include_bytes!("draw/bake.vert.spv"), 0, 0),
    (include_bytes!("draw/bake.frag.spv"), FS, 2), // DMSH_VK_TYPE_UINT
];

const fn key(module: u64) -> u64 {
    KEY + 1 + module
}

fn pipeline_counts() -> PnVkbPipelineCounts {
    let mut all = *make::STATS.lock();
    workers::count(&mut all);
    all
}

/// Whether the last `pipe.bake_once` lookup missed its pipeline while asynchronous pipelines were on:
/// 1 missed, 0 did not, -1 not measured.
pub fn pn_vkb_conf_cold_miss() -> i32 {
    COLD_MISS.load(Ordering::Relaxed)
}

/// 0 pass, 1 fail, 2 skip: a wrong read-back is a failure with or without the precondition; a right one without the
/// first-lookup miss proves nothing.
pub fn bake_status(bad: bool, cold_miss: bool) -> u32 {
    if bad {
        1
    } else if !cold_miss {
        2
    } else {
        0
    }
}

/// Why `pipe.bake_once` is not judged where BC3 is not stored as blocks, `None` where it is.
///
/// A device that cannot sample BCn (or `DM_VK_FORCE_BCN_FALLBACK`) holds a BC3 texture as decoded texels (CPU decode or ASTC). A
/// draw into it through the RGBA32UI shadow is decoded into those texels (`bcrt_flush`), but a texture-to-buffer copy cannot give
/// the blocks back (BC3 is lossy: there is no encoder), so the engine refuses it and the check would read its own fill.
pub fn bake_skip_reason(decode: PnTexDecode) -> Option<&'static str> {
    (decode != PnTexDecode::Native).then_some(
        "BC3 is software-decoded on this device: the image holds decoded texels, a texture-to-buffer copy cannot return the blocks the draw wrote",
    )
}

/// How the device stores a BCn format, `None` before the replay is up.
fn decode_of(format: i32) -> Option<PnTexDecode> {
    let mut plan = PnFormatPlan::default();
    // SAFETY: `plan` is writable.
    let known = unsafe { crate::texture::pn_vkb_tex_format(format, &mut plan) } != 0;
    known.then_some(plan.decode)
}

/// A shader library (dmsh_abi_vk.h): `chains` are the build's two, 16 bytes each, `name` is its game and its inputs. `data` lies
/// behind the modules, [`behind`] them.
pub(super) fn image(
    chains: [[u8; 16]; 2],
    name: &[u8],
    entries: &[Entry],
    binds: &[Bind],
    modules: &[&[u8]],
    data: &[u8],
) -> Vec<u8> {
    const HEAD: usize = 128;
    let bindings = HEAD + size_of_val(entries);
    let records = bindings + size_of_val(binds);
    let blob = (records + 16 * modules.len()).next_multiple_of(16);
    let size = behind(modules) + data.len();
    let mut o = Vec::with_capacity(blob + size);
    let mut field = [0; 16];
    field[..name.len()].copy_from_slice(name);
    let words = |o: &mut Vec<u8>, w: &[u32]| o.extend(w.iter().flat_map(|w| w.to_le_bytes()));
    o.extend_from_slice(b"MSVK");
    words(&mut o, &[1]);
    for field in [chains[0], chains[1], field, field] {
        o.extend(field);
    }
    words(
        &mut o,
        &[
            entries.len() as u32,
            HEAD as u32,
            binds.len() as u32,
            bindings as u32,
            modules.len() as u32,
            records as u32,
        ],
    );
    o.extend((blob as u64).to_le_bytes());
    o.extend((size as u64).to_le_bytes());
    o.resize(HEAD, 0);
    // SAFETY: integers without a gap between them.
    unsafe {
        let raw = |p: *const u8, n| std::slice::from_raw_parts(p, n);
        o.extend_from_slice(raw(entries.as_ptr().cast(), size_of_val(entries)));
        o.extend_from_slice(raw(binds.as_ptr().cast(), size_of_val(binds)));
    }
    let mut at = 0;
    for m in modules {
        words(&mut o, &[at as u32, m.len() as u32, m.len() as u32, 0]);
        at += m.len().next_multiple_of(16);
    }
    o.resize(blob, 0);
    for m in modules {
        o.extend_from_slice(m);
        o.resize(o.len().next_multiple_of(16), 0);
    }
    o.extend_from_slice(data);
    o
}

/// Where the data behind these modules lies in an [`image`]'s blob.
pub(super) fn behind(modules: &[&[u8]]) -> usize {
    modules.iter().map(|m| m.len().next_multiple_of(16)).sum()
}

/// The shader library of the checks.
fn library(chains: [[u8; 16]; 2]) -> Vec<u8> {
    let entry = |(i, (_, stage, fout_types)): (usize, &(&[u8], u8, u16))| Entry {
        key: key(i as u64),
        stage: *stage,
        mod_count: 1,
        module: i as u32,
        fout_types: *fout_types,
        fout_mask: u8::from(*stage != 0),
        ..Default::default()
    };
    let entries: Vec<Entry> = MODULES.iter().enumerate().map(entry).collect();
    image(
        chains,
        b"conform",
        &entries,
        &[],
        &MODULES.map(|m| m.0),
        &[],
    )
}

/// The library the checks draw with, for good; its length goes to `size`.
///
/// # Safety
/// `chain` and `vk_chain` are strings, `size` is writable.
pub unsafe fn pn_vkb_conf_library(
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
pub fn pn_vkb_conf_draws(which: u32) -> PnVkbConfDraws {
    let image = |format, at| PnVkbConfTex {
        target: TARGET_2D,
        format,
        flags: flag::COMPRESSIBLE,
        levels: 1,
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
                    flags: flag::COMPRESSIBLE,
                    levels: 1,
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
        PN_CONF_DRAW_BAKE => PnVkbConfDraws {
            bytes: 4 * MIB,
            tex: [
                PnVkbConfTex {
                    target: TARGET_2D,
                    format: BC3,
                    flags: flag::COMPRESSIBLE,
                    levels: 1,
                    size: [BAKE_W, BAKE_H, 1],
                    at: 0,
                },
                PnVkbConfTex::default(),
                PnVkbConfTex::default(),
            ],
            shaders: [[key(8), key(9)], [0; 2]],
        },
        PN_CONF_DRAW_KEEP => {
            // (a compressible texture would be taken for one the GPU fills, and start with zeros)
            let blocks = |at| PnVkbConfTex {
                target: target::D2_ARRAY,
                flags: 0,
                levels: KEEP_LEVELS,
                size: [KEEP_SIZE, KEEP_SIZE, KEEP_LAYERS],
                ..image(BC5, at)
            };
            let seen = PnVkbConfTex {
                size: [KEEP_SIZE, KEEP_SIZE, 1],
                ..image(RG8, 2 * MIB)
            };
            PnVkbConfDraws {
                bytes: 4 * MIB,
                tex: [blocks(KEEP_AT), blocks(MIB + KEEP_AT), seen],
                shaders: [[0; 2]; 2],
            }
        }
        _ => PnVkbConfDraws::default(),
    }
}

/// Where a check reads its texels back to: behind its textures.
fn texels_at(which: u32) -> usize {
    MIB as usize
        * match which {
            PN_CONF_DRAW_LAYERS | PN_CONF_DRAW_BAKE => 2,
            PN_CONF_DRAW_KEEP => 3,
            _ => 5,
        }
}

struct Draws<'a> {
    host: &'a PnVkbConfHost,
    tex: [u64; 3],
    prog: [u64; 2],
    base: *mut u8,
    texels: *mut u8,
}

/// A texture, a level and a layer of it.
type Part = (u64, i32, i32);

/// The levels and layers of the BC5 textures, and a level's size.
fn keep_parts() -> impl Iterator<Item = (i32, i32, i32)> {
    (0..KEEP_LEVELS).flat_map(|l| (0..KEEP_LAYERS).map(move |z| (l, z, KEEP_SIZE >> l)))
}

/// The same `[x, y, w, h]` of one texture into the other.
fn copied(list: List, from: Part, to: Part, [x, y, w, h]: [i32; 4]) -> List {
    let view = |(_, level, _): Part| {
        // `PnNvnTextureView`: the level is set, and it is one
        let set = u16::from(PnNvnTextureView::LEVELS);
        [set, level as u16 | 1 << 8, 0, 0, 0, 0, 0, 0]
    };
    let place = |(_, _, layer): Part| [x, y, layer, w, h, 1];
    let copy = PCopyT2t {
        src: from.0,
        dst: to.0,
        sv: view(from),
        dv: view(to),
        has_sv: 1,
        has_dv: 1,
        sr: place(from),
        dr: place(to),
        flags: 0,
    };
    list.put(OP_COPY_T2T, copy)
}

/// The BC5 block `i` of a storage: one colour.
fn plain_block(i: usize) -> [u8; 16] {
    let r = (i * 37) as u8;
    let mut block = [0; 16];
    block[..2].fill(r);
    block[8..10].fill(r ^ KEEP_APART);
    block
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

    /// All levels and layers of a BC5 texture through the third one, behind `list`.
    fn seen(&self, mut list: List, tex: u64) -> Result<Vec<u8>, String> {
        let mut all = Vec::new();
        for (level, layer, size) in keep_parts() {
            let whole = [0, 0, size, size];
            list = copied(list, (tex, level, layer), (self.tex[2], 0, 0), whole);
            all.extend_from_slice(self.read(list, self.tex[2], [size, size, 1], 2)?);
            list = List::default();
        }
        Ok(all)
    }

    /// The first texture's blocks into the second in two halves (a copy of a whole level goes into the storage as well), a copy
    /// of 2x2 texels, for which both stop being ASTC, and both read.
    fn keep(&self) -> Result<(bool, String), String> {
        let [from, to, _] = self.tex;
        for i in 0..KEEP_AT as usize / 16 {
            let block = plain_block(i);
            // SAFETY: the first texture's memory (`pn_vkb_conf_draws`); no list was submitted yet.
            unsafe {
                self.base
                    .add(KEEP_AT as usize + 16 * i)
                    .copy_from(block.as_ptr(), 16)
            };
        }
        let mut list = List::default();
        for (level, layer, size) in keep_parts() {
            for x in [0, size / 2] {
                let half = [x, 0, size / 2, size];
                list = copied(list, (from, level, layer), (to, level, layer), half);
            }
        }
        let list = list.end();
        if !self.host.wait(self.host.submit(0, &list), TIMEOUT) {
            std::mem::forget(list); // the replay may still read it
            return Err("the copies of blocks timed out".into());
        }
        let before = unmixed();
        let small = copied(List::default(), (from, 0, 0), (to, 0, 0), [0, 0, 2, 2]);
        let got = self.seen(small, to)?;
        let ran = unmixed() != before;
        // the first one is the CPU's: its texels are decoded from the storage
        let want = self.seen(List::default(), from)?;
        let odd = |t: &[u8]| t[1] != t[0] ^ KEEP_APART;
        if let Some(at) = want.chunks_exact(2).position(odd) {
            return Err(format!(
                "the texture it is compared with is not decoded right: texel {at} is {:?}",
                &want[2 * at..2 * at + 2]
            ));
        }
        let near =
            |a: &[u8], b: &[u8], channel: usize| a[channel].abs_diff(b[channel]) <= KEEP_NEAR;
        let both = || got.chunks_exact(2).zip(want.chunks_exact(2));
        let wrong = [0, 1].map(|channel| both().filter(|(a, b)| !near(a, b, channel)).count());
        let mut said = format!("{} texels wrong in R, {} in G", wrong[0], wrong[1]);
        if let Some(at) = both().position(|(a, b)| !near(a, b, 0) || !near(a, b, 1)) {
            let [a, b] = [&got, &want].map(|t| &t[2 * at..2 * at + 2]);
            said += &format!("; the first, {at}, is {a:?} and not {b:?}");
        }
        if !ran {
            said += "; no ASTC image was replaced";
        }
        Ok((wrong == [0; 2], said))
    }

    /// One BC3 512x512 target drawn once through its 128x128 RGBA32UI shadow, then read in a later submission.
    fn bake(&self) -> Result<(bool, String), String> {
        let forced = match make::host() {
            Some(host) => workers::force_async(host, 2),
            // (the first pipeline lookup opens the host: the scope waits for it)
            None => workers::force_async_pending(2),
        };
        let before = pipeline_counts();
        let (w, h) = (BAKE_W / 4, BAKE_H / 4);
        let mut view = [0u16; 8];
        view[0] = 1 << 2; // set_format
        view[2] = RGBA32UI as u16;
        let target = PSetRt {
            n: 1,
            color: [self.tex[0], 0, 0, 0, 0, 0, 0, 0],
            cview: [view; 8],
            has_cview: [1, 0, 0, 0, 0, 0, 0, 0],
            depth: 0,
            dview: [0; 8],
            has_dview: 0,
        };
        let mut vp = PViewports {
            first: 0,
            n: 1,
            v: [[0.0; 6]; 16],
        };
        vp.v[0] = [0.0, 0.0, w as f32, h as f32, 0.0, 1.0];
        let list = List::default()
            .put(OP_SET_RT, target)
            .put(OP_SCISSOR, PScissor { x: 0, y: 0, w, h })
            .put(OP_VIEWPORTS, vp);
        let list = self.draw(list, 0, 3, 1, 0).end();
        let fence = self.host.submit(0, &list);
        if !self.host.wait(fence, TIMEOUT) {
            std::mem::forget(list);
            return Err("timed out".into());
        }
        let after = pipeline_counts();
        let skipped = after.skipped.saturating_sub(before.skipped);
        let cold = make::host().is_some_and(|host| workers::threads(host) > 0)
            && (after.skipped > before.skipped
                || after.kept_ns > before.kept_ns
                || after.cache_misses > before.cache_misses);
        COLD_MISS.store(i32::from(cold), Ordering::Relaxed);
        let started = std::time::Instant::now();
        while (workers::pn_vkb_missing() != 0 || prewarm::pn_vkb_ahead_running())
            && started.elapsed() < std::time::Duration::from_secs(10)
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if workers::pn_vkb_missing() != 0 || prewarm::pn_vkb_ahead_running() {
            return Err("background pipeline compiles did not drain in 10 s".into());
        }
        drop(forced);
        let bytes = BAKE_BLOCKS as usize * 16;
        // SAFETY: the read-back's room (`pn_vkb_conf_draws`); no list that writes it runs.
        unsafe { self.texels.write_bytes(0xa5, bytes) };
        let back = PCopyB2t {
            src: self.texels.addr() as u64,
            tex: self.tex[0],
            view: [0; 8],
            has_view: 0,
            r: [0, 0, 0, BAKE_W, BAKE_H, 1],
            flags: 0,
        };
        let list = List::default().put(OP_COPY_T2B, back).end();
        if !self.host.wait(self.host.submit(0, &list), TIMEOUT) {
            std::mem::forget(list);
            return Err("read-back timed out".into());
        }
        // SAFETY: as above, and the GPU is done with it.
        let texels = unsafe { std::slice::from_raw_parts(self.texels, bytes) };
        let total = BAKE_BLOCKS as usize;
        let (mut wrong, mut written) = (0usize, 0usize);
        for (i, block) in texels.chunks_exact(16).enumerate() {
            let (x, y) = (
                (i % BAKE_BLOCKS_W as usize) as u32,
                (i / BAKE_BLOCKS_W as usize) as u32,
            );
            let got: [u32; 4] = std::array::from_fn(|k| {
                u32::from_le_bytes(block[4 * k..4 * k + 4].try_into().unwrap())
            });
            if got != [x, y, 0xB10C_0000 | (x ^ y), 0xFFFF_FFFF] {
                wrong += 1;
            }
            if got != [0; 4] {
                written += 1;
            }
        }
        let said = if wrong == 0 {
            format!("0 of {total} blocks wrong")
        } else if written == 0 {
            if skipped > 0 {
                format!(
                    "the draw was skipped (pipeline not ready), 0 of {total} blocks written; skipped draws +{skipped}"
                )
            } else {
                format!("0 of {total} blocks written")
            }
        } else {
            format!("{wrong} of {total} blocks wrong, {written} of {total} blocks written")
        };
        Ok((wrong == 0 && written == total, said))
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

/// The check `which`: 0 pass, 1 fail, 2 skip; `bad_count` is 0 or 1; the text says what was wrong.
///
/// # Safety
/// `host`'s functions are the replay's; `tex` and `prog` have three and two addresses, those of the textures and the programs
/// `pn_vkb_conf_draws` asks for; `base` is its memory, a pool of the game's; `text` has room for `cap` bytes;
/// `bad_count` is writable.
#[allow(clippy::too_many_arguments)]
pub unsafe fn pn_vkb_conf_draw(
    which: u32,
    made: bool,
    bad_count: *mut i32,
    host: &PnVkbConfHost,
    tex: *const u64,
    prog: *const u64,
    base: *mut u8,
    text: *mut c_char,
    cap: usize,
) -> u32 {
    if which == PN_CONF_DRAW_BAKE {
        COLD_MISS.store(-1, Ordering::Relaxed);
    }
    if !made {
        // SAFETY: the caller's room.
        unsafe {
            bad_count.write(1);
            put_text("no shader or no pool", text, cap);
        }
        return 1;
    }
    if which == PN_CONF_DRAW_BAKE
        && let Some(why) = decode_of(BC3).and_then(bake_skip_reason)
    {
        // SAFETY: the caller's room.
        unsafe {
            bad_count.write(0);
            put_text(why, text, cap);
        }
        return 2;
    }
    if which == PN_CONF_DRAW_KEEP && decode_of(BC5) == Some(PnTexDecode::Native) {
        // SAFETY: the caller's room.
        unsafe {
            bad_count.write(0);
            put_text(
                "BC5 is sampled as it is on this device: never held as ASTC",
                text,
                cap,
            );
        }
        return 2;
    }
    let before = unmixed();
    // SAFETY: the caller's addresses, and a place inside the memory.
    let draws = unsafe {
        Draws {
            host,
            tex: tex.cast::<[u64; 3]>().read(),
            prog: prog.cast::<[u64; 2]>().read(),
            base,
            texels: base.add(texels_at(which)),
        }
    };
    let (right, said) = match which {
        PN_CONF_DRAW_LAYERS => draws.layers(),
        PN_CONF_DRAW_LONE => draws.lone(),
        PN_CONF_DRAW_EQUAL => draws.equal(),
        PN_CONF_DRAW_KEEP => draws.keep(),
        PN_CONF_DRAW_BAKE => draws.bake().map(|(right, said)| {
            if right && COLD_MISS.load(Ordering::Relaxed) == 0 {
                (
                    right,
                    "cold_miss=0: the first lookup did not miss on the asynchronous pipeline path"
                        .into(),
                )
            } else {
                (right, said)
            }
        }),
        _ => Err("no such check".into()),
    }
    .unwrap_or_else(|e| (false, e));
    let bad = !right;
    // SAFETY: the caller's room.
    unsafe {
        bad_count.write(i32::from(bad));
        put_text(&said, text, cap);
    }
    match which {
        PN_CONF_DRAW_BAKE => bake_status(bad, COLD_MISS.load(Ordering::Relaxed) == 1),
        // right without the pass it is about: nothing shown
        PN_CONF_DRAW_KEEP if !bad && unmixed() == before => 2,
        _ => u32::from(bad),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::make::PnVkbPipelineHost;
    use rt_config::PnEngineConfig;
    use rt_ir::OP_END;
    use std::cell::Cell;
    use std::ptr::null;
    use std::sync::{LazyLock, Once};

    // Whether the stub submit records a cold pipeline lookup.
    thread_local!(static COLD_LOOKUP: Cell<bool> = const { Cell::new(false) });

    static TEST_CFG: LazyLock<PnEngineConfig> = LazyLock::new(|| {
        let mut cfg = rt_config::pn_engine_config_default();
        cfg.pso.pso_async = 0;
        cfg
    });

    unsafe extern "C" fn test_cfg() -> *const PnEngineConfig {
        &*TEST_CFG
    }

    /// Opens a pipeline host with the configured asynchronous thread count at 0, so only the check's own scope can
    /// turn asynchronous pipelines on.
    fn open_test_pipeline_host() {
        static OPEN: Once = Once::new();
        OPEN.call_once(|| {
            let mut c: PnVkbPipelineHost = unsafe { std::mem::zeroed() };
            c.cfg = Some(test_cfg);
            // SAFETY: the host copies `c`; `TEST_CFG` lives for the process.
            unsafe { crate::pipeline::make::pn_vkb_pipelines_open(&c) };
        });
    }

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
        /// RG8 loses its second channel; what was copied into the BC5 texture does.
        NoGreen,
        /// The BC5 texture was never ASTC.
        NeverAstc,
        /// `EQUAL` leaves out some texels.
        LeftOut,
        /// Nothing is drawn at all.
        Nothing,
        /// The draw is dropped, as with a pipeline not ready on the asynchronous path.
        Skipped,
        Hangs,
    }
    thread_local!(static FAULT: Cell<Fault> = const { Cell::new(Fault::None) });
    thread_local!(static DRAWN: Cell<bool> = const { Cell::new(false) });
    // The source of the last copy between textures.
    thread_local!(static COPIED: Cell<u64> = const { Cell::new(0) });

    const TEX: [[u64; 3]; 5] = [[1, 0, 0], [2, 3, 4], [5, 6, 0], [7, 0, 0], [8, 9, 10]];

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
                    if COLD_LOOKUP.get() && make::host().is_some_and(|h| workers::threads(h) > 0) {
                        make::STATS.lock().cache_misses += 1;
                    }
                    if fault != Fault::Skipped {
                        draws += 1;
                        DRAWN.set(true);
                    }
                    // SAFETY: as above.
                    turn =
                        unsafe { list.add(payload).cast::<PDraw>().read_unaligned() }.base_instance;
                }
                OP_COPY_T2T => {
                    // SAFETY: as above.
                    let copy = unsafe { list.add(payload).cast::<PCopyT2t>().read_unaligned() };
                    if copy.sr[3] == 2 && fault != Fault::NeverAstc {
                        crate::texture::UNMIXED.fetch_add(1, Ordering::Relaxed);
                    }
                    COPIED.set(copy.src);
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
        let to = copy.src as *mut u8;
        if copy.tex == 7 {
            for i in 0..BAKE_BLOCKS as usize {
                let (x, y) = (
                    (i % BAKE_BLOCKS_W as usize) as u32,
                    (i / BAKE_BLOCKS_W as usize) as u32,
                );
                let words = if DRAWN.get() {
                    [x, y, 0xB10C_0000 | (x ^ y), 0xFFFF_FFFF]
                } else {
                    [0; 4]
                };
                let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
                // SAFETY: the caller's room.
                unsafe {
                    to.add(i * 16)
                        .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                }
            }
            return;
        }
        let [w, h, d] = [copy.r[3], copy.r[4], copy.r[5]];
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
                10 => {
                    let block = plain_block((x / 4 + y / 4 * (w / 4)) as usize);
                    let kept = COPIED.get() == 8 || fault != Fault::NoGreen;
                    vec![block[0], block[if kept { 8 } else { 0 }]]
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

    fn run_with_made(which: u32, fault: Fault, made: bool) -> (u32, i32, String) {
        FAULT.set(fault);
        DRAWN.set(false);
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
        let mut bad = 0;
        // SAFETY: the check's memory, and room for the text and the count.
        let status = unsafe {
            pn_vkb_conf_draw(
                which,
                made,
                &mut bad,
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
        (status, bad, said.to_string_lossy().into_owned())
    }

    fn run(which: u32, fault: Fault) -> (u32, i32, String) {
        run_with_made(which, fault, true)
    }

    #[test]
    fn a_right_replay_passes_and_every_fault_is_told() {
        let _guard = make::test_lock();
        for which in [
            PN_CONF_DRAW_LAYERS,
            PN_CONF_DRAW_LONE,
            PN_CONF_DRAW_EQUAL,
            PN_CONF_DRAW_BAKE,
            PN_CONF_DRAW_KEEP,
        ] {
            if which == PN_CONF_DRAW_BAKE {
                open_test_pipeline_host();
                COLD_LOOKUP.set(true);
            }
            let (status, bad, said) = run(which, Fault::None);
            COLD_LOOKUP.set(false);
            assert_eq!(bad, 0, "{which}: {said}");
            // The check forces asynchronous pipelines on for its own duration: the bake draw's first lookup is
            // a cold miss while async is on, so the right replay passes instead of skipping.
            assert_eq!(status, 0, "{which}: {said}");
            let (status, bad, said) = run(which, Fault::Hangs);
            assert_eq!((status, bad), (1, 1), "{which}: {said}");
        }
        let bake_said = format!("0 of {BAKE_BLOCKS} blocks written");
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
            (
                PN_CONF_DRAW_KEEP,
                Fault::NoGreen,
                "0 texels wrong in R, 174080 in G",
            ),
            (PN_CONF_DRAW_EQUAL, Fault::LeftOut, "in 2 of 12 passes"),
            (PN_CONF_DRAW_EQUAL, Fault::Nothing, "too little drawn"),
            (PN_CONF_DRAW_BAKE, Fault::Skipped, bake_said.as_str()),
        ] {
            let (status, bad, said) = run(which, fault);
            assert_eq!((status, bad), (1, 1), "{which}: {said}");
            assert!(said.contains(says), "{which}: {said}");
        }
        let (status, bad, said) = run(PN_CONF_DRAW_KEEP, Fault::NeverAstc);
        assert_eq!((status, bad), (2, 0), "{said}");
    }

    #[test]
    fn bake_is_skipped_only_where_bc3_is_not_blocks() {
        assert_eq!(bake_skip_reason(PnTexDecode::Native), None);
        for decode in [PnTexDecode::CpuBcn, PnTexDecode::GpuBcnToAstc] {
            assert!(bake_skip_reason(decode).is_some_and(|why| why.contains("software-decoded")));
        }
    }

    #[test]
    fn bake_status_is_pass_only_with_the_cold_miss_and_fail_over_skip() {
        assert_eq!(bake_status(false, true), 0);
        assert_eq!(bake_status(false, false), 2);
        assert_eq!(bake_status(true, true), 1);
        assert_eq!(bake_status(true, false), 1);
    }

    #[test]
    fn bake_setup_failure_and_timeout_are_failures_with_detail() {
        let _guard = make::test_lock();
        let (status, bad, said) = run_with_made(PN_CONF_DRAW_BAKE, Fault::None, false);
        assert_eq!((status, bad), (1, 1));
        assert!(said.contains("no shader or no pool"), "{said}");
        assert_eq!(pn_vkb_conf_cold_miss(), -1);

        let (status, bad, said) = run(PN_CONF_DRAW_BAKE, Fault::Hangs);
        assert_eq!((status, bad), (1, 1));
        assert!(said.contains("timed out"), "{said}");
        assert_eq!(pn_vkb_conf_cold_miss(), -1);

        let (status, bad, said) = run(PN_CONF_DRAW_BAKE, Fault::None);
        assert_eq!((status, bad), (2, 0));
        assert!(said.starts_with("cold_miss=0:"), "{said}");
        assert_eq!(pn_vkb_conf_cold_miss(), 0);
    }

    #[test]
    fn the_textures_and_the_read_back_have_room() {
        for which in [
            PN_CONF_DRAW_LAYERS,
            PN_CONF_DRAW_LONE,
            PN_CONF_DRAW_EQUAL,
            PN_CONF_DRAW_BAKE,
            PN_CONF_DRAW_KEEP,
        ] {
            let need = pn_vkb_conf_draws(which);
            let texel = |f| match f {
                RG8 => 2,
                RGBA32F => 16,
                BC3 | BC5 => 1,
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
