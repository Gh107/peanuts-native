// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Levels packed back into their block-linear storage by the GPU: what `rt-texture` planned (`writeback`), recorded. And levels
//! read into a buffer, for the CPU to pack where the GPU has no address for the storage.

use super::compute::{Kernel, KernelInfo, To};
use super::vk::*;
use super::{PnVkbKeptMemory, Tex, tex};
use rt_texture::block_linear_spv::BLOCK_LINEAR_SPV;
use rt_texture::image::PnTexImg;
use rt_texture::write_texels::PnTexStored;
use rt_texture::writeback::{
    PnTexWbRows, PnTiledWbGroupPlan, PnTiledWbLevelPlan, plan_rows, store_rows,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::slice::from_raw_parts;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};

/// An image's rendered levels on their way into the texture's storage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTiledWb {
    pub image: u64,
    /// The texture's storage in guest memory.
    pub storage: u64,
    /// A buffer the levels' rows are copied into first.
    pub staging: u64,
    pub staging_off: u64,
    pub staging_size: u64,
    pub levels: *const PnTiledWbLevelPlan,
    pub groups: *const PnTiledWbGroupPlan,
    pub n_levels: u32,
    pub n_groups: u32,
}

/// Rows in one buffer packed into one level's storage in another.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTiledCopy {
    pub src: u64,
    pub src_base: u64,
    pub src_bytes: u64,
    pub dst: u64,
    pub dst_base: u64,
    pub dst_bytes: u64,
    /// The shader's push constants, and its groups.
    pub push_g: [u32; 9],
    pub groups_x: u32,
}

impl Tex {
    /// The shader's pipeline: tried once.
    fn tiled_kernel(&self) -> Option<&'static Kernel> {
        static KERNEL: OnceLock<Option<Kernel>> = OnceLock::new();
        let make = || {
            let info = KernelInfo {
                code: BLOCK_LINEAR_SPV,
                writes_image: false,
                constants: size_of::<[u32; 9]>(),
                in_frame: true,
                stop: null(),
            };
            self.make_kernel(&info).ok().map(|(k, _)| k)
        };
        KERNEL.get_or_init(make).as_ref()
    }

    /// Everything before done and seen by everything after.
    fn full_barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: a command buffer being recorded.
        unsafe { (self.host.barrier)(cmd, c"tiled_wb.rs".as_ptr(), line as i32) }
    }
}

/// Whether block-linear storage can be written by the GPU: makes the pipeline at the first call.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tiled_wb_ready() -> bool {
    tex().is_some_and(|t| t.tiled_kernel().is_some())
}

/// Records the levels' write-back into `cmd`, outside a render pass; the levels done, by bit. The caller made the staging
/// buffer after [`pn_vkb_tiled_wb_ready`].
///
/// # Safety
///
/// `cmd` is being recorded by this thread; `w` is a plan for its image, with its arrays.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tiled_wb_record(cmd: *mut c_void, w: *const PnVkbTiledWb) -> u32 {
    // SAFETY: as documented.
    let w = unsafe { &*w };
    // SAFETY: as documented.
    let (levels, groups) = unsafe {
        (
            from_raw_parts(w.levels, w.n_levels as usize),
            from_raw_parts(w.groups, w.n_groups as usize),
        )
    };
    let Some((t, k)) = tex().and_then(|t| Some((t, t.tiled_kernel()?))) else {
        return 0;
    };
    // a level is a bit of the answer
    let mut copies = [BufferImageCopy::default(); u32::BITS as usize];
    for (copy, l) in copies.iter_mut().zip(levels) {
        *copy = BufferImageCopy {
            buffer_offset: w.staging_off + l.buf_offset,
            row_length: l.buf_row_len,
            aspect: ASPECT_COLOR,
            level: l.lv,
            layers: 1,
            extent: [l.img_w, l.img_h, 1],
            ..Default::default()
        };
    }
    t.full_barrier(cmd, line!());
    // SAFETY: the image and the buffer of the plan.
    unsafe {
        let (n, copies) = (levels.len().min(copies.len()) as u32, copies.as_ptr());
        (t.vk.cmd_copy_image_to_buffer)(cmd, w.image, LAYOUT_GENERAL, w.staging, n, copies);
    }
    t.barrier(
        cmd,
        STAGE_TRANSFER,
        STAGE_COMPUTE,
        ACCESS_TRANSFER_WRITE,
        ACCESS_SHADER_READ,
    );
    t.bind_kernel(cmd, k);
    let from = BufferPart {
        buffer: w.staging,
        offset: w.staging_off,
        range: w.staging_size,
    };
    let mut done = 0;
    for g in groups {
        let to = BufferPart {
            buffer: g.dst_buf,
            offset: g.bind_base,
            range: g.bind_size,
        };
        if !t.bind_buffers(cmd, k, &from, &To::Buffer(to)) {
            break;
        }
        for l in levels.iter().skip(g.first as usize).take(g.count as usize) {
            t.dispatch(cmd, k, &l.push_g, [l.groups_x, 1]);
            // SAFETY: a note to the replay.
            unsafe { (t.host.storage_written)(w.storage + l.base, l.bytes) };
            done |= 1 << l.lv;
        }
    }
    // SAFETY: a note to the replay.
    unsafe { (t.host.pipeline_changed)() };
    done
}

/// Records one level's rows from a buffer into its storage, outside a render pass and between full barriers. false: nothing
/// was recorded.
///
/// # Safety
///
/// `cmd` is being recorded by this thread; `c` names buffers of this device.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tiled_wb_copy(cmd: *mut c_void, c: *const PnVkbTiledCopy) -> bool {
    // SAFETY: as documented.
    let c = unsafe { &*c };
    let Some((t, k)) = tex().and_then(|t| Some((t, t.tiled_kernel()?))) else {
        return false;
    };
    let from = BufferPart {
        buffer: c.src,
        offset: c.src_base,
        range: c.src_bytes,
    };
    let to = To::Buffer(BufferPart {
        buffer: c.dst,
        offset: c.dst_base,
        range: c.dst_bytes,
    });
    if !t.bind_buffers(cmd, k, &from, &to) {
        return false;
    }
    t.full_barrier(cmd, line!());
    t.bind_kernel(cmd, k);
    t.dispatch(cmd, k, &c.push_g, [c.groups_x, 1]);
    // SAFETY: a note to the replay.
    unsafe { (t.host.pipeline_changed)() };
    t.full_barrier(cmd, line!());
    true
}

impl Tex {
    /// Copies an image's levels out of it, waits for that, and has the CPU write them into the texture's storage; those written, by
    /// bit.
    ///
    /// # Safety
    /// As for [`pn_vkb_tiled_wb_by_cpu`].
    unsafe fn write_back_by_cpu(
        &self,
        cmd: *mut c_void,
        (image, bpb): (u64, u32),
        to: &PnTexStored,
        (pool, serial): (*const c_void, u64),
        levels: u32,
    ) -> u32 {
        let mut rows = [PnTexWbRows::default(); u32::BITS as usize];
        let (n, bytes) = plan_rows(to, bpb, levels, &mut rows);
        let rows = &rows[..n];
        let mut buffer = PnVkbKeptMemory {
            buffer: 0,
            offset: 0,
            ptr: null_mut(),
        };
        // SAFETY: the host writes what it gives.
        if n == 0 || unsafe { (self.host.upload.scratch)(bytes, 16, &mut buffer) } == 0 {
            return 0;
        }
        let copy = |r: &PnTexWbRows| BufferImageCopy {
            buffer_offset: buffer.offset + r.at,
            aspect: ASPECT_COLOR,
            level: r.level,
            layers: 1,
            extent: [r.width, r.height, 1],
            ..Default::default()
        };
        let copies: Vec<_> = rows.iter().map(copy).collect();
        self.full_barrier(cmd, line!());
        // SAFETY: the levels are the image's and the buffer has room for their rows; notes to the replay; the storage is in use by the
        // submission being recorded, and by nothing else until that is done.
        unsafe {
            let (n, copies) = (copies.len() as u32, copies.as_ptr());
            let copy = self.vk.cmd_copy_image_to_buffer;
            copy(cmd, image, LAYOUT_GENERAL, buffer.buffer, n, copies);
            for r in rows {
                (self.host.storage_written)(to.mem.addr() as u64 + r.base, r.bytes);
            }
            if (self.host.flush_wait)() == 0 {
                return 0;
            }
            // The game finalizes a pool only once the GPU is done with it. One that does not wait waits here for the stores.
            (self.host.pool_use)(1);
            let live = (self.host.images.pool_live)(pool, null_mut(), null_mut()) == serial;
            let done = if live {
                store_rows(to, rows, buffer.ptr, self.host.before_store)
            } else {
                0
            };
            (self.host.pool_use)(0);
            done
        }
    }
}

/// Rendered levels whose storage another thread is giving back, so that the GPU has no address for it: read back and written by the
/// CPU, before the submission that rendered them ends. The levels written, by bit.
///
/// The game's fence for them is that submission's, and until it is signalled their storage is not in use again. A later submission
/// could not write them: the game may have given the storage to something else by then, at any moment, also between a look at it
/// and the GPU's copy.
///
/// It submits what is recorded and waits for it: the command buffer may be gone afterwards, when the GPU hangs.
///
/// # Safety
///
/// `cmd` is being recorded by this thread, outside a render pass; `im` is held, and neither the cache's
/// lock nor the pools' is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tiled_wb_by_cpu(
    cmd: *mut c_void,
    im: *const PnTexImg,
    levels: u32,
) -> u32 {
    static SAID: AtomicU32 = AtomicU32::new(0);
    let Some(t) = tex() else { return 0 };
    // SAFETY: as documented; what is read here stays as it is while the image is held, the rest is other threads' to change.
    let (to, from, pool, serial) = unsafe {
        let to = PnTexStored {
            d: (*im).d,
            l: (*im).L,
            mem: (*im).mem.cast_mut(),
            level: 0,
            layer: 0,
            at: [0; 3],
            extent: [0; 3],
        };
        let from = ((*im).img.addr() as u64, (*im).f.bpb.into());
        (to, from, ((*im).pool, (*im).pgen), (*im).serial)
    };
    // SAFETY: as documented.
    let done = unsafe { t.write_back_by_cpu(cmd, from, &to, pool, levels) };
    let n = SAID.fetch_add(1, Relaxed) + 1;
    if n <= 8 || n.is_power_of_two() {
        t.log(format!(
            "block-linear write-back by the CPU #{n}: serial {serial} {}x{} format {:#x} mips {done:#x} of {levels:#x} at {:p}, memory another thread is giving back",
            to.d.width, to.d.height, to.d.format, to.mem
        ));
    }
    done
}

/// Rendered levels of an image that were not written back: counts them in `all`, and logs when that count has one more binary
/// digit.
///
/// # Safety
///
/// Both must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tiled_wb_lost(
    im: *const PnTexImg,
    lost: u32,
    all: *const AtomicU64,
) {
    // SAFETY: as documented.
    let (im, all) = unsafe { (&*im, &*all) };
    let was = all.fetch_add(lost.count_ones().into(), Relaxed);
    let now = was + u64::from(lost.count_ones());
    if let Some(t) = tex()
        && was.leading_zeros() != now.leading_zeros()
    {
        t.red(&AtomicI32::new(0), 1, || {
            format!(
                "block-linear texture serial {} {}x{} format {:#x}: rendered mips {lost:#x} not written back into its storage ({now} levels so far): the CPU reads what it held",
                im.serial, im.w, im.h, im.d.format
            )
        });
    }
}
