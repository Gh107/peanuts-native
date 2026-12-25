// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN samplers: what an NVN sampler is in Vulkan's terms ([`plan`]) and which sampler IDs the game registered
//! ([`SamplerTable`]), with the Vulkan sampler each was given.
//!
//! The table makes no Vulkan call: whoever asks for a sampler hands in what makes one. Not thread-safe but for
//! [`versions`], which the recording thread reads without the owner's lock.

use crate::views::{lod_range, pn_tex_filter_feature, pn_tex_nearest_min, pn_tex_sampler_pin};
use std::sync::atomic::{AtomicU32, Ordering};

/// Sampler IDs: every pool's span (Three Houses binds two pools, Dark Souls Remastered 12 of 2,304 samplers).
pub const PN_TEX_SAMPLER_IDS: usize = 4096 * 8;

/// The parameters of an NVN sampler (`nvn_obj.h` `samp_par`, read in place); the enums are NVN's.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnTexSampler {
    pub min: u8,
    pub mag: u8,
    pub wrap: [u8; 3],
    pub compare_mode: u8,
    pub compare_func: u8,
    pub reduction: u8,
    pub lod_min: f32,
    pub lod_max: f32,
    pub lod_bias: f32,
    pub aniso: f32,
    pub border: [f32; 4],
}

const _: () = assert!(size_of::<PnTexSampler>() == 40);

impl PnTexSampler {
    /// All of it as words: two samplers are one when these are the same, a NaN or a negative zero included.
    fn bits(&self) -> [u32; 10] {
        let [a, b, c] = self.wrap;
        let [r, g, bl, al] = self.border.map(f32::to_bits);
        [
            u32::from_ne_bytes([self.min, self.mag, a, b]),
            u32::from_ne_bytes([c, self.compare_mode, self.compare_func, self.reduction]),
            self.lod_min.to_bits(),
            self.lod_max.to_bits(),
            self.lod_bias.to_bits(),
            self.aniso.to_bits(),
            r,
            g,
            bl,
            al,
        ]
    }

    fn has_mips(&self) -> bool {
        self.min >= 2
    }

    /// The level a sampler lets a draw read, counted from the view's base, or -1 (`pn_tex_sampler_pin`).
    pub fn pin(&self, draw: bool) -> i32 {
        pn_tex_sampler_pin(self.has_mips(), self.lod_min, self.lod_max, draw)
    }

    /// The same sampler without filtering, for a view whose format cannot be filtered as it asks.
    fn nearest(self) -> Self {
        PnTexSampler {
            min: pn_tex_nearest_min(self.min),
            mag: 0,
            aniso: 1.0,
            ..self
        }
    }
}

/// What the device allows a sampler.
#[derive(Clone, Copy, Debug)]
pub struct SamplerLimits {
    pub max_aniso: f32,
    pub max_bias: f32,
    /// `samplerFilterMinmax`.
    pub minmax: bool,
}

/// Why a sampler's reduction mode is not applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoReduction {
    Device,
    Mode,
}

/// A sampler as `VkSamplerCreateInfo` takes it, in Vulkan's numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerPlan {
    pub mag: i32,
    pub min: i32,
    pub mip: i32,
    pub wrap: [i32; 3],
    pub bias: f32,
    pub aniso: f32,
    pub compare: bool,
    pub compare_op: i32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub border: i32,
    /// `VkSamplerReductionMode` 1 (min) or 2 (max), 0 = the weighted average.
    pub reduction: i32,
    pub refused: Option<NoReduction>,
}

/// `VkSamplerAddressMode` for an NVN wrap mode.
fn wrap(mode: u8) -> i32 {
    match mode {
        1 => 0,     // repeat
        6 => 1,     // mirrored repeat
        5 => 3,     // clamp to border
        2..=4 => 4, // the mirror clamps: mirror clamp to edge
        _ => 2,     // clamp to edge
    }
}

/// What the replay makes of an NVN sampler.
///
/// Reduction: a filtered sample takes the min or max of the texels it covers instead of their weighted average (NVN 1 min,
/// 2 max: Vulkan's own numbers). samplerFilterMinmax guarantees it for the depth formats and `R32_SFLOAT` among others
/// (Vulkan 1.2, "Required Format Support"), the formats depth pyramids use.
pub fn plan(s: &PnTexSampler, l: &SamplerLimits) -> SamplerPlan {
    let aniso = match s.aniso {
        a if a > 1.0 && a < l.max_aniso => a,
        a if a > 1.0 => l.max_aniso,
        _ => 1.0,
    };
    let mut bias = s.lod_bias;
    if bias > l.max_bias {
        bias = l.max_bias;
    }
    if bias < -l.max_bias {
        bias = -l.max_bias;
    }
    let border = match (s.border[0] > 0.5, s.border[3] > 0.5) {
        (true, true) => 4,  // opaque white
        (false, true) => 2, // opaque black
        _ => 0,             // transparent black
    };
    let (reduction, refused) = match s.reduction {
        0 => (0, None),
        1 | 2 if l.minmax => (s.reduction.into(), None),
        1 | 2 => (0, Some(NoReduction::Device)),
        _ => (0, Some(NoReduction::Mode)),
    };
    let (min_lod, max_lod) = lod_range(s.lod_min, s.lod_max);
    SamplerPlan {
        mag: (s.mag == 1).into(),
        min: matches!(s.min, 1 | 3 | 5).into(),
        mip: matches!(s.min, 4 | 5).into(),
        wrap: s.wrap.map(wrap),
        bias,
        aniso,
        compare: s.compare_mode == 1,
        compare_op: match s.compare_func {
            f @ 1..=8 => i32::from(f) - 1,
            _ => 0, // never
        },
        min_lod,
        max_lod: if s.has_mips() {
            max_lod
        } else {
            min_lod.max(0.25)
        },
        border,
        reduction,
        refused,
    }
}

/// How often each ID was registered: what was found for an ID holds while its number stays.
static VERSIONS: [AtomicU32; PN_TEX_SAMPLER_IDS] =
    [const { AtomicU32::new(0) }; PN_TEX_SAMPLER_IDS];
static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Monotonic epoch bumped whenever any sampler entry is updated.
pub fn epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}

pub fn versions() -> &'static [AtomicU32; PN_TEX_SAMPLER_IDS] {
    &VERSIONS
}

/// The registered samplers. A handle is a `VkSampler`, 0 = none.
#[derive(Default)]
pub struct SamplerTable {
    /// By ID, all zero = not registered.
    registered: Vec<PnTexSampler>,
    /// By ID, found once per registration: as registered, and without filtering.
    found: Vec<[u64; 2]>,
    /// The IDs whose slot in the pool's table is to be written, in the order they came.
    dirty: Vec<i32>,
    queued: Vec<bool>,
    /// Every sampler made, one per set of parameters.
    made: Vec<([u32; 10], u64)>,
}

impl SamplerTable {
    /// Samplers made so far: they count against the device's limit.
    pub fn made(&self) -> usize {
        self.made.len()
    }

    /// The table's length: IDs from it on were never registered.
    pub fn len(&self) -> usize {
        self.registered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registered.is_empty()
    }

    /// Whether `id` can be registered.
    pub fn takes(id: i32) -> bool {
        usize::try_from(id).is_ok_and(|id| id < PN_TEX_SAMPLER_IDS)
    }

    pub fn register(&mut self, id: i32, s: &PnTexSampler) {
        if !Self::takes(id) {
            return;
        }
        let at = id as usize;
        if at >= self.registered.len() {
            let mut n = self.registered.len().max(256);
            while n <= at {
                n *= 2;
            }
            self.registered.resize(n, PnTexSampler::default());
        }
        if let Some(found) = self.found.get_mut(at) {
            *found = [0; 2];
        }
        self.registered[at] = *s;
        self.queued.resize(PN_TEX_SAMPLER_IDS, false);
        if !std::mem::replace(&mut self.queued[at], true) {
            self.dirty.push(id);
        }
        VERSIONS[at].fetch_add(1, Ordering::Release);
        EPOCH.fetch_add(1, Ordering::Release);
    }

    /// The parameters kept for `id`, all zero for one below the table's length that was never registered.
    pub fn get(&self, id: i32) -> Option<&PnTexSampler> {
        self.registered.get(usize::try_from(id).ok()?)
    }

    /// The parameters `id` was registered with.
    pub fn registered(&self, id: i32) -> Option<&PnTexSampler> {
        self.get(id).filter(|s| s.bits() != [0; 10])
    }

    /// Whether a sampler was found for `id` since its registration.
    pub fn is_found(&self, id: i32) -> bool {
        usize::try_from(id)
            .ok()
            .and_then(|id| self.found.get(id))
            .is_some_and(|f| *f != [0; 2])
    }

    /// The sampler with these parameters, made when there is none yet; 0 when `make` made none.
    pub fn sampler(&mut self, s: &PnTexSampler, make: impl FnOnce(&PnTexSampler) -> u64) -> u64 {
        let bits = s.bits();
        if let Some((_, handle)) = self.made.iter().find(|(b, _)| *b == bits) {
            return *handle;
        }
        let handle = make(s);
        if handle != 0 {
            self.made.push((bits, handle));
        }
        handle
    }

    /// The sampler of `id` for a view in `format` (`VkFormat`, 0 = no view: as registered), and whether it had to be the one
    /// without filtering just now. `features` answers what the format can do.
    ///
    /// Linear magnification, minification and mip interpolation need `FILTER_LINEAR` (04553, 04770), min / max reduction
    /// `FILTER_MINMAX` (09598, 09599). One sampler ID can filter other views in the very same draw.
    pub fn for_view(
        &mut self,
        id: i32,
        format: i32,
        minmax: bool,
        features: impl FnOnce(i32) -> u32,
        make: impl FnOnce(&PnTexSampler) -> u64,
    ) -> Option<ViewSampler> {
        let at = usize::try_from(id).ok()?;
        let s = *self.registered.get(at)?;
        let needed = if format == 0 {
            0
        } else {
            pn_tex_filter_feature(
                s.min,
                s.mag,
                s.aniso,
                s.reduction,
                s.compare_mode,
                minmax.into(),
            )
        };
        let nearest = needed != 0 && features(format) & needed == 0;
        if self.found.len() <= at {
            self.found.resize(self.registered.len(), [0; 2]);
        }
        let mut handle = self.found[at][usize::from(nearest)];
        let mut unfiltered = false;
        if handle == 0 {
            handle = self.sampler(&if nearest { s.nearest() } else { s }, make);
            self.found[at][usize::from(nearest)] = handle;
            unfiltered = nearest && handle != 0;
        }
        Some(ViewSampler {
            handle,
            pin: s.pin(true),
            unfiltered: unfiltered.then_some((s.min, s.mag)),
        })
    }

    /// The next ID whose slot is to be written.
    pub fn next_dirty(&mut self, at: usize) -> Option<(i32, PnTexSampler)> {
        let id = *self.dirty.get(at)?;
        self.queued[id as usize] = false;
        Some((id, self.registered[id as usize]))
    }

    /// The first `n` of the IDs to be written are done.
    pub fn written(&mut self, n: usize) {
        self.dirty.drain(..n.min(self.dirty.len()));
    }

    /// No slot is to be written: there is no table.
    pub fn forget_dirty(&mut self) {
        for id in self.dirty.drain(..) {
            self.queued[id as usize] = false;
        }
    }
}

/// What [`SamplerTable::for_view`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewSampler {
    pub handle: u64,
    /// The level it lets a DrawTexture read ([`PnTexSampler::pin`]).
    pub pin: i32,
    /// The filters (min, mag) it was found without just now.
    pub unfiltered: Option<(u8, u8)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: SamplerLimits = SamplerLimits {
        max_aniso: 16.0,
        max_bias: 15.0,
        minmax: true,
    };

    fn linear() -> PnTexSampler {
        PnTexSampler {
            min: 5,
            mag: 1,
            wrap: [1, 6, 7],
            lod_max: 1000.0,
            aniso: 4.0,
            ..Default::default()
        }
    }

    #[test]
    fn a_sampler_in_vulkans_terms() {
        let p = plan(&linear(), &LIMITS);
        assert_eq!((p.min, p.mag, p.mip, p.wrap), (1, 1, 1, [0, 1, 2]));
        assert_eq!((p.aniso, p.max_lod, p.reduction), (4.0, 1000.0, 0));
        let nan = PnTexSampler {
            lod_bias: f32::NAN,
            aniso: f32::NAN,
            ..linear()
        };
        let p = plan(&nan, &LIMITS);
        assert!(p.bias.is_nan());
        assert_eq!(p.aniso, 1.0);
        let no_mips = PnTexSampler {
            min: 1,
            lod_min: 2.0,
            reduction: 2,
            ..linear()
        };
        let limits = SamplerLimits {
            minmax: false,
            ..LIMITS
        };
        let p = plan(&no_mips, &limits);
        assert_eq!((p.max_lod, p.refused), (2.0, Some(NoReduction::Device)));
        let odd = PnTexSampler {
            reduction: 3,
            ..linear()
        };
        assert_eq!(plan(&odd, &LIMITS).refused, Some(NoReduction::Mode));
    }

    #[test]
    fn the_minimum_lod_wins_over_a_maximum_below_it() {
        let lod = |min, lod_min, lod_max| {
            let s = PnTexSampler {
                min,
                lod_min,
                lod_max,
                ..linear()
            };
            let p = plan(&s, &LIMITS);
            (p.min_lod, p.max_lod)
        };
        assert_eq!(lod(5, 1.0, 4.0), (1.0, 4.0));
        assert_eq!(lod(5, 4.0, 1.0), (4.0, 4.0));
        assert_eq!(lod(5, -2.0, -3.0), (-2.0, -2.0));
        assert_eq!(lod(5, f32::NAN, 3.0), (0.0, 3.0));
        assert_eq!(lod(5, 2.0, f32::NAN), (2.0, 2.0));
        assert_eq!(lod(1, f32::NAN, f32::NAN), (0.0, 0.25));
        assert_eq!(lod(1, 0.5, 0.0), (0.5, 0.5));
        // a range in order stays as it is, bit for bit
        assert!(lod(5, 0.0, -0.0).1.is_sign_negative());
    }

    #[test]
    fn one_sampler_per_set_of_parameters() {
        let mut t = SamplerTable::default();
        let mut made = 0;
        let mut make = |_: &PnTexSampler| {
            made += 1;
            made
        };
        assert_eq!(t.sampler(&linear(), &mut make), 1);
        assert_eq!(t.sampler(&linear(), &mut make), 1);
        let negative_zero = PnTexSampler {
            lod_min: -0.0,
            ..linear()
        };
        assert_eq!(t.sampler(&negative_zero, &mut make), 2);
        assert_eq!(t.sampler(&linear().nearest(), |_| 0), 0);
        assert_eq!(t.made(), 2, "a sampler that was not made is not kept");
    }

    #[test]
    fn a_registration_is_found_once_and_again_after_the_next() {
        let mut t = SamplerTable::default();
        assert!(t.for_view(5, 37, true, |_| 0, |_| 1).is_none());
        t.register(5, &linear());
        t.register(5, &linear());
        assert_eq!(t.len(), 256);
        let v = t.for_view(5, 37, true, |_| 0, |_| 9).unwrap();
        assert_eq!((v.handle, v.unfiltered), (9, Some((5, 1))));
        let v = t.for_view(5, 37, true, |_| 0, |_| 10).unwrap();
        assert_eq!((v.handle, v.unfiltered), (9, None));
        let v = t.for_view(5, 0, true, |_| unreachable!(), |_| 11).unwrap();
        assert_eq!(v.handle, 11);
        assert!(t.is_found(5));
        t.register(5, &linear());
        assert!(!t.is_found(5));
        assert_eq!(t.next_dirty(0).map(|(id, _)| id), Some(5));
        assert!(t.next_dirty(1).is_none(), "queued once");
        t.written(1);
        assert!(t.next_dirty(0).is_none());
        assert!(t.registered(6).is_none() && t.get(6).is_some());
        t.register(300, &linear());
        assert_eq!(t.len(), 512);
        assert!(!SamplerTable::takes(-1) && !SamplerTable::takes(32768));
    }
}
