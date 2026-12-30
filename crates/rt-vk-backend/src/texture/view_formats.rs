// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The learned view formats (`rt_texture::viewlearn`): the table and its file, with what is said about them.
//!
//! Textures of one memory and shape share one image when its format list takes their formats: content passes between them
//! through it, whatever the operation. Images keep Adreno's compression with a short format list (own format, sRGB twin)
//! instead of a bare `MUTABLE_FORMAT`, and an image cannot take a new format once made, so the formats are learned: a
//! texture of another format over the memory, or a view asked in a format outside the list, records the pair (image format,
//! other format, size), and every image made from then on with that format and size takes the other format in its list (that
//! image loses UBWC). The pairs are kept in `$DM_TEMP/vk_view_formats.txt`, so the next run makes the image right from its
//! first use. `DM_VK_VIEW_LEARN=0`: nothing learned or read.

use super::{Tex, lock, tex};
use rt_config::{PnConfigStrId, pn_rt_config_str};
use rt_texture::viewlearn::{Learned, PN_TEX_VL_PER_IMAGE, ViewLearn, pair_ok};
use std::ffi::CStr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// The pairs, None before the first question.
static LEARNED: Mutex<Option<ViewLearn>> = Mutex::new(None);

impl Tex {
    /// What `ask` answers from the pairs, those of earlier runs among them; None: nothing is learned.
    fn learned<T>(&self, ask: impl FnOnce(&mut ViewLearn) -> T) -> Option<T> {
        if self.live().is_some_and(|l| !l.view_learn.load(Relaxed)) {
            return None;
        }
        Some(ask(lock(&LEARNED).get_or_insert_with(|| self.kept_pairs())))
    }

    fn kept_pairs(&self) -> ViewLearn {
        let dir = pn_rt_config_str(PnConfigStrId::Temp);
        let path = if dir.is_null() {
            String::new()
        } else {
            // SAFETY: a NUL-terminated text that lives as long as the process.
            let dir = unsafe { CStr::from_ptr(dir) }.to_string_lossy();
            format!("{dir}/vk_view_formats.txt")
        };
        let mut pairs = ViewLearn::new(0);
        let file = (!path.is_empty()).then(|| PathBuf::from(&path));
        let (n, dropped, saved) = pairs.open(file).unwrap_or_else(|e| {
            // A directory contains no history. Report the unavailable destination
            // through the existing per-pair write diagnostic when a save is needed.
            if e.kind() != std::io::ErrorKind::IsADirectory {
                self.red(&AtomicI32::new(0), 1, || {
                    format!("learned view formats: cannot read {path}: {e}")
                });
            }
            (0, 0, true)
        });
        if !saved {
            self.red(&AtomicI32::new(0), 1, || {
                format!(
                    "learned view formats: cannot write {path}: the pairs read are kept for this run, the file keeps its dropped lines"
                )
            });
        }
        if n != 0 || dropped != 0 {
            self.log(format!(
                "learned view formats {path}: {n} pairs (images of those formats and sizes take the second format in their format list){}",
                if dropped != 0 {
                    "; dropped lines that are not a pair of uncompressed colour formats of one texel size, duplicates and those past 8 for one format and size (the file is written again without them)"
                } else {
                    ""
                }
            ));
        }
        pairs
    }

    /// The other formats an image of `format` and this size takes. `any_size`: the texture has image
    /// intent, so it also takes the pairs learned from shader-image views, which are kept for every size. Those come from a
    /// texture view in another format of the same texel size that a compute pass binds as a storage image (Ocarina of Time
    /// binds its RGBA8, R11G11B10 and RGB9E5 targets as r32ui images for atomics and packed writes), and dynamic resolution
    /// gives the target a new size every few frames: a pair keyed by the size missed at each one, and the pass read and
    /// wrote through the target's own format (or nothing).
    pub(super) fn view_formats(&self, format: i32, [w, h]: [u32; 2], any_size: bool) -> Vec<i32> {
        let most = PN_TEX_VL_PER_IMAGE as usize;
        self.learned(|t| t.formats(format, w, h, any_size, most))
            .unwrap_or_default()
    }

    /// Images of `format` and this size (0 x 0: of every size) are to take views in `view`; true = that is new. `run`: for
    /// this run only, not written.
    pub(super) fn learn_view(&self, format: i32, view: i32, [w, h]: [u32; 2], run: bool) -> bool {
        static FULL: AtomicI32 = AtomicI32::new(0);
        static UNSAVED: AtomicI32 = AtomicI32::new(0);
        static EVICTED: AtomicI32 = AtomicI32::new(0);
        if !pair_ok(format, view) {
            return false;
        }
        let learned = self.learned(|t| {
            let l = t.learn(format, view, w, h, run);
            let unsaved = !run && matches!(l, Learned::New { .. } | Learned::Promoted) && !t.save();
            (l, unsaved)
        });
        match learned {
            None | Some((Learned::Known, _)) => return false,
            Some((Learned::ImageFull, _)) => {
                self.red(&FULL, 4, || {
                    format!(
                        "learned view formats: VkFormat {view} as a view of VkFormat {format} ({w}x{h}) not learned: that image format and size has its most already"
                    )
                });
                return false;
            }
            Some((_, true)) => self.red(&UNSAVED, 8, || {
                format!(
                    "learned view formats: cannot write vk_view_formats.txt: VkFormat {view} as a view of VkFormat {format} ({w}x{h}) is not kept for the next run"
                )
            }),
            Some((Learned::New { evicted: true }, _)) if EVICTED.fetch_add(1, Relaxed) < 4 => {
                self.log(format!(
                    "learned view formats: the table is full: VkFormat {view} as a view of VkFormat {format} ({w}x{h}) takes the place of the pair used longest ago"
                ));
            }
            Some(_) => {}
        }
        // Promotion only changes persistence. Rebuilding an image again
        // would give it the same format list.
        !matches!(learned, Some((Learned::Promoted, _)))
    }
}

/// Images of `format` and this size made from now on are to take views in `view` (0 x 0: of every size, with image intent;
/// `run`: for this run only, not written). true = that is new.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_learn_view(format: i32, view: i32, w: u32, h: u32, run: bool) -> bool {
    tex().is_some_and(|t| t.learn_view(format, view, [w, h], run))
}

/// The learned formats an image of `format` and this size takes when it is made now (`any_size`: with image intent), into
/// `out`; how many. For the comparison with the C alone (`tests/c_texture`).
///
/// # Safety
///
/// `out` holds `PN_TEX_VL_PER_IMAGE` formats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_view_formats(
    format: i32,
    w: u32,
    h: u32,
    any_size: bool,
    out: *mut u32,
) -> u32 {
    let listed = tex().map_or_else(Vec::new, |t| t.view_formats(format, [w, h], any_size));
    for (i, f) in listed.iter().enumerate() {
        // SAFETY: as documented; never more than that.
        unsafe { out.add(i).write(*f as u32) };
    }
    listed.len() as u32
}

/// Whether `view` is among them.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_takes_view(
    format: i32,
    view: i32,
    w: u32,
    h: u32,
    any_size: bool,
) -> bool {
    pair_ok(format, view)
        && tex().is_some_and(|t| t.view_formats(format, [w, h], any_size).contains(&view))
}
