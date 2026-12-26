// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Where the images' memory goes, for the statistics: by what an image holds, by why the cache keeps it, and the largest
//! ones. For a game whose images in use overrun memory (Mario Kart World, 3.9 GB on a 12 GB device) this says which lever
//! helps: smaller textures, smaller render targets, or a rule that keeps images.

use crate::bcn::is_bcn_nvn_format;
use crate::content::PnTexContent;
use crate::image::PnTexImg;
use crate::texlimit::{
    PN_TEX_TL_GPU_FRAMES, PN_TEX_TL_KEEP_FRAMES, PnTexLimitCfg, gpu_allow, skip_ws,
};
use crate::writeback::{
    NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS, NVN_MEMORY_POOL_FLAGS_VIRTUAL,
    NVN_TEXTURE_FLAGS_COMPRESSIBLE, NVN_TEXTURE_FLAGS_IMAGE, PnTiledWbKindIn, img_wb_kind,
    tiled_wb_kind,
};
use std::fmt::Write;

const MIB: f64 = 1_048_576.0;
/// How many of the largest images are listed.
const LARGEST: usize = 16;

const HOLDS: [&str; 6] = [
    "GPU-written",
    "zero-shared, not yet written",
    "from storage, block-compressed",
    "from storage, uncompressed",
    "sparse",
    "cleared, never written",
];
const KEPT: [&str; 8] = [
    "held",
    "never used",
    "GPU not done",
    "used in the last 2 frames",
    "in the working set",
    "GPU-written, kept",
    "GPU-drawn once, kept under pressure",
    "evictable",
];
const BLOCKS: usize = 2;

/// What the cache goes by now.
pub struct Now<'a> {
    pub frame: u64,
    /// The newest fence the GPU is done with.
    pub done: u64,
    pub cfg: &'a PnTexLimitCfg,
    pub pinned: bool,
    /// GPU-written images may go, but for those the game drew once (`once`).
    pub shrink: bool,
    pub once: bool,
}

/// Whether the pressure door is open for a GPU-written image. A level child's content is its parent's image, so the parent's
/// writes count: a draw into the parent does not stamp the child. A GL texture's image keeps the age rule: its content is
/// GL's `AHardwareBuffer`, which outlives the import, so the image made again from it loses nothing.
pub fn pressure_takes(im: &PnTexImg, shrink: bool, once: bool) -> bool {
    // SAFETY: a parent lives as long as its children.
    let written = unsafe { im.par.as_ref() }.unwrap_or(im);
    gpu_allow(
        shrink,
        once && im.gl_ahb == 0,
        im.last_frame,
        written.wr_last,
        written.wr_run,
    )
}

/// An index into [`HOLDS`].
fn holds(im: &PnTexImg) -> usize {
    const SPARSE: u8 = PnTexContent::Sparse as u8;
    const TRACK: u8 = PnTexContent::Track as u8;
    const FILL: u8 = PnTexContent::Fill as u8;
    if im.gpu_owned != 0 {
        return 0;
    }
    if im.m.z != 0 {
        return 1;
    }
    match im.mode {
        _ if !im.rs.is_null() => 4,
        SPARSE => 4,
        TRACK | FILL if im.f.bw > 1 => BLOCKS,
        TRACK | FILL => 3,
        _ => 5,
    }
}

/// An index into [`KEPT`]: the first reason why the prune would leave the image.
fn kept(im: &PnTexImg, now: &Now) -> usize {
    if im.holds != 0 {
        return 0;
    }
    if im.last_frame == 0 || now.frame <= im.last_frame {
        return 1;
    }
    if im.last_fence != 0 && now.done < im.last_fence {
        return 2;
    }
    let age = now.frame - im.last_frame;
    if age < PN_TEX_TL_KEEP_FRAMES {
        return 3;
    }
    if skip_ws(now.cfg, now.pinned, now.frame, im.last_frame) {
        return 4;
    }
    match im.gpu_owned != 0 {
        true if !now.shrink || age < PN_TEX_TL_GPU_FRAMES => 5,
        true if !pressure_takes(im, now.shrink, now.once) => 6,
        _ => 7,
    }
}

/// The lines of the statistics.
pub fn census<'a>(images: impl Iterator<Item = &'a PnTexImg>, now: &Now) -> Vec<String> {
    let mut all: Vec<_> = images.map(|im| (im, holds(im), kept(im, now))).collect();
    let sum = |of: &dyn Fn(&PnTexImg, usize, usize) -> bool| {
        let of = all.iter().filter(|(im, h, k)| of(im, *h, *k));
        of.fold((0, 0), |(n, b), (im, ..)| (n + 1, b + im.bytes))
    };
    let mib = |bytes: u64| bytes as f64 / MIB;
    let mut content = format!("ctl: images by content, frame {}:", now.frame);
    for (h, name) in HOLDS.iter().enumerate() {
        let (n, bytes) = sum(&|_, x, _| x == h);
        if n == 0 {
            continue;
        }
        let _ = write!(content, " {name} {:.0} MiB ({n};", mib(bytes));
        for (k, why) in KEPT.iter().enumerate() {
            let (_, bytes) = sum(&|_, x, y| (x, y) == (h, k));
            if bytes != 0 {
                let _ = write!(content, " {why} {:.0}", mib(bytes));
            }
        }
        content.push_str(");");
    }
    let mut stay = "ctl: images by why they stay:".to_owned();
    for (k, why) in KEPT.iter().enumerate() {
        let (n, bytes) = sum(&|_, _, y| y == k);
        let _ = write!(stay, " {why} {:.0} MiB ({n});", mib(bytes));
    }
    let (soft, soft_bytes) = sum(&|im, _, _| im.soft != 0);
    let large = |im: &PnTexImg, h, _| im.soft == 0 && h == BLOCKS && im.bytes >= 4 << 20;
    let _ = write!(
        stay,
        " soft textures {:.0} MiB ({soft}); block-compressed from storage, 4 MiB or more and not soft, {:.0} MiB",
        mib(soft_bytes),
        mib(sum(&large).1)
    );
    let mut lines = vec![content, stay];
    all.sort_by_key(|(im, ..)| std::cmp::Reverse(im.bytes));
    lines.extend(all.iter().take(LARGEST).enumerate().map(|(i, &(im, h, k))| {
        let age = match im.last_frame {
            0 => -1,
            last => now.frame.wrapping_sub(last) as i64,
        };
        format!(
            "ctl: image {}: serial {} {}x{}x{} layers {} levels {} (from {}) format {:#x} vk {} samples {}, {:.1} MiB, {}, {} (last used {age} frames ago), {} holds, sampled by {} draws{}{}",
            i + 1,
            im.serial,
            im.w,
            im.h,
            im.depth,
            im.layers,
            im.levels,
            im.base,
            im.d.format,
            im.f.vk,
            im.samples,
            mib(im.bytes),
            HOLDS[h],
            KEPT[k],
            im.holds,
            im.nsamp,
            if im.soft != 0 { ", soft" } else { "" },
            if im.is_video != 0 { ", video" } else { "" }
        )
    }));
    lines
}

/// The images' bytes by where their content came from, and the part whose memory requirements would let it live on its
/// texture's storage in the pool: what binding images onto pool memory could give back. Only measured: an image over its
/// storage would overwrite the game's block-linear bytes with the driver's layout, so only content no CPU write follows is a
/// candidate (peanuts-docs/reference/rendering.md "Images filled from pool storage hold texture bytes twice on the Vulkan replay").
pub fn alias_line<'a>(images: impl Iterator<Item = &'a PnTexImg>) -> String {
    let (mut by, mut written) = ([(0u32, 0u64, 0u64); 3], 0);
    for im in images {
        if im.gpu_owned != 0 {
            written += im.bytes;
            continue;
        }
        let (n, bytes, fit) = &mut by[if im.mode < 3 { im.mode as usize } else { 0 }];
        *n += 1;
        *bytes += im.bytes;
        *fit += if im.pool_fit != 0 { im.bytes } else { 0 };
    }
    let mb = |bytes: u64| bytes as f64 / 1e6;
    let [zeros, fill, track] = by;
    format!(
        "images not GPU-written: cleared {:.0} MB ({}, {:.0} MB would fit their storage), filled once {:.0} MB ({}, {:.0} MB fit), tracked {:.0} MB ({}, {:.0} MB fit); GPU-written {:.0} MB",
        mb(zeros.1),
        zeros.0,
        mb(zeros.2),
        mb(fill.1),
        fill.0,
        mb(fill.2),
        mb(track.1),
        track.0,
        mb(track.2),
        mb(written)
    )
}

/// What the cache knows of an image beside it, for [`way_back_line`].
#[derive(Clone, Copy, Default)]
pub struct Around {
    /// An image used after it is over its storage.
    pub newer: bool,
    /// Its pool is the one it was made in, and that pool's flags and whether it is a sparse one.
    pub pool_live: bool,
    pub pool_flags: u32,
    pub pool_sparse: bool,
}

const WAYS: [&str; 13] = [
    "over by a newer image",
    "linear",
    "block-linear",
    "block-linear but for its flags",
    "without storage or its pool",
    "in a sparse or virtual pool",
    "in a CPU_NO_ACCESS pool",
    "in another flagged pool",
    "depth",
    "of several samples or scaled",
    "block-compressed",
    "of several layers",
    "others",
];

/// An index into [`WAYS`]: how a GPU-written image's content could go back into its storage, as [`crate::writeback`] can today,
/// or the first thing that is in the way. Whether the image follows its storage counts nothing: that can be had.
fn way_back(im: &PnTexImg, around: &Around) -> usize {
    let flags = im.d.flags as u32;
    let kind = |tex_flags| PnTiledWbKindIn {
        track: true,
        has_mem: !im.mem.is_null(),
        samples: im.game_samples(),
        layers: im.layers,
        target: im.d.target as u32,
        im_w: im.w,
        im_h: im.h,
        desc_w: im.d.width,
        desc_h: im.d.height,
        fmt_kind: im.f.kind,
        bw: im.f.bw,
        bh: im.f.bh,
        bpb: im.f.bpb,
        is_bcn_nvn: is_bcn_nvn_format(im.d.format),
        tex_flags,
        pgen_live_match: around.pool_live,
        pool_sparse: around.pool_sparse,
        pool_flags: around.pool_flags,
        ..Default::default()
    };
    let k = kind(flags);
    match () {
        () if around.newer => 0,
        () if !k.has_mem || !k.pgen_live_match => 4,
        () if img_wb_kind(flags, true, k.samples, k.fmt_kind, k.bw, k.is_bcn_nvn) => 1,
        () if tiled_wb_kind(&k) => 2,
        () if tiled_wb_kind(&kind(
            flags & !(NVN_TEXTURE_FLAGS_COMPRESSIBLE | NVN_TEXTURE_FLAGS_IMAGE),
        )) =>
        {
            3
        }
        () if k.fmt_kind >= 3 => 8,
        () if k.samples != 1 || (k.im_w, k.im_h) != (k.desc_w, k.desc_h) => 9,
        () if k.is_bcn_nvn || k.bw != 1 => 10,
        () if k.layers != 1 => 11,
        () if k.pool_sparse || (k.pool_flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL) != 0 => 5,
        () if (k.pool_flags & NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS) != 0 => 6,
        () if k.pool_flags != 0 => 7,
        () => 12,
    }
}

/// The GPU-written images nothing used for a while, which stay as their content is nowhere else, by the way back it has into
/// their storage ([`WAYS`]): what could go once it is written back, and what is in the way of the others.
pub fn way_back_line<'a>(
    images: impl Iterator<Item = &'a PnTexImg>,
    frame: u64,
    around: impl Fn(&PnTexImg) -> Around,
) -> String {
    let mut by = [(0u32, 0u64); WAYS.len()];
    let resting = |im: &&PnTexImg| {
        im.gpu_owned != 0
            && im.holds == 0
            && im.last_frame != 0
            && frame.saturating_sub(im.last_frame) >= PN_TEX_TL_GPU_FRAMES
    };
    // (a level child's memory is its parent's)
    for im in images.filter(resting).filter(|im| im.par.is_null()) {
        let (n, bytes) = &mut by[way_back(im, &around(im))];
        *n += 1;
        *bytes += im.bytes;
    }
    let sum = by.iter().fold((0, 0), |(n, b), x| (n + x.0, b + x.1));
    let mib = |bytes: u64| bytes as f64 / MIB;
    let mut line = format!(
        "ctl: GPU-written images unused for {PN_TEX_TL_GPU_FRAMES} frames, by the way back into their storage: {:.0} MiB ({});",
        mib(sum.1),
        sum.0
    );
    for ((n, bytes), name) in by.iter().zip(WAYS).filter(|((n, _), _)| *n != 0) {
        let _ = write!(line, " {name} {:.0} MiB ({n});", mib(*bytes));
    }
    line.pop();
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_way_back_and_what_is_in_the_way() {
        let live = Around {
            pool_live: true,
            ..Default::default()
        };
        // a colour target of 64x64 RGBA8 the GPU wrote, unused since frame 10
        let target = || {
            // SAFETY: integers and pointers: all zero is an image of nothing.
            let mut im: PnTexImg = unsafe { std::mem::zeroed() };
            im.mem = std::ptr::without_provenance(0x1000);
            (im.w, im.h, im.layers, im.samples) = (64, 64, 1, 1);
            (im.d.width, im.d.height, im.d.target, im.d.format) = (64, 64, 1, 0x25);
            (im.f.bw, im.f.bh, im.f.bpb) = (1, 1, 4);
            (im.gpu_owned, im.last_frame, im.bytes) = (1, 10, 1 << 20);
            im
        };
        let way = |change: &dyn Fn(&mut PnTexImg), around: Around| {
            let mut im = target();
            change(&mut im);
            WAYS[way_back(&im, &around)]
        };
        let newer = Around {
            newer: true,
            ..live
        };
        let sparse = Around {
            pool_sparse: true,
            ..live
        };
        let virtual_pool = Around {
            pool_flags: NVN_MEMORY_POOL_FLAGS_VIRTUAL,
            ..live
        };
        let cpu_no_access = Around {
            pool_flags: NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS,
            ..live
        };
        let virtual_and_cpu_no_access = Around {
            pool_flags: NVN_MEMORY_POOL_FLAGS_VIRTUAL | NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS,
            ..live
        };
        let other_flagged = Around {
            pool_flags: 0x10,
            ..live
        };
        assert_eq!(way(&|_| {}, live), "block-linear");
        assert_eq!(way(&|_| {}, newer), "over by a newer image");
        assert_eq!(
            way(&|_| {}, Around::default()),
            "without storage or its pool"
        );
        assert_eq!(way(&|_| {}, sparse), "in a sparse or virtual pool");
        assert_eq!(way(&|_| {}, virtual_pool), "in a sparse or virtual pool");
        assert_eq!(
            way(&|_| {}, virtual_and_cpu_no_access),
            "in a sparse or virtual pool"
        );
        assert_eq!(way(&|_| {}, cpu_no_access), "in a CPU_NO_ACCESS pool");
        assert_eq!(
            way(&|im| im.d.flags = 0x20, other_flagged),
            "in another flagged pool"
        );
        for (change, name) in [
            ((|im| im.d.flags = 0x10) as fn(&mut PnTexImg), "linear"),
            (|im| im.d.flags = 0x8, "block-linear but for its flags"),
            (|im| im.f.kind = 3, "depth"),
            (|im| im.w = 128, "of several samples or scaled"),
            (|im| im.f.bw = 4, "block-compressed"),
            (|im| im.layers = 6, "of several layers"),
            (|im| im.d.target = 2, "others"),
        ] {
            assert_eq!(way(&change, live), name);
        }

        let mut images = [target(), target(), target(), target()];
        images[1].d.flags = 0x8;
        images[2].last_frame = 200; // used lately
        images[3].gpu_owned = 0;
        assert_eq!(
            way_back_line(images.iter(), 300, |_| live),
            "ctl: GPU-written images unused for 120 frames, by the way back into their storage: 2 MiB (2); block-linear 1 MiB (1); block-linear but for its flags 1 MiB (1)"
        );
    }
}
