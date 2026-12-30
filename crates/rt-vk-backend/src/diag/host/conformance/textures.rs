// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Textures and targets: uploads and draws (`tex.rgba_bcn`), copies of BCn blocks (`tex.bcn_copy`), clears (`gfx.clear.readback`),
//! and targets that come and go (`tex.rt_linger`).

use super::super::super::conf_submit::List;
use super::super::super::conformance::rgba8;
use super::super::replay::*;
use super::super::scene::{COMPRESSIBLE, LINEAR, RGBA8, TINT, plain, texture};
use super::hal::FAMILIES;
use super::scene::*;
use super::*;
use crate::texture::pn_vkb_tex_format;
use rt_gpu_hal::check_clear_readback;
use rt_gpu_hal::clear_readback::rgba8_max_diff;
use rt_ir::objects::PnNvnMemoryPool;
use rt_ir::*;
use rt_texture::format::PnFormatPlan;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::SeqCst;

unsafe extern "C" {
    // vka_bcn_fallback.c: what the software BCn paths did (`VKA_SWBCN_*`)
    static vka_swbcn_n: [AtomicU64; 7];
    // rt-nvn: the replay reads pools only through the live pool table
    fn nvn_pool_note(pool: *const c_void);
}

const BC1: i32 = 0x42;
const BC3: i32 = 0x44;

/// How the replay has a format, `None` = not at all.
fn format(nvn: i32) -> Option<PnFormatPlan> {
    let mut plan = PnFormatPlan::default();
    // SAFETY: room for the plan.
    (unsafe { pn_vkb_tex_format(nvn, &mut plan) } != 0).then_some(plan)
}

pub(super) fn rgba_and_bcn(_: &mut Suite, out: &mut Outcome) -> Status {
    match draws(out) {
        Ok((status, said)) => {
            out.detail = said;
            status
        }
        Err(why) => {
            out.detail = why;
            Status::Fail
        }
    }
}

fn draws(out: &mut Outcome) -> Result<(Status, String), String> {
    let mut s = Scene::new(16 * MIB, c"conformance tex.rgba_bcn")?;
    let results = s.pool.at(8 * MIB);
    // 1. an RGBA8 checkerboard, 64x64, and a textured triangle into a 64x64 target
    let rt = s.image(plain(RGBA8, COMPRESSIBLE, 64, 64), 0);
    let board = s.pool.at(2 * MIB).cast::<u32>();
    for i in 0..64 * 64 {
        let dark = (i % 64 / 8 + i / 64 / 8) & 1 != 0;
        // SAFETY: inside the memory.
        unsafe { board.add(i).write(if dark { 0 } else { 0xffff_ffff }) };
    }
    let mut d = plain(RGBA8, LINEAR, 64, 64);
    d.stride = 256;
    s.image(d, 2 * MIB);
    s.images[1].sampled(400);
    if !know_sampler(6, &sampler(LINEAR_FILTER, REPEAT)) {
        return Err("sampler registration failed".into());
    }
    let corner = |x: f32, y: f32| [x, y, x * 0.5 + 0.8125, y * 0.5 + 0.8125];
    let corners = [corner(-0.9, -0.9), corner(0.9, -0.9), corner(0.0, 0.9)];
    let checked = Triangle {
        texture: 400,
        sampler: 6,
        ..s.triangle(corners, 64.0)
    };
    let background = [0.1, 0.2, 0.3, 1.0];
    let start = || {
        let list = List::default()
            .put(OP_SET_RT, target(rt))
            .put(OP_SCISSOR, ALL);
        list.put(OP_CLEAR_COLOR, colour(background))
    };
    // SAFETY: inside the memory.
    let middle = read(rt, 32, 32, unsafe { results.add(16) });
    let list = s
        .draw(start(), checked)
        .put(OP_COPY_T2B, read(rt, 2, 2, results));
    let list = list.put(OP_COPY_T2B, middle).end();
    s.queue = Some(Queue::new());
    let ok = run(&list, SECONDS_2);
    let (around, inside) = (word(results, 0), word(results, 16));
    let (want_around, want_inside) = (rgba8(background), rgba8(TINT));
    let (off_around, off_inside, right) =
        check_clear_readback(around, inside, want_around, want_inside, 1);
    out.flag("rgba8_ok", ok && right);
    if !(ok && right) {
        return Err(format!(
            "rgba8 failed: ok={} bg={around:08x}(want {want_around:08x}) tri={inside:08x}(want {want_inside:08x})",
            c_int::from(ok)
        ));
    }
    // 2. what the driver has of BC1 to BC7, and a BC1 texture drawn and read back
    let known = FAMILIES.iter().filter(|f| format(f.0).is_some());
    let (mut supported, mut native) = (0, 0);
    for (nvn, _) in known {
        supported += 1;
        native += c_int::from(vka_hal_bcn_needs_fallback(*nvn) == 0);
    }
    let decoded = vka_hal_bcn_fallback();
    let all = FAMILIES.len() as c_int;
    out.number("bcn_native_count", native);
    out.flag("bcn_sw_fallback", decoded != 0);
    let bc1 = format(BC1).is_some();
    if supported == 0 || !bc1 || (supported < all && vka_hal_bcn_needs_fallback(BC1) != 0) {
        let said = format!("rgba8 passed; BC1-BC7 unsupported natively ({supported}/{all})");
        return Ok((Status::Skip, said));
    }
    let blocks = s.pool.at(4 * MIB);
    solid(blocks, 16, 0xffff, 0xffff);
    s.image(plain(BC1, LINEAR, 16, 16), 4 * MIB);
    s.images[2].sampled(401);
    let white = Triangle {
        texture: 401,
        ..checked
    };
    let list = s.draw(start(), white).put(OP_COPY_T2B, middle).end();
    let ok = run(&list, SECONDS_2);
    let drawn = word(results, 16);
    let off = rgba8_max_diff(drawn, want_inside);
    out.number("bc1_max_diff", off);
    if !ok || off > 2 {
        return Err(format!(
            "rgba8 ok, BC1 draw failed (sw_fb={decoded}): ok={} px={drawn:08x} want={want_inside:08x} diff={off}",
            c_int::from(ok)
        ));
    }
    let hybrid = native > 0 && native < all;
    Ok((
        Status::Pass,
        format!(
            "rgba8 {} + BC1-BC7 {}/{all} {} (bcn_mask=0x{:02x} sw_fallback={decoded} BC1 max_diff={off}/255)",
            if off_around == 0 && off_inside == 0 {
                "exact"
            } else {
                "+/-1lsb"
            },
            if hybrid { native } else { all },
            if hybrid { "hybrid" } else { "supported" },
            vka_hal_bcn_mask()
        ),
    ))
}

/// BC1 blocks of one colour, every index 0; a second colour of 0 keeps the mode of four colours.
fn solid(at: *mut u8, blocks: usize, colour: u16, second: u16) {
    let block = u64::from(colour) | u64::from(second) << 16;
    // SAFETY: the callers' own guest memory.
    (0..blocks).for_each(|i| unsafe { at.cast::<u64>().add(i).write_unaligned(block) });
}

/// Red and blue of 5 bits each as a block has them.
const fn red_blue(r: u16, b: u16) -> u16 {
    r << 11 | b
}

/// The texel a block's colour is drawn as: decoded, without the green the tint drops.
fn drawn(colour: u16) -> u32 {
    let (r, b) = (u32::from(colour >> 11), u32::from(colour & 31));
    (r << 3 | r >> 2) | (b << 3 | b >> 2) << 16 | 0xff00_0000
}

/// `tex.bcn_copy`: buffer to texture copies into block-linear BC1 and BC3 textures (the copy path, not the linear upload), each texture
/// then drawn 1:1 through a NEAREST sampler and the drawn texels read back.
///
/// On a device that decodes BCn in software (path `bcn_transcode`) this runs `exec/copies.rs` decoded: the blocks decoded on the CPU,
/// with the game's row stride, a part of the level, a GPU copy into the source before it (recorded transfers) and a texture to buffer
/// copy into it (an opaque GPU write: the replay waits for it), and a 4x4 region into a 2x2 mip (clamped to the level). Natively the
/// same copies go to Vulkan as blocks.
pub(super) fn bcn_copies(suite: &mut Suite, out: &mut Outcome) -> Status {
    let (Some(bc1), Some(_)) = (format(BC1), format(BC3)) else {
        out.detail = "BC1/BC3 not available".into();
        return Status::Skip;
    };
    // software-decoded BC1: the image is in an uncompressed stand-in format
    let decoded = bc1.bw == 1;
    out.path = if decoded { "bcn_transcode" } else { "native" }.into();
    out.simulated = suite.force_bcn_fallback;
    match copies(out, decoded) {
        Ok(said) => {
            out.detail = said;
            Status::Pass
        }
        Err(why) => {
            out.detail = why;
            Status::Fail
        }
    }
}

const RED: u16 = red_blue(31, 0);
const BLUE: u16 = red_blue(0, 31);
const MAGENTA: u16 = red_blue(31, 31);
const HALF: u16 = red_blue(16, 31);
const MIP: u16 = red_blue(8, 31);
const PURPLE: u16 = red_blue(20, 10);

fn copies(out: &mut Outcome, decoded: bool) -> Result<String, String> {
    let mut s = Scene::new(16 * MIB, c"conformance tex.bcn_copy")?;
    let sources = s.pool.at(4 * MIB);
    // SAFETY: inside the memory, all of them.
    let source = |i: usize| unsafe { sources.add(0x1000 * i) };
    let [padded, tight, copied, copied_from, written, small, bc3] =
        [0, 1, 2, 3, 4, 5, 6].map(source);
    let rt = s.image(plain(RGBA8, COMPRESSIBLE, 64, 64), 0);
    // The BCn textures lie in a memory pool object as a game's do (the frame replayer's way): the copy mirrors into storage only of a
    // live pool the CPU can access. It stays: the table names it.
    let pool: *mut PnNvnMemoryPool = Box::leak(Box::new(PnNvnMemoryPool {
        magic: PnNvnMemoryPool::MAGIC,
        flags: 0x2 | 0x20, // CPU_UNCACHED, GPU_CACHED
        mem: s.pool.base,
        size: s.pool.size as u64,
        vp: std::ptr::null_mut(),
        vmode: 0,
    }));
    // SAFETY: a pool object that stays.
    unsafe { nvn_pool_note(pool.cast()) };
    let mut textures = vec![];
    for i in 0..5 {
        let mut d = plain(if i == 4 { BC3 } else { BC1 }, 0, 16, 16);
        if i == 3 {
            (d.width, d.height, d.levels) = (8, 8, 3);
        }
        let offset = MIB + i * (256 << 10);
        let mut t = texture(d, s.pool.at(offset));
        (t.pool, t.off) = (pool, offset as i64);
        textures.push(Image::new(t));
    }
    // a linear RGBA8 texture whose bytes are BC1 blocks: the GPU copies it into `written` (texture to buffer)
    solid(s.pool.at(3 * MIB), 32, HALF, 0);
    let mut d = plain(RGBA8, LINEAR, 64, 1);
    d.stride = 256;
    let linear = s.image(d, 3 * MIB);
    // SAFETY: the texture and the memory above.
    unsafe {
        gpb_tex_cpu_written(&*s.images[1].0);
        // 16x16 red with rows of 64 bytes (32 of blocks, 32 of padding), then an 8x8 blue part at 4,4 tightly packed
        padded.write_bytes(0xee, 256);
        (0..4).for_each(|y| solid(padded.add(64 * y), 4, RED, 0));
        solid(tight, 4, BLUE, 0);
        // red on the CPU; a GPU copy puts magenta over it before the texture copy reads it
        solid(copied, 16, RED, 0);
        solid(copied_from, 16, MAGENTA, 0);
        // red on the CPU; the copy from `linear` writes it first
        solid(written, 16, RED, 0);
        // one block into the 2x2 mip 2 of an 8x8 texture
        solid(small, 1, MIP, 0);
        // BC3 16x16 with rows of 80 bytes (alpha 255, purple)
        bc3.write_bytes(0xee, 320);
        for i in 0..16 {
            let block = bc3.add(80 * (i / 4) + 16 * (i % 4));
            block.cast::<u64>().write_unaligned(0xffff);
            solid(block.add(8), 1, PURPLE, 0);
        }
        for (i, t) in textures.iter().enumerate() {
            gpb_reg_tex(404 + i as c_int, &*t.0, std::ptr::null());
        }
    }
    let nearest = sampler(NEAREST, CLAMP_TO_EDGE);
    let mut mip_2 = nearest;
    (mip_2.min, mip_2.lod_min, mip_2.lod_max) = (NEAREST_MIPMAP_NEAREST, 2.0, 2.0);
    if !know_sampler(9, &nearest) | !know_sampler(10, &mip_2) {
        return Err("sampler registration failed".into());
    }
    // one triangle over the whole target: target pixel p samples texel p / 4 of a 16x16 texture (u = (p + 0.5) / 64)
    let corners = [
        [-1.0, -1.0, 0.0, 0.0],
        [3.0, -1.0, 2.0, 0.0],
        [-1.0, 3.0, 0.0, 2.0],
    ];
    let whole = s.triangle(corners, 64.0);
    // Texture, sampler, target pixel, expected colour. Texels 1,1 and 6,6 stay outside and inside the 4..11 part whichever way the
    // target's rows run.
    let mut checks = vec![
        (0, 9, 6, RED, "row stride"),
        (0, 9, 26, BLUE, "part at 4,4"),
        (0, 9, 54, RED, "row stride (far corner)"),
        (1, 9, 30, MAGENTA, "GPU-copied source"),
        (2, 9, 30, HALF, "GPU-written source"),
        (3, 10, 30, MIP, "4x4 into a 2x2 mip"),
        (4, 9, 30, PURPLE, "BC3 row stride"),
    ];
    if !decoded {
        // (natively a 4x4 region into a 2x2 level is no valid Vulkan copy: the clamp is the software path's)
        checks.remove(5);
    }
    let row = |stride| PCopyStride { stride, image: 0 };
    let whole_level = [0, 0, 0, 16, 16, 1];
    let into = |from, i: usize, region| copy(from, textures[i].address(), region);
    let mut into_mip = into(small, 3, [0, 0, 0, 4, 4, 1]);
    into_mip.view[..2].copy_from_slice(&[1, 2 | 1 << 8]); // set_levels, base_level 2, one level
    into_mip.has_view = 1;
    let over = PCopyB2b {
        src: copied_from.expose_provenance() as u64,
        dst: copied.expose_provenance() as u64,
        size: 128,
    };
    let mut list = List::default()
        .put(OP_COPY_STRIDE, row(64))
        .put(OP_COPY_B2T, into(padded, 0, whole_level))
        .put(OP_COPY_STRIDE, row(0))
        .put(OP_COPY_B2T, into(tight, 0, [4, 4, 0, 8, 8, 1]))
        .put(OP_COPY_B2B, over)
        .put(OP_COPY_B2T, into(copied, 1, whole_level))
        .put(OP_COPY_T2B, copy(written, linear, [0, 0, 0, 32, 1, 1]))
        .put(OP_COPY_B2T, into(written, 2, whole_level));
    if decoded {
        list = list.put(OP_COPY_B2T, into_mip);
    }
    list = list
        .put(OP_COPY_STRIDE, row(80))
        .put(OP_COPY_B2T, into(bc3, 4, whole_level))
        .put(OP_COPY_STRIDE, row(0));
    let results = s.pool.at(8 * MIB);
    for (i, (t, sampler, at, ..)) in checks.iter().enumerate() {
        list = list
            .put(OP_SET_RT, target(rt))
            .put(OP_SCISSOR, ALL)
            .put(OP_CLEAR_COLOR, colour([0.0, 1.0, 0.0, 1.0]));
        let checked = Triangle {
            texture: 404 + t,
            sampler: *sampler,
            ..whole
        };
        // SAFETY: inside the memory.
        let to = unsafe { results.add(16 * i) };
        list = s
            .draw(list, checked)
            .put(OP_COPY_T2B, read(rt, *at, *at, to));
    }
    let list = list.end();
    // SAFETY: the C side's counters.
    let waits = || unsafe { vka_swbcn_n[1].load(SeqCst) };
    let before = waits();
    s.queue = Some(Queue::new());
    let ok = run(&list, SECONDS_2);
    let slow = waits().wrapping_sub(before) as c_int;
    let got = |i: usize| (word(results, 16 * i), drawn(checks[i].3));
    let off = |i: usize| {
        let (got, want) = got(i);
        rgba8_max_diff(got, want)
    };
    let most = (0..checks.len()).map(off).max().unwrap_or(0);
    out.number("bcn_copy_max_diff", most);
    out.number("slow_path_waits", slow);
    // The whole-level copies also wrote the blocks into the textures' block-linear storage (vka_tex_b2t_mirror): block 0,0 sits at its
    // start. Checked where the pool is placed memory, which the mirror needs; a part of a level (the 8x8 one) is not mirrored, so the
    // first texture's first block stays red.
    let first = |i: usize| {
        // SAFETY: a texture's storage.
        unsafe { textures[i].0.mem.cast::<u64>().read_volatile() }
    };
    let mirrored = s.pool.placed.then(|| {
        let right = [RED, MAGENTA, HALF].iter().enumerate();
        ok && right.into_iter().all(|(i, c)| first(i) == u64::from(*c))
    });
    if let Some(right) = mirrored {
        out.flag("mirror_ok", right);
    }
    let path = out.path.clone();
    let said = if !ok {
        Err("submission did not finish".into())
    } else if mirrored == Some(false) {
        let first = [0, 1, 2].map(|i| (first(i) as u16).swap_bytes());
        Err(format!(
            "storage mirror: first blocks {:04x} {:04x} {:04x} (want red, magenta, half)",
            first[0], first[1], first[2]
        ))
    } else if let Some(i) = (0..checks.len()).find(|i| off(*i) > 1) {
        let (got, want) = got(i);
        Err(format!(
            "{}: {got:08x}, want {want:08x} (max diff {most}, {path}, slow waits {slow})",
            checks[i].4
        ))
    } else {
        let n = checks.len();
        Ok(format!(
            "{n} checks, max diff {most}/255 ({path}, slow waits {slow})"
        ))
    };
    s.queue = None;
    drop(textures);
    said
}

/// The self-test's clear and read-back: a target cleared, a square of it cleared white, and one texel read from each.
pub(super) fn clears(_: &mut Suite, out: &mut Outcome) -> Status {
    let Some(pool) = Pool::new(16 * MIB, c"conformance gfx.clear.readback") else {
        out.detail = "pool alloc failed".into();
        return Status::Fail;
    };
    let rt = Image::new(texture(plain(RGBA8, COMPRESSIBLE, 1280, 720), pool.base));
    let (red, white) = ([1.0, 0.0, 0.0, 1.0], [1.0; 4]);
    let results = pool.at(4 * MIB);
    let list = List::default()
        .put(OP_SET_RT, target(rt.address()))
        .put(OP_SCISSOR, ALL)
        .put(OP_CLEAR_COLOR, colour(red))
        .put(OP_SCISSOR, scissor(64, 64, 128, 128))
        .put(OP_CLEAR_COLOR, colour(white))
        .put(OP_SCISSOR, ALL)
        .put(OP_COPY_T2B, read(rt.address(), 1200, 650, results))
        .put(
            OP_COPY_T2B,
            read(rt.address(), 100, 100, pool.at(4 * MIB + 16)),
        )
        .end();
    let queue = Queue::new();
    let ok = run(&list, SECONDS_2);
    let (full, square) = (word(results, 0), word(results, 16));
    let (want_full, want_square) = (rgba8(red), rgba8(white));
    let (off_full, off_square, right) =
        check_clear_readback(full, square, want_full, want_square, 1);
    if ok {
        out.number("full_px_diff", off_full);
        out.number("scissor_px_diff", off_square);
        out.flag("readback_ok", right);
    }
    drop(queue);
    out.detail = format!(
        "clear/readback full={full:08x}(want {want_full:08x} diff={off_full}) scissor={square:08x}(want {want_square:08x} diff={off_square}) fence={}",
        if ok { "done" } else { "timed out" }
    );
    if ok && right && off_full <= 1 && off_square <= 1 {
        Status::Pass
    } else {
        Status::Fail
    }
}

/// Two targets under way: their list and its fence.
struct Under {
    fence: u64,
    _list: List,
    _targets: [Image; 2],
}

/// 200 frames, each with two targets of its own over the same memory, cleared; eight frames are under way at once.
pub(super) fn targets_come_and_go(_: &mut Suite, out: &mut Outcome) -> Status {
    let Some(pool) = Pool::new(16 * MIB, c"conformance tex.rt_linger") else {
        out.detail = "pool alloc failed".into();
        return Status::Fail;
    };
    let results = pool.at(12 * MIB);
    let queue = Queue::new();
    let mut slots: [Option<Under>; 8] = Default::default();
    let mut bad = 0;
    let done = |slot: &mut Option<Under>, bad: &mut c_int| {
        if let Some(under) = slot.take() {
            *bad += c_int::from(gpb_wait(under.fence, SECONDS_2) == 0);
        }
    };
    const FRAMES: usize = 200;
    let mut before = 0.0;
    for i in 0..FRAMES {
        let slot = &mut slots[i % 8];
        done(slot, &mut bad);
        if i == 16 {
            before = resident();
        }
        gpb_set_frame(i as u64 + 1);
        let side = |odd| if odd { 256 } else { 192 };
        let new =
            |w, h, offset| Image::new(texture(plain(RGBA8, COMPRESSIBLE, w, h), pool.at(offset)));
        let targets = [
            new(side(i & 1 != 0), side(i & 2 != 0), 0),
            new(256, 256, 4 * MIB),
        ];
        let [one, two] = [targets[0].address(), targets[1].address()];
        let first = [(i % 17) as f32 / 16.0, 0.25, 0.75, 1.0];
        let second = [0.125, (i % 13) as f32 / 12.0, 0.5, 1.0];
        let mut list = List::default()
            .put(OP_SET_RT, target(one))
            .put(OP_SCISSOR, ALL)
            .put(OP_CLEAR_COLOR, colour(first))
            .put(OP_SET_RT, target(two))
            .put(OP_CLEAR_COLOR, colour(second));
        let checked = i % 25 == 24;
        if checked {
            list = list
                .put(OP_COPY_T2B, read(one, 8, 8, results))
                .put(OP_COPY_T2B, read(two, 8, 8, pool.at(12 * MIB + 16)));
        }
        let list = list.end();
        *slot = Some(Under {
            fence: submit(&list),
            _list: list,
            _targets: targets,
        });
        if checked {
            let fence = slot.as_ref().map_or(0, |under| under.fence);
            bad += c_int::from(gpb_wait(fence, SECONDS_2) == 0);
            let (one, two) = (word(results, 0), word(results, 16));
            let (.., right) = check_clear_readback(one, two, rgba8(first), rgba8(second), 1);
            bad += c_int::from(!right);
            *slot = None;
        }
    }
    slots.iter_mut().for_each(|slot| done(slot, &mut bad));
    gpb_finish();
    drop(queue);
    let drift = resident() - before;
    out.number("iterations", FRAMES);
    out.number("bad_count", bad);
    out.decimal("rss_delta_mb", drift, 3);
    if bad != 0 || drift > 8.0 {
        out.detail = format!("200 rapid RT cycles bad={bad} rss_delta={drift:.2} MiB");
        return Status::Fail;
    }
    out.detail = format!("200 rapid RT create/draw/linger cycles rss_delta={drift:.2} MiB");
    Status::Pass
}
