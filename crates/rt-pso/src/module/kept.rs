// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The modules a shader has, by recipe, and which shaders the preparing step holds on to. Modules are the driver's
//! handles, 0 for none; making and destroying them is the backend's.

use super::PnModuleRecipe;
use super::chain::*;
use super::library::{CENTROID_INPUT, DUAL};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, PoisonError};

/// One shader's modules, made once per recipe and kept until they are taken.
#[derive(Default)]
pub struct Kept {
    /// The library's variants: read for draws, so without a lock.
    stored: [AtomicU64; CENTROID_INPUT as usize + 1],
    /// Everything else, oldest first. 0: nothing is to make, the pipeline takes the module without it.
    made: Mutex<Vec<(PnModuleRecipe, u64)>>,
    /// Its specialization constants need no folding; a library without a dual-source module can have none made.
    unfolded: AtomicBool,
    undual: AtomicBool,
    /// The variant compute pipelines take, plus 1; 0: not known.
    compute: AtomicU32,
    /// A geometry shader selects this vertex shader's layer, plus 1; 0: not known.
    layered: AtomicU8,
}

/// Where a recipe's module lies among the stored ones. A careful one is no other pipeline's: its constants are set.
fn slot(r: &PnModuleRecipe) -> Option<usize> {
    match r.kind {
        _ if r.careful => None,
        PN_MODULE_LIBRARY => Some(r.variant as usize),
        PN_MODULE_DUAL_SOURCE => Some(DUAL as usize),
        _ => None,
    }
}

impl Kept {
    /// A shader that comes with its base module.
    pub fn of(base: u64) -> Self {
        let kept = Self::default();
        kept.stored[0].store(base, Relaxed);
        kept
    }

    /// The module of `r`, or 0 where it is known that there is none; `None`: not made yet.
    pub fn find(&self, r: &PnModuleRecipe) -> Option<u64> {
        if let Some(i) = slot(r) {
            let m = self.stored.get(i)?.load(Acquire);
            let none = i == DUAL as usize && self.undual.load(Acquire);
            return (m != 0 || none).then_some(m);
        }
        let found = self.lock().iter().find(|k| k.0 == *r).map(|k| k.1);
        if found.is_none() && r.kind == PN_MODULE_FOLDED && self.unfolded.load(Acquire) {
            return Some(0);
        }
        found
    }

    /// The careful recipe that `m` was made by.
    pub fn careful_recipe(&self, m: u64) -> Option<PnModuleRecipe> {
        let made = self.lock();
        made.iter().find(|k| k.1 == m && k.0.careful).map(|k| k.0)
    }

    /// Keeps `m` for `r` and answers with the module to use: the one another thread kept meanwhile comes first, and `m`
    /// is then the caller's to destroy. Of the kinds that are asked again after a failure no 0 is kept.
    pub fn keep(&self, r: PnModuleRecipe, m: u64) -> u64 {
        if let Some(i) = slot(&r) {
            if m == 0 {
                self.undual
                    .fetch_or(r.kind == PN_MODULE_DUAL_SOURCE, Release);
                return 0;
            }
            return self.stored[i]
                .compare_exchange(0, m, AcqRel, Acquire)
                .map_or_else(|had| had, |_| m);
        }
        match r.kind {
            PN_MODULE_CLAIMED if m == 0 => return 0,
            PN_MODULE_FOLDED if m == 0 => {
                self.unfolded.store(true, Release);
                return 0;
            }
            _ => {}
        }
        let mut made = self.lock();
        if let Some(had) = made.iter().find(|k| k.0 == r) {
            return had.1;
        }
        made.push((r, m));
        m
    }

    /// The module compute pipelines take, once [`Self::keep_compute`] said which. Read for every dispatch, so without a
    /// lock.
    pub fn compute(&self) -> Option<u64> {
        let i = self.compute.load(Relaxed).checked_sub(1)?;
        let m = self.stored.get(i as usize)?.load(Acquire);
        (m != 0).then_some(m)
    }

    /// Whether a geometry shader selects the layer for this vertex shader; `ask` is asked once. Read for draws, so without
    /// a lock.
    pub fn layered(&self, ask: impl FnOnce() -> bool) -> bool {
        match self.layered.load(Relaxed) {
            0 => {
                // (another thread's answer stays, so that a draw and its pipeline have one)
                let own = 1 + u8::from(ask());
                let kept = self.layered.compare_exchange(0, own, Relaxed, Relaxed);
                kept.err().unwrap_or(own) == 2
            }
            known => known == 2,
        }
    }

    /// Compute pipelines take `variant`.
    pub fn keep_compute(&self, variant: i32) {
        self.compute.store(variant as u32 + 1, Relaxed);
    }

    /// Every module of the shader, each once, no longer its own: the library's, then the made ones by kind, the newest
    /// first.
    pub fn take(&self) -> Vec<u64> {
        const ORDER: [u32; 7] = [
            PN_MODULE_CLAIMED,
            PN_MODULE_FOLDED,
            PN_MODULE_INPUTS,
            PN_MODULE_OUTPUTS,
            PN_MODULE_IMAGES,
            PN_MODULE_TEXTURES,
            PN_MODULE_LINKED,
        ];
        let mut made = std::mem::take(&mut *self.lock());
        made.reverse();
        // (of the folded ones the GL depth 0 first)
        made.sort_by_key(|(r, _)| {
            let kind = ORDER.iter().position(|k| *k == r.kind);
            (kind, if r.kind == PN_MODULE_FOLDED { r.gl } else { 0 })
        });
        let stored = self.stored.iter().map(|m| m.swap(0, AcqRel));
        let mut all: Vec<u64> = Vec::new();
        for m in stored.chain(made.into_iter().map(|k| k.1)) {
            if m != 0 && !all.contains(&m) {
                all.push(m);
            }
        }
        all
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(PnModuleRecipe, u64)>> {
        self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The shaders the preparing step's threads are at, by address and how often: their modules stay while the others are
/// dropped. The lock is held while a shader's modules are taken, so none is held meanwhile.
#[derive(Default)]
pub struct Held {
    count: Mutex<HashMap<usize, u32>>,
    /// The last one to let a shader go takes its modules.
    drop: AtomicBool,
}

impl Held {
    pub fn allow_drop(&self, on: bool) {
        self.drop.store(on, Release);
    }

    pub fn hold(&self, shader: usize) {
        *self.lock().entry(shader).or_default() += 1;
    }

    /// Lets go of `shader`; `take` is run when no one holds it any more and its modules may go.
    pub fn release<T>(&self, shader: usize, take: impl FnOnce() -> T) -> Option<T> {
        let mut held = self.lock();
        let n = held.get_mut(&shader)?;
        *n -= 1;
        if *n > 0 {
            return None;
        }
        held.remove(&shader);
        self.drop.load(Acquire).then(take)
    }

    /// Runs `take` with those not held.
    pub fn others<T>(&self, take: impl FnOnce(&dyn Fn(usize) -> bool) -> T) -> T {
        let held = self.lock();
        take(&|shader| !held.contains_key(&shader))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<usize, u32>> {
        self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::super::library::SHUFFLE_LDS;
    use super::*;

    fn recipe(kind: u32, u: u64) -> PnModuleRecipe {
        PnModuleRecipe {
            kind,
            u,
            ..Default::default()
        }
    }

    #[test]
    fn the_first_module_kept_is_the_one() {
        let k = Kept::of(1);
        let base = PnModuleRecipe::default();
        assert_eq!((k.find(&base), k.keep(base, 9)), (Some(1), 1));
        let inputs = recipe(PN_MODULE_INPUTS, 3);
        assert_eq!(k.find(&inputs), None);
        assert_eq!(
            (k.keep(inputs, 5), k.keep(inputs, 6), k.find(&inputs)),
            (5, 5, Some(5))
        );
        assert_eq!(k.find(&recipe(PN_MODULE_INPUTS, 4)), None);
        let outside = PnModuleRecipe {
            variant: 77,
            ..base
        };
        assert_eq!(k.find(&outside), None);
    }

    #[test]
    fn a_careful_module_is_no_other_pipelines() {
        let k = Kept::of(1);
        let careful = |variant, constant| PnModuleRecipe {
            variant,
            careful: true,
            constant,
            ..Default::default()
        };
        assert_eq!(k.find(&careful(0, 5)), None, "not the base module");
        assert_eq!((k.keep(careful(0, 5), 7), k.keep(careful(2, 0), 8)), (7, 8));
        assert_eq!(
            (k.find(&careful(0, 5)), k.find(&careful(0, 6))),
            (Some(7), None)
        );
        let normal = |variant| PnModuleRecipe {
            variant,
            ..Default::default()
        };
        assert_eq!((k.find(&normal(0)), k.find(&normal(2))), (Some(1), None));
    }

    #[test]
    fn what_a_failure_leaves() {
        let k = Kept::default();
        for (kind, after) in [
            (PN_MODULE_LIBRARY, None),
            (PN_MODULE_CLAIMED, None),
            (PN_MODULE_DUAL_SOURCE, Some(0)),
            (PN_MODULE_FOLDED, Some(0)),
            (PN_MODULE_LINKED, Some(0)),
            (PN_MODULE_IMAGES, Some(0)),
        ] {
            let r = recipe(kind, 0);
            assert_eq!((k.keep(r, 0), k.find(&r)), (0, after), "kind {kind}");
        }
        // the dual-source module is the library's variant to whoever asks for that
        let dual = PnModuleRecipe {
            variant: DUAL,
            ..Default::default()
        };
        assert_eq!(k.find(&dual), Some(0));
        assert_eq!(k.keep(recipe(PN_MODULE_DUAL_SOURCE, 0), 8), 8);
        assert_eq!(k.find(&dual), Some(8));
    }

    #[test]
    fn taken_once_each_and_what_cannot_be_made_stays_known() {
        let k = Kept::of(1);
        let folded = |gl| PnModuleRecipe {
            kind: PN_MODULE_FOLDED,
            gl,
            ..Default::default()
        };
        k.keep(recipe(PN_MODULE_TEXTURES, 1), 40);
        k.keep(folded(1), 31);
        k.keep(folded(0), 30);
        k.keep(recipe(PN_MODULE_INPUTS, 1), 1); // fell back to the base module
        k.keep(recipe(PN_MODULE_INPUTS, 2), 20);
        k.keep(recipe(PN_MODULE_INPUTS, 3), 21);
        k.keep(recipe(PN_MODULE_DUAL_SOURCE, 0), 0);
        assert_eq!(k.take(), [1, 30, 31, 21, 20, 40]);
        assert!(k.take().is_empty());
        assert_eq!(k.find(&recipe(PN_MODULE_INPUTS, 2)), None);
        assert_eq!(k.find(&recipe(PN_MODULE_DUAL_SOURCE, 0)), Some(0));
    }

    #[test]
    fn a_dispatch_finds_its_module_until_it_is_taken() {
        let k = Kept::of(1);
        assert_eq!(k.compute(), None);
        k.keep_compute(SHUFFLE_LDS);
        assert_eq!(k.compute(), None);
        let shuffles = PnModuleRecipe {
            variant: SHUFFLE_LDS,
            ..Default::default()
        };
        k.keep(shuffles, 7);
        assert_eq!(k.compute(), Some(7));
        k.take();
        assert_eq!(k.compute(), None);
        k.keep(shuffles, 8);
        assert_eq!(k.compute(), Some(8));
    }

    #[test]
    fn a_held_shader_keeps_its_modules_until_the_last_lets_go() {
        let h = Held::default();
        h.hold(7);
        h.hold(7);
        assert!(h.others(|free| free(8) && !free(7)));
        h.allow_drop(true);
        assert_eq!(h.release(7, || 1), None);
        assert_eq!(h.release(7, || 1), Some(1));
        assert_eq!(h.release(7, || 1), None);
        assert!(h.others(|free| free(7)));
        h.allow_drop(false);
        h.hold(7);
        assert_eq!(h.release(7, || 1), None);
    }
}
