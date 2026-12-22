// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the draws are: counted by shader, dropped by shader, or logged with their state.
//!
//! `DM_VK_SHADER_STATS=1` (live): draws and vertices per vertex / pixel / geometry shader triple, the top ones logged every
//! 2 s as per-second rates (`shader stats`), to find which shaders a slow scene spends its GPU time on. Joined draws of an
//! instanced run count under the run's shaders.
//!
//! `DM_VK_SKIP_FS=<key>[,…]` (live, up to 8): drops all draws of those pixel shaders. Players use it: Hidden layers off (the
//! Speedhack) sets it to the profile's `skip_layers`, layers the picture covers anyway. So it has a path of its own
//! ([`pn_vkb_diag_skip_fs`]) that takes no lock. Set by hand it measures a shader's GPU cost, and the picture is wrong.
//!
//! `DM_VK_BISECT=<stage>:<mask hex>:<value hex>` (live): drops the draws (stages 0-4) or dispatches (stage 5) whose shader
//! of that stage has `key & mask == value`, to find a shader by halving; mask 0 drops every draw that has the stage at all.
//! A draw without a shader in that stage is kept, and so is one with a geometry shader unless the stage is 2.
//!
//! `DM_VK_RT_LOG=<w>x<h>` (live) and `DM_VK_ZLOG=1`: the lines of a draw into a pass they follow. The passes, and the
//! draws that end early, are logged in `vka_draw.c`.

use super::cfmt::{G, Hex, cut, words};
use super::{HOST, PN_VKB_DIAG_BISECT, PN_VKB_DIAG_SHADER_STATS, PnVkbDiagHost, take_line, with};
use std::sync::OnceLock;
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::time::Instant;

/// `VKA_NSTAGE`: 0 vertex, 1 fragment, 2 geometry, 3 tess control, 4 tess evaluation, 5 compute, 6 task, 7 mesh.
pub const PN_VKB_STAGES: usize = 8;

/// A draw or dispatch before it is recorded.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbDraw {
    /// The shader of each stage, and a bit for each stage that has one.
    pub key: [u64; PN_VKB_STAGES],
    pub stages: u32,
    pub count: i32,
    pub instances: i32,
    /// A mesh draw (its count is in workgroups).
    pub mesh: bool,
    pub indirect: bool,
}

impl PnVkbDraw {
    fn stage(&self, stage: usize) -> Option<u64> {
        (self.stages >> stage & 1 != 0).then_some(self.key[stage])
    }
}

const SETS: usize = 4096;
const SETS_FULL: usize = 3500;
const STATS_NS: u64 = 2_000_000_000;
const TOP: usize = 14;

/// One vertex / pixel / geometry shader triple. A vertex key of 0 marks a free slot.
#[derive(Clone, Copy, Default)]
struct ShaderSet {
    keys: [u64; 3],
    draws: f64,
    verts: f64,
    joined: f64,
    indirect: f64,
    instances: f64,
}

#[derive(Default)]
pub(super) struct ShaderStats {
    sets: Vec<ShaderSet>,
    used: usize,
    last: Option<usize>,
    since: Option<u64>,
    ticks: u64,
}

impl ShaderStats {
    fn slot(&mut self, keys: [u64; 3]) -> Option<usize> {
        self.sets.resize(SETS, ShaderSet::default());
        let h = keys[0].wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ keys[1].wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ keys[2];
        for n in 0..SETS {
            let i = ((h >> 52) as usize + n) % SETS;
            if self.sets[i].keys[0] == 0 {
                if self.used > SETS_FULL {
                    return None;
                }
                self.sets[i].keys = keys;
                self.used += 1;
                return Some(i);
            }
            if self.sets[i].keys == keys {
                return Some(i);
            }
        }
        None
    }

    fn draw(&mut self, h: &PnVkbDiagHost, d: &PnVkbDraw, now: u64) {
        let keys = [
            d.key[0],
            d.stage(1).unwrap_or(1),
            d.stage(2).unwrap_or_default(),
        ];
        self.last = self.slot(keys);
        if let Some(i) = self.last {
            let s = &mut self.sets[i];
            let instances = f64::from(d.instances.max(1));
            s.draws += 1.0;
            s.instances += instances;
            if d.indirect {
                s.indirect += 1.0;
            } else {
                s.verts += f64::from(d.count.max(0)) * instances;
            }
        }
        self.tick(h, now);
    }

    /// A draw joined to the instanced run before it.
    pub fn joined(&mut self, h: &PnVkbDiagHost, count: i32, now: u64) {
        let Some(i) = self.last else {
            return;
        };
        let s = &mut self.sets[i];
        s.draws += 1.0;
        s.joined += 1.0;
        s.instances += 1.0;
        s.verts += f64::from(count.max(0));
        self.tick(h, now);
    }

    fn tick(&mut self, h: &PnVkbDiagHost, now: u64) {
        let since = *self.since.get_or_insert(now);
        self.ticks += 1;
        if self.ticks % SETS as u64 == 0 && now.saturating_sub(since) > STATS_NS {
            self.dump(h, (now - since) as f64 / 1e9);
            *self = ShaderStats {
                since: Some(now),
                ticks: self.ticks,
                ..Default::default()
            };
        }
    }

    fn dump(&self, h: &PnVkbDiagHost, sec: f64) {
        let mut top: Vec<&ShaderSet> = self.sets.iter().filter(|s| s.keys[0] != 0).collect();
        let draws: f64 = top.iter().map(|s| s.draws).sum();
        let verts: f64 = top.iter().map(|s| s.verts).sum();
        top.sort_by(|a, b| b.verts.total_cmp(&a.verts));
        h.log(format!(
            "shader stats: {} shader sets, {:.0} draws/s, {:.1} M vertices/s; top by vertices (draws/s, M vertices/s, vertices a draw, joined runs %, indirect %, instances a draw):",
            top.len(),
            draws / sec,
            verts / sec / 1e6
        ));
        for s in top.iter().take(TOP) {
            let [vs, fs, gs] = s.keys;
            let a_draw = |v: f64| if s.draws == 0.0 { 0.0 } else { v / s.draws };
            h.log(format!(
                "shader stats: vs {vs:016x} fs {fs:016x}{}: {:.0}, {:.2}, {:.0}, {:.0}%, {:.0}%, {:.1}",
                if gs != 0 { " +gs" } else { "" },
                s.draws / sec,
                s.verts / sec / 1e6,
                a_draw(s.verts),
                a_draw(100.0 * s.joined),
                a_draw(100.0 * s.indirect),
                a_draw(s.instances)
            ));
            if gs != 0 {
                h.log(format!("shader stats:   (geometry shader {gs:016x})"));
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Draws {
    pub stats: ShaderStats,
    /// The live controls' generation the bisect was last named for.
    bisect_logged: Option<u32>,
    bisect_dropped: u64,
    rt_lines: i32,
}

impl Draws {
    /// Whether the draw is to be dropped.
    pub fn draw(&mut self, h: &PnVkbDiagHost, mask: u32, d: &PnVkbDraw, now: u64) -> bool {
        if mask & PN_VKB_DIAG_BISECT != 0 && self.bisect(h, d) {
            return true;
        }
        if mask & PN_VKB_DIAG_SHADER_STATS != 0 && !d.mesh && stats_on(h) {
            self.stats.draw(h, d, now);
        }
        false
    }

    fn bisect(&mut self, h: &PnVkbDiagHost, d: &PnVkbDraw) -> bool {
        let Some(live) = h.live() else {
            return false;
        };
        // the stage is stored last, so it brings the mask and value set with it
        let Some(stage) = usize::try_from(live.bisect_stage.load(Acquire))
            .ok()
            .filter(|s| *s < PN_VKB_STAGES)
        else {
            return false;
        };
        let (mask, value) = (
            live.bisect_mask.load(Relaxed),
            live.bisect_val.load(Relaxed),
        );
        let generation = live.generation.load(Relaxed);
        if self.bisect_logged != Some(generation) {
            self.bisect_logged = Some(generation);
            h.log(format!(
                "bisect: dropping stage {stage} shaders with key & {mask:x} == {value:x}"
            ));
        }
        let Some(key) = d.stage(stage).filter(|key| key & mask == value) else {
            return false;
        };
        if stage != 2 && stage < 5 && d.stage(2).is_some() {
            return false; // a draw with a geometry shader is dropped only by a geometry stage bisect
        }
        self.bisect_dropped += 1;
        if self.bisect_dropped % 100_000 == 1 {
            // one more than were dropped, as this line always counted
            let n = self.bisect_dropped + 1;
            h.log(format!("bisect: dropped {n} so far (last {key:016x})"));
        }
        true
    }

    fn rt_room(&mut self, h: &PnVkbDiagHost) -> bool {
        let limit = h.live().map_or(400, |l| l.rt_log_lines.load(Relaxed));
        take_line(&mut self.rt_lines, limit)
    }

    /// The draw's line (the caller took its room), then its vertices'.
    pub fn rt_draw(&mut self, h: &PnVkbDiagHost, s: &PnVkbDrawState) {
        h.log(s.rt_line());
        let n = s.attrs.min(16) as usize;
        if s.mesh || n == 0 || !self.rt_room(h) {
            return;
        }
        h.log(s.position_line(h));
        for (i, a) in s.attr[..n].iter().enumerate() {
            if !self.rt_room(h) {
                break;
            }
            h.log(format!(
                "rt log draw {} attribute {i}: format {} offset {} stream {} divisor {}",
                s.draw,
                Hex(a.format.into()),
                a.offset,
                a.stream,
                s.stream(a.stream).divisor
            ));
        }
        let stream = s.stream(s.attr[0].stream);
        let small = (4..=48).contains(&stream.stride) && s.count <= 96;
        if s.indirect != 0 || s.indexed || stream.addr == 0 || !small {
            return;
        }
        let mut first = 0;
        while first < s.count && self.rt_room(h) {
            h.log(s.vertex_words(h, &stream, first));
            first += 6;
        }
    }
}

fn stats_on(h: &PnVkbDiagHost) -> bool {
    h.live().is_some_and(|l| l.shader_stats.load(Relaxed))
}

/// Whether `DM_VK_SKIP_FS` lists the pixel shader.
pub(super) fn skip_fs(h: &PnVkbDiagHost, key: u64) -> bool {
    h.live().is_some_and(|live| {
        // the count is stored last, so it brings its keys with it
        let n = live.skip_fs_count.load(Acquire) as usize;
        let mut keys = live.skip_fs_keys.iter().take(n);
        keys.any(|k| k.load(Relaxed) == key)
    })
}

/// One colour target's write mask, the components the shader writes, and its blend state (Vulkan's values).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbBlend {
    /// The attachment's format, 0 = none.
    pub format: u32,
    pub mask: u8,
    pub written: u8,
    pub enabled: u8,
    pub src: u8,
    pub dst: u8,
    pub op: u8,
    pub src_alpha: u8,
    pub dst_alpha: u8,
    pub op_alpha: u8,
}

/// One vertex attribute (NVN's format).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbAttr {
    pub format: u32,
    pub offset: u32,
    pub stream: u32,
}

/// One vertex stream and the guest memory bound to it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbStream {
    pub addr: u64,
    pub size: u64,
    pub stride: u32,
    pub divisor: u32,
}

/// The state a draw is recorded with, for the `rt log draw` and `zlog draw` lines.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbDrawState {
    /// The vertex shader, or the mesh shader of a mesh draw; the pixel shader.
    pub key: u64,
    pub frag: u64,
    /// The guest address of the draw's record, 0 = a direct draw.
    pub indirect: u64,
    /// The guest address of the indices.
    pub indices: u64,
    /// The draw's number in the pass (`rt log`) or in the submission's part (`zlog`).
    pub draw: u32,
    pub prim: i32,
    pub count: i32,
    pub instances: i32,
    /// The first vertex; of an indexed draw the vertex added to each index.
    pub first: i32,
    pub index_type: i32,
    pub mesh: bool,
    pub indexed: bool,
    /// The dynamic state as the command buffer has it, and the game's cull mode and front face.
    pub cull: u32,
    pub front: u32,
    pub nvn_cull: u32,
    pub nvn_front: u32,
    pub depth_test: u32,
    pub depth_write: u32,
    pub depth_op: u32,
    pub depth_clamp: u32,
    pub stencil: u32,
    pub discard: u32,
    pub alpha_func: u32,
    pub bias: u32,
    pub bias_by: [f32; 3],
    /// x, y, width, height, and the depth range.
    pub viewport: [f32; 6],
    pub scissor: [i32; 4],
    pub targets: u32,
    pub attrs: u32,
    pub blend: [PnVkbBlend; 8],
    pub attr: [PnVkbAttr; 16],
    pub streams: [PnVkbStream; 16],
}

/// NVN's float formats a position comes in: components, and whether they are 16 bits wide.
fn float_format(format: u32) -> Option<(usize, bool)> {
    match format {
        0x05 => Some((1, true)),
        0x11 => Some((2, true)),
        0x1D => Some((3, true)),
        0x29 => Some((4, true)),
        0x0A => Some((1, false)),
        0x16 => Some((2, false)),
        0x22 => Some((3, false)),
        0x2E => Some((4, false)),
        _ => None,
    }
}

fn half_to_f32(h: u16) -> f32 {
    let (sign, exp, frac) = (u32::from(h >> 15) << 31, h >> 10 & 31, u32::from(h & 1023));
    match exp {
        0 => {
            let v = frac as f32 / 16_777_216.0;
            if sign != 0 { -v } else { v }
        }
        31 => f32::from_bits(sign | 0x7f80_0000 | frac << 13),
        _ => f32::from_bits(sign | (u32::from(exp) + 112) << 23 | frac << 13),
    }
}

impl PnVkbDrawState {
    fn stream(&self, i: u32) -> PnVkbStream {
        self.streams.get(i as usize).copied().unwrap_or_default()
    }

    fn stage(&self) -> &'static str {
        if self.mesh { "mesh" } else { "vertex" }
    }

    fn view(&self) -> String {
        let [x, y, w, h, near, far] = self.viewport.map(G::from);
        let [sx, sy, sw, sh] = self.scissor;
        format!(
            "vp {x},{y} {w}x{h} {near}-{far} sc {sx},{sy} {}x{}",
            sw as u32, sh as u32
        )
    }

    fn rt_line(&self) -> String {
        let mut colours = String::new();
        for (i, b) in self.blend.iter().enumerate().take(self.targets as usize) {
            if b.format != 0 {
                colours += &format!(
                    " c{i} mask {:x} out {:x} blend {}({},{},{}/{},{},{})",
                    b.mask,
                    b.written,
                    b.enabled,
                    b.src,
                    b.dst,
                    b.op,
                    b.src_alpha,
                    b.dst_alpha,
                    b.op_alpha
                );
            }
        }
        cut(&mut colours, 200);
        format!(
            "rt log draw {}: {} {:016x} fragment {:016x} prim {} count {} instances {} indirect {}; cull {} (NVN {}) front {} (NVN {}) depth test {} write {} op {} clamp {} stencil {} discard {} alpha func {}; {};{colours}",
            self.draw,
            self.stage(),
            self.key,
            self.frag,
            self.prim,
            self.count,
            self.instances,
            Hex(self.indirect),
            self.cull,
            self.nvn_cull,
            self.front,
            self.nvn_front,
            self.depth_test,
            self.depth_write,
            self.depth_op,
            self.depth_clamp,
            self.stencil,
            self.discard,
            self.alpha_func,
            self.view()
        )
    }

    pub(super) fn zlog_line(&self, pass: u64, flip: bool) -> String {
        let [b0, b1, b2] = self.bias_by.map(G::from);
        format!(
            "zlog draw {} of the part in pass {pass}: test {} write {} op {}{} stencil {} bias {} ({b0} {b1} {b2}) discard {} cull {} {} {:016x}/{:016x} {}",
            self.draw,
            self.depth_test,
            self.depth_write,
            self.depth_op & 7,
            if flip { " FLIP" } else { "" },
            self.stencil,
            self.bias,
            self.discard,
            self.cull,
            self.stage(),
            self.key,
            self.frag,
            self.view()
        )
    }

    /// The guest address of vertex `v` of the draw in a stream, None when its index is not readable.
    fn vertex(&self, h: &PnVkbDiagHost, stream: &PnVkbStream, v: i32) -> Option<u64> {
        let first = i64::from(self.first);
        let vertex = if self.indexed {
            let size = match self.index_type {
                0 => 1,
                1 => 2,
                _ => 4,
            };
            let mut index = [0u8; 4];
            let at = self.indices.wrapping_add(v as u64 * size as u64);
            if self.indices == 0 || !h.read_bytes(at, &mut index[..size]) {
                return None;
            }
            first + i64::from(u32::from_le_bytes(index))
        } else {
            first + i64::from(v)
        };
        let offset = u64::try_from(vertex)
            .ok()?
            .wrapping_mul(stream.stride.into());
        Some(stream.addr.wrapping_add(offset))
    }

    /// Attribute 0 (the position, as light volumes use it): its format and stream, and for a direct draw of 16- or 32-bit
    /// floats the extent of its first 256 vertices or indices.
    fn position_line(&self, h: &PnVkbDiagHost) -> String {
        let a = self.attr[0];
        let stream = self.stream(a.stream);
        let (mut min, mut max) = ([0f32; 4], [0f32; 4]);
        let mut raw = [[0u32; 4]; 2];
        let mut read = 0;
        let format = float_format(a.format).filter(|_| self.indirect == 0 && stream.addr != 0);
        if let Some((n, half)) = format {
            for v in 0..self.count.min(256) {
                let mut bytes = [0u8; 16];
                let len = n * if half { 2 } else { 4 };
                let ok = self.vertex(h, &stream, v).is_some_and(|at| {
                    h.read_bytes(at.wrapping_add(a.offset.into()), &mut bytes[..len])
                });
                if !ok {
                    break;
                }
                let word = |i: usize| {
                    let b = &bytes[i * 4..][..4];
                    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
                };
                if let Some(raw) = raw.get_mut(v as usize) {
                    *raw = [word(0), word(1), word(2), word(3)];
                }
                for c in 0..n {
                    let f = if half {
                        half_to_f32(u16::from_le_bytes([bytes[2 * c], bytes[2 * c + 1]]))
                    } else {
                        f32::from_bits(word(c))
                    };
                    if read == 0 || f < min[c] {
                        min[c] = f;
                    }
                    if read == 0 || f > max[c] {
                        max[c] = f;
                    }
                }
                read += 1;
            }
        }
        let extent = |v: [f32; 4]| {
            let [x, y, z, w] = v.map(G::from);
            format!("{x} {y} {z} {w}")
        };
        format!(
            "rt log draw {} vertices: attribute 0 format {} offset {} stream {} stride {} buffer {} size {} first {} (-2 - base vertex when indexed); {read} vertices read: min {} max {}; raw {} | {}",
            self.draw,
            Hex(a.format.into()),
            a.offset,
            a.stream,
            stream.stride,
            Hex(stream.addr),
            Hex(stream.size),
            if self.indexed {
                (-2i32).wrapping_sub(self.first)
            } else {
                self.first
            },
            extent(min),
            extent(max),
            words(&raw[0]),
            words(&raw[1])
        )
    }

    /// The raw words of up to six vertices of a small direct draw (a quad a line): the extent above reads only float
    /// attributes, so an 8-bit colour as attribute 0 shows zeros whatever the buffer holds.
    fn vertex_words(&self, h: &PnVkbDiagHost, stream: &PnVkbStream, first: i32) -> String {
        /// What a line's buffer of 400 bytes had room for, a whole 48-byte vertex always left over.
        const ROOM: usize = 400 - (12 * 9 + 16);
        let mut text = String::new();
        for v in first..self.count.min(first + 6) {
            if text.len() >= ROOM {
                break;
            }
            let mut bytes = [0u8; 48];
            let len = stream.stride as usize;
            let at = self.first.wrapping_add(v) as u64;
            let at = stream.addr.wrapping_add(at.wrapping_mul(len as u64));
            let ok = h.read_bytes(at, &mut bytes[..len]);
            let mut w = [0u32; 12];
            for (w, b) in w.iter_mut().zip(bytes.chunks_exact(4)) {
                *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            let vertex = if ok {
                words(&w[..len / 4])
            } else {
                "unreadable".into()
            };
            let space = if v > first { " " } else { "" };
            text += &format!("{space}[{vertex}]");
        }
        format!("rt log draw {} vertex words {first}..: {text}", self.draw)
    }
}

fn now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Whether to drop a draw with this pixel shader ([`super::PN_VKB_DIAG_SKIP_FS`]). A player's option runs this for every
/// draw: a few atomic loads, no lock, no clock and nothing that can panic.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_skip_fs(key: u64) -> bool {
    HOST.get().is_some_and(|h| skip_fs(h, key))
}

/// A draw or dispatch is about to be recorded. Returns whether to drop it (`DM_VK_BISECT`). `mask` names what applies: a
/// dispatch only knows [`PN_VKB_DIAG_BISECT`].
///
/// # Safety
///
/// `d` is null or points to the draw.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_draw(mask: u32, d: *const PnVkbDraw) -> bool {
    // SAFETY: as documented.
    let Some(draw) = (unsafe { d.as_ref() }) else {
        return false;
    };
    let now = if mask & PN_VKB_DIAG_SHADER_STATS != 0 {
        now_ns()
    } else {
        0
    };
    with(|h, d| d.draws.draw(h, mask, draw, now))
}

/// A draw of `count` vertices joined the instanced run before it ([`PN_VKB_DIAG_SHADER_STATS`]).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_draw_joined(count: i32) {
    with(|h, d| {
        if stats_on(h) {
            d.draws.stats.joined(h, count, now_ns());
        }
    });
}

/// Takes one line of the `rt log` budget (`DM_VK_RT_LOG_LINES`, default 400); false = none left.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_rt_room() -> bool {
    with(|h, d| d.draws.rt_room(h))
}

/// Logs a draw into a pass `DM_VK_RT_LOG` follows, its line already taken from the budget.
///
/// # Safety
///
/// `s` is null or points to the draw's state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_rt_draw(s: *const PnVkbDrawState) {
    // SAFETY: as documented.
    if let Some(s) = unsafe { s.as_ref() } {
        with(|h, d| d.draws.rt_draw(h, s));
    }
}

/// Logs a draw into a pass `DM_VK_ZLOG` follows. `flip`: its depth compare runs against the pass's direction so far.
///
/// # Safety
///
/// `s` is null or points to the draw's state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_zlog_draw(s: *const PnVkbDrawState, pass: u64, flip: bool) {
    // SAFETY: as documented.
    if let Some(s) = unsafe { s.as_ref() } {
        with(|h, _| h.log(s.zlog_line(pass, flip)));
    }
}
