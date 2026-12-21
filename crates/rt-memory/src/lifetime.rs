// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Images, their views and the fences that retire them.
//!
//! Mali's driver crashed inside `vkUpdateDescriptorSets` on a view whose image the texture cache
//! had already destroyed (a field crash on a Mali-G720, `r49p1`). The table here makes that class
//! of bug impossible for whoever goes through it:
//!
//! - A resource is reached only through a [`PnResHandle`] (slot index + generation). The payload (the
//!   Vulkan handles) comes out of [`Lifetimes::use_at`] and only while the resource is live.
//! - [`Lifetimes::release`] makes the handle stale at once, so no lookup after it hands the payload
//!   out again. The payload itself is kept until every submission that used it is done:
//!   [`Lifetimes::collect`] gives it back for destruction only once `done` reaches its retire fence,
//!   the newest of its last use and the submission being recorded when it was released.
//! - A view belongs to its image: using a view counts as using the image, releasing the image
//!   releases its views, and the image retires no earlier than any of them. `collect` gives views
//!   before their image.
//! - A pinned resource (held by a queue outside the recording: write-back, region writes, BC sync)
//!   cannot be released; eviction gets [`ReleaseError::Pinned`] instead of freeing it under the queue.
//!
//! In Rust the borrow `use_at` returns cannot outlive the next `release` (both take `&mut self`).
//! Across the C ABI the same holds per call: C gets the payload for the submission it names and
//! must not keep it past that submission.

/// A submission's fence value (monotonic; 0 = none).
pub type Fence = u64;

/// A resource's slot and generation. Generation 0 is the null handle.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PnResHandle {
    pub index: u32,
    pub generation: u32,
}

impl PnResHandle {
    /// The null handle (generation 0); in C a zero-initialised `PnResHandle`.
    ///
    /// cbindgen:ignore
    pub const NULL: Self = Self {
        index: 0,
        generation: 0,
    };
    pub fn is_null(self) -> bool {
        self.generation == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseError {
    /// Not a live resource: released already, or never made.
    Stale,
    /// The resource or one of its views is pinned.
    Pinned,
}

#[derive(Debug)]
struct Live<T> {
    payload: T,
    parent: Option<u32>,
    kids: Vec<u32>,
    last_use: Fence,
    pins: u32,
}

#[derive(Debug)]
enum State<T> {
    Free,
    Live(Live<T>),
    Retiring { payload: T, at: Fence, kid: bool },
}

#[derive(Debug)]
struct Slot<T> {
    generation: u32,
    state: State<T>,
}

/// The table of live and retiring resources. `T` is what C destroys (its Vulkan handles).
#[derive(Debug)]
pub struct Lifetimes<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    retiring: Vec<u32>,
    /// Per-slot position inside `retiring` (`pos + 1`), or `0` when not retiring.
    retiring_pos: Vec<u32>,
    live: usize,
}

impl<T> Default for Lifetimes<T> {
    fn default() -> Self {
        Self::new()
    }
}

fn next_gen(g: u32) -> u32 {
    match g.wrapping_add(1) {
        0 => 1,
        n => n,
    }
}

impl<T> Lifetimes<T> {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            retiring: Vec::new(),
            retiring_pos: Vec::new(),
            live: 0,
        }
    }

    fn set_retiring_pos(&mut self, index: u32, pos_plus_one: u32) {
        let idx = index as usize;
        if idx >= self.retiring_pos.len() {
            self.retiring_pos.resize(idx + 1, 0);
        }
        self.retiring_pos[idx] = pos_plus_one;
    }

    fn live_ref(&self, h: PnResHandle) -> Option<&Live<T>> {
        let s = self.slots.get(h.index as usize)?;
        match &s.state {
            State::Live(l) if s.generation == h.generation && !h.is_null() => Some(l),
            _ => None,
        }
    }

    fn live_mut(&mut self, h: PnResHandle) -> Option<&mut Live<T>> {
        let s = self.slots.get_mut(h.index as usize)?;
        match &mut s.state {
            State::Live(l) if s.generation == h.generation && !h.is_null() => Some(l),
            _ => None,
        }
    }

    fn live_at(&mut self, index: u32) -> &mut Live<T> {
        match &mut self.slots[index as usize].state {
            State::Live(l) => l,
            _ => unreachable!("a live resource's view or parent is live"),
        }
    }

    /// A new resource; a view names its image as `parent`. `None` when the parent is not live.
    pub fn create(&mut self, payload: T, parent: Option<PnResHandle>) -> Option<PnResHandle> {
        let parent = match parent {
            Some(p) => {
                let l = self.live_ref(p)?;
                if l.parent.is_some() {
                    return None; // a view of a view: images and views only
                }
                Some(p.index)
            }
            None => None,
        };
        let live = State::Live(Live {
            payload,
            parent,
            kids: Vec::new(),
            last_use: 0,
            pins: 0,
        });
        let index = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize].state = live;
                i
            }
            None => {
                self.slots.push(Slot {
                    generation: 1,
                    state: live,
                });
                (self.slots.len() - 1) as u32
            }
        };
        if let Some(p) = parent {
            self.live_at(p).kids.push(index);
        }
        self.live += 1;
        Some(PnResHandle {
            index,
            generation: self.slots[index as usize].generation,
        })
    }

    /// Whether `h` is live ("does this still exist?").
    pub fn is_live(&self, h: PnResHandle) -> bool {
        self.live_ref(h).is_some()
    }

    /// The payload without recording a use (for bookkeeping, never for GPU work).
    pub fn peek(&self, h: PnResHandle) -> Option<&T> {
        self.live_ref(h).map(|l| &l.payload)
    }

    /// The payload for GPU work in the submission `fence`: stamps the use (and the image's, for a
    /// view). `None` when the resource is not live; the caller then has nothing to bind.
    pub fn use_at(&mut self, h: PnResHandle, fence: Fence) -> Option<&T> {
        let parent = {
            let l = self.live_mut(h)?;
            l.last_use = l.last_use.max(fence);
            l.parent
        };
        if let Some(p) = parent {
            let pl = self.live_at(p);
            pl.last_use = pl.last_use.max(fence);
        }
        self.live_ref(h).map(|l| &l.payload)
    }

    /// The newest submission that used `h`, or `None` when it is not live.
    pub fn last_use(&self, h: PnResHandle) -> Option<Fence> {
        self.live_ref(h).map(|l| l.last_use)
    }

    pub fn pin(&mut self, h: PnResHandle) -> bool {
        match self.live_mut(h) {
            Some(l) => match l.pins.checked_add(1) {
                Some(p) => {
                    l.pins = p;
                    true
                }
                None => false,
            },
            None => false,
        }
    }

    /// `false` when not live or not pinned.
    pub fn unpin(&mut self, h: PnResHandle) -> bool {
        match self.live_mut(h) {
            Some(l) if l.pins > 0 => {
                l.pins -= 1;
                true
            }
            _ => false,
        }
    }

    /// Whether `h` or one of its views is pinned (eviction must leave it).
    pub fn pinned(&self, h: PnResHandle) -> bool {
        let Some(l) = self.live_ref(h) else {
            return false;
        };
        l.pins > 0
            || l.kids.iter().any(|&k| match &self.slots[k as usize].state {
                State::Live(kl) => kl.pins > 0,
                _ => false,
            })
    }

    fn retire(&mut self, index: u32, at: Fence, kid: bool) {
        let s = &mut self.slots[index as usize];
        s.generation = next_gen(s.generation);
        let State::Live(l) = core::mem::replace(&mut s.state, State::Free) else {
            unreachable!("only a live resource retires");
        };
        s.state = State::Retiring {
            payload: l.payload,
            at,
            kid,
        };
        let pos = self.retiring.len();
        self.retiring.push(index);
        self.set_retiring_pos(index, (pos + 1) as u32);
        self.live -= 1;
    }

    /// Ends `h` (and, for an image, its views): stale from now on, destroyed by `collect` once
    /// `done` reaches the returned fence, the newest of every use and `recorded` (the submission
    /// being recorded now, which may hold commands that read it).
    pub fn release(&mut self, h: PnResHandle, recorded: Fence) -> Result<Fence, ReleaseError> {
        if self.live_ref(h).is_none() {
            return Err(ReleaseError::Stale);
        }
        if self.pinned(h) {
            return Err(ReleaseError::Pinned);
        }
        let (parent, kids, own) = {
            let l = self.live_mut(h).expect("checked live");
            (l.parent, core::mem::take(&mut l.kids), l.last_use)
        };
        let mut at = own.max(recorded);
        for k in kids {
            let ka = self.live_at(k).last_use.max(recorded);
            at = at.max(ka);
            self.retire(k, ka, true);
        }
        if let Some(p) = parent {
            let pl = self.live_at(p);
            pl.kids.retain(|&k| k != h.index);
            pl.last_use = pl.last_use.max(at); // the image outlives its view's use
        }
        self.retire(h.index, at, parent.is_some());
        Ok(at)
    }

    /// Hands every retired payload whose fence is done to `f`, views before images, and frees
    /// their slots. Returns how many.
    pub fn collect(&mut self, done: Fence, mut f: impl FnMut(T)) -> usize {
        let mut ready: Vec<(bool, u32)> = Vec::new();
        let mut k = 0;
        while k < self.retiring.len() {
            let i = self.retiring[k];
            let ok =
                matches!(self.slots[i as usize].state, State::Retiring { at, .. } if at <= done);
            if ok {
                let kid = matches!(
                    self.slots[i as usize].state,
                    State::Retiring { kid: true, .. }
                );
                ready.push((!kid, i));
                self.retiring.swap_remove(k);
                self.retiring_pos[i as usize] = 0;
                if k < self.retiring.len() {
                    let moved = self.retiring[k];
                    self.retiring_pos[moved as usize] = (k + 1) as u32;
                }
            } else {
                k += 1;
            }
        }
        ready.sort_unstable();
        for &(_, i) in &ready {
            let s = &mut self.slots[i as usize];
            if let State::Retiring { payload, .. } = core::mem::replace(&mut s.state, State::Free) {
                f(payload);
            }
            // a slot whose generation reached the top is not reused: its next release would wrap
            // the generation and make a handle from long ago valid again
            if s.generation != u32::MAX {
                self.free.push(i);
            }
        }
        ready.len()
    }

    /// Frees the retiring slot `index` at once, for an owner that destroyed the payload itself
    /// (a shadow following another allocator). Returns the payload.
    pub fn forget(&mut self, index: u32) -> Option<T> {
        let s = self.slots.get_mut(index as usize)?;
        if !matches!(s.state, State::Retiring { .. }) {
            return None;
        }
        let State::Retiring { payload, .. } = core::mem::replace(&mut s.state, State::Free) else {
            unreachable!("checked retiring");
        };
        if s.generation != u32::MAX {
            self.free.push(index);
        }
        if let Some(pos_slot) = self.retiring_pos.get_mut(index as usize) {
            let pos_plus_one = *pos_slot;
            *pos_slot = 0;
            if pos_plus_one != 0 {
                let pos = (pos_plus_one - 1) as usize;
                self.retiring.swap_remove(pos);
                if pos < self.retiring.len() {
                    let moved = self.retiring[pos];
                    self.retiring_pos[moved as usize] = (pos + 1) as u32;
                }
            }
        }
        Some(payload)
    }

    pub fn live_count(&self) -> usize {
        self.live
    }

    pub fn retiring_count(&self) -> usize {
        self.retiring.len()
    }
}
