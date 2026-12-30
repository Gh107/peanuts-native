// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_NANSCAN` and `DM_VK_TEX_STATS` on the replay ([`super::super::nanscan`] has the switches, what is scanned and the
//! log lines): the shader's pipelines, its dispatches and the ASTC check. The replay thread records and commits.

use super::super::nanscan::replay::{astc_line, blocks, groups};
use super::super::nanscan::*;
use super::replay::*;
use super::vk::*;
use super::{DIAG, red, say, spirv};
use crate::exec::copies::PnVkbScratch;
use crate::texture::pn_vkb_samp_default;
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout, PnNvnTexture};
use rt_texture::image::PnTexImg;
use rt_texture::layout::pn_tex_layout;
use std::ffi::{CStr, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering::Relaxed};
use std::sync::{Once, OnceLock};

const FILE: &CStr = c"nanscan.rs";
const COMBINED: i32 = 1;
const STORAGE_BUFFER: i32 = 7;
/// Bytes of the ASTC check's 8x8 texels.
const TEXELS: usize = 64 * 16;

/// What the scans need, made at the first one.
struct Scanner {
    /// `PnVkbNanResult[PN_VKB_NAN_BATCHES][PN_VKB_NAN_SCANS]`
    results: PnVkbScratch,
    layout: u64,
    /// 2D-array views (attachments, 2D and cube inputs), 3D inputs, the ASTC check's fetch.
    pipes: [u64; 3],
}
// SAFETY: mapped memory for good, which the GPU writes and one thread after its fence reads.
unsafe impl Send for Scanner {}
// SAFETY: as above.
unsafe impl Sync for Scanner {}

impl Scanner {
    fn new() -> Option<Self> {
        let d = vka_replay_device().device;
        let results =
            static_memory(PN_VKB_NAN_BATCHES * PN_VKB_NAN_SCANS * size_of::<PnVkbNanResult>())?;
        let binding = |binding, kind| SetLayoutBinding {
            binding,
            kind,
            count: 1,
            stages: STAGE_COMPUTE_SHADER,
            samplers: null(),
        };
        let bindings = [binding(0, COMBINED), binding(1, STORAGE_BUFFER)];
        let set = SetLayoutInfo {
            flags: 1, // push descriptors
            count: 2,
            bindings: bindings.as_ptr(),
            ..Default::default()
        };
        let told = |r: i32| {
            if r != 0 {
                red!("NaN scan: {r}");
            }
            (r == 0).then_some(())
        };
        let (mut set_layout, mut layout) = (0, 0);
        // SAFETY: complete descriptions, which live through the calls.
        unsafe {
            told(vkCreateDescriptorSetLayout(
                d,
                &set,
                null(),
                &mut set_layout,
            ))?;
            let push = PushRange {
                stages: STAGE_COMPUTE_SHADER,
                offset: 0,
                size: 16,
            };
            let info = PipelineLayoutInfo {
                sets: 1,
                set_layouts: &set_layout,
                ranges: 1,
                push: &push,
                ..Default::default()
            };
            told(vkCreatePipelineLayout(d, &info, null(), &mut layout))?;
        }
        let mut pipes = [0; 3];
        let code = [
            spirv!("shaders/nanscan.comp.spv"),
            spirv!("shaders/nanscan3.comp.spv"),
            spirv!("shaders/fetch.comp.spv"),
        ];
        for (code, pipe) in code.into_iter().zip(&mut pipes) {
            let mut module = 0;
            let info = ShaderInfo {
                size: size_of_val(code),
                code: code.as_ptr(),
                ..Default::default()
            };
            // SAFETY: as above.
            unsafe {
                told(vkCreateShaderModule(d, &info, null(), &mut module))?;
                let info = ComputePipelineInfo {
                    stage: ShaderStage {
                        stage: STAGE_COMPUTE_SHADER,
                        module,
                        name: c"main".as_ptr(),
                        ..Default::default()
                    },
                    layout,
                    ..Default::default()
                };
                let r = vkCreateComputePipelines(d, 0, 1, &info, null(), pipe);
                vkDestroyShaderModule(d, module, null());
                if r != 0 {
                    red!("NaN scan pipeline: {r}");
                    return None;
                }
            }
        }
        Some(Scanner {
            results,
            layout,
            pipes,
        })
    }
}

fn scanner() -> Option<&'static Scanner> {
    static MADE: OnceLock<Option<Scanner>> = OnceLock::new();
    MADE.get_or_init(Scanner::new).as_ref()
}

/// One dispatch of `pipe` over a view of the image, `bytes` from `at` on in `out` being its result. False = no such view.
///
/// # Safety
///
/// `cmd` is being recorded, `im` is the replay's image of this submission.
unsafe fn dispatch(
    cmd: Handle,
    s: &Scanner,
    im: *mut PnTexImg,
    scan: &PnVkbNanScan,
    pipe: usize,
    out: BufferPart,
) -> bool {
    let kind = if scan.depth != 0 {
        VIEW_3D
    } else {
        VIEW_2D_ARRAY
    };
    // SAFETY: the caller's; the descriptions live through the calls.
    unsafe {
        let view = vka_view(
            im,
            (*im).f.view,
            kind,
            ASPECT_COLOR,
            scan.level,
            1,
            scan.layer,
            1,
            null(),
        );
        if view == 0 {
            return false;
        }
        let image = ImageUse {
            sampler: pn_vkb_samp_default(),
            view,
            layout: LAYOUT_GENERAL,
        };
        let writes = [
            WriteSet {
                count: 1,
                kind: COMBINED,
                images: &image,
                ..Default::default()
            },
            WriteSet {
                binding: 1,
                count: 1,
                kind: STORAGE_BUFFER,
                buffers: &out,
                ..Default::default()
            },
        ];
        let push = [scan.width, scan.height, scan.depth, scan.big];
        vkCmdBindPipeline(cmd, BIND_COMPUTE, s.pipes[pipe]);
        vkCmdPushDescriptorSetKHR(cmd, BIND_COMPUTE, s.layout, 0, 2, writes.as_ptr());
        vka_dyn_invalidate(); // the draws' last push is no longer bound (vka_draw.c push_same)
        vkCmdPushConstants(
            cmd,
            s.layout,
            STAGE_COMPUTE_SHADER,
            0,
            16,
            push.as_ptr().cast(),
        );
        let [x, y, z] = groups(scan);
        vkCmdDispatch(cmd, x, y, z);
    }
    true
}

unsafe extern "C" fn scan_one(cmd: *mut c_void, scan: *const PnVkbNanScan) -> c_int {
    // (the game may have come to the first frame since `vka_nan_pass` asked)
    let Some(s) = scanner() else { return 0 };
    // SAFETY: the scanner reserved this slot, whose memory nothing in flight writes, and calls synchronously.
    unsafe {
        let scan = &*scan;
        let at = scan.slot as usize * size_of::<PnVkbNanResult>();
        let none = PnVkbNanResult {
            first: u32::MAX,
            ..Default::default()
        };
        s.results
            .bytes
            .add(at)
            .cast::<PnVkbNanResult>()
            .write_unaligned(none);
        let out = BufferPart {
            buffer: s.results.buffer,
            offset: s.results.offset + at as u64,
            range: size_of::<PnVkbNanResult>() as u64,
        };
        let pipe = usize::from(scan.depth != 0);
        dispatch(cmd, s, scan.image, scan, pipe, out).into()
    }
}

/// The ASTC check's texels, recorded and to be reported at the next commit.
static FETCHED: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// Once per run with `DM_VK_NANSCAN`: an 8x8 ASTC 4x4 texture of four void-extent blocks, sampled by the device and logged.
///
/// # Safety
///
/// `cmd` is being recorded.
unsafe fn astc_check(cmd: Handle, s: &Scanner) {
    static BLOCKS: [[u8; 16]; 4] = blocks();
    // The replay finds the image by the texture and reads its storage: both stay.
    let d = PnNvnTexDesc {
        target: 1, // NVN_TEXTURE_TARGET_2D
        format: 0x79,
        flags: 0x10, // NVN_TEXTURE_FLAGS_LINEAR
        width: 8,
        height: 8,
        depth: 1,
        levels: 1,
        stride: 32,
        ..Default::default()
    };
    let mut layout = PnNvnTexLayout::default();
    // SAFETY: a description and room for its layout.
    unsafe { pn_tex_layout(&d, false, &mut layout) };
    let texture = Box::leak(Box::new(PnNvnTexture {
        magic: 0,
        d,
        has_layout: 0,
        modes: 0,
        swz: 0,
        L: layout,
        mem: BLOCKS.as_ptr().cast_mut().cast(),
        pool: null_mut(),
        off: 0,
        layout: [0; 8],
        serial: nvn_new_serial(),
    }));
    // SAFETY: the texture above, read only.
    let im = unsafe { vka_tex_get(texture, cmd) };
    let out = if im.is_null() {
        None
    } else {
        static_memory(TEXELS)
    };
    let Some(out) = out else {
        say!("NaN scan: ASTC check: no test texture");
        return;
    };
    let scan = PnVkbNanScan {
        image: im,
        level: 0,
        layer: 0,
        width: 8,
        height: 8,
        depth: 0,
        big: 0,
        slot: 0,
    };
    // SAFETY: memory of that size; the caller's command buffer.
    unsafe {
        out.bytes.write_bytes(0xff, TEXELS);
        let part = BufferPart {
            buffer: out.buffer,
            offset: out.offset,
            range: TEXELS as u64,
        };
        if dispatch(cmd, s, im, &scan, 2, part) {
            barrier(cmd, FILE, line!());
            FETCHED.store(out.bytes.cast(), Relaxed);
        }
    }
}

unsafe extern "C" fn astc_report(texels: *mut c_void) {
    // SAFETY: the check's 64 RGBA floats, their fence done.
    let texels = unsafe { &*texels.cast::<[[f32; 4]; 64]>() };
    (0..4).for_each(|b| say!("{}", astc_line(b, texels)));
}

unsafe extern "C" fn report(batch: *mut c_void) {
    let results = scanner().map_or(null(), |s| s.results.bytes.cast_const().cast());
    // SAFETY: the batch's fence is done, so nothing writes its results.
    unsafe { pn_vkb_nan_report(&DIAG, batch.addr() as c_int, results) }
}

/// `DM_VK_NANSCAN`'s level, 0 = off.
#[unsafe(no_mangle)]
extern "C" fn vka_nan_on() -> c_int {
    static LEVEL: OnceLock<c_int> = OnceLock::new();
    // SAFETY: the replay's own host, here and below.
    *LEVEL.get_or_init(|| unsafe {
        pn_vkb_nan_read(&DIAG, vka_replay_device().push_descriptors != 0)
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_nan_split(images: *const *mut PnTexImg, n: c_int) -> c_int {
    // SAFETY: the open pass's `n` attachments.
    unsafe { pn_vkb_nan_split(&DIAG, images, n) }.into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_nan_draw(vertex: u64, fragment: u64) {
    pn_vkb_nan_draw(vertex, fragment);
}

#[unsafe(no_mangle)]
extern "C" fn vka_nan_probe(fragment: u64) -> c_int {
    // SAFETY: as `vka_nan_on`.
    unsafe { pn_vkb_nan_probe(&DIAG, fragment) }.into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_texstats_on() -> c_int {
    // SAFETY: as `vka_nan_on`.
    (unsafe { pn_vkb_texstats_on(&DIAG) } && vka_replay_device().push_descriptors != 0).into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_texstats_probe(fragment: u64) -> c_int {
    // SAFETY: as `vka_nan_on`.
    (vka_texstats_on() != 0
        && vka_enc_on() == 0
        && unsafe { pn_vkb_texstats_probe(&DIAG, fragment) })
    .into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_texstats_room() -> c_int {
    // SAFETY: as `vka_nan_on`.
    unsafe { pn_vkb_texstats_room(&DIAG) }.into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_texstats_table_new(id: c_int) -> c_int {
    // SAFETY: as `vka_nan_on`.
    unsafe { pn_vkb_texstats_new(&DIAG, id) }.into()
}

#[unsafe(no_mangle)]
extern "C" fn vka_texstats_desc_new(fragment: u64, binding: c_int, id: c_int) -> c_int {
    pn_vkb_texstats_desc_new(fragment, binding, id).into()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_nan_inputs(
    cmd: Handle,
    images: *const *mut PnTexImg,
    bindings: *const c_int,
    ids: *const c_int,
    n: c_int,
    stats: u64,
) {
    // SAFETY: the draw's `n` inputs, and the command buffer it goes into.
    unsafe {
        if scanner().is_some()
            && pn_vkb_nan_inputs(&DIAG, images, bindings, ids, n, stats, scan_one, cmd)
        {
            barrier(cmd, FILE, line!());
        }
    }
}

/// After a pass ends (its writes made visible by the caller's barrier).
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_nan_pass(
    cmd: Handle,
    images: *const *mut PnTexImg,
    levels: *const u32,
    layers: *const u32,
    n: c_int,
) {
    static ASTC: Once = Once::new();
    // SAFETY: the pass's `n` attachments, and the command buffer it was in.
    unsafe {
        if pn_vkb_nan_started(&DIAG) {
            let Some(s) = scanner() else { return };
            ASTC.call_once(|| astc_check(cmd, s));
        }
        if pn_vkb_nan_pass(&DIAG, images, levels, layers, n, scan_one, cmd) {
            barrier(cmd, FILE, line!());
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_nan_dispatch(
    cmd: Handle,
    key: u64,
    images: *const *mut PnTexImg,
    n: c_int,
) {
    // SAFETY: the dispatch's `n` storage images, and the command buffer it is in.
    unsafe {
        if pn_vkb_nan_started(&DIAG)
            && scanner().is_some()
            && pn_vkb_nan_dispatch(&DIAG, key, images, n, scan_one, cmd)
        {
            barrier(cmd, FILE, line!());
        }
    }
}

/// The submission's results are read when `fence` is done.
#[unsafe(no_mangle)]
extern "C" fn vka_nan_commit(fence: u64) {
    let batch = pn_vkb_nan_commit();
    let texels = FETCHED.swap(null_mut(), Relaxed);
    // SAFETY: the callbacks take what is given with them.
    unsafe {
        if batch >= 0 {
            vka_after(
                fence,
                report,
                std::ptr::without_provenance_mut(batch as usize),
            );
        }
        if !texels.is_null() {
            vka_after(fence, astc_report, texels);
        }
    }
}
