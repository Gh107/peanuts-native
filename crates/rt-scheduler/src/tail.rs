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
pub const GL: u32 = 1 << 21;
pub const SPAN: u32 = 1 << 22;
pub const PASSES: u32 = 1 << 23;
pub const FAILED: u32 = 1 << 24;
pub const COSTLY: u32 = 1 << 25;

pub const WHY: [&str; 26] = [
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
    "reports not seen before",
    "more to copy than the budget",
    "read or written by a queued submission",
    "effects of an earlier commit, or no signal",
    "GPU write not done where a copy reads",
    "timelines the host signals, or DM_VK_DONE_LAST",
    "a mod's vertex hook",
    "no memory for a copy",
    "images shared with OpenGL",
    "reports would span too little",
    "no pass, or too many to follow",
    "two cuts that failed there",
    "copies that cost more than they win",
];

/// What a tail may read of guest memory in all, for it is copied instead: while the passes' GPU times are not known, and at
/// most.
pub const BUDGET_BYTES: u64 = 64 << 10;
pub const MOST_BYTES: u64 = 512 << 10;
/// What a KiB to copy has to win, in ns of GPU work, while its copying is not measured ([`price`]): that of 4 GB/s.
const PRICE: u64 = 1024;
/// Bytes copied before the time they took counts.
const SAMPLE: u64 = 256 << 10;

/// Bytes a submission has to copy for its time to count: of a few, all of it is the way there and says nothing of a KiB.
pub const SAMPLE_FROM: u64 = 16 << 10;

/// The same by the `bytes` that were copied so far in `ns`, by submissions with [`SAMPLE_FROM`] or more: twice what copying it takes, so that a tail is not chosen for a
/// gain that is in doubt: the GPU times are off by a tenth or two, and the copies are the replay thread's, which often has time
/// left. Where the game's memory is not cached for the CPU it is some five times [`PRICE`].
pub fn price(bytes: u64, ns: u64) -> u64 {
    if bytes < SAMPLE {
        PRICE
    } else {
        (2 * ns).saturating_mul(1024) / bytes
    }
}

/// What the passes of a submission are worth.
#[derive(Clone, Copy, Debug)]
pub struct Worth<'a> {
    /// The GPU time from each pass on, in ns, by the pass.
    pub after: &'a [u64],
    /// What a KiB to copy has to win ([`price`]).
    pub price: u64,
}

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
    /// Its reports are those of a frame before: as many, of the same types, in the same order.
    pub reports_known: bool,
}

/// What spoils a submission wherever it is recorded. The others only do in the tail: before the cut the GPU is done with them.
pub const ANYWHERE: u32 = REPORT | GATE | VIRTUAL | SHADOW | TIMELINE | HOOK | MESH | GL;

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
    /// What keeps a pass out of the tail (by [`WHY`]).
    blocked: [u32; STEPS],
    /// Summed up from a step to the last: what a tail that begins there has to copy.
    bytes: [i64; STEPS],
    passes: usize,
}

impl Default for Steps {
    fn default() -> Self {
        Steps {
            blocked: [0; STEPS],
            bytes: [0; STEPS],
            passes: 0,
        }
    }
}

impl Steps {
    pub fn clear(&mut self) {
        let used = STEPS.min(self.passes + 1);
        self.blocked[..used].fill(0);
        self.bytes[..used].fill(0);
        self.passes = 0;
    }

    pub fn pass(&mut self) {
        self.passes += 1;
    }

    pub fn passes(&self) -> usize {
        self.passes
    }

    /// The bytes a tail has to copy for `pass`, None when it is blocked. Less than 0: it saves later ones a copy.
    pub fn copies(&self, pass: usize) -> Option<i64> {
        let open = self.blocked.get(pass).is_some_and(|why| *why == 0);
        open.then(|| self.bytes[pass])
    }

    pub fn block(&mut self, why: u32) {
        self.block_at(self.passes, why);
    }

    /// The same for an earlier pass, which is known only now to need it.
    pub fn block_at(&mut self, pass: usize, why: u32) {
        if let Some(b) = self.blocked.get_mut(pass) {
            *b |= why;
        }
    }

    /// `bytes` are read that a copy could replace. `before`: the step that read them last, which then need not have.
    pub fn read(&mut self, bytes: u64, before: Option<usize>) {
        if let Some(b) = before.and_then(|s| self.bytes.get_mut(s)) {
            *b -= bytes as i64;
        }
        if let Some(b) = self.bytes.get_mut(self.passes) {
            *b += bytes as i64;
        }
    }

    /// `bytes` are read that inline updates have just changed. They were copied into place while `pass` was the last pass; a
    /// tail that begins with the next one, or before, has them wait instead, and the read costs it nothing.
    pub fn read_updated(&mut self, bytes: u64, pass: usize) {
        self.read(bytes, None);
        if pass < self.passes
            && let Some(b) = self.bytes.get_mut(pass + 1)
        {
            *b -= bytes as i64;
        }
    }

    /// The first pass of the tail (from 1), and the bytes to copy from there on. Nothing is blocked in it.
    ///
    /// With `worth` it is the tail that wins the most for its copies. Without, the first within [`BUDGET_BYTES`].
    pub fn tail(&self, worth: Option<Worth>) -> Option<(usize, u64)> {
        if self.passes >= STEPS {
            return None;
        }
        let limit = if worth.is_some() {
            MOST_BYTES
        } else {
            BUDGET_BYTES
        };
        let (mut found, mut most) = (None, i64::MIN);
        let mut spent = 0;
        for step in (1..=self.passes).rev() {
            spent += self.bytes[step];
            if self.blocked[step] != 0 {
                break;
            }
            // one that is over the budget may be followed by one that is not (`read_updated`)
            let bytes = spent as u64;
            if bytes > limit {
                continue;
            }
            let won = worth.map_or(0, |w| {
                let work = w.after.get(step).copied().unwrap_or(0);
                work as i64 - (bytes * w.price / 1024) as i64
            });
            if won >= most {
                (found, most) = (Some((step, bytes)), won);
            }
        }
        found
    }

    /// Whether the passes' GPU times could have the tail begin elsewhere.
    pub fn has_choice(&self) -> bool {
        // as if every pass took a second
        let left = |pass| (STEPS - pass) as u64 * 1_000_000_000;
        let after: Vec<u64> = (0..=self.passes.min(STEPS)).map(left).collect();
        let worth = Worth {
            after: &after,
            price: PRICE,
        };
        self.tail(Some(worth)) != self.tail(None)
    }

    /// The bytes that a tail from pass `first` on has to copy, None when it cannot begin there.
    pub fn from(&self, first: usize) -> Option<u64> {
        if self.passes >= STEPS || !(1..=self.passes).contains(&first) {
            return None;
        }
        let blocked = self.blocked[first..=self.passes].iter().any(|b| *b != 0);
        let bytes = self.bytes[first..=self.passes].iter().sum::<i64>() as u64;
        (!blocked && bytes <= MOST_BYTES).then_some(bytes)
    }

    /// Why a tail does not begin a pass earlier (by [`WHY`], 0: it is all of the passes), or with the last pass when there is
    /// none, and the bytes to copy when it is for them. `weighed`: it was chosen by what the passes are worth.
    pub fn before_tail(&self, tail: Option<(usize, u64)>, weighed: bool) -> (u32, u64) {
        let step = match tail {
            Some((first, _)) => first - 1,
            None if self.passes >= STEPS => 0,
            None => self.passes,
        };
        if step == 0 {
            return (if tail.is_some() { 0 } else { PASSES }, 0);
        }
        match self.blocked[step] {
            0 => {
                let bytes = self.bytes[step..=self.passes].iter().sum::<i64>() as u64;
                let fits = weighed && bytes <= MOST_BYTES;
                (if fits { COSTLY } else { BUDGET }, bytes)
            }
            why => (why, 0),
        }
    }
}

/// Frames in a row whose tail has to begin at the same pass before one is cut there.
const SAME: u32 = 2;
/// Frames without a cut after one that did not pay off; doubled each time, up to the most.
const PAUSE: u64 = 8;
const PAUSE_MOST: u64 = 1024;
/// Frames a wait of the game's counts for: no cut in a game that does not wait for its fences.
const WAITED: u64 = 600;

/// Why a submission was not even cut, with the names in [`UNCUT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uncut {
    /// What spoils it is there wherever it is recorded ([`ANYWHERE`]).
    Never,
    NoWait,
    NoTail,
    Moved,
    Paused,
    /// The tail was due, and no draw could begin it: its first pass began otherwise, or no part was left.
    Missed,
}

pub const UNCUT: [&str; 6] = [
    "it cannot be",
    "the game does not wait for a fence",
    "no tail",
    "its tail began elsewhere than the frames before",
    "a pause after a cut that failed",
    "no draw began its tail",
];

/// Where the next frame's submission of the same place is cut.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plan {
    tail: Option<usize>,
    same: u32,
    until: u64,
    pause: u64,
    /// The pass that spoiled the last cut that failed.
    spoiled: Option<usize>,
    /// The first pass a tail may begin with, because the one before it spoiled two cuts, and until which frame.
    least: usize,
    least_until: u64,
    failed_in: u64,
}

impl Plan {
    /// Where the tail of the submission just recorded, of `passes` passes, began.
    pub fn observe(&mut self, tail: Option<usize>, passes: usize, frame: u64) {
        let least = if frame < self.least_until {
            self.least
        } else {
            0
        };
        let tail = tail.map(|t| t.max(least)).filter(|t| *t <= passes);
        self.same = if tail == self.tail && tail.is_some() {
            self.same.saturating_add(1)
        } else {
            0
        };
        self.tail = tail;
    }

    /// The pass the next cut comes before.
    pub fn first(&self) -> Option<usize> {
        self.tail
    }

    /// Whether to cut before the pass that follows `passes` others. `waited`: the frame the game last waited for a fence in, + 1 (0: never).
    pub fn due(&self, passes: usize, frame: u64, waited: u64) -> bool {
        self.tail == Some(passes + 1) && self.not_now(frame, waited).is_none()
    }

    /// What keeps this frame from being cut, but for where its passes are.
    fn not_now(&self, frame: u64, waited: u64) -> Option<Uncut> {
        if waited == 0 || frame >= waited + WAITED {
            Some(Uncut::NoWait)
        } else if self.tail.is_none() {
            Some(Uncut::NoTail)
        } else if frame < self.until {
            Some(Uncut::Paused)
        } else if self.same < SAME {
            Some(Uncut::Moved)
        } else {
            None
        }
    }

    /// Why a submission of `frame` was not cut, asked before it is observed.
    pub fn uncut(&self, frame: u64, waited: u64) -> Uncut {
        self.not_now(frame, waited).unwrap_or(Uncut::Missed)
    }

    /// The fence of a submission that was cut had to wait for all of it. `spoiled`: the pass that spoiled its tail, when one
    /// did. The second time in a row it is the same one, the tail is taken to begin after it for a while.
    pub fn failed(&mut self, frame: u64, spoiled: Option<usize>) {
        let least = if spoiled == self.spoiled {
            spoiled.map_or(0, |pass| pass + 1)
        } else {
            0
        };
        self.spoiled = spoiled;
        self.failed_in = frame;
        if least > self.least || least != 0 && frame >= self.least_until {
            (self.least, self.least_until) = (least, frame + PAUSE_MOST);
            self.pause = 0;
        }
        self.pause = (self.pause * 2).clamp(PAUSE, PAUSE_MOST);
        self.until = frame + self.pause;
    }

    /// The same for a reason that the submission's end takes away: only a short pause.
    pub fn rest(&mut self, frame: u64) {
        self.until = frame + PAUSE;
    }

    /// The game went on at the cut of `frame`, which is known some frames later.
    pub fn paid_off(&mut self, frame: u64) {
        if frame > self.failed_in {
            self.pause = 0;
            self.spoiled = None;
        }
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

    pub fn may(&self) -> bool {
        self.0 == Stage::Held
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

/// Lists of reports kept: a game may give its frames different ones in turn.
const LISTS: usize = 8;

/// How long before a submission's last report each of its reports came, from the last time it was measured, in ns.
#[derive(Clone, Debug, Default)]
pub struct Times {
    /// By the types of the reports, the latest first.
    lists: Vec<(Vec<u32>, Vec<u64>)>,
}

impl Times {
    pub fn known(&self, types: &[u32]) -> bool {
        types.is_empty() || self.lists.iter().any(|(t, _)| t == types)
    }

    /// The reports' GPU times in ticks of `tick_ns`, in order.
    pub fn learn(&mut self, types: &[u32], ticks: &[u64], tick_ns: f64) {
        let mut list = match self.lists.iter().position(|(t, _)| t == types) {
            Some(at) => self.lists.remove(at),
            None => (types.to_vec(), Vec::new()),
        };
        let last = ticks.iter().copied().max().unwrap_or(0);
        list.1.clear();
        let ns = ticks.iter().map(|t| ((last - t) as f64 * tick_ns) as u64);
        list.1.extend(ns);
        self.lists.insert(0, list);
        self.lists.truncate(LISTS);
    }

    pub fn before_last(&self, types: &[u32]) -> &[u64] {
        let list = self.lists.iter().find(|(t, _)| t == types);
        list.map_or(&[], |(_, before)| before)
    }

    /// The times to write for the reports of these `types` at a cut, in ns: as if the last one came at `now`. `head`: the ticks of the first
    /// reports, which the GPU has done already (0 = not known). None is earlier than the one before it, the first not
    /// earlier than `floor`, and none is later than `now`.
    ///
    /// Err when `floor`, what the game has read last, leaves the reports less than 95 % of the time they span: the game would
    /// take its frame for a cheaper one. Then as many ns have to pass first.
    pub fn predict(
        &self,
        types: &[u32],
        head: &[u64],
        tick_ns: f64,
        floor: u64,
        now: u64,
    ) -> Result<Vec<u64>, u64> {
        let before_last = self.before_last(types);
        // the last report that is done, which the others that are done are measured from
        let done = head.iter().rposition(|t| *t != 0);
        let floor = floor.min(now);
        let mut least = floor;
        let mut span = None;
        let mut times = Vec::with_capacity(before_last.len());
        for (i, before) in before_last.iter().enumerate() {
            let back = match (done, head.get(i)) {
                (Some(d), Some(t)) if *t != 0 => {
                    let measured = head[d].saturating_sub(*t) as f64 * tick_ns;
                    before_last[d].saturating_add(measured as u64)
                }
                _ => *before,
            };
            span.get_or_insert(back);
            least = now.saturating_sub(back).max(least);
            times.push(least);
        }
        let span = span.unwrap_or(0);
        match floor.saturating_add(span - span / 20).checked_sub(now) {
            None | Some(0) => Ok(times),
            Some(left) => Err(left),
        }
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
        for why in [REPORT, GATE, VIRTUAL, SHADOW, TIMELINE, HOOK, MESH, GL] {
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
            GL,
            SPAN,
            PASSES,
            FAILED,
            COSTLY,
        ];
        assert_eq!(all.len(), WHY.len());
        for (i, bit) in all.iter().enumerate() {
            assert_eq!(*bit, 1 << i, "{}", WHY[i]);
        }
    }

    fn first(s: &Steps) -> Option<usize> {
        s.tail(None).map(|(pass, _)| pass)
    }

    #[test]
    fn the_tail_begins_after_the_last_blocked_pass() {
        let mut s = Steps::default();
        assert_eq!(first(&s), None, "no pass");
        s.block(WRITE);
        s.pass();
        assert_eq!(first(&s), Some(1), "what comes before the first pass");
        s.block(WRITE);
        assert_eq!(first(&s), None);
        s.pass();
        s.pass();
        assert_eq!(first(&s), Some(2));
        s.read(BUDGET_BYTES, None);
        assert_eq!(s.tail(None), Some((2, BUDGET_BYTES)), "all of the budget");
        s.pass();
        s.read(1, None);
        assert_eq!(first(&s), Some(4), "one byte more");
        // the same range again: the last pass that reads it is the one that counts
        s.pass();
        s.read(BUDGET_BYTES, Some(3));
        assert_eq!(first(&s), Some(5));
        s.clear();
        assert_eq!((s.passes(), first(&s)), (0, None));
        s.pass();
        assert_eq!(first(&s), Some(1), "nothing left of the one before");
    }

    #[test]
    fn a_submission_of_too_many_passes_has_no_tail() {
        let mut s = Steps::default();
        for _ in 0..STEPS {
            s.pass();
            s.read(1, None);
            s.block(WRITE);
        }
        assert_eq!(first(&s), None);
        s.clear();
        s.pass();
        assert_eq!(first(&s), Some(1));
    }

    #[test]
    fn a_cut_needs_the_same_tail_a_wait_and_no_pause() {
        let mut p = Plan::default();
        p.observe(Some(5), 20, 1);
        p.observe(Some(5), 20, 1);
        assert!(!p.due(4, 10, 11));
        p.observe(Some(5), 20, 1);
        assert!(p.due(4, 10, 11));
        assert!(!p.due(3, 10, 11) && !p.due(5, 10, 11), "another pass");
        assert!(!p.due(4, 10, 0), "the game never waited");
        assert!(!p.due(4, 700, 11), "nor lately");
        p.failed(10, None);
        assert!(!p.due(4, 17, 11) && p.due(4, 18, 11));
        p.failed(20, None);
        assert!(!p.due(4, 35, 11) && p.due(4, 36, 11), "twice as long");
        for _ in 0..20 {
            p.failed(100, None);
        }
        assert!(!p.due(4, 1123, 1000) && p.due(4, 1124, 1000), "the most");
        p.paid_off(100);
        p.failed(2000, None);
        assert!(!p.due(4, 3023, 2999), "a release of before the failure");
        p.paid_off(2001);
        p.failed(4000, None);
        assert!(p.due(4, 4008, 4000));
        p.observe(Some(6), 20, 1);
        assert!(!p.due(5, 3000, 3000), "seen once");
        for _ in 0..5 {
            p.observe(None, 20, 1);
        }
        assert!((0..9).all(|n| !p.due(n, 3000, 3000)));
    }

    #[test]
    fn a_pass_that_spoils_two_cuts_moves_the_next_one_behind_it() {
        let mut p = Plan::default();
        let see = |p: &mut Plan, from: u64, to: u64| {
            (from..to).for_each(|n| p.observe(Some(5), 20, n));
        };
        see(&mut p, 1, 4);
        assert!(p.due(4, 4, 4));
        p.failed(4, Some(7));
        see(&mut p, 4, 12);
        assert!(
            !p.due(4, 11, 11) && p.due(4, 12, 11),
            "it may have been one odd frame"
        );
        p.failed(12, Some(7));
        see(&mut p, 12, 20);
        assert!(!p.due(4, 20, 20) && p.due(7, 20, 20), "behind it, soon");
        // spoiled there too, each time: nothing to learn, so longer and longer pauses
        p.failed(20, None);
        assert!(!p.due(7, 35, 35) && p.due(7, 36, 35));
        p.failed(36, None);
        assert!(!p.due(7, 67, 67) && p.due(7, 68, 67));
        // the last pass spoils it: no tail is left
        p.failed(70, Some(20));
        p.failed(71, Some(20));
        see(&mut p, 72, 73);
        assert_eq!(p.uncut(73, 73), Uncut::NoTail);
        // and it is tried anew after a while
        see(&mut p, 2000, 2003);
        assert!(p.due(4, 2003, 2003));
    }

    #[test]
    fn a_submission_that_is_not_cut_has_a_reason() {
        let mut p = Plan::default();
        assert_eq!(p.uncut(1, 0), Uncut::NoWait);
        assert_eq!(p.uncut(1, 1), Uncut::NoTail);
        p.observe(Some(3), 9, 1);
        assert_eq!(p.uncut(2, 1), Uncut::Moved);
        p.observe(Some(3), 9, 2);
        p.observe(Some(3), 9, 3);
        assert_eq!(p.uncut(4, 1), Uncut::Missed);
        p.failed(4, None);
        assert_eq!(p.uncut(5, 1), Uncut::Paused);
        assert_eq!(p.uncut(700, 1), Uncut::NoWait);
        assert_eq!(UNCUT.len(), Uncut::Missed as usize + 1);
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
        assert_eq!(t.before_last(&[0, 16, 0, 0]), [9000, 7000, 2000, 0]);
        // two reports are done, 150 ticks apart this time
        let now = 50_000;
        let times = |head: &[u64], floor| t.predict(&[0, 16, 0, 0], head, 10.0, floor, now);
        let some = |times: [u64; 4]| Ok(times.to_vec());
        assert_eq!(
            times(&[1000, 1150], 0),
            some([41_500, 43_000, 48_000, 50_000])
        );
        assert_eq!(times(&[], 0), some([41_000, 43_000, 48_000, 50_000]));
        assert_eq!(
            times(&[1000, 0], 0),
            some([41_000, 43_000, 48_000, 50_000]),
            "one that is not known"
        );
        assert_eq!(
            times(&[], 41_450),
            some([41_450, 43_000, 48_000, 50_000]),
            "not before what the game has read"
        );
        assert_eq!(
            times(&[], 41_457),
            Err(7),
            "the frame would look 5 % cheaper"
        );
        assert_eq!(times(&[], 60_000), Err(8550), "all of it");
        t.learn(&[0], &[700], 10.0);
        assert_eq!(
            t.predict(&[0], &[], 10.0, 60_000, now),
            Ok(vec![now]),
            "one spans nothing"
        );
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
        let (mut floor, mut now, mut kept) = (0, 1, 0);
        for _ in 0..5000 {
            let n = next(24) as usize;
            let types: Vec<u32> = (0..n).map(|_| next(2) as u32 * 16).collect();
            let ticks: Vec<u64> = (0..n).map(|_| next(1 << 40)).collect();
            t.learn(&types, &ticks, next(100) as f64 / 7.0);
            let head: Vec<u64> = (0..next(n as u64 + 1)).map(|_| next(1 << 40)).collect();
            now += next(20_000_000);
            let tick_ns = next(100) as f64 / 7.0;
            let times = match t.predict(&types, &head, tick_ns, floor, now) {
                Ok(times) => times,
                Err(left) => {
                    kept += 1;
                    assert!(
                        t.predict(&types, &head, tick_ns, floor, now + left - 1)
                            .is_err()
                    );
                    now += left;
                    t.predict(&types, &head, tick_ns, floor, now).unwrap()
                }
            };
            assert_eq!(times.len(), n);
            for time in times {
                assert!(floor <= time && time <= now, "{floor} {time} {now}");
                floor = time;
            }
        }
        assert!((1..4999).contains(&kept), "both happen: {kept}");
    }

    #[test]
    fn a_game_the_gpu_limits_goes_on_a_little_earlier_each_frame() {
        // 17 ms on the GPU without a break, the last 5.5 of them the tail
        let (frame, tail) = (17_000_000, 5_500_000);
        let mut t = Times::default();
        t.learn(&[0, 0], &[0, frame], 1.0);
        let mut last = frame;
        let mut early = Vec::new();
        for end in (2..10).map(|n| n * frame) {
            let mut now = end - tail;
            if let Err(left) = t.predict(&[0, 0], &[], 1.0, last, now) {
                now += left;
            }
            let times = t.predict(&[0, 0], &[], 1.0, last, now).unwrap();
            assert!(times[0] >= last && times[1] == now && now <= end);
            assert!(times[1] - times[0] >= frame / 100 * 95);
            last = now;
            early.push((end - now) / 10_000);
        }
        assert_eq!(early, [85, 170, 255, 340, 425, 510, 550, 550]);
    }

    #[test]
    fn updates_that_a_tail_would_hold_cost_it_nothing() {
        let mut s = Steps::default();
        let big = BUDGET_BYTES + 1;
        (0..3).for_each(|_| s.pass());
        s.read(big, None);
        // updated after pass 3, read by 4 and 5
        s.pass();
        s.read_updated(big, 3);
        s.pass();
        s.read(big, Some(4));
        assert_eq!(
            s.tail(None),
            Some((4, 0)),
            "with pass 3 the content before the update"
        );
        // updated again after pass 5
        s.pass();
        s.read_updated(big, 5);
        s.read(96, None);
        assert_eq!(
            s.tail(None),
            Some((4, 96)),
            "though one from 5 on is over the budget"
        );
        // what follows the update without a pass between them reads it in place
        s.read_updated(big, 6);
        assert_eq!(s.tail(None), None);
    }

    #[test]
    fn what_stands_before_the_tail_is_named() {
        let mut s = Steps::default();
        assert_eq!(s.before_tail(s.tail(None), false), (PASSES, 0));
        s.pass();
        s.read(96, None);
        assert_eq!(
            s.before_tail(s.tail(None), false),
            (0, 0),
            "all of it is the tail"
        );
        s.block(EVENT);
        s.block(WRITE);
        assert_eq!(
            s.before_tail(s.tail(None), false),
            (EVENT | WRITE, 0),
            "no tail"
        );
        s.pass();
        s.read(BUDGET_BYTES, None);
        s.pass();
        s.read(96, None);
        assert_eq!(s.tail(None), Some((3, 96)));
        assert_eq!(
            s.before_tail(s.tail(None), false),
            (BUDGET, BUDGET_BYTES + 96)
        );
        s.clear();
        (0..3).for_each(|_| s.pass());
        s.block(INDIRECT);
        s.pass();
        assert_eq!(
            (s.tail(None), s.before_tail(s.tail(None), false)),
            (Some((4, 0)), (INDIRECT, 0))
        );
        (0..STEPS).for_each(|_| s.pass());
        assert_eq!(s.before_tail(s.tail(None), false), (PASSES, 0));
    }

    #[test]
    fn a_tail_begins_where_its_copies_win_the_most() {
        let mut s = Steps::default();
        let kb = |n: u64| n << 10;
        s.pass();
        s.block(WRITE);
        for bytes in [700, 372, 96, 0, 13] {
            s.pass();
            s.read(kb(bytes), None);
        }
        assert_eq!(s.tail(None), Some((5, kb(13))));
        assert_eq!(s.before_tail(s.tail(None), false), (BUDGET, kb(109)));
        assert!(s.has_choice());
        let us = |after: [u64; 7]| after.map(|us| us * 1000);
        fn by(after: &[u64]) -> Option<Worth<'_>> {
            Some(Worth {
                after,
                price: PRICE,
            })
        }
        // pass 4 wins 800 us for 96 KB, pass 3 only 300 us for 372
        let after = us([9000, 9000, 6000, 3300, 3000, 2200, 100]);
        assert_eq!(s.tail(by(&after)), Some((4, kb(109))));
        assert_eq!(s.before_tail(s.tail(by(&after)), true), (COSTLY, kb(481)));
        // pass 3 is worth it, and pass 2 is over the limit
        let after = us([9000, 9000, 6000, 4000, 3000, 2200, 100]);
        assert_eq!(s.tail(by(&after)), Some((3, kb(481))));
        assert_eq!(s.before_tail(s.tail(by(&after)), true), (BUDGET, kb(1181)));
        // pass 4 alone is not worth its copies, the two together are
        let after = us([9000, 9000, 6000, 2800, 2250, 2200, 100]);
        assert_eq!(s.tail(by(&after)), Some((3, kb(481))));
        // neither is
        let after = us([9000, 9000, 6000, 2300, 2250, 2200, 100]);
        assert_eq!(s.tail(by(&after)), Some((5, kb(13))));
        // copies that take ten times as long have to win ten times as much
        let after = us([9000, 9000, 6000, 4000, 3000, 2200, 100]);
        let slow = Some(Worth {
            after: &after,
            price: 10 * PRICE,
        });
        assert_eq!(s.tail(slow), Some((5, kb(13))));
        // a tail held where it was
        assert_eq!((s.from(3), s.from(4)), (Some(kb(481)), Some(kb(109))));
        assert_eq!((s.from(1), s.from(2)), (None, None), "blocked, too much");
        assert_eq!((s.from(0), s.from(7)), (None, None), "no such pass");
        s.clear();
        s.pass();
        s.read(kb(13), None);
        assert!(!s.has_choice());
    }

    #[test]
    fn a_win_of_five_times_the_copies_is_not_in_doubt() {
        // Mario vs. Donkey Kong on a Mali-G57: 29.4 KB from pass 9 on, 97 more for passes 5 to 8, which take 1.1 ms (the releases
        // came 1.0 ms earlier). Four times the copies' time was 0.86 to 1.04 ms, and the tail went back and forth.
        let kb = |n: f64| (n * 1024.0) as u64;
        let mut s = Steps::default();
        for pass in 1..=9 {
            s.pass();
            match pass {
                4 => s.read(kb(4722.0), None),
                8 => s.read(kb(97.0), None),
                9 => s.read(kb(29.4), None),
                _ => {}
            }
        }
        for (copied, us) in [(29.4, 74), (125.6, 278)] {
            let price = price(kb(1000.0 * copied), us * 1_000_000);
            for (win, first) in [(1100, 5), (700, 5), (300, 9)] {
                let mut after = [0; 10];
                (1..=9).for_each(|pass| after[pass] = 3_600_000);
                (1..=5).for_each(|pass| after[pass] += win * 1000);
                let after = &after[..];
                let tail = s.tail(Some(Worth { after, price })).unwrap();
                assert_eq!(tail.0, first, "{win} us, {copied} KB");
            }
        }
    }

    #[test]
    fn a_copys_price_is_twice_what_it_takes() {
        assert_eq!(price(SAMPLE - 1, 1 << 40), PRICE, "too few to tell");
        // 2 GB/s, and 200 MB/s from memory that is not cached
        assert_eq!(price(4 << 20, 2 << 20), PRICE);
        assert_eq!(price(1_000_000, 5_000_000), 10 * 1024);
    }

    #[test]
    fn a_game_may_take_turns_with_its_reports() {
        let mut t = Times::default();
        t.learn(&[0, 0], &[100, 300], 1.0);
        t.learn(&[0, 0, 0], &[100, 200, 300], 1.0);
        assert!(t.known(&[0, 0]) && t.known(&[0, 0, 0]));
        t.learn(&[0, 0], &[100, 400], 1.0);
        assert_eq!(t.before_last(&[0, 0]), [300, 0]);
        assert_eq!(t.before_last(&[0, 0, 0]), [200, 100, 0]);
        assert_eq!(t.predict(&[0, 0], &[], 1.0, 0, 1000), Ok(vec![700, 1000]));
        for n in 4..4 + LISTS {
            t.learn(&vec![0; n], &vec![1; n], 1.0);
        }
        assert!(!t.known(&[0, 0]), "the oldest goes");
        let mut p = Plan::default();
        (1..4).for_each(|n| p.observe(Some(2), 9, n));
        (0..9).for_each(|n| p.rest(100 * n));
        assert!(!p.due(1, 807, 807) && p.due(1, 808, 808), "no longer pause");
    }
}
