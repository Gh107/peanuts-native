// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! When a game's fence may complete before the GPU has done the whole submission (`DM_NVN_TAIL_RELEASE`).
//!
//! The end of a frame is often post-processing that touches no guest memory. The replay cuts the submission where that
//! tail began a frame before ([`Plan`]) and has the GPU signal the cut. If nothing recorded after it needs the guest's
//! memory, or the CPU's part in it could be taken over ([`decide`]), the game goes on at the cut. Everything of the
//! replay's own still waits for the real end. A wrong guess about where the tail begins costs a cut or a frame's
//! gain; the decision itself is made once the whole submission is recorded.
//!
//! What the CPU does for a submission is done once, at the cut or at the end ([`Release`]). The timestamps the game reads
//! at the cut are guessed from the frame before ([`Times`]).

/// Why a fence waits for the whole submission. Bits, with their names in [`WHY`].
pub const NO_CUT: u32 = 1 << 0;
/// The shader may read past the size the game declared, so a copy of that size is not enough.
pub const PAST_END: u32 = 1 << 1;
pub const GLOBAL_MEMORY: u32 = 1 << 2;
pub const REPORT: u32 = 1 << 3;
pub const EVENT: u32 = 1 << 4;
pub const WRITE: u32 = 1 << 5;
pub const INDIRECT: u32 = 1 << 6;
pub const CAPTURE: u32 = 1 << 7;
pub const IN_PLACE: u32 = 1 << 8;
pub const MESH: u32 = 1 << 9;
pub const GATE: u32 = 1 << 10;
pub const VIRTUAL: u32 = 1 << 11;
pub const SHADOW: u32 = 1 << 12;
pub const ORDER: u32 = 1 << 13;
pub const BUDGET: u32 = 1 << 14;
pub const READER: u32 = 1 << 15;
pub const CARRIED: u32 = 1 << 16;
pub const NOT_DONE: u32 = 1 << 17;
pub const TIMELINE: u32 = 1 << 18;
pub const HOOK: u32 = 1 << 19;
pub const NO_COPY: u32 = 1 << 20;

pub const WHY: [&str; 21] = [
    "no cut",
    "storage read past its declared size",
    "global memory",
    "report that is no timed timestamp",
    "event",
    "write to guest memory",
    "indirect arguments",
    "transform feedback",
    "read in place",
    "mesh through compute",
    "gate or park",
    "virtual pool",
    "shadow pool",
    "other reports than the frame before",
    "more to copy than the budget",
    "read or written by a queued submission",
    "effects of an earlier commit, or no signal",
    "GPU write not done where a copy reads",
    "timelines the host signals, or DM_VK_DONE_LAST",
    "a mod's vertex hook",
    "no memory for a copy",
];

/// What a tail may read of guest memory in all: it is copied instead.
pub const BUDGET_BYTES: u64 = 64 << 10;

/// A submission that is recorded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Recorded {
    /// The GPU signals a cut in it.
    pub cut: bool,
    /// Its own timeline value is signalled, and it carries no effects of a commit without one.
    pub own_signal: bool,
    /// What spoils the tail, noted since the cut, and what spoils the submission wherever it is.
    pub tail: u32,
    pub anywhere: u32,
    /// Its reports are those of the frame before: as many, of the same types, in the same order.
    pub reports_known: bool,
}

/// What spoils a submission wherever it is recorded. The others only do in the tail: before the cut the GPU is done with them.
pub const ANYWHERE: u32 = REPORT | GATE | VIRTUAL | SHADOW | TIMELINE | HOOK | MESH;

/// Why the fence of `r` has to wait for the whole submission; 0 = it may complete at the cut.
pub fn decide(r: &Recorded) -> u32 {
    let mut why = r.tail | r.anywhere & ANYWHERE;
    if !r.cut {
        why |= NO_CUT;
    }
    if !r.own_signal {
        why |= CARRIED;
    }
    if !r.reports_known {
        why |= ORDER;
    }
    why
}

/// Passes of a submission that are followed; one with more has no tail.
const STEPS: usize = 256;

/// What each pass of the submission being recorded needs of guest memory, with what follows it up to the next pass.
/// Step 0 is what comes before the first pass.
pub struct Steps {
    blocked: [bool; STEPS],
    bytes: [u64; STEPS],
    passes: usize,
}

impl Default for Steps {
    fn default() -> Self {
        Steps {
            blocked: [false; STEPS],
            bytes: [0; STEPS],
            passes: 0,
        }
    }
}

impl Steps {
    pub fn clear(&mut self) {
        let used = STEPS.min(self.passes + 1);
        self.blocked[..used].fill(false);
        self.bytes[..used].fill(0);
        self.passes = 0;
    }

    pub fn pass(&mut self) {
        self.passes += 1;
    }

    pub fn passes(&self) -> usize {
        self.passes
    }

    pub fn block(&mut self) {
        if let Some(b) = self.blocked.get_mut(self.passes) {
            *b = true;
        }
    }

    /// `bytes` are read that a copy could replace. `before`: the step that read them last, which then need not have.
    pub fn read(&mut self, bytes: u64, before: Option<usize>) {
        if let Some(b) = before.and_then(|s| self.bytes.get_mut(s)) {
            *b = b.saturating_sub(bytes);
        }
        if let Some(b) = self.bytes.get_mut(self.passes) {
            *b += bytes;
        }
    }

    /// The first pass of the tail (from 1): from it on nothing is blocked and the copies are within the budget.
    pub fn tail(&self) -> Option<usize> {
        if self.passes >= STEPS {
            return None;
        }
        let mut spent = 0;
        let mut first = None;
        for step in (1..=self.passes).rev() {
            spent += self.bytes[step];
            if self.blocked[step] || spent > BUDGET_BYTES {
                break;
            }
            first = Some(step);
        }
        first
    }
}

/// Frames in a row whose tail has to begin at the same pass before one is cut there.
const SAME: u32 = 2;
/// Frames without a cut after one that did not pay off; doubled each time, up to the most.
const PAUSE: u64 = 8;
const PAUSE_MOST: u64 = 1024;
/// Frames a wait of the game's counts for: no cut in a game that does not wait for its fences.
const WAITED: u64 = 600;

/// Where the next frame's submission of the same place is cut.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plan {
    tail: Option<usize>,
    same: u32,
    until: u64,
    pause: u64,
}

impl Plan {
    /// Where the tail of the submission just recorded began.
    pub fn observe(&mut self, tail: Option<usize>) {
        self.same = if tail == self.tail && tail.is_some() {
            self.same.saturating_add(1)
        } else {
            0
        };
        self.tail = tail;
    }

    /// Whether to cut before the pass that follows `passes` others. `waited`: the frame the game last waited for a fence in, + 1 (0: never).
    pub fn due(&self, passes: usize, frame: u64, waited: u64) -> bool {
        self.tail == Some(passes + 1)
            && self.same >= SAME
            && frame >= self.until
            && waited != 0
            && frame < waited + WAITED
    }

    /// The fence of a submission that was cut had to wait for all of it.
    pub fn failed(&mut self, frame: u64) {
        self.pause = (self.pause * 2).clamp(PAUSE, PAUSE_MOST);
        self.until = frame + self.pause;
    }

    pub fn paid_off(&mut self) {
        self.pause = 0;
    }
}

/// What to do for a submission at its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtEnd {
    /// The effects, as ever: its fence waited for all of it.
    Effects,
    /// The updates it holds for the CPU, then the effects: the end came first (a hang, a cut that was never seen).
    HeldAndEffects,
    /// Nothing: it was all done at the cut, and the memory is the game's again.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Whole,
    Held,
    Released,
    Ended,
}

/// What the CPU does for one submission, once.
#[derive(Clone, Copy, Debug)]
pub struct Release(Stage);

impl Release {
    /// `may`: [`decide`] found nothing against it, and the CPU holds the updates of its tail.
    pub fn new(may: bool) -> Self {
        Release(if may { Stage::Held } else { Stage::Whole })
    }

    /// The GPU reached the cut: true = do its effects now and let the game go on.
    pub fn at_cut(&mut self) -> bool {
        let go = self.0 == Stage::Held;
        if go {
            self.0 = Stage::Released;
        }
        go
    }

    pub fn at_end(&mut self) -> AtEnd {
        match std::mem::replace(&mut self.0, Stage::Ended) {
            Stage::Whole => AtEnd::Effects,
            Stage::Held => AtEnd::HeldAndEffects,
            Stage::Released | Stage::Ended => AtEnd::Nothing,
        }
    }
}

/// How long before a submission's last report each of its reports came, from the last time it was measured, in ns.
#[derive(Clone, Debug, Default)]
pub struct Times {
    types: Vec<u32>,
    before_last: Vec<u64>,
}

impl Times {
    pub fn known(&self, types: &[u32]) -> bool {
        types.is_empty() || self.types == types
    }

    /// The reports' GPU times in ticks of `tick_ns`, in order.
    pub fn learn(&mut self, types: &[u32], ticks: &[u64], tick_ns: f64) {
        self.types.clear();
        self.types.extend_from_slice(types);
        let last = ticks.iter().copied().max().unwrap_or(0);
        self.before_last.clear();
        let ns = ticks.iter().map(|t| ((last - t) as f64 * tick_ns) as u64);
        self.before_last.extend(ns);
    }

    pub fn before_last(&self) -> &[u64] {
        &self.before_last
    }

    /// The times to write for the reports at a cut, in ns: as if the last one came at `now`. `head`: the ticks of the first
    /// reports, which the GPU has done already (0 = not known). None is earlier than the one before it, the first not
    /// earlier than `floor`, and none is later than `now`.
    pub fn predict(&self, head: &[u64], tick_ns: f64, floor: u64, now: u64) -> Vec<u64> {
        // the last report that is done, which the others that are done are measured from
        let done = head.iter().rposition(|t| *t != 0);
        let mut least = floor.min(now);
        let mut times = Vec::with_capacity(self.before_last.len());
        for (i, before) in self.before_last.iter().enumerate() {
            let back = match (done, head.get(i)) {
                (Some(d), Some(t)) if *t != 0 => {
                    let measured = head[d].saturating_sub(*t) as f64 * tick_ns;
                    self.before_last[d].saturating_add(measured as u64)
                }
                _ => *before,
            };
            least = now.saturating_sub(back).max(least);
            times.push(least);
        }
        times
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Recorded {
        Recorded {
            cut: true,
            own_signal: true,
            tail: 0,
            anywhere: 0,
            reports_known: true,
        }
    }

    #[test]
    fn a_clean_tail_may_be_released_and_every_doubt_waits() {
        assert_eq!(decide(&good()), 0);
        for (bit, why) in WHY.iter().enumerate() {
            let r = Recorded {
                tail: 1 << bit,
                ..good()
            };
            assert_eq!(decide(&r), 1 << bit, "in the tail: {why}");
        }
        for why in [REPORT, GATE, VIRTUAL, SHADOW, TIMELINE, HOOK, MESH] {
            let r = Recorded {
                anywhere: why,
                ..good()
            };
            assert_eq!(decide(&r), why, "before the cut too");
        }
        // what the GPU has done by the cut
        for why in [
            PAST_END,
            GLOBAL_MEMORY,
            EVENT,
            WRITE,
            INDIRECT,
            CAPTURE,
            IN_PLACE,
            BUDGET,
        ] {
            let r = Recorded {
                anywhere: why,
                ..good()
            };
            assert_eq!(decide(&r), 0);
        }
        let r = |f: fn(&mut Recorded)| {
            let mut r = good();
            f(&mut r);
            decide(&r)
        };
        assert_eq!(r(|r| r.cut = false), NO_CUT);
        assert_eq!(r(|r| r.own_signal = false), CARRIED);
        assert_eq!(r(|r| r.reports_known = false), ORDER);
        assert_ne!(decide(&Recorded::default()), 0);
    }

    #[test]
    fn each_reason_has_one_bit_and_one_name() {
        let all = [
            NO_CUT,
            PAST_END,
            GLOBAL_MEMORY,
            REPORT,
            EVENT,
            WRITE,
            INDIRECT,
            CAPTURE,
            IN_PLACE,
            MESH,
            GATE,
            VIRTUAL,
            SHADOW,
            ORDER,
            BUDGET,
            READER,
            CARRIED,
            NOT_DONE,
            TIMELINE,
            HOOK,
            NO_COPY,
        ];
        assert_eq!(all.len(), WHY.len());
        for (i, bit) in all.iter().enumerate() {
            assert_eq!(*bit, 1 << i, "{}", WHY[i]);
        }
    }

    #[test]
    fn the_tail_begins_after_the_last_blocked_pass() {
        let mut s = Steps::default();
        assert_eq!(s.tail(), None, "no pass");
        s.block();
        s.pass();
        assert_eq!(s.tail(), Some(1), "what comes before the first pass");
        s.block();
        assert_eq!(s.tail(), None);
        s.pass();
        s.pass();
        assert_eq!(s.tail(), Some(2));
        s.read(BUDGET_BYTES, None);
        assert_eq!(s.tail(), Some(2), "all of the budget");
        s.pass();
        s.read(1, None);
        assert_eq!(s.tail(), Some(4), "one byte more");
        // the same range again: the last pass that reads it is the one that counts
        s.pass();
        s.read(BUDGET_BYTES, Some(3));
        assert_eq!(s.tail(), Some(5));
        s.clear();
        assert_eq!((s.passes(), s.tail()), (0, None));
        s.pass();
        assert_eq!(s.tail(), Some(1), "nothing left of the one before");
    }

    #[test]
    fn a_submission_of_too_many_passes_has_no_tail() {
        let mut s = Steps::default();
        for _ in 0..STEPS {
            s.pass();
            s.read(1, None);
            s.block();
        }
        assert_eq!(s.tail(), None);
        s.clear();
        s.pass();
        assert_eq!(s.tail(), Some(1));
    }

    #[test]
    fn a_cut_needs_the_same_tail_a_wait_and_no_pause() {
        let mut p = Plan::default();
        p.observe(Some(5));
        p.observe(Some(5));
        assert!(!p.due(4, 10, 11));
        p.observe(Some(5));
        assert!(p.due(4, 10, 11));
        assert!(!p.due(3, 10, 11) && !p.due(5, 10, 11), "another pass");
        assert!(!p.due(4, 10, 0), "the game never waited");
        assert!(!p.due(4, 700, 11), "nor lately");
        p.failed(10);
        assert!(!p.due(4, 17, 11) && p.due(4, 18, 11));
        p.failed(20);
        assert!(!p.due(4, 35, 11) && p.due(4, 36, 11), "twice as long");
        for _ in 0..20 {
            p.failed(100);
        }
        assert!(!p.due(4, 1123, 1000) && p.due(4, 1124, 1000), "the most");
        p.paid_off();
        p.failed(2000);
        assert!(p.due(4, 2008, 2000));
        p.observe(Some(6));
        assert!(!p.due(5, 3000, 3000), "seen once");
        for _ in 0..5 {
            p.observe(None);
        }
        assert!((0..9).all(|n| !p.due(n, 3000, 3000)));
    }

    /// A GPU queue with the marks two kinds of waits read, driven like the completion thread drives them.
    #[derive(Default)]
    struct Fake {
        /// Fence, its release, whether a cut is signalled in it.
        subs: Vec<(u64, Release, bool)>,
        done: u64,
        released: u64,
        /// What was stored for the game, by fence.
        stored: Vec<(u64, &'static str)>,
    }

    impl Fake {
        fn submit(&mut self, may: bool) -> u64 {
            let fence = self.subs.len() as u64 + 1;
            self.subs.push((fence, Release::new(may), may));
            fence
        }

        fn cut(&mut self, fence: u64) {
            let (_, r, _) = &mut self.subs[fence as usize - 1];
            if r.at_cut() {
                self.stored.push((fence, "at the cut"));
                self.released = fence;
            }
        }

        fn end(&mut self, fence: u64) {
            let (_, r, _) = &mut self.subs[fence as usize - 1];
            match r.at_end() {
                AtEnd::Effects => self.stored.push((fence, "at the end")),
                AtEnd::HeldAndEffects => self.stored.push((fence, "held, at the end")),
                AtEnd::Nothing => {}
            }
            self.done = fence;
        }

        fn game_goes_on(&self, fence: u64) -> bool {
            self.done >= fence || self.released >= fence
        }
    }

    #[test]
    fn released_before_its_end() {
        let mut q = Fake::default();
        let f = q.submit(true);
        assert!(!q.game_goes_on(f));
        q.cut(f);
        assert!(q.game_goes_on(f) && q.done < f, "ours still waits");
        q.cut(f);
        q.end(f);
        q.end(f);
        assert_eq!(q.stored, [(1, "at the cut")], "once and never again");
    }

    #[test]
    fn ended_before_it_was_released() {
        let mut q = Fake::default();
        let f = q.submit(true);
        q.end(f);
        q.cut(f);
        assert_eq!(q.stored, [(1, "held, at the end")]);
        assert!(q.game_goes_on(f));
    }

    #[test]
    fn a_hang_after_the_release_stores_nothing_again() {
        let mut q = Fake::default();
        let (a, b) = (q.submit(true), q.submit(true));
        q.cut(a);
        // the GPU hangs in the tail of `a`: every fence is taken as done
        q.end(a);
        q.end(b);
        assert_eq!(q.stored, [(a, "at the cut"), (b, "held, at the end")]);
    }

    #[test]
    fn two_queues_keep_the_order_of_their_submissions() {
        // both queues' submissions run on one Vulkan queue, so a cut is reached only after all before it
        let mut q = Fake::default();
        let (a, b, c) = (q.submit(true), q.submit(false), q.submit(true));
        q.cut(a);
        assert!(q.game_goes_on(a) && !q.game_goes_on(b));
        q.end(a);
        q.cut(b);
        assert!(!q.game_goes_on(b), "nothing to release");
        q.end(b);
        q.cut(c);
        q.end(c);
        let order: Vec<u64> = q.stored.iter().map(|s| s.0).collect();
        assert_eq!(order, [a, b, c]);
        assert_eq!(q.stored[1].1, "at the end");
    }

    #[test]
    fn reports_at_the_cut_keep_the_distances_of_the_frame_before() {
        let mut t = Times::default();
        assert!(t.known(&[]) && !t.known(&[0]));
        t.learn(&[0, 16, 0, 0], &[100, 300, 800, 1000], 10.0);
        assert!(t.known(&[0, 16, 0, 0]));
        assert!(!t.known(&[0, 16, 0]) && !t.known(&[16, 0, 0, 0]));
        assert_eq!(t.before_last(), [9000, 7000, 2000, 0]);
        // two reports are done, 150 ticks apart this time
        let now = 50_000;
        assert_eq!(
            t.predict(&[1000, 1150], 10.0, 0, now),
            [41_500, 43_000, 48_000, 50_000]
        );
        assert_eq!(
            t.predict(&[], 10.0, 0, now),
            [41_000, 43_000, 48_000, 50_000]
        );
        assert_eq!(
            t.predict(&[1000, 0], 10.0, 0, now),
            [41_000, 43_000, 48_000, 50_000],
            "one that is not known"
        );
        assert_eq!(
            t.predict(&[], 10.0, 47_000, now),
            [47_000, 47_000, 48_000, 50_000],
            "not before what the game has read"
        );
        assert_eq!(t.predict(&[], 10.0, 60_000, now), [now; 4]);
    }

    #[test]
    fn predicted_times_never_go_back_nor_past_now() {
        // xorshift: the same numbers in every run
        let mut x = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut t = Times::default();
        let (mut floor, mut now) = (0, 1);
        for _ in 0..5000 {
            let n = next(24) as usize;
            let types: Vec<u32> = (0..n).map(|_| next(2) as u32 * 16).collect();
            let ticks: Vec<u64> = (0..n).map(|_| next(1 << 40)).collect();
            t.learn(&types, &ticks, next(100) as f64 / 7.0);
            let head: Vec<u64> = (0..next(n as u64 + 1)).map(|_| next(1 << 40)).collect();
            now += next(20_000_000);
            let times = t.predict(&head, next(100) as f64 / 7.0, floor, now);
            assert_eq!(times.len(), n);
            for time in times {
                assert!(floor <= time && time <= now, "{floor} {time} {now}");
                floor = time;
            }
        }
    }
}
