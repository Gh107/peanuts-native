// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_draw.c.
//! Whether a draw goes on in the open pass: the same targets, and a scissor inside the pass's render area.
//!
//! A pass over very large targets is begun with a render area no larger than its first draw's scissor needs
//! (`DM_VK_RP_AREA`). A later draw outside it ends the pass. When that happens twice in a submission over the same targets,
//! those get their full area for the rest of it: each of the ~600 occlusion queries on Splatoon Raiders' ink map has a
//! scissor of its own, and every one would end the pass.

use rt_ir::PSetRt;
use rt_ir::objects::PnNvnTexture;
use rt_rendergraph::abi::{PN_RG_RULE_RT_SERIAL_KEEP, pn_rg_rule_on, pn_rg_tex_same};
use std::ffi::c_void;
use std::ptr::with_exposed_provenance;
use std::sync::{Mutex, PoisonError};

/// Targets of fewer pixels always get their full area.
const LARGE: u64 = 16 << 20;
/// Draws outside a narrowed area after which its targets keep the full one.
const MISSES: u32 = 2;

/// Which parts of itself a `view_t` (nvn_obj.h) sets, in the low bits of its first halfword.
const LEVELS: u16 = 1 << 0;
const LAYERS: u16 = 1 << 1;
const FORMAT: u16 = 1 << 2;

/// Views are told apart by what they set of levels, layers and format, and by those values.
fn same_view(a: &[u16; 8], b: &[u16; 8]) -> bool {
    let set = a[0] & (LEVELS | LAYERS | FORMAT);
    let differs = |part: u16, at: usize| set & part != 0 && a[at] != b[at];
    set == b[0] & (LEVELS | LAYERS | FORMAT)
        && !differs(LEVELS, 1) // the base level and the count
        && !differs(LAYERS, 3)
        && !differs(LAYERS, 4)
        && !differs(FORMAT, 2)
}

/// The serial of the texture at `at`; 0 when there is none.
///
/// # Safety
///
/// `at` is null or memory a texture's size that can be read.
unsafe fn serial(at: u64) -> u64 {
    let t = with_exposed_provenance::<PnNvnTexture>(at as usize);
    // SAFETY: as documented; the fields are read one by one, as the game may write others.
    unsafe {
        if t.is_null() || (&raw const (*t).magic).read() != PnNvnTexture::MAGIC {
            return 0;
        }
        (&raw const (*t).serial).read()
    }
}

/// The same textures through the same views. `by_serial`: a texture is what its `Initialize` made, wherever the object lies.
///
/// # Safety
///
/// The textures both name are as [`serial`] takes them.
unsafe fn same_targets(a: &PSetRt, b: &PSetRt, by_serial: bool) -> bool {
    let texture = |x: u64, y: u64| {
        let (sx, sy) = if by_serial {
            // SAFETY: as documented.
            unsafe { (serial(x), serial(y)) }
        } else {
            (0, 0)
        };
        pn_rg_tex_same(x, sx, y, sy, by_serial)
    };
    // BananaNative afb6e331, rt_att_of: a view cannot affect an empty slot.
    let attachment = |x, y, hx, hy, vx: &[u16; 8], vy: &[u16; 8]| {
        if x == 0 || y == 0 {
            return x == y;
        }
        (x == y || texture(x, y)) && (hx != 0) == (hy != 0) && (hx == 0 || same_view(vx, vy))
    };
    a.n == b.n
        && attachment(
            a.depth,
            b.depth,
            a.has_dview,
            b.has_dview,
            &a.dview,
            &b.dview,
        )
        && (0..a.n.clamp(0, 8) as usize).all(|i| {
            attachment(
                a.color[i],
                b.color[i],
                a.has_cview[i],
                b.has_cview[i],
                &a.cview[i],
                &b.cview[i],
            )
        })
}

/// The targets a draw last fell outside a narrowed area of, and how many in a row did.
struct Missed(Option<PSetRt>, u32);

static MISSED: Mutex<Missed> = Mutex::new(Missed(None, 0));

/// Whether two targets records name the same targets; without targets (null) only when both are.
///
/// # Safety
///
/// Each is null or a [`PSetRt`] whose textures can be read or are null. `rules` is `DM_VK_RG_RULES`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_targets_same(
    a: *const c_void,
    b: *const c_void,
    rules: i32,
) -> bool {
    // SAFETY: as documented.
    match unsafe { (a.cast::<PSetRt>().as_ref(), b.cast::<PSetRt>().as_ref()) } {
        (Some(a), Some(b)) => {
            let by_serial = pn_rg_rule_on(rules, PN_RG_RULE_RT_SERIAL_KEEP);
            // SAFETY: as documented.
            unsafe { same_targets(a, b, by_serial) }
        }
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// A submission begins: its passes may be narrowed again.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_area_reset() {
    MISSED.lock().unwrap_or_else(PoisonError::into_inner).1 = 0;
}

/// Whether a scissor that ends at `right` and `bottom` lies inside the render area `area` of a pass over targets of `full`,
/// each a width and a height. `targets`: a draw's that begins a new pass when it does not, which counts it; null otherwise.
///
/// # Safety
///
/// `area` and `full` have two values; `targets` is as for [`pn_vkb_targets_same`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_area_fits(
    right: i64,
    bottom: i64,
    area: *const u32,
    full: *const u32,
    targets: *const c_void,
    rules: i32,
) -> bool {
    // SAFETY: as documented.
    let (area, full) = unsafe { (&*area.cast::<[u32; 2]>(), &*full.cast::<[u32; 2]>()) };
    let inside = |end: i64, i: usize| end.min(full[i].into()) <= area[i].into();
    if inside(right, 0) && inside(bottom, 1) {
        return true;
    }
    // SAFETY: as documented.
    if let Some(now) = unsafe { targets.cast::<PSetRt>().as_ref() } {
        let mut missed = MISSED.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: as documented; the kept record's textures are the game's of this submission.
        if unsafe { missed.names(now, rules) } {
            missed.1 += 1;
        } else {
            *missed = Missed(Some(*now), 1);
        }
    }
    false
}

/// Narrows the render area `area`, a width and a height, of a pass about to begin over all of its targets to where the scissor
/// `edges` (left, top, right, bottom) ends, and says whether it did: on very large targets, when that is at most half of them.
///
/// # Safety
///
/// `edges` has four values and `area` two; `targets` is as for [`pn_vkb_targets_same`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_area_narrow(
    edges: *const i64,
    area: *mut u32,
    targets: *const c_void,
    rules: i32,
) -> bool {
    // SAFETY: as documented.
    let (edges, area) = unsafe { (&*edges.cast::<[i64; 4]>(), &mut *area.cast::<[u32; 2]>()) };
    let [w, h] = area.map(u64::from);
    if w * h < LARGE {
        return false;
    }
    // SAFETY: as documented.
    if let Some(now) = unsafe { targets.cast::<PSetRt>().as_ref() } {
        let missed = MISSED.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: as in pn_vkb_area_fits.
        if missed.1 >= MISSES && unsafe { missed.names(now, rules) } {
            return false;
        }
    }
    let [left, top, right, bottom] = *edges;
    let (right, bottom) = (right.min(w as i64), bottom.min(h as i64));
    // (both ends are past 0 then: a scissor's low edges are not below it)
    if right <= left || bottom <= top || right as u64 * bottom as u64 * 2 > w * h {
        return false;
    }
    *area = [right as u32, bottom as u32];
    true
}

impl Missed {
    /// # Safety
    ///
    /// As [`same_targets`].
    unsafe fn names(&self, now: &PSetRt, rules: i32) -> bool {
        let by_serial = pn_rg_rule_on(rules, PN_RG_RULE_RT_SERIAL_KEEP);
        self.1 > 0
            && self.0.as_ref().is_some_and(|last| {
                // SAFETY: as documented.
                unsafe { same_targets(now, last, by_serial) }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{from_ref, null};

    fn texture(serial: u64) -> PnNvnTexture {
        // SAFETY: plain data, all 0.
        let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
        t.magic = PnNvnTexture::MAGIC;
        t.serial = serial;
        t
    }

    fn at(t: &PnNvnTexture) -> u64 {
        from_ref(t).expose_provenance() as u64
    }

    fn targets(color: &[u64], depth: u64) -> PSetRt {
        // SAFETY: plain data, all 0.
        let mut t: PSetRt = unsafe { std::mem::zeroed() };
        t.n = color.len() as i32;
        t.color[..color.len()].copy_from_slice(color);
        t.depth = depth;
        t
    }

    fn same(a: &PSetRt, b: &PSetRt, rules: u32) -> bool {
        // SAFETY: the test's textures.
        unsafe { pn_vkb_targets_same(from_ref(a).cast(), from_ref(b).cast(), rules as i32) }
    }

    const SERIAL: u32 = PN_RG_RULE_RT_SERIAL_KEEP;

    #[test]
    fn targets_are_the_same_by_texture_count_and_view() {
        let t = [texture(1), texture(2), texture(1)];
        let a = targets(&[at(&t[0])], at(&t[1]));
        assert!(same(&a, &a, 0) && same(&a, &a, SERIAL));
        // the object copied elsewhere: the same only by its serial
        let copied = targets(&[at(&t[2])], at(&t[1]));
        assert!(!same(&a, &copied, 0) && same(&a, &copied, SERIAL));
        assert!(!same(&a, &targets(&[at(&t[1])], at(&t[1])), SERIAL));
        assert!(!same(&a, &targets(&[at(&t[0])], 0), SERIAL));
        assert!(!same(&a, &targets(&[at(&t[0]), 0], at(&t[1])), SERIAL));
        // what a slot past the count holds says nothing
        let mut past = a;
        past.color[1] = 0x1000;
        past.has_cview[1] = 1;
        assert!(same(&a, &past, 0));
        // SAFETY: nothing, or the test's textures.
        unsafe {
            assert!(pn_vkb_targets_same(null(), null(), 0));
            assert!(!pn_vkb_targets_same(from_ref(&a).cast(), null(), 0));
        }
    }

    #[test]
    fn unused_views_do_not_break_a_pass() {
        let t = texture(1);
        let a = targets(&[at(&t), 0], 0);
        let mut b = a;
        b.has_cview[1] = 1;
        b.cview[1][0] = FORMAT;
        b.has_dview = 1;
        b.dview[0] = LAYERS;
        for rules in [0, SERIAL] {
            assert!(same(&a, &b, rules) && same(&b, &a, rules));
            let mut c = b;
            c.depth = at(&t);
            assert!(!same(&a, &c, rules));
            c.depth = 0;
            c.color[1] = at(&t);
            assert!(!same(&a, &c, rules));
        }
    }

    #[test]
    fn a_view_differs_in_what_it_sets_only() {
        let t = texture(1);
        let plain = targets(&[at(&t)], at(&t));
        for (part, fields) in [(LEVELS, vec![1]), (LAYERS, vec![3, 4]), (FORMAT, vec![2])] {
            for i in 1..5 {
                let mut a = plain;
                a.has_cview[0] = 1;
                a.cview[0][0] = part;
                assert!(!same(&plain, &a, 0), "a view against none");
                let mut b = a;
                b.has_cview[0] = 0xff; // set all the same
                b.cview[0][i] = 7;
                assert_eq!(
                    same(&a, &b, 0),
                    !fields.contains(&i),
                    "part {part}, field {i}"
                );
                b = a;
                b.cview[0][0] |= 0xff08; // the target, the swizzle and the depth-stencil mode are not compared
                assert!(same(&a, &b, 0));
                b.cview[0][0] ^= FORMAT | LEVELS;
                assert!(!same(&a, &b, 0));
                (a.has_dview, a.dview) = (1, a.cview[0]);
                b = a;
                b.dview[i] = 7;
                assert_eq!(
                    same(&a, &b, 0),
                    !fields.contains(&i),
                    "depth, part {part}, field {i}"
                );
            }
        }
    }

    #[test]
    fn large_targets_are_narrowed_until_draws_keep_missing() {
        let t = [texture(1), texture(2)];
        let ink = targets(&[at(&t[0])], 0);
        let other = targets(&[at(&t[1])], 0);
        let narrow = |rt: &PSetRt, edges: [i64; 4], full: [u32; 2]| {
            let mut area = full;
            // SAFETY: the test's values.
            let cut = unsafe {
                pn_vkb_area_narrow(edges.as_ptr(), area.as_mut_ptr(), from_ref(rt).cast(), 0)
            };
            assert_eq!(cut, area != full);
            area
        };
        let fits = |rt: *const PSetRt, right, bottom| {
            let (area, full) = ([1000, 500], [6400, 6400]);
            // SAFETY: the test's values.
            unsafe { pn_vkb_area_fits(right, bottom, area.as_ptr(), full.as_ptr(), rt.cast(), 0) }
        };
        const FULL: [u32; 2] = [6400, 6400];
        pn_vkb_area_reset();
        assert_eq!(narrow(&ink, [10, 10, 1000, 500], FULL), [1000, 500]);
        assert_eq!(
            narrow(&ink, [10, 10, 1000, 500], [1920, 1080]),
            [1920, 1080]
        );
        assert_eq!(narrow(&ink, [0, 0, 6400, 3200], FULL), [6400, 3200], "half");
        assert_eq!(
            narrow(&ink, [0, 0, 6400, 3201], FULL),
            FULL,
            "more than half"
        );
        assert_eq!(narrow(&ink, [0, 0, 9000, 100], FULL), [6400, 100]);
        assert_eq!(
            narrow(&ink, [500, 0, 500, 100], FULL),
            FULL,
            "an empty scissor"
        );
        assert!(fits(null(), 1000, 500));
        assert!(!fits(null(), 1001, 500), "asked only: not counted");
        assert!(!fits(&ink, 1000, 501));
        assert!(
            !fits(&other, 1000, 501),
            "other targets start the count again"
        );
        assert!(!fits(&ink, 1000, 501));
        assert_eq!(narrow(&ink, [0, 0, 100, 100], FULL), [100, 100]);
        assert!(!fits(&ink, 1000, 501));
        assert_eq!(narrow(&ink, [0, 0, 100, 100], FULL), FULL);
        assert_eq!(narrow(&other, [0, 0, 100, 100], FULL), [100, 100]);
        pn_vkb_area_reset();
        assert_eq!(narrow(&ink, [0, 0, 100, 100], FULL), [100, 100]);
    }
}
