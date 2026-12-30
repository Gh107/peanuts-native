// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Every pipeline a run asked for, by what it is made from. An entry is made by the first who asks for it and stays where
//! it is for the life of the process; a draw finds it without a lock. Who finds one that is being made waits, goes on
//! without it, or takes the job over: that is the caller's.
//!
//! ```text
//! Making -> Linked -> Made      its optimized twin takes a linked one's place
//!        -> Made | Refused      Refused: no pipeline, its draws are skipped
//!        -> LeftOut             not asked of the driver, which crashed on it before
//! ```
//!
//! Who makes one holds its [`Claim`].

use crate::grown::Grown;
use crate::prewarm::record::{DYNAMIC_KEY, KEY, Key};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, PoisonError};

/// What a graphics pipeline is told apart by: its shaders' addresses by stage, its layout, and the state. A key with
/// dynamic vertex input ends before the vertex input, two thirds of it.
#[derive(Clone, Copy, Debug)]
pub struct GraphicsKey {
    pub shaders: [usize; 8],
    pub layout: u64,
    pub state: Key,
}

impl GraphicsKey {
    pub fn state_bytes(state: &Key) -> &[u8] {
        let n = if state.vertex.vin_static != 0 {
            KEY
        } else {
            DYNAMIC_KEY
        };
        &state.bytes()[..n]
    }

    fn parts(&self) -> GraphicsParts<'_> {
        GraphicsParts {
            shaders: &self.shaders,
            layout: self.layout,
            state: &self.state,
        }
    }
}

/// The same, where it is: a draw's key is about 1 KB, and nearly every draw finds its pipeline.
#[derive(Clone, Copy, Debug)]
pub struct GraphicsParts<'a> {
    pub shaders: &'a [usize; 8],
    pub layout: u64,
    pub state: &'a Key,
}

impl GraphicsParts<'_> {
    pub fn is(&self, key: &GraphicsKey) -> bool {
        *self.shaders == key.shaders
            && self.layout == key.layout
            && GraphicsKey::state_bytes(self.state) == GraphicsKey::state_bytes(&key.state)
    }

    /// Its place among `places` (a power of two) for a short memory of the last ones: from what tells draws of one frame
    /// apart, not from the whole key.
    pub fn place(&self, places: usize) -> usize {
        const STEP: u64 = 0x9e37_79b9_7f4a_7c15;
        let k = self.state;
        let formats = u64::from(k.state.cfmt[0]) << 32 | u64::from(k.state.dfmt);
        let state = [
            k.state.ncolor,
            k.state.samples,
            k.state.topo,
            k.state.poly_mode,
            k.state.depth_clamp,
            k.state.a2c,
            k.state.fs_variant,
            k.state.alpha_func,
        ];
        let blend = k.state.att[0];
        let blend = [
            blend.en, blend.src, blend.dst, blend.op, blend.srca, blend.dsta, blend.opa, blend.mask,
        ];
        let v = &k.vertex;
        let input = if v.vin_static != 0 {
            let attributes =
                v.va.iter()
                    .map(|a| u64::from(a.fmt) << 32 | u64::from(a.offset));
            let bindings = v.vb.iter().map(|b| u64::from(b.stride));
            let all = attributes.chain(bindings);
            all.fold(0, |h: u64, w| (h ^ w).wrapping_mul(STEP).rotate_left(32))
        } else {
            0
        };
        let shaders = self.shaders[0] as u64 ^ (self.shaders[1] as u64).rotate_left(20);
        [
            shaders ^ self.layout.rotate_left(40) ^ input,
            formats ^ u64::from_le_bytes(state),
            u64::from_le_bytes(blend),
        ]
        .into_iter()
        .fold(0, |h: u64, w| (h ^ w).wrapping_mul(STEP).rotate_left(32)) as usize
            & (places - 1)
    }

    pub fn key(&self) -> GraphicsKey {
        GraphicsKey {
            shaders: *self.shaders,
            layout: self.layout,
            state: *self.state,
        }
    }
}

impl Hash for GraphicsParts<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        for s in self.shaders {
            h.write_usize(*s);
        }
        h.write_u64(self.layout);
        h.write(GraphicsKey::state_bytes(self.state));
    }
}

impl PartialEq for GraphicsKey {
    fn eq(&self, other: &Self) -> bool {
        self.parts().is(other)
    }
}

impl Eq for GraphicsKey {}

impl Hash for GraphicsKey {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.parts().hash(h);
    }
}

/// A compute pipeline's: its shader's address, its layout, and the bindings of the images its module has retyped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ComputeKey {
    pub shader: usize,
    pub layout: u64,
    pub retyped: [u64; 5],
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Making,
    Linked,
    Made,
    Refused,
    LeftOut,
}

const STATES: [State; 5] = [
    State::Making,
    State::Linked,
    State::Made,
    State::Refused,
    State::LeftOut,
];

#[derive(Debug)]
pub struct Entry {
    /// Written before `state`; 0: none.
    pipeline: AtomicU64,
    state: AtomicU8,
    /// The thread making it, 0: one that is not to be raised to its waiter's priority.
    maker: AtomicU32,
    /// It was begun ahead of any draw.
    pub ahead: bool,
    /// The prewarm record it was made from, until its first use.
    record: AtomicU64,
    /// The draws skipped while it was missing.
    skipped: AtomicU32,
    /// A draw asked for it.
    drawn: AtomicBool,
}

static CHANGED: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

impl Entry {
    /// One that is being made; `ahead`: by thread `maker` from the prewarm's record of that hash.
    pub fn new(ahead: Option<u64>, maker: u32) -> Self {
        Self {
            pipeline: AtomicU64::new(0),
            state: AtomicU8::new(State::Making as u8),
            maker: AtomicU32::new(maker),
            ahead: ahead.is_some(),
            record: AtomicU64::new(ahead.unwrap_or(0)),
            skipped: AtomicU32::new(0),
            drawn: AtomicBool::new(false),
        }
    }

    pub fn state(&self) -> State {
        STATES[usize::from(self.state.load(Acquire))]
    }

    /// The pipeline, as it is now; 0: none yet, or none. One published between the two looks is not there yet: a draw either
    /// has its pipeline or is skipped, never both.
    pub fn now(&self) -> (State, u64) {
        match self.state() {
            State::Making => (State::Making, 0),
            state => (state, self.pipeline.load(Acquire)),
        }
    }

    pub fn making(&self) -> bool {
        self.state() == State::Making
    }

    /// The optimized one takes the linked one's place.
    pub fn replace(&self, pipeline: u64) {
        self.publish(State::Made, pipeline);
    }

    fn publish(&self, state: State, pipeline: u64) {
        let _held = CHANGED.0.lock().unwrap_or_else(PoisonError::into_inner);
        self.pipeline.store(pipeline, Release);
        self.state.store(state as u8, Release);
        CHANGED.1.notify_all();
    }

    /// Returns when it is done.
    pub fn wait(&self) {
        let held = CHANGED.0.lock().unwrap_or_else(PoisonError::into_inner);
        drop(CHANGED.1.wait_while(held, |()| self.making()));
    }

    /// A draw was skipped for it.
    pub fn skip(&self) {
        self.skipped.fetch_add(1, Relaxed);
    }

    pub fn skipped(&self) -> u32 {
        self.skipped.load(Relaxed)
    }

    pub fn taken_by(&self, thread: u32) {
        self.maker.store(thread, Relaxed);
    }

    pub fn maker(&self) -> u32 {
        self.maker.load(Relaxed)
    }

    /// True for the first draw that asks for it.
    pub fn first_draw(&self) -> bool {
        !self.drawn.load(Relaxed) && !self.drawn.swap(true, Relaxed)
    }

    /// The record it was made ahead from, once; 0: none, or it was used before.
    pub fn first_use(&self) -> u64 {
        match self.record.load(Relaxed) {
            0 => 0,
            _ => self.record.swap(0, Relaxed),
        }
    }
}

/// The job of making the pipeline of an entry: one per entry, handed from thread to thread. Lost before its end, as when its
/// thread panics, the entry has no pipeline and nobody waits for it any more.
#[derive(Debug)]
pub struct Claim(&'static Entry);

impl Claim {
    pub fn entry(&self) -> &'static Entry {
        self.0
    }

    /// It is done: whoever waits for it goes on.
    pub fn publish(self, state: State, pipeline: u64) {
        self.0.publish(state, pipeline);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.0.making() {
            self.0.publish(State::Refused, 0);
        }
    }
}

/// The entry of `key`; for the call that made it with the job.
pub fn entry<K: Hash + Eq>(
    table: &Grown<K, Entry>,
    key: K,
    new: impl FnOnce() -> Entry,
) -> (&'static Entry, Option<Claim>) {
    if let Some(e) = table.get(&key) {
        return (e, None);
    }
    let mut mine = false;
    let e = table.get_or(key, |_| {
        mine = true;
        new()
    });
    (e, mine.then(|| Claim(e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn key(change: impl Fn(&mut Key)) -> GraphicsKey {
        let mut state = Key::of(&[]);
        change(&mut state);
        GraphicsKey {
            shaders: [1, 2, 0, 0, 0, 0, 0, 0],
            layout: 5,
            state,
        }
    }

    #[test]
    fn the_vertex_input_counts_only_where_it_is_part_of_the_pipeline() {
        let of = |fixed: u32, stride: u32| {
            key(|k| (k.vertex.vin_static, k.vertex.vb[3].stride) = (fixed, stride))
        };
        assert_eq!(of(0, 4), of(0, 8));
        assert_ne!(of(1, 4), of(1, 8));
        assert_ne!(of(0, 4), of(1, 4));
        assert_ne!(key(|_| ()), key(|k| k.state.patch_cp = 3));
        assert_ne!(
            key(|_| ()),
            GraphicsKey {
                layout: 6,
                ..key(|_| ())
            }
        );
    }

    #[test]
    fn draws_that_differ_have_places_of_their_own() {
        let place = |k: GraphicsKey| k.parts().place(1024);
        let first = place(key(|_| ()));
        assert_eq!(
            first,
            place(key(|k| k.vertex.vin_static = 1)),
            "a rare change"
        );
        let fixed = |offset, stride| {
            place(key(|k| {
                k.vertex.vin_static = 1;
                k.vertex.va[2].offset = offset;
                k.vertex.vb[0].stride = stride;
            }))
        };
        let mut all = vec![first, fixed(12, 24), fixed(12, 28), fixed(16, 24)];
        for i in 1..=8 {
            all.push(place(key(|k| k.state.cfmt[0] = i)));
            all.push(place(key(|k| k.state.att[0].src = i as u8)));
            let mut other = key(|_| ());
            other.shaders[1] += 1088 * i as usize;
            all.push(place(other));
        }
        assert!(all.iter().all(|p| *p < 1024));
        all.sort_unstable();
        all.dedup();
        assert!(all.len() >= 26, "{} of 28", all.len());
    }

    #[test]
    fn one_thread_makes_a_pipeline_and_the_others_wait_for_it() {
        let table = Grown::new(4);
        let made = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for me in 1..=8 {
                let (table, made) = (&table, &made);
                s.spawn(move || {
                    for layout in 0..50 {
                        let k = GraphicsKey {
                            layout,
                            ..key(|_| ())
                        };
                        let (e, mine) = entry(table, k, || Entry::new(None, me));
                        if let Some(job) = mine {
                            made.fetch_add(1, SeqCst);
                            std::thread::yield_now();
                            if layout % 7 != 3 {
                                job.publish(State::Linked, layout + 100);
                            } // (else lost)
                        } else {
                            e.wait();
                        }
                        let (state, pipeline) = e.now();
                        if layout % 7 == 3 {
                            assert_eq!((state, pipeline), (State::Refused, 0));
                        } else {
                            assert_eq!((state, pipeline), (State::Linked, layout + 100));
                        }
                    }
                });
            }
        });
        assert_eq!(made.into_inner(), 50);
        let k = key(|k| k.state.topo = 3);
        table.get_or(k, |_| Entry::new(None, 0));
        let (found, _) = table.find(&k.parts(), |o| k.parts().is(o)).unwrap();
        assert_eq!(found, &k);
        let e = Entry::new(Some(9), 1);
        e.pipeline.store(5, Release);
        assert_eq!(e.now(), (State::Making, 0), "between the two stores");
        assert!(e.making() && e.ahead);
        assert_eq!([e.first_use(), e.first_use()], [9, 0]);
        e.publish(State::LeftOut, 0);
        assert_eq!(e.now(), (State::LeftOut, 0));
    }
}
