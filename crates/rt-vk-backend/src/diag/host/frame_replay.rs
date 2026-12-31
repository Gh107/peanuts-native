// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame replayer on the phone: replays a frame captured with `DM_NVN_CAPTURE` on Android ([`super::capture`]) against this
//! build's Vulkan replay, without the game, and compares the presented frame with the live one. It lives in `libnxhost.so`
//! (`nxhost_replay`); `app/host/nxreplay.c` is the executable that runs it from adb shell
//! (`peanuts-docs/development/android/TESTING.md`, "Frame capture and replay"):
//!
//! `nxreplay <capture> [--warm n] [--repeat n] [--max-pixels n] [--png path | --no-png] [--list] [--dump serial,...] [--dump-rt]
//! [--dump-gpu] [--out dir] [--no-flip] [--sync]`
//!
//! - `--warm n`: n replays in one process, each after the one before (pipelines and images made by the first are kept: the
//!   steady-state time); `--repeat n`: n fresh processes. Each prints the submissions' CPU time (recording: `gpb_sub_begin` to
//!   `vkQueueSubmit`), the frame's GPU time (timestamps), the wall time to the last fence and the draws.
//! - `--list`: the textures the frame's records name, with their images; `--dump`: PNGs of those serials' level 0; `--dump-rt`: of
//!   every colour image the GPU wrote among them; `--dump-gpu`: of every colour image the GPU wrote, named by the records or not
//!   (intermediate targets: a scene before its upscaler).
//!
//! Exit status: 0 the frame equals the live one (within `--max-pixels`), 1 it differs, 2 the capture cannot be replayed by this
//! build (a `[RED]` line).

/// A line on the standard output, and the end: this build cannot replay the capture.
macro_rules! fail {
    ($($arg:tt)*) => {{
        println!("[RED] nxreplay: {}", format_args!($($arg)*));
        leave(2)
    }};
}

mod args;
mod file;
mod pictures;
mod state;

use super::super::capture::images::{ContentsHead, KindRow};
use super::super::capture::memory::{ChangeHead, RegionHead, hash};
use super::super::capture::objects::{DescPoolRow, PoolRow, ProgramRow};
use super::super::capture::registry::{SamplerRow, TextureRow};
use super::super::capture::*;
use super::super::cfmt::strtol;
use super::super::replay::pn_vkb_replay_median;
use super::capture::{
    Commands, HostBuffer, INTERFACE, RecordOps, VERSION, copy_image, digest, interfaces, level_0,
    picture, pn_nvn_cap_layout, pn_nvn_cap_record, staging_bytes, subresources, tag,
};
use super::replay::*;
use super::rg_facts::vka_rg_log_summary;
use super::{library_chains, png, say, scene, text};
use args::*;
use file::*;
use pictures::*;
use rt_config::log::Hex;
use rt_ir::objects::{PnNvnDescriptorPool, PnNvnMemoryPool, PnNvnProgram, PnNvnSync, PnNvnTexture};
use rt_ir::{IR_SCHEMA_VERSION, OP_FENCE_SYNC, OP_WAIT_EVENT, OP_WAIT_SYNC};
use rt_texture::image::PnTexImg;
use state::*;
use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int, c_void};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Instant;

const PAGE: usize = 4096;

/// Without destructors: the device and placed memory go with the process.
fn leave(code: c_int) -> ! {
    let _ = std::io::stdout().flush();
    // SAFETY: ends the process.
    unsafe { libc::_exit(code) }
}

unsafe extern "C" {
    // crash.c
    fn crash_install();
    // rt-nvn, rt-memory
    fn pn_nvn_cap_texture(t: *mut PnNvnTexture, ops: *const RecordOps, ctx: *mut c_void) -> c_int;
    fn pn_nvn_prog_set(p: *const PnNvnProgram, owned: bool, key: *const [u8; 8], ok: u8);
    safe fn pn_nvn_rec_note_waits();
    safe fn nvn_serial_floor(serial: u64);
    fn nvn_pool_note(pool: *const c_void);
    fn nvn_dpool_base_set(pool: *const c_void, texture: c_int, sampler: c_int);
    fn nvn_dirty_add_range(mem: *const c_void, size: usize);
}

/// The generic host's profile loader (`profile_rt.h`): a host built for one title has none, and its profile in it.
#[repr(C)]
#[derive(Clone, Copy)]
struct ProfileLoader {
    load: Option<unsafe extern "C" fn(path: *const c_char) -> *const c_char>,
    overrides: Option<unsafe extern "C" fn(out: *mut c_char, n: usize)>,
    seed: Option<unsafe extern "C" fn(path: *const c_char) -> *const c_char>,
}

// Weak references, which are null where nothing has the name. Rust has no stable way to say that.
#[cfg(not(target_vendor = "apple"))]
std::arch::global_asm!(
    ".pushsection .data.rel.ro.pn_profile_rt,\"aw\"",
    ".balign 8",
    ".weak profile_rt_load",
    ".weak profile_rt_env_overrides",
    ".weak profile_rt_load_seed",
    ".globl pn_profile_rt",
    ".hidden pn_profile_rt",
    "pn_profile_rt:",
    ".quad profile_rt_load",
    ".quad profile_rt_env_overrides",
    ".quad profile_rt_load_seed",
    ".popsection",
);

#[cfg(not(target_vendor = "apple"))]
fn profile_loader() -> ProfileLoader {
    unsafe extern "C" {
        static pn_profile_rt: ProfileLoader;
    }
    // SAFETY: the table above: null, or a function of its type (`profile_rt.h`).
    unsafe { pn_profile_rt }
}

#[cfg(target_vendor = "apple")]
fn profile_loader() -> ProfileLoader {
    unsafe extern "C" {
        fn profile_rt_load(path: *const c_char) -> *const c_char;
        fn profile_rt_env_overrides(out: *mut c_char, n: usize);
        fn profile_rt_load_seed(path: *const c_char) -> *const c_char;
    }
    ProfileLoader {
        load: Some(profile_rt_load),
        overrides: Some(profile_rt_env_overrides),
        seed: Some(profile_rt_load_seed),
    }
}

/// The lists of a submission: its segments decoded, and the handles in their order.
fn submission(s: &mut State, chunks: &[Chunk], submit: u32) -> Vec<u64> {
    let mine = || chunks.iter().filter(move |c| c.submit == submit);
    s.segments.clear();
    let mut top = vec![];
    for c in mine() {
        if c.tag == SEGM {
            let (i, len) = (c.word(0) as usize, c.word(4) as usize);
            if i >= s.segments.len() {
                s.segments.resize(i + 1, vec![]);
            }
            let mut words = vec![0u64; len.div_ceil(8) + 1];
            // SAFETY: room for them.
            unsafe {
                let to = words.as_mut_ptr().cast::<u8>();
                to.copy_from_nonoverlapping(c.bytes()[8..8 + len].as_ptr(), len);
            }
            s.segments[i] = words;
        }
        if c.tag == SUBM {
            top = (0..c.word(0) as usize)
                .map(|i| c.word(4 + 4 * i) as usize)
                .collect();
        }
    }
    let me = std::ptr::from_mut(s);
    for c in mine().filter(|c| c.tag == SEGM) {
        let (i, len) = (c.word(0), c.word(4) as usize);
        // SAFETY: the state, whose segments keep their memory while they are decoded: each record names others by address.
        unsafe {
            let at = (&mut (*me).segments)[i as usize].as_mut_ptr().cast::<u8>();
            let mut o = 0;
            while o < len {
                let [op, size] = at.add(o).cast::<[u32; 2]>().read_unaligned();
                if size < 8 || o + size as usize > len {
                    fail!("submit {submit} segment {i}: corrupt record at {o}");
                }
                if pn_nvn_cap_record(op, at.add(o + 8), size, &DECODE, me.cast()) == 0
                    || (*me).bad != 0
                {
                    fail!("submit {submit} segment {i}: op {op} at {o} does not decode");
                }
                // Capture replay submits decoded lists without calling the NVN command recorders.
                if matches!(op, OP_FENCE_SYNC | OP_WAIT_SYNC | OP_WAIT_EVENT) {
                    pn_nvn_rec_note_waits();
                }
                o += size as usize;
            }
        }
    }
    let handle = |(i, seg): (usize, &usize)| {
        let segment = s.segments.get(*seg).filter(|s| !s.is_empty());
        let Some(segment) = segment else {
            fail!("submit {submit}: handle {i} names no segment");
        };
        segment.as_ptr().expose_provenance() as u64
    };
    top.iter().enumerate().map(handle).collect()
}

/// What changed before a submission, put in place.
fn apply_state(s: &mut State, chunks: &[Chunk], submit: u32) {
    for c in chunks.iter().filter(|c| c.submit == submit) {
        // SAFETY: rows of the chunk, whose textures were decoded when it was loaded.
        unsafe {
            match c.tag {
                PADD if submit > 1 => s.add_pools(c),
                PDIF => {
                    let mut o = 0;
                    let bytes = c.bytes();
                    const HEAD: usize = size_of::<ChangeHead>();
                    while o + HEAD <= bytes.len() {
                        let h = bytes[o..].as_ptr().cast::<ChangeHead>().read_unaligned();
                        let (offset, len) = (h.offset as usize, h.len as usize);
                        let region = s.regions.get(h.region as usize);
                        let region = region.filter(|r| (offset + len) as u64 <= r.size);
                        let Some(r) = region.filter(|_| o + HEAD + len <= bytes.len()) else {
                            fail!("a pool change outside its region");
                        };
                        dm_guest_write_prepare(r.mem.add(offset).cast(), len);
                        r.mem
                            .add(offset)
                            .copy_from_nonoverlapping(bytes[o + HEAD..].as_ptr(), len);
                        o += HEAD + len;
                    }
                }
                TREG => {
                    for e in c
                        .rows::<TextureRow>(0)
                        .filter(|e| (&raw const (**e).ok).read() != 0)
                    {
                        let e = &*e;
                        let view = if e.has_view != 0 {
                            e.view.as_ptr().cast()
                        } else {
                            null()
                        };
                        if e.image != 0 {
                            gpb_reg_image(e.id, &e.texture, view);
                        } else {
                            gpb_reg_tex(e.id, &e.texture, view);
                        }
                    }
                }
                SREG => c.rows::<SamplerRow>(0).for_each(|e| {
                    let e = e.read_unaligned();
                    gpb_reg_samp(e.id, &e.sampler);
                }),
                TPIX => s.fill_texture(c),
                _ => {}
            }
        }
    }
}

/// An empty submission in this frame: the replay does what is due before it records.
fn settle(frame: u64) {
    gpb_set_frame(frame);
    gpb_sub_begin();
    gpb_sub_commit();
    gpb_finish();
}

/// The draws, the skipped ones, the dispatches and the pipelines made so far.
fn draw_counts() -> [u64; 4] {
    let mut c = [0; 4];
    let [draws, skipped, dispatches, pipes] = &mut c;
    // SAFETY: room for them.
    unsafe { vka_draw_stats(draws, skipped, dispatches, pipes) };
    c
}

fn milliseconds(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}

/// How a frame's pixels differ from the live one's: how many, by how much at the most, and where.
#[derive(Clone, Copy)]
struct Apart {
    pixels: u64,
    most: u8,
    x: [u32; 2],
    y: [u32; 2],
}

fn apart(live: &[u8], mine: &[u8], [w, h]: [u32; 2]) -> Apart {
    let mut a = Apart {
        pixels: 0,
        most: 0,
        x: [u32::MAX, 0],
        y: [u32::MAX, 0],
    };
    let texel = mine.len() / (w as usize * h as usize);
    for (i, (a_px, b_px)) in live
        .chunks_exact(texel)
        .zip(mine.chunks_exact(texel))
        .enumerate()
    {
        let most = a_px
            .iter()
            .zip(b_px)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        if most != 0 {
            let (x, y) = (i as u32 % w, i as u32 / w);
            a.pixels += 1;
            a.most = a.most.max(most);
            a.x = [a.x[0].min(x), a.x[1].max(x)];
            a.y = [a.y[0].min(y), a.y[1].max(y)];
        }
    }
    a
}

/// Pool blocks after the frame against the live run's.
fn compare_blocks(s: &State, chunks: &[Chunk]) {
    let (mut live_only, mut replay_only, mut both, mut blocks) = (0u64, 0u64, 0u64, 0u64);
    for c in chunks.iter().filter(|c| c.tag == PHSH) {
        let mut o = 0;
        while o + 8 <= c.size {
            let (region, n) = (c.word(o) as usize, c.word(o + 4) as usize);
            o += 8;
            for k in 0..n {
                if o + 8 > c.size {
                    break;
                }
                let live = u64::from(c.word(o)) | u64::from(c.word(o + 4)) << 32;
                o += 8;
                let Some(r) = s.regions.get(region).filter(|r| !r.mem.is_null()) else {
                    continue;
                };
                let at = k * PAGE;
                let len = PAGE.min(r.size as usize - at);
                // SAFETY: a block of the region and of its captured bytes.
                let [before, after] = [r.orig, r.mem.cast_const()]
                    .map(|p| hash(unsafe { std::slice::from_raw_parts(p.add(at), len) }));
                blocks += 1;
                if after == live {
                    continue;
                }
                if live != before && after == before {
                    live_only += 1;
                } else if live == before {
                    replay_only += 1;
                } else {
                    both += 1;
                }
            }
        }
    }
    println!(
        "pool blocks after the frame: {} of {blocks} differ from the live run ({live_only} written only live, {replay_only} only in the replay, {both} in both with other bytes)",
        live_only + replay_only + both
    );
}

/// `nxreplay`'s `main` (see above).
///
/// # Safety
///
/// `argv` has `argc` strings.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_replay(argc: c_int, argv: *const *const c_char) -> c_int {
    // SAFETY: the caller's strings; the handler of crashes.
    let argv: Vec<OsString> = unsafe {
        crash_install();
        let argv = std::slice::from_raw_parts(argv, argc.max(0) as usize);
        let owned = |s: &*const c_char| OsStr::from_bytes(CStr::from_ptr(*s).to_bytes()).into();
        argv.iter().map(owned).collect()
    };
    let Some(a) = args(&argv) else {
        let me = argv.first().map_or("".into(), |s| s.to_string_lossy());
        eprintln!(
            "usage: {me} <capture> [--warm n] [--repeat n] [--max-pixels n] [--png path | --no-png] [--profile path] [--list] [--dump serial,...] [--dump-rt] [--dump-gpu] [--out dir] [--no-flip] [--sync]"
        );
        return 2;
    };
    // (as C's strtoull)
    let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
    let max_pixels = a.max_pixels.as_bytes();
    let max_pixels = &max_pixels[..digits(max_pixels)];
    let max_pixels: u64 = std::str::from_utf8(max_pixels).map_or(0, |s| s.parse().unwrap_or(0));
    let out = a.out.clone().unwrap_or_else(|| folder(a.path.as_os_str()));
    if a.repeat > 1 {
        return repeated(&a, &out);
    }
    let started = Instant::now();
    // the replay's own objects take serials above the capture's (peanuts-docs/reference/nvn-objects.md)
    nvn_serial_floor(1 << 61);
    let chunks = chunks(&a.path);
    let of = |tag| chunks.iter().filter(move |c| c.tag == tag);
    let last = |tag| of(tag).next_back().map(Chunk::bytes);
    let shown_path = a.path.display();
    let (Some(head), Some(layout)) = (last(HEAD), last(LAYT)) else {
        fail!("{shown_path}: no header");
    };
    let state = last(STAT).unwrap_or_default();
    let title = shown(head, "title", "");
    let chain = shown(head, "chain", "?");
    if !load_profile(&a, head, &title) {
        return 2;
    }
    let backend = shown(head, "backend", "metal");
    if backend != "vulkan" {
        fail!(
            "the capture is of the {backend} replay: this replayer replays Android captures (DM_NVN_CAPTURE on the phone)"
        );
    }
    // SAFETY: the profile's title ID and the layout's text, which stay.
    let (game, same_layout) = unsafe {
        let mine = CStr::from_ptr(pn_nvn_cap_layout()).to_bytes();
        (text(vka_replay_device().game), layout == mine)
    };
    if title != game {
        fail!("the capture is of {title}, this replayer is built for {game}");
    }
    if !same_layout {
        fail!(
            "the capture's record layout differs from this build's (nvn_obj.h or ir/ops.toml changed since the capture): capture again"
        );
    }
    if value(head, "iface").map(number) != Some(INTERFACE) {
        fail!("the capture's shader interface hashes are of another kind: capture again");
    }
    // the IR schema the records follow (ir/ops.toml); a capture without the line predates it and has schema 1's records, as the layout
    // check above holds
    if let Some(v) = value(head, "ir_schema")
        && number(v) as u32 != IR_SCHEMA_VERSION
    {
        fail!(
            "the capture's command IR is schema {}, this build reads schema {IR_SCHEMA_VERSION}: capture again",
            String::from_utf8_lossy(v)
        );
    }
    println!(
        "capture {shown_path}: {title} frame {}, build {}, host {}, chain {chain} (this build: chain {})",
        shown(head, "frame", "?"),
        shown(head, "build", "?"),
        shown(head, "commit", "?"),
        library_chains()[0].to_string_lossy()
    );
    apply_env(head);
    set_unset("DM_VK_STATS", "0"); // frame numbers jump between replays: no every-300-frames lines
    set_unset("DM_VK_PREWARM", "0"); // no background pipeline making beside the replay's timings (vka_pso.c prewarm list)
    // pipelines on the frame path: the first replay skipped the draws whose pipeline was still being made
    set_unset("DM_VK_PSO_ASYNC", "0");
    library_and_cache(head);
    if vka_init() == 0 {
        fail!("no Vulkan device");
    }
    let lower_left = value(state, "origin_ll").map_or(1, number);
    gpb_set_origin_lower_left(lower_left);
    if let Some(v) = value(state, "depth_zero") {
        gpb_set_depth_zero(number(v));
    }
    if let Some(v) = value(state, "nvn2") {
        vka_set_nvn2(number(v)); // the replayer loads no sdk module, so dm_sdk_ounce() cannot tell
    }
    let queue_lower_left = value(state, "queue_origin_ll").map_or(1, number);
    let (mut s, submits, present) = load(&chunks, &a.path);
    let mut marked = 0;
    let mut unregistered = 0;
    // SAFETY: rows of the chunks, aligned as the file's are, decoded where they lie.
    unsafe {
        for k in of(TKND).flat_map(|c| c.rows::<KindRow>(0)) {
            if s.texture_found(&raw mut (*k).texture) && (*k).kind & 2 != 0 {
                gpb_tex_cpu_written(&raw const (*k).texture);
                marked += 1;
            }
        }
        for e in of(TREG).flat_map(|c| c.rows::<TextureRow>(0)) {
            if (*e).ok == 0 {
                continue;
            }
            let live = (*e).texture.mem.addr() as u64;
            // (a live address the capture could not place lies outside every pool)
            let known = live == 0 || is_address(live);
            if !(s.texture_found(&raw mut (*e).texture) && known) {
                if unregistered < 4 {
                    println!(
                        "[RED] nxreplay: texture registry entry {} (ser={}): its storage is in no captured region: left unregistered",
                        (*e).id,
                        (*e).texture.serial
                    );
                }
                unregistered += 1;
                (*e).ok = 0;
            }
        }
    }
    for c in of(PADD).filter(|c| c.submit <= 1) {
        s.add_pools(c);
    }
    if s.bad != 0 {
        fail!(
            "{} captured pointers (pools, descriptor pools) name no captured object or region",
            s.bad
        );
    }
    if unregistered != 0 {
        println!(
            "{unregistered} texture registry entries left unregistered (storage in no captured region)"
        );
    }
    s.check_programs(&chain);
    println!(
        "loaded in {:.0} ms: {} regions ({:.0} MB, {} not at their live address), {} pools, {} textures, {} programs, {} descriptor pools, {submits} submits; {marked} CPU-written textures marked",
        milliseconds(started),
        s.regions.len(),
        s.regions.iter().map(|r| r.size).sum::<u64>() as f64 / 1048576.0,
        s.moved,
        s.seen_pools.len(),
        s.textures.len(),
        s.programs.len(),
        s.desc_pools.len()
    );
    // what each submit takes before it: if nothing, the replay need not wait for the GPU in between
    let changes = |submit| {
        let state = |c: &&Chunk| matches!(c.tag, PADD | PDIF | TREG | SREG | TPIX);
        chunks
            .iter()
            .filter(state)
            .any(|c| c.submit.min(submits + 1) == submit)
    };
    let live = last(LPIX);
    let hex = |md: &[u8; 32]| md.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let name = a.path.as_os_str().as_bytes();
    let name = &name[name.iter().rposition(|c| *c == b'/').map_or(0, |i| i + 1)..];
    let (mut same_all, mut ok_all, mut worst) = (true, true, 0);
    let mut times: [Vec<f64>; 3] = Default::default();
    for rep in 0..a.warm {
        let number = a.index + rep;
        let frame = 1_000_000 + 4 * (a.index as u64 * 1000 + rep as u64);
        let passes = passes_opened();
        if rep != 0 {
            let from = Instant::now();
            let restored = s.restore();
            vka_shadow_replay_reset();
            println!(
                "replay {number}: {:.1} MB of pool memory restored to the capture's in {:.0} ms",
                restored as f64 / 1048576.0,
                milliseconds(from)
            );
        }
        let filled = s.filled;
        let (mut recording, mut applying, mut preparing) = (0.0, 0.0, 0.0);
        let (mut before, mut wall) = ([0; 4], Instant::now());
        for submit in 1..=submits {
            let from = Instant::now();
            apply_state(&mut s, &chunks, submit);
            let handles = submission(&mut s, &chunks, submit);
            applying += milliseconds(from);
            if submit == 1 {
                // untimed: what the captured state makes the replay do before it records (images of the registered textures made and
                // uploaded, descriptors written)
                let from = Instant::now();
                settle(frame - 1);
                preparing = milliseconds(from);
                (before, wall) = (draw_counts(), Instant::now());
            }
            let from = Instant::now();
            gpb_set_frame(frame);
            gpb_set_queue_origin_lower_left(queue_lower_left);
            gpb_sub_begin();
            // SAFETY: the submission's lists, which stay until the GPU is done with them (below).
            unsafe {
                gpb_sub_index(handles.as_ptr(), handles.len() as c_int);
                for (i, h) in handles.iter().enumerate() {
                    let rest = &handles[i + 1..];
                    gpb_exec_rest(rest.as_ptr(), rest.len() as c_int);
                    gpb_exec(std::ptr::with_exposed_provenance(*h as usize));
                }
                gpb_exec_rest(null(), 0);
            }
            gpb_sub_commit();
            recording += milliseconds(from);
            if a.sync || submit == submits || changes(submit + 1) {
                gpb_finish(); // the capture read the next submit's inputs after the GPU finished this one
            }
        }
        let wall = milliseconds(wall);
        let after = draw_counts();
        settle(frame + 1); // collects the frame's GPU timestamps
        let gpu = gpb_gpu_ms(frame);
        let mut shown = present.tex;
        // SAFETY: a pointer the capture encoded.
        if !unsafe { s.object(PN_VKB_CAP_TEXTURE, &mut shown, null_mut(), 0) } {
            fail!("the presented texture is not in the capture");
        }
        let to = Pictures {
            folder: &out,
            name: OsStr::from_bytes(name),
            replay: number,
            flip: !a.no_flip && lower_left != 0,
        };
        let png = match &a.png {
            Some(png) => CString::new(png.as_bytes()).unwrap_or_default(),
            None if a.no_png => CString::default(),
            None => to.path(&format!(".replay{number}.png")),
        };
        let shown = std::ptr::with_exposed_provenance::<PnNvnTexture>(shown as usize);
        // SAFETY: a texture of the capture.
        let Some((mine, pixels)) = (unsafe { digest(shown, Some(&png), to.flip) }) else {
            fail!("the presented texture cannot be read back");
        };
        let (w, h) = (mine.width, mine.height);
        let same = mine.sha256 == present.sha256;
        same_all &= same;
        let comparable = !same
            && [w, h, mine.pixfmt] == [present.width, present.height, present.pixfmt]
            && w != 0
            && h != 0;
        let live = live.filter(|l| comparable && l.len() == pixels.len());
        let differs = live.map(|l| apart(l, &pixels, [w, h]));
        let ok = same || differs.is_some_and(|d| d.pixels <= max_pixels);
        ok_all &= ok;
        if let Some(d) = differs {
            worst = worst.max(d.pixels);
            println!(
                "replay {number}: {} pixels differ from the live frame (largest byte difference {}, x {}-{} y {}-{})",
                d.pixels, d.most, d.x[0], d.x[1], d.y[0], d.y[1]
            );
        }
        println!(
            "replay {number}: digest {} {} live {} ({w}x{h} VkFormat {}){}{}",
            hex(&mine.sha256),
            if same { "==" } else { "!=" },
            hex(&present.sha256),
            mine.pixfmt,
            if png.is_empty() { "" } else { " → " },
            png.to_string_lossy()
        );
        println!(
            "replay {number}: submits CPU {recording:.2} ms (recording, {submits} submits), GPU {gpu:.2} ms, wall {wall:.2} ms to the last fence; {} draws ({} skipped), {} dispatches, {} render passes, {} pipelines made; before the frame: {applying:.1} ms applying the captured state ({} images filled), {preparing:.1} ms preparing",
            after[0] - before[0],
            after[1] - before[1],
            after[2] - before[2],
            passes_opened() - passes,
            after[3] - before[3],
            s.filled - filled
        );
        if rep != 0 || a.warm == 1 {
            times[0].push(recording);
            if gpu >= 0.0 {
                times[1].push(gpu);
            }
            times[2].push(wall);
        }
        if rep == 0 {
            compare_blocks(&s, &chunks);
        }
        if rep == a.warm - 1 {
            if a.list || a.dump.is_some() || a.dump_targets {
                dump_named(&s, &a, &to);
            }
            if a.dump_gpu || a.dump.is_some() {
                dump_live(&a, &to);
            }
        }
    }
    vka_pso_save(1);
    if a.warm > 1 {
        let best = |t: &Vec<f64>| t.iter().copied().fold(f64::INFINITY, f64::min);
        let [cpu, gpu, wall] = &times;
        println!(
            "best of the warm replays: submits CPU {:.2} ms, GPU {:.2} ms, wall {:.2} ms",
            best(cpu),
            if gpu.is_empty() { -1.0 } else { best(gpu) },
            best(wall)
        );
        // SAFETY: the samples and their count.
        let median =
            |t: &mut Vec<f64>| unsafe { pn_vkb_replay_median(t.as_mut_ptr(), t.len() as c_int) };
        let [cpu, gpu, wall] = &mut times;
        println!(
            "median of the warm replays: submits CPU {:.2} ms, GPU {:.2} ms, wall {:.2} ms",
            median(cpu),
            median(gpu),
            median(wall)
        );
    }
    // the pass planner's shadow over this process's replays (DM_VK_RG_SHADOW), the line testlab corpus reports per frame
    vka_rg_log_summary();
    if same_all {
        println!("MATCH: the replayed frame equals the live frame");
    } else if ok_all {
        println!("MATCH within --max-pixels {max_pixels}: at most {worst} pixels differ");
    } else {
        println!(
            "[RED] MISMATCH: the replayed frame differs from the live frame{}",
            if live.is_some() {
                ""
            } else {
                " (compared by digest only)"
            }
        );
    }
    leave(c_int::from(!ok_all))
}
