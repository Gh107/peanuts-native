// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A texture's image and what the cache knows of it ([`PnTexImg`]). This is the only description of it: C reads and writes
//! it in place as `vka_img`. A Vulkan handle is a pointer nobody follows; this crate makes no Vulkan call.

use crate::format::PnFormatPlan;
use crate::live_images::PnTexImgLink;
use crate::view_formats::PnTexFormats;
use crate::viewlearn::PN_TEX_VL_PER_IMAGE;
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use std::ffi::c_void;

/// What a `VkImage` points to.
#[allow(non_camel_case_types)] // vulkan_core.h's name
pub struct VkImage_T {
    _opaque: [u8; 0],
}

/// What a `VkDeviceMemory` points to.
#[allow(non_camel_case_types)] // vulkan_core.h's name
pub struct VkDeviceMemory_T {
    _opaque: [u8; 0],
}

/// A sparse residency image's tiles (`vka_sparse.c`).
#[allow(non_camel_case_types)] // the C name
pub struct vks_img {
    _opaque: [u8; 0],
}

/// An image's memory, which `imgmem_plan/allocator.rs` fills: a run of a shared block, or an allocation of its own.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnTexMemory {
    pub dm: *mut VkDeviceMemory_T,
    pub off: u64,
    /// As the image's memory requirements say.
    pub size: u64,
    /// The shared block, null = an allocation of its own, and the run's units of 256 bytes.
    pub blk: *mut c_void,
    pub units: u32,
    /// The zeroed memory all images of one create info share, or an image family's allocation: freed with its last image.
    pub z: u16,
    pub fam: u16,
}

/// What a `VkImageView` points to.
#[allow(non_camel_case_types)] // vulkan_core.h's name
pub struct VkImageView_T {
    _opaque: [u8; 0],
}

/// A view made of an image, on the C heap: one for each way it was asked for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexView {
    pub next: *mut PnTexView,
    pub v: *mut VkImageView_T,
    /// `VkFormat`, `VkImageViewType`, `VkImageAspectFlags`.
    pub f: i32,
    pub t: i32,
    pub asp: u32,
    /// Its first level and how many, its first layer and how many, and `VkComponentMapping`.
    pub l0: u32,
    pub nl: u32,
    pub a0: u32,
    pub na: u32,
    pub swz: [i32; 4],
}

/// Formats a view list of `vkCreateImage` holds at most: the image's own, its twin and the learned ones.
pub const PN_TEX_LISTED: u32 = 2 + PN_TEX_VL_PER_IMAGE;

/// The image of a texture. Under the cache's lock unless a field says otherwise.
#[repr(C)]
#[allow(non_snake_case)] // the C names
pub struct PnTexImg {
    /// The live list's and the serial map's, first in the struct.
    pub lk: PnTexImgLink,
    pub serial: u64,
    /// The texture's storage in guest memory, null = none.
    pub mem: *const u8,
    pub d: PnNvnTexDesc,
    pub L: PnNvnTexLayout,
    pub img: *mut VkImage_T,
    pub m: PnTexMemory,
    pub f: PnFormatPlan,
    /// `VkImageUsageFlags`, `VkImageAspectFlags`.
    pub usage: u32,
    pub aspect: u32,
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
    pub samples: u32,
    pub bytes: u64,
    /// As created: `VkImageCreateFlags` and the view format list (none: 0 formats).
    pub cflags: u32,
    pub nvf: u32,
    pub vf: [i32; PN_TEX_LISTED as usize],
    pub refs: i32,
    /// It has its first content.
    pub inited: i32,
    /// The GPU wrote it: its content is no longer the storage's.
    pub gpu_owned: i32,
    /// The CPU wrote its storage: uploaded again by the next submission.
    pub cpu_dirty: i32,
    /// Its storage is a video frame.
    pub is_video: i32,
    /// The image of a GL texture's `AHardwareBuffer`, imported: GL draws its content.
    pub gl_ahb: u8,
    /// Storage uploads are paused until the starved list releases this image, or refused for an invalid layout.
    pub upload_blocked: u8,
    pub last_frame: u64,
    /// The newest frame of a GPU write (0 = none) and its run of close written frames: whether the game draws it again.
    pub wr_last: u64,
    pub wr_run: u32,
    /// The frame a GPU-drawn image's last texture object was finalized in, 0 = not
    /// lingering: it is kept for a texture of the same storage and shape.
    pub linger: u64,
    /// The last prune that found a live pool slot naming it: shaders may read it through the pool.
    pub pool_frame: u64,
    pub last_fence: u64,
    /// Remaking it with storage use was refused: not tried again.
    pub no_storage: i32,
    /// References from outside the recording thread (the present, frame generation, a capture), which read `img` unlocked: the
    /// image is not remade while held.
    pub holds: i32,
    /// Uploaded again when the CPU writes its pages, which are write-protected after each upload.
    pub track: i32,
    /// Its linear write-back is pending.
    pub wb_pending: i32,
    /// The dirty-page generation before the last upload, and the tracked pool range that holds the storage.
    pub stamp: u64,
    pub span: *const c_void,
    /// Rendered levels whose block-linear write-back is pending.
    pub tiled_wb_levels: u32,
    /// The fence of the submission that copies its content back into its storage, 0 = none.
    pub wb_fence: u64,
    /// The prepare's last scan found it waiting for that copy.
    pub wbf_waiting: i32,
    /// The game writes it through `WriteTexels`: never tracked again.
    pub wt: i32,
    /// Hashes of the storage's two edges, and whether they are taken ([`crate::edge_hash`]).
    pub edge_h: [u64; 2],
    pub edged: i32,
    /// `DM_VK_NANSCAN`: a hash of the storage at the last upload.
    pub hash: u64,
    /// The newest GPU write into guest memory its last upload included.
    pub gw_seen: u64,
    /// Its content came from guest memory.
    pub from_mem: i32,
    /// `DM_VK_NANSCAN`'s watch of the storage.
    pub head: u64,
    pub up_fence: u64,
    pub snap: *mut u8,
    /// In a sparse virtual pool: its storage is read through the pool's 4 KiB page table, never at `mem`, where unmapped pages
    /// are inaccessible. It is uploaded again when a mapping in its range or a page behind it changes (`vtrack`), and was at
    /// the page table's generation `vgen`.
    pub vpool: *const c_void,
    pub vtrack: i32,
    pub vgen: u64,
    /// A GPU-written sparse texture's residency image: its tiles follow the mappings, nothing is uploaded.
    pub vbind: i32,
    /// The texture's finer levels the image leaves out: image level 0 is texture level `base`.
    pub base: u32,
    /// The texture level its sampled views start at: from there every level is wholly mapped.
    pub vmin: u32,
    /// A level child: a texture whose storage is the levels of `par`'s from `lvk` on, seen through its image. The `VkImage`,
    /// the geometry and the levels are the parent's, and it has no memory or upload of its own. `nkids`: a parent's live
    /// children, for which it is kept and not remade.
    pub par: *mut PnTexImg,
    pub lvk: u32,
    pub nkids: u32,
    /// A sparse residency image, with memory only behind its mapped 64 KiB tiles: its tile in texels, the finest level it may
    /// start at, the sparse address space it takes, and what the next finer start asked for and did not get.
    pub rs: *mut vks_img,
    pub rs_tw: u32,
    pub rs_th: u32,
    pub bfloor: u32,
    pub va: u64,
    pub bneed: u64,
    /// The image views made of it, the last one used first.
    pub views: *mut PnTexView,
    /// The formats its views may take besides its own; taken whole when the image is remade in place.
    pub fl: PnTexFormats,
    /// Where its first content came from ([`crate::content::PnTexContent`]).
    pub mode: u8,
    /// Texture follow ([`crate::texfollow`]): it follows its storage through the rule; its range is in the GPU-written set; the
    /// rule took it in place of a profile key.
    pub tf: u8,
    pub tf_in: u8,
    pub tf_key: u8,
    /// The epoch of its newest GPU write, and the counter at its last upload.
    pub tf_gpu: u64,
    pub tf_up: u64,
    /// Its memory requirements fit its storage in the pool.
    pub pool_fit: u8,
    /// The texture's pool, its Initialize serial at the image's creation, the pools finalized at the last check, and whether
    /// that pool is gone.
    pub pool: *const c_void,
    pub pgen: u64,
    pub pfin: u64,
    pub pdead: i32,
    /// A sparse texture's dense image whose finer levels `DM_VK_SPARSE_RES` `dense_mb=` left out.
    pub dcap: u8,
    /// What has the `VkImage` it left while a holder had it ([`PnTexImg::take_over`]): destroyed once `holds` is 0.
    pub zold: *mut PnTexImg,
    /// Large images: the draws that bound it for sampling, and other textures found over its storage, the first by serial.
    pub nsamp: u32,
    pub novl: u32,
    pub ovl: [u64; 4],
    /// Its finest level is left out ([`crate::soft`]), which saves `soft_saved` bytes of storage.
    pub soft: u8,
    /// Its BCn blocks are encoded as ASTC.
    pub astc_transcode: u8,
    /// Its bytes are counted as going.
    pub retiring: u8,
    pub soft_saved: u64,
    /// The count of video pools at which it was last checked for lying in one.
    pub vep: u64,
    /// Its `VkImage` is `DM_RES_SCALE` times the texture's size (`w` and `h` are the image's); it is never
    /// to be.
    pub rsc: u8,
    pub rs_no: u8,
    /// Region writes queued for it, each holding a reference: it is not evicted meanwhile.
    pub rw_pend: u32,
    /// Texture readback for the companion runtime, all 0 until one asks for a texture: raised at each GPU write; the fence of
    /// the batch with the last one; the same of the batch before (`rb_pok`: there is one).
    pub rb_gen: u64,
    pub rb_fence: u64,
    pub rb_pgen: u64,
    pub rb_pfence: u64,
    /// It was drawn into or cleared as a colour target, first in frame `rb_frame`, and again later (`rb_redrawn`), last
    /// through a linear (1) or sRGB (2) view.
    pub rb_frame: u64,
    pub rb_rt: u8,
    pub rb_redrawn: u8,
    pub rb_pok: u8,
    pub rb_srgb: u8,
    /// How many of its holds are a readback's.
    pub rb_holds: u16,
    /// `DM_VK_REUP_SAME`: a hash per 4 KiB page of its storage as the image holds it (0 = not known), and whether they stand.
    pub sb_ph: *mut u64,
    pub sb_np: u32,
    pub sb_ok: u8,
    /// Raised at each upload.
    pub cap_gen: u16,
    /// `DM_VK_REUP_LOG`: uploads since the last line, those whose bytes were the same, bytes, and their hash.
    pub dg_n: u32,
    pub dg_same: u32,
    pub dg_bytes: u64,
    pub dg_hash: u64,
    /// The newest fence whose recording used it.
    pub rec_fence: u64,
}

impl PnTexImg {
    /// The samples of a pixel as the game sees them.
    pub fn game_samples(&self) -> u32 {
        match self.d.samples {
            n @ 2.. => n as u32,
            _ => self.samples,
        }
    }

    /// Takes the `VkImage` of `n`, an image just made for the same texture, with all that is so of a `VkImage`: its memory, how
    /// it was created, its size and levels, and what it was measured to be. `n` gets this one's, to be destroyed with it, and
    /// counts no bytes any more; what this one counted is returned.
    ///
    /// Each place that remakes an image once did this by hand, with other fields left behind: an image that left its zeroed
    /// memory kept the create flags of the one it left, and its framebuffers were described with them.
    pub fn take_over(&mut self, n: &mut PnTexImg) -> u64 {
        macro_rules! exchange {
            ($($field:ident)*) => { $(std::mem::swap(&mut self.$field, &mut n.$field);)* };
        }
        exchange!(img m views rs va rs_tw rs_th);
        exchange!(f usage cflags nvf vf fl w h levels base bytes pool_fit rsc astc_transcode);
        // why levels are left out is known when it was made in a sparse pool
        if !n.vpool.is_null() {
            exchange!(bfloor bneed dcap);
        }
        // `n` is in no table; no stray release may bring its count to zero and destroy it a second time
        n.refs = i32::MAX / 2;
        std::mem::take(&mut n.bytes)
    }
}

/// [`PnTexImg::take_over`]: the bytes `im` counted before.
///
/// # Safety
/// `im` and `n` must point to two images, and only the caller use them meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_image_swap(im: *mut PnTexImg, n: *mut PnTexImg) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { (*im).take_over(&mut *n) }
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(PnTexImg, lk) == 0);
    // a hot struct: 13.4 cache lines, no bigger by accident
    assert!(size_of::<PnTexMemory>() == 40 && size_of::<PnTexImg>() == 856);
};

#[cfg(test)]
mod tests {
    use super::*;

    fn image(img: usize, bytes: u64) -> PnTexImg {
        // SAFETY: integers and pointers: all zero is an image of nothing.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        im.img = std::ptr::without_provenance_mut(img);
        im.views = std::ptr::without_provenance_mut(img + 1);
        (im.bytes, im.cflags, im.w, im.levels, im.base) = (bytes, img as u32, bytes as u32, 5, 1);
        (im.serial, im.refs, im.holds, im.bfloor, im.dcap) = (img as u64, 3, 2, 7, 1);
        im
    }

    #[test]
    fn the_image_changes_and_the_texture_stays() {
        let (mut im, mut n) = (image(0x100, 10), image(0x200, 20));
        (n.levels, n.base, n.bfloor, n.dcap) = (6, 0, 0, 0);
        assert_eq!(im.take_over(&mut n), 10);
        assert_eq!((im.img.addr(), im.cflags, im.w), (0x200, 0x200, 20));
        assert_eq!((im.levels, im.base, im.bytes), (6, 0, 20));
        assert_eq!((im.serial, im.refs, im.holds), (0x100, 3, 2));
        // not made in a sparse pool: it does not say why levels are left out
        assert_eq!((im.bfloor, im.dcap), (7, 1));
        assert_eq!((n.img.addr(), n.views.addr(), n.bytes), (0x100, 0x101, 0));

        let mut sparse = image(0x300, 30);
        sparse.vpool = std::ptr::without_provenance(1);
        (sparse.bfloor, sparse.dcap) = (2, 0);
        assert_eq!(im.take_over(&mut sparse), 20);
        assert_eq!((im.bfloor, im.dcap), (2, 0));
    }
}
