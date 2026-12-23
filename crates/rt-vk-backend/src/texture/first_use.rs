// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a new image holds at first: `rt-texture`'s rules ([`rt_texture::content`]) asked about one texture, counted and
//! logged.

use super::tex;
use crate::diag::cfmt::Hex;
use rt_texture::content::{
    PnTexContent, PnTexFirst, PnTexFirstRules, PnTexFirstUse, Rule, Storage, decide,
};
use rt_texture::texfollow::{PN_TF_FIRST_GPU, PN_TF_FIRST_KEY, PN_TF_N};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

/// What the rules ask about a texture's storage: each with the `storage` given beside it, and at most once.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTexStorage {
    /// It holds something other than zeros, as the GPU will see it.
    pub has_data: unsafe extern "C" fn(storage: *mut c_void) -> bool,
    /// An image the GPU wrote starts at it; or lies anywhere over it.
    pub image_at: unsafe extern "C" fn(storage: *mut c_void) -> bool,
    pub image_over: unsafe extern "C" fn(storage: *mut c_void) -> bool,
    /// The CPU flushed a range of it.
    pub flushed: unsafe extern "C" fn(storage: *mut c_void) -> bool,
    /// Writes to all of it can be seen.
    pub tracked: unsafe extern "C" fn(storage: *mut c_void) -> bool,
    /// A movie is decoded into it.
    pub video: unsafe extern "C" fn(storage: *mut c_void) -> bool,
}

struct Asked<'a> {
    of: &'a PnVkbTexStorage,
    storage: *mut c_void,
    kept: [Cell<Option<bool>>; 6],
}

impl Asked<'_> {
    fn ask(&self, i: usize, f: unsafe extern "C" fn(*mut c_void) -> bool) -> bool {
        self.kept[i].get().unwrap_or_else(|| {
            // SAFETY: the function and its storage came together.
            let answer = unsafe { f(self.storage) };
            self.kept[i].set(Some(answer));
            answer
        })
    }
}

impl Storage for Asked<'_> {
    fn has_data(&self) -> bool {
        self.ask(0, self.of.has_data)
    }
    fn image_at(&self) -> bool {
        self.ask(1, self.of.image_at)
    }
    fn image_over(&self) -> bool {
        self.ask(2, self.of.image_over)
    }
    fn flushed(&self) -> bool {
        self.ask(3, self.of.flushed)
    }
    fn tracked(&self) -> bool {
        self.ask(4, self.of.tracked)
    }
    fn video(&self) -> bool {
        self.ask(5, self.of.video)
    }
}

/// What the image of `u` holds at first. `counts`: texture follow's counters (`PN_TF_N` of them).
///
/// # Safety
///
/// `u`, `rules` and `of` are what they say, `of`'s functions take `storage`, `counts` has room and is the caller's alone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_first_use(
    u: *const PnTexFirstUse,
    rules: *const PnTexFirstRules,
    of: *const PnVkbTexStorage,
    storage: *mut c_void,
    counts: *mut u64,
) -> PnTexFirst {
    // SAFETY: as documented.
    let (u, r, of) = unsafe { (&*u, &*rules, &*of) };
    // SAFETY: as documented.
    let counts = unsafe { &mut *counts.cast::<[u64; PN_TF_N]>() };
    let asked = Asked {
        of,
        storage,
        kept: Default::default(),
    };
    let (first, notes) = decide(u, r, &asked);
    counts[PN_TF_FIRST_GPU] += u64::from(notes.image_over);
    counts[PN_TF_FIRST_KEY] += u64::from(notes.by_dirty_key);
    match notes.rule {
        Some(Rule::SparsePlain) => say_sparse_plain(u, &asked),
        Some(Rule::Sampled { data }) => say_sampled(u, r.nvn2, data),
        _ => {}
    }
    if r.zero_log > 0 && notes.readable && first.content == PnTexContent::Zero {
        say_zero_over_data(u, r.zero_log, &asked);
    }
    first
}

fn log(line: String) {
    if let Some(t) = tex() {
        t.log(line);
    }
}

/// Four lines each for block-compressed and other ones, so a run shows whether the second path is taken.
fn say_sparse_plain(u: &PnTexFirstUse, s: &dyn Storage) {
    static SAID: [AtomicI32; 2] = [const { AtomicI32::new(0) }; 2];
    if SAID[usize::from(!u.compressed)].fetch_add(1, Relaxed) < 4 {
        log(format!(
            "sparse-flagged texture serial {} {}x{} format {}{} in a plain pool (flags {}), storage {} at its first use: tracked",
            u.serial,
            u.width,
            u.height,
            Hex(u64::from(u.format as u32)),
            if u.compressed { "" } else { " (uncompressed)" },
            Hex(u.pool_flags.into()),
            if s.has_data() { "with data" } else { "empty" },
        ));
    }
}

fn say_sampled(u: &PnTexFirstUse, nvn2: bool, data: bool) {
    static TAKEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let k = TAKEN[usize::from(!data)].fetch_add(1, Relaxed);
    if data && k < 4 {
        log(format!(
            "texture serial {} {}x{}x{} format {} pool flags {}: written by the CPU before its first use, a sample ({}): uploaded from its storage, re-uploaded when it changes ({} so far, {} more with empty storage)",
            u.serial,
            u.width,
            u.height,
            u.depth,
            Hex(u64::from(u.format as u32)),
            Hex(u.pool_flags.into()),
            if nvn2 { "NVN2" } else { "NVN1" },
            k + 1,
            TAKEN[1].load(Relaxed),
        ));
    }
}

/// `DM_VK_ZEROLOG`: a texture made as a zero image although its storage holds data.
fn say_zero_over_data(u: &PnTexFirstUse, most: i32, s: &dyn Storage) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    if SAID.load(Relaxed) < most && s.has_data() && SAID.fetch_add(1, Relaxed) < most {
        log(format!(
            "zero image over data: serial {} {}x{}x{} levels {} format {} target {} flags {} pool flags {} layout {} sampled {} cpuw {} gpu over {}",
            u.serial,
            u.width,
            u.height,
            u.depth,
            u.levels,
            Hex(u64::from(u.format as u32)),
            u.target,
            Hex(u.flags.into()),
            Hex(u.pool_flags.into()),
            u8::from(u.has_layout),
            u8::from(u.sampled),
            u8::from(u.cpu_written),
            u8::from(s.image_at()),
        ));
    }
}
