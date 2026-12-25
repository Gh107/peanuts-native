// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The copies of what the GPU wrote into an uncompressed image into its block-compressed aliases
//! ([`rt_texture::alias_copies`]): which images wait for one, whether a draw or dispatch reads an alias that waits, and the
//! copies themselves, before that read or when the next submission begins. On a GPU without BCn the alias holds ASTC blocks:
//! the blocks the GPU wrote are encoded on their way there, as those of a storage are on a device whose CPU does not.
//!
//! The caller of everything here holds the cache's lock.

use super::astc::{PnVkbAstcDispatch, pn_vkb_astc_dispatch};
use super::lifetime::cache;
use super::vk::*;
use super::{Tex, tex};
use crate::diag::cfmt::Ptr;
use rt_texture::alias_copies::{
    AliasRegion, PN_TEX_ALIAS_COPIES, PnTexAliasCopy, PnTexAliasRect, is_alias, is_encoded_alias,
};
use rt_texture::cache::PnTexCache;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::{pn_tex_live_first, pn_tex_live_next};
use rt_texture::serial_map::pn_tex_map_get;
use rt_texture::texlimit::gpu_wrote;
use rt_texture::upload::is_compressed;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// Pieces of a copy at most: the levels of an image.
const REGIONS: usize = 16;

/// Whether what is in `from` goes into the block-compressed image `to` over the same storage: as it is, or encoded.
fn takes_blocks(from: &PnTexImg, to: &PnTexImg) -> bool {
    is_alias(from, to) || is_encoded_alias(from, to)
}

fn part(im: &PnTexImg, r: &AliasRegion) -> Layers {
    Layers {
        aspect: im.aspect,
        level: r.level,
        layer: r.layer,
        layers: r.layers,
    }
}

/// `n` items at `p`, none for a negative `n`.
///
/// # Safety
/// `p` points to `n` items that nothing writes while the slice lives.
unsafe fn items<'a, T>(p: *const T, n: c_int) -> &'a [T] {
    match usize::try_from(n) {
        // SAFETY: the caller's promise.
        Ok(n) if n != 0 && !p.is_null() => unsafe { std::slice::from_raw_parts(p, n) },
        _ => &[],
    }
}

/// Every method here needs valid images and the cache's lock.
impl Tex {
    /// The live images over the storage of `im`, until `f` says that is enough; whether it did.
    unsafe fn over_storage(
        c: *mut PnTexCache,
        im: *const PnTexImg,
        mut f: impl FnMut(*mut PnTexImg) -> bool,
    ) -> bool {
        // SAFETY: the live images; `f` takes none out.
        unsafe {
            let (live, mem, mut place) = (&raw const (*c).live, (*im).mem, 0);
            let mut other = pn_tex_live_first(live, mem, &mut place);
            while !other.is_null() {
                if f(other) {
                    return true;
                }
                other = pn_tex_live_next(live, other, mem, &mut place);
            }
        }
        false
    }

    /// The blocks in `from` that wait, encoded into `to`, whose blocks are ASTC. false: nothing went there.
    fn encode_alias(
        &self,
        cmd: Handle,
        copy: &PnTexAliasCopy,
        from: &PnTexImg,
        to: &PnTexImg,
    ) -> bool {
        static LOST: AtomicI32 = AtomicI32::new(0);
        let align = self.dev.storage_buffer_align.max(16);
        let size = |n: u32, level: u32| (n >> level).max(1);
        let mut parts = Vec::new();
        for r in copy.regions(from, to) {
            let [across, down] = r.extent;
            let blocks = across as usize * down as usize;
            let texels = [
                (across * 4).min(size(to.w, r.level) - r.to[0]),
                (down * 4).min(size(to.h, r.level) - r.to[1]),
            ];
            for layer in r.layer..r.layer + r.layers {
                let room = |bytes: usize| self.scratch(blocks * bytes, align);
                let (Some(taken), Some(made)) = (room(from.f.bpb.into()), room(16)) else {
                    self.red(&LOST, 8, || {
                        format!(
                            "texture serial {}: no scratch memory to encode what the GPU wrote into its storage as serial {}: it keeps older content",
                            to.serial, from.serial
                        )
                    });
                    return false;
                };
                let at = |im: &PnTexImg, buffer_offset, [x, y]: [u32; 2], [w, h]: [u32; 2]| {
                    BufferImageCopy {
                        buffer_offset,
                        row_length: 0,
                        aspect: im.aspect,
                        level: r.level,
                        layer,
                        layers: 1,
                        offset: [x as i32, y as i32, 0],
                        extent: [w, h, 1],
                        ..Default::default()
                    }
                };
                let blocks_out = at(from, taken.offset, r.from, r.extent);
                let mut blocks_in = at(to, made.offset, r.to, texels);
                (blocks_in.row_length, blocks_in.image_height) = (across * 4, down * 4);
                let encode = PnVkbAstcDispatch {
                    src: taken.buffer,
                    src_off: taken.offset,
                    src_size: (blocks * usize::from(from.f.bpb)) as u64,
                    dst: made.buffer,
                    dst_off: made.offset,
                    dst_view: 0,
                    nvn_format: to.d.format,
                    width: texels[0],
                    height: texels[1],
                    row_blocks: across,
                    barrier: false,
                };
                parts.push((blocks_out, encode, blocks_in));
            }
        }
        for (blocks_out, encode, _) in &parts {
            // SAFETY: the command buffer being recorded, an image in the general layout and scratch for the blocks.
            unsafe {
                (self.vk.cmd_copy_image_to_buffer)(
                    cmd,
                    from.img as u64,
                    LAYOUT_GENERAL,
                    encode.src,
                    1,
                    blocks_out,
                );
            }
        }
        self.alias_barrier(cmd, line!());
        // SAFETY: scratch of this device.
        let done = parts
            .iter()
            .all(|(_, encode, _)| unsafe { pn_vkb_astc_dispatch(cmd, encode) });
        self.alias_barrier(cmd, line!());
        if !done {
            self.red(&LOST, 8, || {
                format!(
                    "texture serial {}: the encoder does not take what the GPU wrote into its storage as serial {}: it keeps older content",
                    to.serial, from.serial
                )
            });
            return false;
        }
        for (_, encode, blocks_in) in &parts {
            self.copy_in(cmd, encode.dst, to, &[*blocks_in]);
        }
        !parts.is_empty()
    }

    /// `im` was written: `part` of it, or all. It waits for the copy when it has an alias.
    pub(super) unsafe fn alias_due(
        &self,
        c: *mut PnTexCache,
        im: *mut PnTexImg,
        part: Option<&PnTexAliasRect>,
    ) {
        static FULL: AtomicI32 = AtomicI32::new(0);
        // SAFETY: a valid image; one dropped during the pass, without references, does not wait.
        let written =
            unsafe { !is_compressed(&(*im).f) && !(*im).mem.is_null() && (*im).refs != 0 };
        if !written {
            return;
        }
        // SAFETY: the cache, here to the end.
        let n = unsafe { (*c).n_copies.load(Relaxed) as usize };
        // SAFETY: as above.
        let copies = unsafe { &mut (*c).copies };
        if let Some(copy) = copies[..n].iter_mut().find(|copy| copy.im == im) {
            copy.add(part);
            return;
        }
        if n >= PN_TEX_ALIAS_COPIES {
            self.red(&FULL, 1, || {
                format!(
                    "bc alias sync: more than {PN_TEX_ALIAS_COPIES} images wait for a copy into their block-compressed alias; the rest are skipped until the queue drains"
                )
            });
            return;
        }
        // SAFETY: as above.
        unsafe {
            if Self::over_storage(c, im, |to| takes_blocks(&*im, &*to)) {
                (*im).refs += 1;
                (*c).copies[n] = PnTexAliasCopy::new(im, part);
                (*c).n_copies.store(n as i32 + 1, Relaxed);
            }
        }
    }

    /// Whether one of the sampled textures `ids` is an alias of `from`.
    unsafe fn alias_is_read(
        &self,
        c: *mut PnTexCache,
        from: *const PnTexImg,
        ids: &[c_int],
    ) -> bool {
        ids.iter().any(|&id| {
            // SAFETY: the cache's own table and the images in it.
            unsafe {
                let Some(serial) = self.registered_at(id, (*from).mem) else {
                    return false;
                };
                let at = pn_tex_map_get(&raw mut (*c).images, serial).as_ref();
                let im = at.map_or(null_mut(), |e| e.im);
                !im.is_null()
                    && (*im).inited != 0
                    && !self.pool_gone(im)
                    && takes_blocks(&*from, &*im)
            }
        })
    }

    /// Whether `im` is a colour target of the open pass (`targets`), through the image that has its memory. It waits until
    /// the pass ends: a draw that samples its alias would else end the pass, the target be written again when the pass goes
    /// on, and the next draw end it again.
    unsafe fn is_target(im: *const PnTexImg, targets: &[*mut PnTexImg]) -> bool {
        targets.iter().any(|&target| {
            let mut target = target;
            // SAFETY: null or a valid image, whose parent it keeps.
            while let Some(parent) = unsafe { target.as_ref() }.map(|t| t.par)
                && !parent.is_null()
            {
                target = parent;
            }
            std::ptr::eq(target, im)
        })
    }

    /// Whether a texture of `ids` is an alias that waits for a copy, but for those of `targets`.
    unsafe fn alias_waits(
        &self,
        c: *mut PnTexCache,
        ids: &[c_int],
        targets: &[*mut PnTexImg],
    ) -> bool {
        // SAFETY: the cache; images that wait are kept by their entry.
        unsafe {
            let n = (*c).n_copies.load(Relaxed) as usize;
            // (the pass's own targets first: a comparison of pointers, no lookups for them)
            (0..n).any(|i| {
                let im = (*c).copies[i].im;
                !im.is_null() && !Self::is_target(im, targets) && self.alias_is_read(c, im, ids)
            })
        }
    }

    /// Records the copies that wait: all of them, or with `ids` those these textures read, but for `targets`.
    unsafe fn copy_aliases(
        &self,
        c: *mut PnTexCache,
        cmd: Handle,
        ids: Option<&[c_int]>,
        targets: &[*mut PnTexImg],
        site: &str,
    ) {
        // SAFETY: the cache, here to the end.
        let n = unsafe { (*c).n_copies.load(Relaxed) as usize };
        if n == 0 || cmd.is_null() {
            return;
        }
        let (mut copied, mut left) = (false, 0);
        for i in 0..n {
            // SAFETY: as above.
            let copy = unsafe { (*c).copies[i] };
            let from = copy.im;
            if from.is_null() {
                continue; // taken back: its image was let go of
            }
            // SAFETY: an image its entry keeps.
            let later = ids.is_some_and(|ids| unsafe {
                Self::is_target(from, targets) || !self.alias_is_read(c, from, ids)
            });
            if later {
                // SAFETY: as above.
                unsafe { (*c).copies[left] = copy };
                left += 1;
                continue;
            }
            // SAFETY: as above; the reference is this entry's, which is gone.
            unsafe {
                if (*from).inited != 0 && !self.pool_gone(from) && !(*from).mem.is_null() {
                    Self::over_storage(c, from, |to| {
                        self.copy_into_alias(c, cmd, &copy, to, &mut copied, site);
                        false
                    });
                }
                self.unref(c, from);
            }
        }
        if copied {
            self.alias_barrier(cmd, line!());
        }
        // SAFETY: as above.
        unsafe { (*c).n_copies.store(left as i32, Relaxed) };
    }

    /// The blocks in `source` that wait, copied into `alias`; how many pieces.
    fn copy_blocks(
        &self,
        cmd: Handle,
        copy: &PnTexAliasCopy,
        source: &PnTexImg,
        alias: &PnTexImg,
    ) -> u32 {
        let mut regions = [const { std::mem::MaybeUninit::<ImageCopy>::uninit() }; REGIONS];
        let mut n = 0;
        for (r, at) in copy.regions(source, alias).zip(&mut regions) {
            at.write(ImageCopy {
                from: part(source, &r),
                from_at: [r.from[0] as i32, r.from[1] as i32, 0],
                to: part(alias, &r),
                to_at: [r.to[0] as i32, r.to[1] as i32, 0],
                extent: [r.extent[0], r.extent[1], 1],
            });
            n += 1;
        }
        if n != 0 {
            // SAFETY: the command buffer being recorded; `n` regions of two images in the general layout.
            unsafe {
                (self.vk.cmd_copy_image)(
                    cmd,
                    source.img as u64,
                    LAYOUT_GENERAL,
                    alias.img as u64,
                    LAYOUT_GENERAL,
                    n,
                    regions.as_ptr().cast(),
                );
            }
        }
        n
    }

    /// The copy from the image of `copy` into `to`, when that is its alias.
    unsafe fn copy_into_alias(
        &self,
        c: *mut PnTexCache,
        cmd: Handle,
        copy: &PnTexAliasCopy,
        to: *mut PnTexImg,
        copied: &mut bool,
        site: &str,
    ) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let from = copy.im;
        // SAFETY: valid images, here to the end.
        unsafe {
            if (*to).inited == 0 || self.pool_gone(to) {
                return;
            }
            if !takes_blocks(&*from, &*to) {
                return;
            }
        }
        if !std::mem::replace(copied, true) {
            self.alias_barrier(cmd, line!());
        }
        // SAFETY: as above.
        let (source, alias) = unsafe { (&*from, &mut *to) };
        let n = if alias.astc_transcode != 0 {
            if !self.encode_alias(cmd, copy, source, alias) {
                return;
            }
            copy.regions(source, alias).count() as u32
        } else {
            self.copy_blocks(cmd, copy, source, alias)
        };
        alias.gpu_owned = 1;
        gpu_wrote(&mut alias.wr_last, &mut alias.wr_run, self.frame());
        // SAFETY: as above.
        unsafe { self.follow_gpu_wrote(c, to) };
        if SAID.fetch_add(1, Relaxed) < 8 {
            // SAFETY: as above.
            let alias = unsafe { &*to };
            self.log(format!(
                "bc alias sync: {site} ({}{n} reg) src serial={} ({}x{} fmt={}) -> dst serial={} ({}x{} fmt={}) mem={}",
                if copy.full == 0 { "rect " } else { "full " },
                source.serial,
                source.w,
                source.h,
                source.f.vk,
                alias.serial,
                alias.w,
                alias.h,
                alias.f.vk,
                Ptr(source.mem.addr() as u64)
            ));
        }
    }

    fn alias_barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: the command buffer being recorded.
        unsafe { (self.host.barrier)(cmd, c"aliases.rs".as_ptr(), line as c_int) }
    }
}

/// The GPU wrote `im`, an uncompressed image: `part` of it, null = all. A copy into its block-compressed aliases is due.
///
/// # Safety
/// `im` is a valid image, `part` null or a part of it; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_alias_due(im: *mut PnTexImg, part: *const PnTexAliasRect) {
    if let Some(t) = tex() {
        // SAFETY: the caller's contract.
        unsafe { t.alias_due(cache(), im, part.as_ref()) };
    }
}

/// `im` is new: what the GPU wrote before into the uncompressed images over its storage goes into it, when it is their
/// block-compressed alias.
///
/// # Safety
/// `im` is a valid image; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_alias_made(im: *mut PnTexImg) {
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: the caller's contract; an image that waits stays in the list.
    unsafe {
        if (*im).mem.is_null() || !is_compressed(&(*im).f) {
            return;
        }
        Tex::over_storage(cache(), im, |from| {
            if (*from).gpu_owned != 0 && takes_blocks(&*from, &*im) {
                t.alias_due(cache(), from, None);
            }
            false
        });
    }
}

/// Whether one of the `n` sampled textures `ids` is a block-compressed alias of an image that waits for its copy. The images
/// of the `n_targets` colour targets of the open pass do not count.
///
/// # Safety
/// `ids` and `targets` point to that many; the caller holds the cache's lock and no pool goes meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_alias_waits(
    ids: *const c_int,
    n: c_int,
    targets: *const *mut PnTexImg,
    n_targets: c_int,
) -> bool {
    // SAFETY: the caller's contract.
    tex().is_some_and(|t| unsafe {
        t.alias_waits(cache(), items(ids, n), items(targets, n_targets))
    })
}

/// Records into `cmd` the copies into block-compressed aliases that wait: those the `n` textures `ids` read, but for the
/// colour targets; or all of them, with no `ids`. `site`: who asks, for the log.
///
/// # Safety
/// As for [`pn_vkb_tex_alias_waits`]; `cmd` is null or being recorded outside a render pass; `site` is a text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_alias_copy(
    cmd: *mut c_void,
    ids: *const c_int,
    n: c_int,
    targets: *const *mut PnTexImg,
    n_targets: c_int,
    site: *const c_char,
) {
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: the caller's contract.
    unsafe {
        let ids = (!ids.is_null()).then(|| items(ids, n));
        let site = CStr::from_ptr(site).to_str().unwrap_or("");
        t.copy_aliases(cache(), cmd, ids, items(targets, n_targets), site);
    }
}
