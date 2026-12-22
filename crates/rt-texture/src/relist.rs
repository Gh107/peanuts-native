// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Images remade with a view format their list lacks (`vka_tex.c` `img_relist`, `relist_step`).
//!
//! A sampled view may ask for another format of the image's texel size than its list takes: the class twin a shader's
//! sampled type asks for, R32G32_SFLOAT over an R32G32_UINT texture. The image is then remade with the format in its list
//! and its content copied, instead of the binding reading as unbound for the life of an image made before the pair was
//! learned (a 28x33x14 R32G32_UINT 3D texture sampled as float: "has no view of shape 0x29").
//!
//! A remake needs a command buffer outside a render pass. One asked inside a pass waits here for the next draw's
//! preparation, which ends the pass for it (`vka_tex_id_pending`). An image is remade at most once per format: its entry
//! stays as done after the try, so a refused remake does not end a pass at every draw.
//!
//! Not thread-safe: the caller holds its lock (`g_tmu`).

use std::ffi::c_void;

use crate::view_formats::PnTexFormats;

/// What a view in another format gets.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnTexViewPlan {
    /// The list takes it: made as asked.
    Listed,
    /// The image is remade with the format in its list first.
    Relist,
    /// None: the binding reads as unbound.
    Unbound,
}

/// Entries the table holds.
pub const PN_TEX_RELIST_N: usize = 16;
/// Tries put off (the image held, a pass open) before an entry is given up as done.
const TRIES: u8 = 8;
/// Frames a pending entry waits untried.
const AGE: u64 = 120;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnTexRelistState {
    Free,
    Pending,
    Done,
}

/// A remake by image and format. The image is only compared, never read: one freed and another made at the same address
/// have different serials.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexRelistEnt {
    pub im: *const c_void,
    pub serial: u64,
    /// The frame of the entry's note or last put-off try.
    pub frame: u64,
    pub fmt: u32,
    pub state: PnTexRelistState,
    pub tries: u8,
}

/// The remakes. All zero is the empty table.
#[repr(C)]
pub struct PnTexRelist {
    pub e: [PnTexRelistEnt; PN_TEX_RELIST_N],
    /// Pending entries.
    pub npend: i32,
    /// Where the search for a done entry to reuse starts.
    pub next: u32,
    /// The frame of the last [`pn_tex_relist_age`].
    pub aged: u64,
}

impl PnTexRelist {
    /// The entry of `im` for format `fmt` (0: any format).
    fn find(&mut self, im: *const c_void, serial: u64, fmt: u32) -> Option<&mut PnTexRelistEnt> {
        self.e.iter_mut().find(|e| {
            e.state != PnTexRelistState::Free
                && e.im == im
                && e.serial == serial
                && (fmt == 0 || e.fmt == fmt)
        })
    }

    /// A free entry, else a done one.
    fn room(&mut self) -> Option<usize> {
        let is = |e: &PnTexRelistEnt, state| e.state == state;
        if let Some(i) = self.e.iter().position(|e| is(e, PnTexRelistState::Free)) {
            return Some(i);
        }
        let from = self.next as usize;
        let mut turn = (0..PN_TEX_RELIST_N).map(|k| from.wrapping_add(k) % PN_TEX_RELIST_N);
        let i = turn.find(|&i| is(&self.e[i], PnTexRelistState::Done))?;
        self.next = ((i + 1) % PN_TEX_RELIST_N) as u32;
        Some(i)
    }

    fn note(&mut self, im: *const c_void, serial: u64, fmt: u32, now: u64) -> bool {
        if self.find(im, serial, fmt).is_some() {
            return false;
        }
        let Some(i) = self.room() else {
            return false;
        };
        self.e[i] = PnTexRelistEnt {
            im,
            serial,
            frame: now,
            fmt,
            state: PnTexRelistState::Pending,
            tries: 0,
        };
        self.npend = self.npend.wrapping_add(1);
        true
    }

    fn pending(&self, im: *const c_void, serial: u64) -> u32 {
        if self.npend == 0 {
            return 0;
        }
        let mut e = self.e.iter();
        e.find(|e| e.state == PnTexRelistState::Pending && e.im == im && e.serial == serial)
            .map_or(0, |e| e.fmt)
    }

    fn tried(&mut self, im: *const c_void, serial: u64, fmt: u32, put_off: bool, now: u64) {
        let Some(e) = self.find(im, serial, fmt) else {
            return;
        };
        if e.state != PnTexRelistState::Pending {
            return;
        }
        e.frame = now;
        if put_off {
            e.tries = e.tries.wrapping_add(1);
            if e.tries < TRIES {
                return;
            }
        }
        e.state = PnTexRelistState::Done;
        self.npend = self.npend.wrapping_sub(1);
    }

    /// Frees the entries `gone` names, pending ones off the count.
    fn free(&mut self, gone: impl Fn(&PnTexRelistEnt) -> bool) {
        for e in &mut self.e {
            if e.state != PnTexRelistState::Free && gone(e) {
                if e.state == PnTexRelistState::Pending {
                    self.npend = self.npend.wrapping_sub(1);
                }
                e.state = PnTexRelistState::Free;
            }
        }
    }

    fn age(&mut self, now: u64) {
        if self.npend == 0 || self.aged == now {
            return;
        }
        self.aged = now;
        self.free(|e| e.state == PnTexRelistState::Pending && now.wrapping_sub(e.frame) > AGE);
    }
}

/// What a view in format `v` of an image of format `own` with the list `l` gets. `pair_ok`: the pair is of one texel size
/// and uncompressed colour. `remakable`: the image can be remade. `takes`: the list a remade image gets holds `v`.
///
/// # Safety
/// `l` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_plan(
    l: *const PnTexFormats,
    own: u32,
    v: u32,
    pair_ok: bool,
    remakable: bool,
    takes: bool,
) -> PnTexViewPlan {
    // SAFETY: the caller's contract.
    if unsafe { &*l }.has(own, v) {
        PnTexViewPlan::Listed
    } else if pair_ok && remakable && takes {
        PnTexViewPlan::Relist
    } else {
        PnTexViewPlan::Unbound
    }
}

/// The state of the remake of `im` with `fmt` (0: its first entry of any format); free when there is none.
///
/// # Safety
/// `t` must point to a [`PnTexRelist`] no other thread uses meanwhile. `im` is only compared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_state(
    t: *mut PnTexRelist,
    im: *const c_void,
    serial: u64,
    fmt: u32,
) -> PnTexRelistState {
    // SAFETY: the caller's contract.
    unsafe { &mut *t }
        .find(im, serial, fmt)
        .map_or(PnTexRelistState::Free, |e| e.state)
}

/// Notes a remake of `im` with `fmt` to make outside a pass (frame `now`): true when it is pending now; false when it is
/// already pending or done for that image and format, or no entry is free (a done one is reused first).
///
/// # Safety
/// As for [`pn_tex_relist_state`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_note(
    t: *mut PnTexRelist,
    im: *const c_void,
    serial: u64,
    fmt: u32,
    now: u64,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *t }.note(im, serial, fmt, now)
}

/// A format `im` waits to be remade with, or 0.
///
/// # Safety
/// As for [`pn_tex_relist_state`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_pending(
    t: *const PnTexRelist,
    im: *const c_void,
    serial: u64,
) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { &*t }.pending(im, serial)
}

/// After a try with `fmt`: done, whether it was remade or refused for good. `put_off`: not possible now (the image held, a
/// pass open), so it stays pending until 8 such tries.
///
/// # Safety
/// As for [`pn_tex_relist_state`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_tried(
    t: *mut PnTexRelist,
    im: *const c_void,
    serial: u64,
    fmt: u32,
    put_off: bool,
    now: u64,
) {
    // SAFETY: the caller's contract.
    unsafe { &mut *t }.tried(im, serial, fmt, put_off, now)
}

/// `im` is freed: its entries go, of any serial.
///
/// # Safety
/// As for [`pn_tex_relist_state`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_forget(t: *mut PnTexRelist, im: *const c_void) {
    // SAFETY: the caller's contract.
    unsafe { &mut *t }.free(|e| e.im == im)
}

/// Once a frame (`now`): pending entries not noted or tried for 120 frames are let go, so the table does not fill with
/// remakes no draw comes back for. A later view of the image notes it again.
///
/// # Safety
/// As for [`pn_tex_relist_state`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_relist_age(t: *mut PnTexRelist, now: u64) {
    // SAFETY: the caller's contract.
    unsafe { &mut *t }.age(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    const RGBA8: u32 = 37;
    const RGBA8_SRGB: u32 = 43;
    const R32G32_UINT: u32 = 101;
    const R32G32_SFLOAT: u32 = 103;
    const N: usize = PN_TEX_RELIST_N;

    fn table() -> PnTexRelist {
        let free = PnTexRelistEnt {
            im: ptr::null(),
            serial: 0,
            frame: 0,
            fmt: 0,
            state: PnTexRelistState::Free,
            tries: 0,
        };
        PnTexRelist {
            e: [free; N],
            npend: 0,
            next: 0,
            aged: 0,
        }
    }

    /// The address of image `i`.
    fn im(i: usize) -> *const c_void {
        ptr::without_provenance(0x1000 + i * 64)
    }

    #[test]
    fn a_view_format_the_list_lacks_is_a_remake() {
        use PnTexViewPlan::*;
        let plan = |l: &PnTexFormats, own, v, pair_ok, remakable, takes| unsafe {
            pn_tex_relist_plan(l, own, v, pair_ok, remakable, takes)
        };
        let l = PnTexFormats::default();
        let float = |pair_ok, remakable, takes| {
            plan(&l, R32G32_UINT, R32G32_SFLOAT, pair_ok, remakable, takes)
        };
        assert_eq!(float(true, true, true), Relist);
        // Another texel size, an image that cannot be remade (level child, scaled, sparse ...), a full table of pairs.
        assert_eq!(float(false, true, true), Unbound);
        assert_eq!(float(true, false, true), Unbound);
        assert_eq!(float(true, true, false), Unbound);
        // The remade image takes the new list whole; an own or listed format is a view as before.
        let mut remade = PnTexFormats { nx: 1, ..l };
        remade.x[0] = R32G32_SFLOAT;
        assert_eq!(
            plan(&remade, R32G32_UINT, R32G32_SFLOAT, true, true, true),
            Listed
        );
        let rt = PnTexFormats {
            alt: RGBA8_SRGB,
            ..l
        };
        assert_eq!(plan(&rt, RGBA8, RGBA8, false, true, true), Listed);
        assert_eq!(plan(&rt, RGBA8, RGBA8_SRGB, false, true, true), Listed);
    }

    #[test]
    fn an_image_is_tried_once_per_format() {
        let (mut t, a) = (table(), im(0));
        assert_eq!(t.pending(a, 1), 0);
        assert!(t.note(a, 1, R32G32_SFLOAT, 10) && t.npend == 1);
        assert!(!t.note(a, 1, R32G32_SFLOAT, 10) && t.npend == 1);
        assert_eq!(t.pending(a, 1), R32G32_SFLOAT);
        // Another image, or one made at a freed one's address.
        assert_eq!((t.pending(a, 2), t.pending(im(1), 1)), (0, 0));
        t.tried(a, 1, R32G32_SFLOAT, false, 11);
        assert_eq!((t.pending(a, 1), t.npend), (0, 0));
        assert!(
            !t.note(a, 1, R32G32_SFLOAT, 12),
            "a pass would end at every draw"
        );
        // A second format gets its own remake, once.
        assert!(t.note(a, 1, RGBA8_SRGB, 12) && t.npend == 1);
        assert_eq!(t.pending(a, 1), RGBA8_SRGB);
        t.tried(a, 1, R32G32_SFLOAT, false, 12);
        assert_eq!((t.pending(a, 1), t.npend), (RGBA8_SRGB, 1));
        t.tried(a, 1, RGBA8_SRGB, false, 13);
        assert_eq!((t.pending(a, 1), t.npend), (0, 0));
        assert!(!t.note(a, 1, RGBA8_SRGB, 13));
    }

    #[test]
    fn the_state_of_a_remake() {
        let (mut t, a) = (table(), im(0));
        let state =
            |t: &mut PnTexRelist, serial, fmt| unsafe { pn_tex_relist_state(t, a, serial, fmt) };
        assert_eq!(state(&mut t, 1, RGBA8), PnTexRelistState::Free);
        t.note(a, 1, RGBA8, 5);
        assert_eq!(state(&mut t, 1, RGBA8), PnTexRelistState::Pending);
        assert_eq!(state(&mut t, 1, RGBA8_SRGB), PnTexRelistState::Free);
        assert_eq!(state(&mut t, 2, RGBA8), PnTexRelistState::Free);
        t.tried(a, 1, RGBA8, false, 5);
        assert_eq!(state(&mut t, 1, 0), PnTexRelistState::Done);
    }

    #[test]
    fn a_remake_put_off_too_often_is_given_up() {
        let (mut t, b) = (table(), im(1));
        assert!(t.note(b, 7, R32G32_SFLOAT, 20));
        for k in 1..8 {
            t.tried(b, 7, R32G32_SFLOAT, true, 20 + k);
            assert_eq!(t.pending(b, 7), R32G32_SFLOAT);
        }
        t.tried(b, 7, R32G32_SFLOAT, true, 30);
        assert_eq!((t.pending(b, 7), t.npend), (0, 0));
    }

    #[test]
    fn a_full_table_reuses_done_entries_only() {
        let mut t = table();
        for k in 0..N {
            assert!(t.note(im(k), k as u64, R32G32_SFLOAT, 1));
        }
        assert!(
            !t.note(im(N), 99, R32G32_SFLOAT, 1),
            "a pending entry stays"
        );
        for k in [3, 9] {
            t.tried(im(k), k as u64, R32G32_SFLOAT, false, 1);
        }
        assert!(t.note(im(N), 99, R32G32_SFLOAT, 1));
        assert_eq!((t.e[3].serial, t.next, t.npend), (99, 4, 15));
        // The next search starts after the entry reused last.
        t.tried(im(N), 99, R32G32_SFLOAT, false, 1);
        assert!(t.note(im(N + 1), 100, R32G32_SFLOAT, 1));
        assert_eq!((t.e[9].serial, t.next), (100, 10));
    }

    #[test]
    fn a_freed_image_takes_its_entries_along() {
        let mut t = table();
        for k in 0..N {
            assert!(t.note(im(k), 100 + k as u64, R32G32_SFLOAT, 5));
        }
        assert!(!t.note(im(N), 500, R32G32_SFLOAT, 5));
        t.tried(im(0), 100, R32G32_SFLOAT, false, 5);
        for k in 0..N {
            unsafe { pn_tex_relist_forget(&mut t, im(k)) };
        }
        assert_eq!((t.npend, t.pending(im(1), 101)), (0, 0));
        assert!(t.find(im(0), 100, 0).is_none(), "a done entry goes too");
        assert!(t.note(im(N), 500, R32G32_SFLOAT, 6));
        assert_eq!((t.pending(im(N), 500), t.npend), (R32G32_SFLOAT, 1));
    }

    #[test]
    fn an_untried_entry_is_let_go_after_120_frames() {
        let mut t = table();
        for k in 0..N {
            t.note(im(k), 200 + k as u64, R32G32_SFLOAT, 50);
        }
        t.tried(im(5), 205, R32G32_SFLOAT, true, 170); // put off: tried later, so younger
        t.age(170);
        assert_eq!(t.npend, N as i32);
        t.age(171);
        assert_eq!((t.npend, t.pending(im(5), 205)), (1, R32G32_SFLOAT));
        assert!(t.note(im(N), 900, R32G32_SFLOAT, 172) && t.npend == 2);
        assert!(
            t.note(im(0), 200, R32G32_SFLOAT, 172),
            "noted again at its next view"
        );
        // Once a frame, and a done entry stays.
        t.tried(im(0), 200, R32G32_SFLOAT, false, 172);
        t.aged = 1000;
        t.age(1000);
        assert_eq!(t.npend, 2);
        t.age(1001);
        assert_eq!(t.npend, 0);
        assert!(t.find(im(0), 200, 0).is_some());
    }
}
