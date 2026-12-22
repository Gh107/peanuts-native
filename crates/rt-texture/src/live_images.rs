// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The texture cache's live images (`vka_tex.c` "Live images"): the list, each image's place in it, and chains by storage
//! address, so that a new texture finds the images of its storage (`same_shape`, `gpu_image_over`) and a released image
//! leaves the list without a walk over every live image.
//!
//! Before (until 2026-11-10) both walked the whole list: O(new textures x live images) on the replay thread, 750-1,100 new
//! textures in one frame beside 2,600 live images in Mario Kart World's race starts.
//!
//! The images are `vka.h`'s `vka_img`, opaque here but for the [`PnTexImgLink`] each starts with. Not thread-safe: the
//! caller holds its lock (`g_tmu`).

use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, realloc};
use std::ptr;

/// An image of the texture cache: C's `vka_img`, which starts with a [`PnTexImgLink`].
pub struct PnTexImg {
    _opaque: [u8; 0],
}

/// The cache's bookkeeping in an image, at its start; all zero in a new image. Written only by this crate.
#[repr(C)]
pub struct PnTexImgLink {
    /// The next image in its address's chain.
    pub next: *mut PnTexImg,
    /// The storage address it is chained by, as given to [`pn_tex_live_add`]. Null: in no chain.
    pub mem: *const u8,
    /// Its place in the live list + 1; 0: not in it.
    pub live_ix: i32,
    /// Its entries in the serial map ([`crate::serial_map`]).
    pub map_n: u32,
}

/// The live images. All zero is the empty list.
#[repr(C)]
pub struct PnTexLive {
    pub v: *mut *mut PnTexImg,
    pub n: i32,
    pub cap: i32,
    /// Chain heads: `heads_cap` of them, a power of two at least twice the live images. 0: no table, every lookup walks
    /// the list.
    pub heads: *mut *mut PnTexImg,
    pub heads_cap: usize,
}

/// The link an image starts with.
pub(crate) fn link(im: *mut PnTexImg) -> *mut PnTexImgLink {
    im.cast()
}

fn layout(n: usize) -> Layout {
    Layout::array::<*mut PnTexImg>(n).expect("the lists hold at most i32::MAX images")
}

/// Every method needs what [`pn_tex_live_add`] asks of its caller: live images, each starting with its link.
impl PnTexLive {
    /// The head of the chain `mem` is in. The table must exist.
    unsafe fn head(&self, mem: *const u8) -> *mut *mut PnTexImg {
        let hash = (mem as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 29;
        // SAFETY: the index is below `heads_cap`, a power of two.
        unsafe { self.heads.add(hash as usize & (self.heads_cap - 1)) }
    }

    /// Puts `im` at its chain's end: the images of one address stay in the order they came.
    unsafe fn chain(&mut self, im: *mut PnTexImg) {
        // SAFETY: a chain holds live images only.
        unsafe {
            let mut at = self.head((*link(im)).mem);
            while !(*at).is_null() {
                at = &raw mut (*link(*at)).next;
            }
            (*link(im)).next = ptr::null_mut();
            *at = im;
        }
    }

    unsafe fn add(&mut self, im: *mut PnTexImg, mem: *const u8) -> bool {
        // SAFETY: `v` holds `cap` places, `n` of them live images.
        unsafe {
            if self.n == self.cap {
                let cap = if self.cap != 0 { self.cap * 2 } else { 256 };
                let v = if self.cap != 0 {
                    let new = layout(cap as usize);
                    realloc(self.v.cast(), layout(self.cap as usize), new.size())
                } else {
                    alloc(layout(cap as usize))
                };
                if v.is_null() {
                    return false;
                }
                self.v = v.cast();
                self.cap = cap;
            }
            *self.v.add(self.n as usize) = im;
            self.n += 1;
            let l = link(im);
            (*l).live_ix = self.n;
            (*l).next = ptr::null_mut();
            (*l).mem = mem;
            if mem.is_null() {
                return true;
            }
            let need = self.n as usize * 2;
            if need > self.heads_cap {
                // Grown: every live image chained again, the new one with them.
                let mut cap = self.heads_cap.max(1024);
                while need > cap {
                    cap *= 2;
                }
                let heads = alloc_zeroed(layout(cap));
                if !heads.is_null() {
                    if self.heads_cap != 0 {
                        dealloc(self.heads.cast(), layout(self.heads_cap));
                    }
                    self.heads = heads.cast();
                    self.heads_cap = cap;
                    for i in 0..self.n as usize {
                        let o = *self.v.add(i);
                        if !(*link(o)).mem.is_null() {
                            self.chain(o);
                        }
                    }
                    return true;
                }
                if self.heads_cap == 0 {
                    return true; // no table and none could be made: lookups walk the list
                }
            }
            self.chain(im);
        }
        true
    }

    unsafe fn del(&mut self, im: *mut PnTexImg) -> bool {
        // SAFETY: as in `add`; the place is checked against the list before it is used.
        unsafe {
            let l = link(im);
            let i = (*l).live_ix.wrapping_sub(1);
            if i < 0 || i >= self.n || *self.v.add(i as usize) != im {
                return false;
            }
            self.n -= 1;
            let last = *self.v.add(self.n as usize);
            *self.v.add(i as usize) = last;
            (*link(last)).live_ix = i + 1;
            (*l).live_ix = 0; // after: `im` may be the last one
            if !(*l).mem.is_null() && self.heads_cap != 0 {
                let mut at = self.head((*l).mem);
                while !(*at).is_null() {
                    if *at == im {
                        *at = (*l).next;
                        break;
                    }
                    at = &raw mut (*link(*at)).next;
                }
            }
            (*l).next = ptr::null_mut();
        }
        true
    }

    /// The `k`-th live image, or null past the end.
    unsafe fn place(&self, k: i32) -> *mut PnTexImg {
        if k < self.n {
            // SAFETY: a walk counts up from 0, and `v` holds `n` images.
            unsafe { *self.v.add(k as usize) }
        } else {
            ptr::null_mut()
        }
    }
}

/// The first image from `im` on in its chain that was added with `mem`, or null.
unsafe fn of_mem(mut im: *mut PnTexImg, mem: *const u8) -> *mut PnTexImg {
    // SAFETY: a chain holds live images only.
    unsafe {
        while !im.is_null() && (*link(im)).mem != mem {
            im = (*link(im)).next;
        }
    }
    im
}

/// Adds `im`, whose storage starts at `mem` (null: none), to the list and to its address's chain. false: the list could
/// not grow, `im` is not live.
///
/// # Safety
/// `live` must point to a [`PnTexLive`] no other thread uses meanwhile. `im` must start with a [`PnTexImgLink`], not be
/// live, and stay valid until [`pn_tex_live_del`] takes it out.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_live_add(
    live: *mut PnTexLive,
    im: *mut PnTexImg,
    mem: *const u8,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { (*live).add(im, mem) }
}

/// Takes `im` out of the list (the last one takes its place) and out of its chain. false: it was not live.
///
/// # Safety
/// As for [`pn_tex_live_add`], but `im` may be live or not.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_live_del(live: *mut PnTexLive, im: *mut PnTexImg) -> bool {
    // SAFETY: the caller's contract.
    unsafe { (*live).del(im) }
}

/// The first of the live images whose storage starts at `mem`, then [`pn_tex_live_next`]. `k`: the walk's place without a
/// table, where every live image is offered and the caller compares the address.
///
/// # Safety
/// As for [`pn_tex_live_add`]; `k` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_live_first(
    live: *const PnTexLive,
    mem: *const u8,
    k: *mut i32,
) -> *mut PnTexImg {
    // SAFETY: the caller's contract.
    unsafe {
        *k = 0;
        if (*live).heads_cap == 0 {
            return (*live).place(0);
        }
        of_mem(*(*live).head(mem), mem)
    }
}

/// The one after `im` in the walk that [`pn_tex_live_first`] began, or null.
///
/// # Safety
/// As for [`pn_tex_live_first`], with the same `mem` and `k`; `im` must still be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_live_next(
    live: *const PnTexLive,
    im: *const PnTexImg,
    mem: *const u8,
    k: *mut i32,
) -> *mut PnTexImg {
    // SAFETY: the caller's contract.
    unsafe {
        if (*live).heads_cap == 0 {
            *k += 1;
            return (*live).place(*k);
        }
        of_mem((*link(im.cast_mut())).next, mem)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Stands in for `vka_img`.
    #[repr(C)]
    pub struct Img {
        pub link: PnTexImgLink,
        pub id: usize,
    }

    pub fn images(n: usize) -> Vec<*mut PnTexImg> {
        let new = |id| Img {
            link: PnTexImgLink {
                next: ptr::null_mut(),
                mem: ptr::null(),
                live_ix: 0,
                map_n: 0,
            },
            id,
        };
        (0..n)
            .map(|id| Box::into_raw(Box::new(new(id))).cast())
            .collect()
    }

    pub fn rng() -> impl FnMut(usize) -> usize {
        let mut s = 88_172_645_463_325_252u64;
        move |n| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % n as u64) as usize
        }
    }

    const EMPTY: PnTexLive = PnTexLive {
        v: ptr::null_mut(),
        n: 0,
        cap: 0,
        heads: ptr::null_mut(),
        heads_cap: 0,
    };

    const IMAGES: usize = 1500;
    const ADDRS: usize = 170;

    fn addr(a: usize) -> *const u8 {
        ptr::without_provenance(0x10_0000 + a * 64)
    }

    fn id(im: *mut PnTexImg) -> usize {
        unsafe { (*im.cast::<Img>()).id }
    }

    fn walk(l: &PnTexLive, mem: *const u8) -> Vec<usize> {
        let (mut k, mut out) = (0, vec![]);
        unsafe {
            let mut c = pn_tex_live_first(l, mem, &mut k);
            while !c.is_null() {
                out.push(id(c));
                c = pn_tex_live_next(l, c, mem, &mut k);
            }
        }
        out
    }

    /// `order`: the live images as they were added, with their addresses.
    fn check(l: &PnTexLive, order: &[(usize, *const u8)]) {
        assert_eq!(l.n as usize, order.len());
        for i in 0..l.n {
            assert_eq!(unsafe { (*link(l.place(i))).live_ix }, i + 1);
        }
        for a in (0..ADDRS).map(addr) {
            let mut want: Vec<usize> = order.iter().filter(|o| o.1 == a).map(|o| o.0).collect();
            let mut got = walk(l, a);
            // The table made again chains the images in the list's order, which removals change.
            want.sort_unstable();
            got.sort_unstable();
            assert_eq!(got, want);
        }
    }

    #[test]
    fn random_adds_and_removals_match_a_plain_list() {
        let (ims, mut rnd) = (images(IMAGES), rng());
        let mems: Vec<*const u8> = (0..IMAGES)
            .map(|_| match rnd(23) {
                0 => ptr::null(),
                _ => addr(rnd(ADDRS)),
            })
            .collect();
        let (mut l, mut order) = (EMPTY, vec![]);
        for step in 0..20_000 {
            let i = rnd(IMAGES);
            let at = order.iter().position(|o: &(usize, _)| o.0 == i);
            unsafe {
                if let Some(at) = at {
                    assert!(pn_tex_live_del(&mut l, ims[i]));
                    order.remove(at);
                    let k = &*link(ims[i]);
                    assert!(k.live_ix == 0 && k.next.is_null());
                } else if rnd(3) != 0 {
                    assert!(pn_tex_live_add(&mut l, ims[i], mems[i]));
                    order.push((i, mems[i]));
                } else {
                    assert!(!pn_tex_live_del(&mut l, ims[i]));
                }
            }
            if step % 1000 == 0 {
                check(&l, &order);
            }
        }
        check(&l, &order);
        assert!(l.heads_cap >= l.n as usize * 2 && l.heads_cap >= 1024);
        assert!(l.heads_cap > 1024, "the table never grew");
    }

    #[test]
    fn images_of_one_address_keep_the_order_they_came_in() {
        let ims = images(3000);
        let (mut l, mut rnd) = (EMPTY, rng());
        let mut order = vec![];
        for (i, &im) in ims.iter().enumerate() {
            let mem = addr(rnd(ADDRS));
            assert!(unsafe { pn_tex_live_add(&mut l, im, mem) });
            order.push((i, mem));
        }
        // The table has its last size, so removals leave the order alone.
        for _ in 0..400 {
            let (i, _) = order.remove(rnd(order.len()));
            assert!(unsafe { pn_tex_live_del(&mut l, ims[i]) });
        }
        for a in (0..ADDRS).map(addr) {
            let want: Vec<usize> = order.iter().filter(|o| o.1 == a).map(|o| o.0).collect();
            assert_eq!(walk(&l, a), want);
        }
    }

    #[test]
    fn without_a_table_every_live_image_is_offered() {
        let ims = images(3);
        let mut l = EMPTY;
        assert!(walk(&l, addr(0)).is_empty());
        for &im in &ims {
            // No storage: in no chain, so no table is made for it.
            assert!(unsafe { pn_tex_live_add(&mut l, im, ptr::null()) });
        }
        assert_eq!(l.heads_cap, 0);
        assert_eq!(walk(&l, addr(0)), [0, 1, 2]);
        assert!(unsafe { pn_tex_live_del(&mut l, ims[0]) });
        assert_eq!(walk(&l, addr(0)), [2, 1]);
    }
}
