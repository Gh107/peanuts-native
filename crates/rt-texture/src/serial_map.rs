// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The texture cache's map from a texture's serial to its image, and its sets of serials the CPU wrote early (`vka_tex.c`
//! "Images by serial"): open addressing with tombstones.
//!
//! Before (until 2026-11-12) a put stopped at the first tombstone of a probe chain and wrote there without looking further,
//! so a serial whose live entry sat behind a tombstone was stored twice, and the delete that followed left the second copy:
//! a later get found an image that had been let go. The count of entries only went up (a put into a tombstone counted too,
//! a delete never took one off), so the table doubled with the serials ever registered and the scan of
//! [`pn_tex_map_del_im`] grew with the session.
//!
//! Now a probe runs past tombstones to the key or an empty slot; a new key goes into the first tombstone seen only after
//! the chain proved it absent; live entries and tombstones are counted apart; the table is made again at the same size when
//! tombstones filled it, and grows only when live entries need it.
//!
//! Not thread-safe: the caller holds its lock (`g_tmu`). Only the epochs are read without it.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::image::PnTexImg;
use crate::live_images::link;

/// The serial of a deleted entry: never a valid one.
const TOMB: u64 = !0;

/// An entry. Serial 0: empty. A null image with a serial: a texture that has no image (its format was refused), or a set's
/// member.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexMapEnt {
    pub serial: u64,
    pub im: *mut PnTexImg,
}

/// The table. All zero is the empty one. An image may have entries in one map only: it counts them.
#[repr(C)]
pub struct PnTexMap {
    pub e: *mut PnTexMapEnt,
    /// A power of two or 0. `live + tomb < cap` always, so a probe meets an empty slot.
    pub cap: usize,
    pub live: usize,
    pub tomb: usize,
}

/// Counters in [`PnTexMapEpochs`]: 1 KiB for the sequential texture serials.
pub const PN_TEX_MAP_EPOCHS: usize = 256;

/// Versions of single-serial removals, for the recording thread's descriptor memo. Serials that share a counter expire
/// together, which is only conservative.
#[repr(C)]
pub struct PnTexMapEpochs {
    pub n: [AtomicU32; PN_TEX_MAP_EPOCHS],
}

/// A serial's counter and its value when the serial was looked up under the lock. It holds while an acquire load of the
/// counter gives the same value: C reads that inline, without the lock (`vka_tex.c` `map_stamp_valid`, several times a draw).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexMapStamp {
    pub bucket: u32,
    pub value: u32,
}

fn home(serial: u64, cap: usize) -> usize {
    (serial.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20) as usize & (cap - 1)
}

fn bucket(serial: u64) -> usize {
    serial as usize % PN_TEX_MAP_EPOCHS
}

/// Counts an entry of `im` in or out.
fn count(im: *mut PnTexImg, by: u32) {
    if !im.is_null() {
        // SAFETY: the images in the map are valid and start with their link (`pn_tex_map_put`).
        unsafe { (*link(im)).map_n = (*link(im)).map_n.wrapping_add(by) }
    }
}

const ONE_LESS: u32 = !0;

impl PnTexMap {
    fn entries(&mut self) -> &mut [PnTexMapEnt] {
        if self.cap == 0 {
            return &mut [];
        }
        // SAFETY: `e` holds `cap` entries.
        unsafe { std::slice::from_raw_parts_mut(self.e, self.cap) }
    }

    fn find(&mut self, serial: u64) -> Option<&mut PnTexMapEnt> {
        let e = self.entries();
        if e.is_empty() {
            return None;
        }
        let mut i = home(serial, e.len());
        while e[i].serial != serial {
            if e[i].serial == 0 {
                return None;
            }
            i = (i + 1) & (e.len() - 1);
        }
        Some(&mut e[i])
    }

    /// The live entries again in a table of `cap` slots, without tombstones. false: no memory, the table stays as it was.
    fn rebuild(&mut self, cap: usize) -> bool {
        let Ok(layout) = Layout::array::<PnTexMapEnt>(cap) else {
            return false;
        };
        // SAFETY: `cap` is not 0. All-zero entries are empty ones.
        let new = unsafe { alloc_zeroed(layout) }.cast::<PnTexMapEnt>();
        if new.is_null() {
            return false;
        }
        // SAFETY: `cap` zeroed entries, just made.
        let to = unsafe { std::slice::from_raw_parts_mut(new, cap) };
        for old in self.entries() {
            if old.serial != 0 && old.serial != TOMB {
                let mut j = home(old.serial, cap);
                while to[j].serial != 0 {
                    j = (j + 1) & (cap - 1);
                }
                to[j] = *old;
            }
        }
        if let (true, Ok(layout)) = (self.cap != 0, Layout::array::<PnTexMapEnt>(self.cap)) {
            // SAFETY: made here with this layout.
            unsafe { dealloc(self.e.cast(), layout) };
        }
        self.e = new;
        self.cap = cap;
        self.tomb = 0;
        true
    }

    fn put(&mut self, serial: u64, im: *mut PnTexImg) -> bool {
        if let Some(e) = self.find(serial) {
            count(e.im, ONE_LESS);
            count(im, 1);
            e.im = im;
            return true;
        }
        let used = self.live.wrapping_add(self.tomb).wrapping_add(1);
        if used.wrapping_mul(2) > self.cap {
            // Full of live entries and tombstones: grown when live entries are the cause (room for a quarter of the table
            // before the next time), else only cleaned.
            let mut cap = if self.cap != 0 { self.cap } else { 1024 };
            while self.live.wrapping_add(1).wrapping_mul(4) > cap {
                cap = cap.wrapping_mul(2);
            }
            // Without memory the old table serves while it keeps an empty slot.
            if !self.rebuild(cap) && used >= self.cap {
                return false;
            }
        }
        // The serial is absent: the first free slot, a tombstone or the empty one.
        let e = self.entries();
        let mut i = home(serial, e.len());
        while e[i].serial != 0 && e[i].serial != TOMB {
            i = (i + 1) & (e.len() - 1);
        }
        let reused = e[i].serial == TOMB;
        e[i] = PnTexMapEnt { serial, im };
        if reused {
            self.tomb = self.tomb.wrapping_sub(1);
        }
        self.live = self.live.wrapping_add(1);
        count(im, 1);
        true
    }

    fn deleted(&mut self, n: usize) {
        self.live = self.live.wrapping_sub(n);
        self.tomb = self.tomb.wrapping_add(n);
    }

    fn del(&mut self, serial: u64) -> bool {
        let Some(e) = self.find(serial) else {
            return false;
        };
        e.bury();
        self.deleted(1);
        true
    }

    fn del_im(&mut self, im: *mut PnTexImg) -> i32 {
        // SAFETY: the caller's image starts with its link.
        self.del_known(im, 0, unsafe { (*link(im)).map_n })
    }

    // BananaNative c3c6da31: the original may have been finalized and its
    // serial reused while an alias survived. Check both the count and owner.
    pub(crate) fn del_known(&mut self, im: *mut PnTexImg, serial: u64, count: u32) -> i32 {
        if count == 1
            && serial != 0
            && serial != TOMB
            && let Some(e) = self.find(serial)
            && e.im == im
        {
            e.bury();
            self.deleted(1);
            return 1;
        }
        let want = count as i32;
        let mut n = 0;
        for e in self.entries() {
            if n >= want {
                break;
            }
            if e.serial != 0 && e.serial != TOMB && e.im == im {
                e.bury();
                n += 1;
            }
        }
        self.deleted(n as usize);
        n
    }
}

impl PnTexMapEnt {
    fn bury(&mut self) {
        count(self.im, ONE_LESS);
        *self = PnTexMapEnt {
            serial: TOMB,
            im: std::ptr::null_mut(),
        };
    }
}

/// The entry of `serial`, or null. It holds until the map's next change.
///
/// # Safety
/// `map` must point to a [`PnTexMap`] no other thread uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_map_get(map: *mut PnTexMap, serial: u64) -> *const PnTexMapEnt {
    // SAFETY: the caller's contract.
    match unsafe { &mut *map }.find(serial) {
        Some(e) => e,
        None => std::ptr::null(),
    }
}

/// Maps `serial` to `im` (null: a texture without an image, or a set's member). false: the table could not take a new
/// serial (no memory), it is not in it.
///
/// # Safety
/// As for [`pn_tex_map_get`]; `im` must be null or start with a [`crate::live_images::PnTexImgLink`] and stay valid while
/// the map holds it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_map_put(
    map: *mut PnTexMap,
    serial: u64,
    im: *mut PnTexImg,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *map }.put(serial, im)
}

/// Takes `serial` out: whether it was there.
///
/// # Safety
/// As for [`pn_tex_map_get`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_map_del(map: *mut PnTexMap, serial: u64) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *map }.del(serial)
}

/// [`pn_tex_map_del`], and the serial's stamps expire when it was there.
///
/// # Safety
/// As for [`pn_tex_map_get`]; `epochs` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_map_del_stamped(
    map: *mut PnTexMap,
    epochs: *const PnTexMapEpochs,
    serial: u64,
) {
    // SAFETY: the caller's contract.
    unsafe {
        if (*map).del(serial) {
            (*epochs).n[bucket(serial)].fetch_add(1, Ordering::Release);
        }
    }
}

/// Takes every entry of `im` out; how many.
///
/// The image counts its entries, so one with none costs nothing and the scan ends at its last entry. Before, every image
/// let go scanned the whole table under the caller's lock: Breath of the Wild streaming terrain textures (Thor, 2026-11-18,
/// 30 s profile) spent 3.2 s of CPU here in nvnTextureFinalize on the game's threads while the replay thread waited 5.5 s
/// for the lock (stalls of 50-140 ms).
///
/// # Safety
/// As for [`pn_tex_map_put`]; `im` must not be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_map_del_im(map: *mut PnTexMap, im: *mut PnTexImg) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { &mut *map }.del_im(im)
}

/// The stamp of `serial`, taken under the lock together with what the serial maps to.
///
/// # Safety
/// `epochs` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_map_stamp(
    epochs: *const PnTexMapEpochs,
    serial: u64,
) -> PnTexMapStamp {
    let bucket = bucket(serial);
    PnTexMapStamp {
        bucket: bucket as u32,
        // SAFETY: the caller's contract.
        value: unsafe { &*epochs }.n[bucket].load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_images::tests::{images, rng};
    use std::collections::HashMap;
    use std::ptr;

    const EMPTY: PnTexMap = PnTexMap {
        e: ptr::null_mut(),
        cap: 0,
        live: 0,
        tomb: 0,
    };

    fn map_n(im: *mut PnTexImg) -> u32 {
        unsafe { (*link(im)).map_n }
    }

    fn copies(m: &mut PnTexMap, serial: u64) -> usize {
        m.entries().iter().filter(|e| e.serial == serial).count()
    }

    fn image(m: &mut PnTexMap, serial: u64) -> Option<*mut PnTexImg> {
        m.find(serial).map(|e| e.im)
    }

    fn check_counts(m: &mut PnTexMap) {
        let tomb = copies(m, TOMB);
        let live = m.cap - tomb - copies(m, 0);
        assert_eq!((m.live, m.tomb), (live, tomb));
        assert!(m.cap == 0 || live + tomb < m.cap, "no empty slot");
    }

    #[test]
    fn a_live_serial_behind_a_tombstone_is_stored_once() {
        let (ims, mut m) = (images(5), EMPTY);
        assert!(m.put(1, ims[0]));
        let at = home(1, m.cap);
        let k: Vec<u64> = (2..).filter(|&s| home(s, 1024) == at).take(3).collect();
        m.put(k[0], ims[1]);
        m.put(k[1], ims[2]); // the chain: 1, k0, k1
        assert!(m.del(1) && m.del(k[0]));
        assert!(m.put(k[1], ims[3]));
        assert_eq!(copies(&mut m, k[1]), 1);
        assert_eq!(image(&mut m, k[1]), Some(ims[3]));
        assert_eq!((map_n(ims[2]), map_n(ims[3])), (0, 1));
        assert_eq!((m.live, m.tomb), (1, 2));
        assert!(m.del(k[1]));
        assert_eq!(image(&mut m, k[1]), None);
        m.put(k[2], ims[4]);
        assert_eq!(m.tomb, 2, "a new serial takes the first tombstone");
        check_counts(&mut m);
    }

    #[test]
    fn original_serial_is_only_a_hint() {
        let (ims, mut m) = (images(3), EMPTY);
        m.put(1, ims[0]);
        assert_eq!(m.del_known(ims[0], 1, map_n(ims[0])), 1);
        m.put(2, ims[0]);
        m.put(1, ims[1]);
        assert_eq!(m.del_known(ims[0], 1, map_n(ims[0])), 1);
        assert_eq!(image(&mut m, 1), Some(ims[1]));
        assert_eq!(image(&mut m, 2), None);
        m.put(3, ims[1]);
        assert_eq!(m.del_known(ims[1], 1, map_n(ims[1])), 2);
        assert_eq!(m.live, 0);
        check_counts(&mut m);
    }

    #[test]
    fn random_operations_match_a_plain_map() {
        const KEYS: usize = 3000;
        let (ims, mut m, mut rnd) = (images(8), EMPTY, rng());
        let mut want: HashMap<u64, *mut PnTexImg> = HashMap::new();
        for step in 0..200_000 {
            let s = rnd(KEYS) as u64 * 4096 + 7;
            if rnd(3) < 2 {
                let im = if rnd(16) == 0 {
                    ptr::null_mut()
                } else {
                    ims[rnd(8)]
                };
                assert!(m.put(s, im));
                want.insert(s, im);
            } else {
                assert_eq!(m.del(s), want.remove(&s).is_some());
            }
            if step % 20_000 == 0 {
                check_counts(&mut m);
                for s in (0..KEYS as u64).map(|k| k * 4096 + 7) {
                    assert_eq!(image(&mut m, s), want.get(&s).copied());
                }
                assert_eq!(m.live, want.len());
            }
        }
        for &im in &ims {
            assert_eq!(
                map_n(im) as usize,
                want.values().filter(|&&i| i == im).count()
            );
        }
        // An image's entries go together.
        let n = map_n(ims[1]) as i32;
        assert!(n > 0);
        assert_eq!(m.del_im(ims[1]), n);
        assert_eq!((map_n(ims[1]), m.del_im(ims[1])), (0, 0));
        assert!(!m.entries().iter().any(|e| e.im == ims[1]));
        check_counts(&mut m);
        assert!(m.cap <= 16_384);
    }

    #[test]
    fn short_lived_serials_do_not_grow_the_table() {
        let (ims, mut m) = (images(8), EMPTY);
        for s in 1..=300_000 {
            m.put(s, ims[s as usize & 7]);
            assert!(s <= 40 || m.del(s - 40));
        }
        assert_eq!((m.live, m.cap), (40, 1024));
        check_counts(&mut m);
        assert!((1..=299_960).step_by(9973).all(|s| m.find(s).is_none()));
        // Many live entries do grow it, and all are kept.
        for s in 2_000_000..2_005_000 {
            m.put(s, ims[1]);
        }
        assert_eq!(m.live, 5040);
        assert!((8192..=32_768).contains(&m.cap));
        assert!((2_000_000..2_005_000).all(|s| m.find(s).is_some()));
        check_counts(&mut m);
    }

    #[test]
    fn a_set_holds_a_serial_once() {
        let mut m = EMPTY;
        assert!(!m.del(5) && m.find(5).is_none());
        m.put(5, ptr::null_mut());
        m.put(5, ptr::null_mut());
        assert_eq!(m.live, 1);
        assert!(m.del(5) && !m.del(5) && m.find(5).is_none());
    }

    #[test]
    fn removing_a_serial_expires_its_stamps() {
        let epochs = PnTexMapEpochs {
            n: [const { AtomicU32::new(0) }; PN_TEX_MAP_EPOCHS],
        };
        let valid =
            |s: PnTexMapStamp| s.value == epochs.n[s.bucket as usize].load(Ordering::Acquire);
        let (ims, mut m) = (images(1), EMPTY);
        let twin = 1 + PN_TEX_MAP_EPOCHS as u64; // shares serial 1's counter
        for s in [1, 2, twin] {
            assert!(m.put(s, ims[0]));
        }
        unsafe {
            let [removed, other, shared] = [1, 2, twin].map(|s| pn_tex_map_stamp(&epochs, s));
            pn_tex_map_del_stamped(&mut m, &epochs, twin + PN_TEX_MAP_EPOCHS as u64);
            assert!(valid(removed), "a missing serial leaves its counter alone");
            pn_tex_map_del_stamped(&mut m, &epochs, 1);
            assert!(m.find(1).is_none() && !valid(removed));
            assert!(m.find(twin).is_some() && !valid(shared));
            assert!(m.find(2).is_some() && valid(other));
        }
    }
}
