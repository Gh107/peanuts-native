// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nxhost_vk_selftest` replays `rt-rendergraph`'s synthetic frames with shaders of its own. It checks clears, textured draws,
//! compute, readback, events and presentation without a game.

use super::super::conf_submit::List;
use super::replay::*;
use super::scene::*;
use super::{library_chains, red, say, vk};
use crate::texture::pn_vkb_samp_for_view;
use rt_config::PnConfigStrId;
use rt_config::log::Hex;
use rt_config::strings::pn_rt_config_str;
use rt_ir::objects::{PnNvnMemoryPool, PnNvnTexture};
use rt_ir::{OP_COPY_T2B, OP_COPY_T2T, PCopyB2t, PCopyT2t};
use rt_pso::{View, vka_shlib_open_abi, vka_shlib_str};
use rt_rendergraph::{PnTestFrame, pn_rg_test_commands, pn_rg_test_failures};
use rt_texture::layout::pn_tex_level_offset;
use rt_texture::res_scale::{PN_TEX_RS_ONE, pn_tex_rs_dim};
use rt_texture::sampler::PnTexSampler;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{null, null_mut};

const SECONDS_2: u64 = 2_000_000_000;
/// `NVNminFilter`, `NVNmagFilter`, `NVNwrapMode`.
const NEAREST: u8 = 0;
const LINEAR_FILTER: u8 = 1;
const NEAREST_MIPMAP_NEAREST: u8 = 2;
const REPEAT: u8 = 1;
const COMMANDS: usize = 8192;

/// Command memory of a submission, which the worker reads until its fence.
#[repr(align(8))]
struct Commands([u8; COMMANDS]);

fn wait_submission() -> bool {
    if gpb_wait(gpb_sub_commit(), SECONDS_2) != 0 {
        return true;
    }
    gpb_finish();
    false
}

/// Replays the list and waits for it.
fn replay(list: &List) -> bool {
    gpb_sub_begin();
    // SAFETY: a complete list, which stays until its fence is done.
    unsafe { gpb_exec(list.bytes()) };
    wait_submission()
}

/// A resident 16x16 mip copied into a new 32x32 texture, followed by a CPU fill of level 0 with no flush. Both are read back
/// through Vulkan.
///
/// # Safety
///
/// `rb` is 32 bytes of guest memory the GPU sees.
unsafe fn streamed_mip_test(rb: *mut u8) -> bool {
    /// `NVNmemoryPoolBuilder`
    #[repr(C)]
    struct Builder {
        device: *mut c_void,
        mem: *mut u8,
        size: u64,
        flags: u32,
    }
    type Initialize = unsafe extern "C" fn(*mut c_void, *const Builder) -> c_int;
    type Finalize = unsafe extern "C" fn(*mut c_void);
    // A real NVN pool: it has a liveness generation and its writes go through the same dirty-page tracking as the game's. The
    // implementations of rt-nvn, on this thread's own stack.
    // SAFETY: the functions of these names, or null.
    let (init, fini) = unsafe {
        (
            std::mem::transmute::<*const c_void, Option<Initialize>>(nvn_host_call(
                c"nvnMemoryPoolInitialize".as_ptr(),
            )),
            std::mem::transmute::<*const c_void, Option<Finalize>>(nvn_host_call(
                c"nvnMemoryPoolFinalize".as_ptr(),
            )),
        )
    };
    let (Some(init), Some(fini)) = (init, fini) else {
        return true;
    };
    let size = 2usize << 16;
    let mem = map(size);
    if mem.is_null() {
        return true;
    }
    // (an NVNmemoryPool is 0x100 bytes to a game)
    let mut storage = [0u64; 32];
    let pool = storage.as_mut_ptr().cast::<c_void>();
    let builder = Builder {
        device: null_mut(),
        mem,
        size: size as u64,
        flags: 0x2 | 0x20, // CPU_UNCACHED, GPU_CACHED
    };
    // SAFETY: the pool's object and memory outlive every use; the textures lie in it, 64 KiB each.
    unsafe {
        if init(pool, &builder) == 0 {
            libc::munmap(mem.cast(), size);
            return true;
        }
        let in_pool = |d, off: usize| {
            let mut t = texture(d, mem.add(off));
            t.pool = pool.cast::<PnNvnMemoryPool>();
            t.off = off as i64;
            t
        };
        let mut s = in_pool(plain(RGBA8, SPARSE, 16, 16), 0);
        let mut wide = plain(RGBA8, SPARSE, 32, 32);
        wide.levels = 2;
        let mut d = in_pool(wide, 65536);
        s.mem.write_bytes(0x55, s.L.size as usize);
        gpb_tex_init(&*s);
        gpb_tex_init(&*d);
        gpb_tex_cpu_written(&*s);
        gpb_tex_cpu_written(&*d);
        let level_1 = [1, 1 | 1 << 8, 0, 0, 0, 0, 0, 0]; // set_levels, base_level 1, one level
        let copy = PCopyT2t {
            src: address(&*s),
            dst: address(&*d),
            sv: [0; 8],
            dv: level_1,
            has_sv: 0,
            has_dv: 1,
            sr: [0, 0, 0, 16, 16, 1],
            dr: [0, 0, 0, 16, 16, 1],
            flags: 0,
        };
        let filled = pn_tex_level_offset(&d.d, 1) as usize;
        let mut ok = replay(&List::default().put(OP_COPY_T2T, copy).end());
        if ok {
            // Mark the pages and lift protection before writing (the selftest runs without the game's fault handler). No
            // gpb_tex_cpu_written, no descriptor change.
            dm_guest_write_prepare(d.mem.cast(), filled);
            d.mem.write_bytes(0xaa, filled);
            let read = PCopyB2t {
                src: rb.expose_provenance() as u64,
                tex: address(&*d),
                view: [0; 8],
                has_view: 0,
                r: [0, 0, 0, 1, 1, 1],
                flags: 0,
            };
            let coarse = PCopyB2t {
                src: read.src + 16,
                view: level_1,
                has_view: 1,
                ..read
            };
            let list = List::default().put(OP_COPY_T2B, read);
            ok = replay(&list.put(OP_COPY_T2B, coarse).end());
        }
        let fine = rb.cast::<u32>().read_unaligned();
        let coarse = rb.add(16).cast::<u32>().read_unaligned();
        let guest = d.mem.add(filled).read();
        ok = ok && fine == 0xaaaa_aaaa && coarse == 0x5555_5555 && guest == 0x55;
        say!(
            "selftest: streamed mip: fine {fine:08x}, copied {coarse:08x}, guest copy {guest:02x}: {}",
            if ok { "passed" } else { "FAILED" }
        );
        gpb_tex_release(&mut *s);
        gpb_tex_release(&mut *d);
        fini(pool);
        libc::munmap(mem.cast(), size);
        !ok
    }
}

/// # Safety
///
/// `rb` is the read-back's guest memory.
unsafe fn submit_texture(
    phase: u32,
    t: &PnNvnTexture,
    scaled: Option<&PnNvnTexture>,
    rb: *mut u8,
) -> bool {
    let mut cmd = Box::new(Commands([0; COMMANDS]));
    let frame = PnTestFrame {
        target: address(t),
        readback: rb.expose_provenance() as u64,
        ..Default::default()
    };
    // SAFETY: the test's room, and objects that outlive the submission.
    unsafe {
        if !pn_rg_test_commands(cmd.0.as_mut_ptr(), phase, frame, scaled.map_or(0, address)) {
            return false;
        }
        gpb_sub_begin();
        gpb_exec(cmd.0.as_ptr());
    }
    wait_submission()
}

/// # Safety
///
/// `mem` and `rb` are guest memory the GPU sees, room for the textures and the read-backs.
unsafe fn draw_texture_regressions(mem: *mut u8, rb: *mut u8) -> bool {
    let mut d = plain(RGBA8, COMPRESSIBLE, 32, 32);
    d.levels = 2;
    let mut t = texture(d, mem);
    // both mips are visible; only the sampler excludes the destination
    let pinned = PnTexSampler {
        min: NEAREST_MIPMAP_NEAREST,
        mag: NEAREST,
        aniso: 1.0,
        ..Default::default()
    };
    // SAFETY: objects and memory that outlive the submissions.
    unsafe {
        gpb_tex_init(&*t);
        gpb_reg_tex(301, &*t, null());
        gpb_reg_samp(6, &pinned);
        let scale = vka_rs_q;
        let mut scaled = (scale != PN_TEX_RS_ONE).then(|| {
            d.width = 129;
            d.levels = 1;
            let scaled = texture(d, mem.add(65536));
            gpb_tex_init(&*scaled);
            scaled
        });
        let queries = vka_oq_on() != 0;
        let mut ok = submit_texture(1, &t, scaled.as_deref(), rb);
        if let Some(scaled) = &mut scaled {
            let im = if ok {
                vka_tex_acquire(scaled.serial)
            } else {
                null_mut()
            };
            ok = im.as_ref().is_some_and(|im| {
                im.gpu_owned != 0
                    && im.w == pn_tex_rs_dim(129, scale)
                    && im.h == pn_tex_rs_dim(32, scale)
            });
            vka_tex_drop(im);
            if ok {
                ok = submit_texture(2, &t, Some(scaled), rb);
            }
            gpb_tex_release(&mut **scaled);
        }
        rb.add(128).cast::<[u64; 4]>().write_unaligned([1, 0, 2, 0]);
        if ok {
            ok = submit_texture(3, &t, None, rb);
        }
        let failures = if ok {
            let precise = vk::features()[vk::OCCLUSION_QUERY_PRECISE] != 0;
            let scale = if scale != PN_TEX_RS_ONE { scale } else { 0 };
            pn_rg_test_failures(rb, true, scale, queries, precise)
        } else {
            u32::MAX
        };
        say!(
            "selftest: DrawTexture failures (mip, samples, scale, condition): {}",
            Hex((failures >> 4).into())
        );
        gpb_tex_release(&mut *t);
        failures != 0
    }
}

/// What a run draws with.
struct Run {
    base: *mut u8,
    /// Whether the memory is mapped by the driver, where there are no placed maps.
    mapped: bool,
    bad: c_int,
}

const MIB: usize = 1 << 20;

impl Run {
    /// Guest memory: placed, else a mapped allocation where the driver put it. `None` = no address space.
    fn new(size: usize) -> Option<Self> {
        let base = map(size);
        if base.is_null() {
            red!("selftest: no address space");
            return None;
        }
        let mut run = Run {
            base,
            mapped: false,
            bad: 0,
        };
        // SAFETY: the mapping above.
        unsafe {
            gpb_pool_add(base.cast(), size as u64);
            // places the pool's pages (anonymous memory until now), as a game's pool once the GPU is given its address
            gpb_pool_need(base.cast(), size as u64, c"the selftest".as_ptr());
            let placed = placed(base, size);
            if !placed {
                // no placed maps (an emulator): the replay's draws are still checked, on a mapped allocation where the driver
                // put it. The placed check stays failed.
                gpb_pool_del(base.cast(), size as u64);
                let m = vka_mem_mapped(size);
                if !m.is_null() {
                    (run.base, run.mapped) = (m.cast(), true);
                }
            }
            say!(
                "selftest: {} MiB of guest memory at {:p}, {}",
                size >> 20,
                run.base,
                match (placed, run.mapped) {
                    (true, _) => "placed Vulkan memory",
                    (_, true) =>
                        "NOT placed (no placed maps): a mapped Vulkan allocation instead, for the other checks",
                    _ => "anonymous (no placed maps: the GPU cannot see it)",
                }
            );
            if !placed {
                run.bad += 1;
                gpb_pool_add(run.base.cast(), size as u64);
            }
            let mut bda = 0;
            if vka_pool_bda(run.base.addr() as u64 + 4096, &mut bda) != 0 {
                say!("selftest: pool byte 4096 at device address {}", Hex(bda));
            }
        }
        Some(run)
    }

    fn at(&self, mib: usize) -> *mut u8 {
        // SAFETY: inside the run's memory.
        unsafe { self.base.add(mib * MIB) }
    }
}

/// See `vk_android.h`: 0 when every step worked.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_vk_selftest(window: *mut c_void, frames: c_int) -> c_int {
    // SAFETY: the caller's window, and below the run's own objects and memory, which outlive every submission: the ring of
    // command lists waits for its fence.
    unsafe {
        if !window.is_null() {
            nxhost_set_window(window);
        }
        if vka_init() == 0 {
            red!("selftest: no Vulkan device");
            return 1;
        }
        let size = 64 * MIB;
        let Some(mut run) = Run::new(size) else {
            return 1;
        };
        // The window texture, at the pool's start. The checker and scissor checks read exact guest texels: VIDEO_DECODE targets
        // keep their native dimensions. draw_texture_regressions uses a separate scalable target for the first-write check.
        let keep = if vka_rs_q != PN_TEX_RS_ONE {
            VIDEO_DECODE
        } else {
            0
        };
        let mut t = texture(
            plain(RGBA8, DISPLAY | COMPRESSIBLE | keep, 1280, 720),
            run.base,
        );
        gpb_tex_init(&*t);
        let (rb, event) = (run.at(32), run.at(48).cast::<u32>());

        // The draw: a 64x64 linear RGBA8 checkerboard (8-texel cells, opaque white where the cell's x + y is even, transparent
        // black elsewhere: the alpha test, GREATER than 0.5, drops those) registered as texture ID 300 with sampler ID 5 (linear,
        // repeat), a triangle of three vertices (position xy, uv: 16 bytes each), the vertex stage's uniform buffer (rotation cos
        // / sin, scale) in four slots
        let (texels, vertices, uniforms) = (run.at(36), run.at(40), run.at(41));
        let storage = run.at(42).cast::<u32>();
        for i in 0..64 * 64 {
            let odd = (((i % 64) >> 3) + ((i / 64) >> 3)) & 1;
            texels
                .cast::<u32>()
                .add(i)
                .write(if odd != 0 { 0 } else { !0 });
        }
        let mut checker = plain(RGBA8, LINEAR, 64, 64);
        checker.stride = 256;
        let mut ct = texture(checker, texels);
        gpb_tex_init(&*ct);
        gpb_tex_cpu_written(&*ct);
        gpb_reg_tex(300, &*ct, null());
        gpb_reg_samp(
            5,
            &PnTexSampler {
                min: LINEAR_FILTER,
                mag: LINEAR_FILTER,
                wrap: [REPEAT; 3],
                lod_max: 1000.0,
                aniso: 1.0,
                ..Default::default()
            },
        ); // sampler chosen by the view format
        // a direct binding needs this sampler before any submission has made the bindless tables.
        if pn_vkb_samp_for_view(5, VK_RGBA8, null_mut()) == 0 {
            red!("selftest: no linear sampler for a direct texture binding");
            run.bad += 1;
        }
        // uv = position / 2 + 0.8125: the triangle's centre (the origin, the window's centre) samples texel (52, 52), the middle
        // of an even cell
        for (i, [x, y]) in [[-0.7f32, -0.6], [0.7, -0.6], [0.0, 0.8]]
            .into_iter()
            .enumerate()
        {
            let vertex = [x, y, x * 0.5 + 0.8125, y * 0.5 + 0.8125];
            vertices.cast::<[f32; 4]>().add(i).write(vertex);
        }

        let programs = programs();
        if let Err(NoPrograms::Library(why)) = &programs {
            red!("selftest: its own shader library is refused: {why}");
            run.bad += 1;
        }
        let shaders = programs.is_ok();
        run.bad += c_int::from(!shaders);
        let mut programs = programs.unwrap_or_else(|_| no_programs());
        let d = vka_replay_device();
        let yes = |on: c_int| if on != 0 { "yes" } else { "no" };
        say!(
            "selftest: shaders {}; push descriptors {}, vertex input dynamic state {}, null descriptors {}",
            if shaders { "made" } else { "MISSING" },
            yes(d.push_descriptors),
            yes(d.vertex_input),
            yes(d.null_descriptors)
        );

        vka_draw_force(1);
        // The worker retains each command pointer until its fence.
        let mut commands: Vec<Box<Commands>> =
            (0..4).map(|_| Box::new(Commands([0; COMMANDS]))).collect();
        let (queue, mut last, mut fences) = (nvn_new_serial(), 0, [0; 4]);
        let frames = frames.max(1);
        for f in 0..frames {
            let slot = f as usize & 3;
            if fences[slot] != 0 && gpb_wait(fences[slot], SECONDS_2) == 0 {
                run.bad += 1;
                break;
            }
            // a turn every 6 s, the aspect kept
            let a = (f64::from(f * 2) * std::f64::consts::PI / 360.0) as f32;
            let uniform = uniforms.add(256 * slot);
            let turn = [
                a.cos(),
                a.sin(),
                0.0,
                0.0,
                0.5 * 720.0 / 1280.0,
                0.5,
                0.0,
                0.0,
            ];
            uniform.cast::<[f32; 8]>().write(turn);
            let of = |p: *mut u8| p.expose_provenance() as u64;
            let frame = PnTestFrame {
                target: address(&*t),
                graphics: address(&*programs[0]),
                compute: address(&*programs[1]),
                vertices: of(vertices),
                uniform: of(uniform),
                storage: of(storage.cast()),
                event: of(event.cast()),
                readback: of(rb),
                frame: f as u32,
            };
            let list = commands[slot].0.as_mut_ptr();
            if !pn_rg_test_commands(list, 0, frame, 0) {
                run.bad += 1;
                break;
            }
            gpb_queue_activate(queue);
            gpb_sub_begin();
            gpb_exec(list);
            let fence = gpb_sub_commit();
            fences[slot] = fence;
            if f == 0 {
                let ok = gpb_wait(fence, SECONDS_2) != 0;
                let (mut draws, mut skipped, mut dispatches) = (0, 0, 0);
                vka_draw_stats(&mut draws, &mut skipped, &mut dispatches, null_mut());
                let failures = if ok {
                    pn_rg_test_failures(rb, false, 0, false, false)
                } else {
                    u32::MAX
                };
                say!(
                    "selftest: frame failures (window, checker, filter, scissor): {}, draws {draws}, dispatches {dispatches}",
                    Hex(failures.into())
                );
                let word = |i: usize| storage.add(i).read_volatile();
                let wrong = failures != 0
                    || event.read_volatile() != 1
                    || draws != 1
                    || dispatches != 1
                    || word(5) != 4005
                    || word(255) != 4255;
                run.bad += c_int::from(wrong);
            }
            let ticket = gpb_present(&*t, 1.0 / 60.0, null());
            if last != 0 {
                gpb_present_wait(last); // at most two presents in flight, as a double-buffered game
            }
            last = ticket;
        }
        gpb_present_flush();
        gpb_finish();
        run.bad += c_int::from(draw_texture_regressions(run.at(44), rb.add(128)));
        run.bad += c_int::from(streamed_mip_test(rb.add(64)));
        run.bad += c_int::from(!game_library());
        let mut line = [0 as c_char; 200];
        gpb_pso_line(line.as_mut_ptr(), line.len());
        say!(
            "selftest: {frames} frames presented to {}; {}; {}",
            if gpb_has_window() != 0 {
                "the window"
            } else {
                "no window (dropped)"
            },
            CStr::from_ptr(line.as_ptr()).to_string_lossy(),
            if run.bad != 0 { "FAILED" } else { "passed" }
        );
        for p in &mut programs {
            gpb_prog_release(&mut **p);
        }
        gpb_tex_release(&mut *ct);
        gpb_tex_release(&mut *t);
        gpb_pool_del(run.base.cast(), size as u64);
        if !run.mapped {
            libc::munmap(run.base.cast(), size);
        }
        vka_draw_force(0);
        run.bad
    }
}

/// `DM_VK_SHLIB=<a game's dmsh_vk.lib>`: every shader of it through this device's compiler (any game's library: the chain must
/// match, the game is not checked). False = one failed.
fn game_library() -> bool {
    let path = pn_rt_config_str(PnConfigStrId::Shlib);
    // SAFETY: null or a string that stays; the library stays open for good, its shaders point into it.
    unsafe {
        if path.is_null() || *path == 0 {
            return true;
        }
        let library: &mut View = Box::leak(Box::default());
        let [chain, vk_chain] = library_chains();
        let mut why = [0 as c_char; 256];
        let opened = vka_shlib_open_abi(
            library,
            path,
            chain.as_ptr(),
            vk_chain.as_ptr(),
            null(),
            null(),
            why.as_mut_ptr(),
            why.len(),
            c"".as_ptr(),
            None,
        );
        let path = CStr::from_ptr(path).to_string_lossy();
        if opened == 0 {
            let why = CStr::from_ptr(why.as_ptr()).to_string_lossy();
            red!("selftest: shader library {path} refused: {why}");
            return false;
        }
        let mut game = [0 as c_char; 17];
        vka_shlib_str(library.game(), game.as_mut_ptr());
        let game = CStr::from_ptr(game.as_ptr()).to_string_lossy();
        say!("selftest: shader library {path} (game {game})");
        vka_shlib_check_all(library) == 0
    }
}
