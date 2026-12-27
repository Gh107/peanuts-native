// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on the C implementation in engine/host/hle_fontll.c.
//! Which thread has a font engine (`hle_fontll.c`; `peanuts-docs/reference/threads.md`, "Two threads of one core in a font
//! engine"). The SDK's engines take no lock: the game keeps one per core, and on Horizon two threads of one core never run at
//! once. So here a call never runs beside another into the same engine, and between two threads pinned to one core the engine
//! stays with the one that used it last until that one blocks, unless the other has the higher priority.
//!
//! The C side keeps the lock around every call here, the waits, the threads' cores and priorities, and the log.

/// How many engines there can be at once.
pub const PN_FONT_ENGINES: usize = 64;

/// An engine that is in use.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnFontEngine {
    /// Its address, 0 for a free place.
    pub engine: u64,
    /// The thread that has it, 0 for none.
    pub owner: u64,
    /// The owner's calls that are in it: an engine call can come back into it.
    pub inside: u32,
    /// The threads that wait for it.
    pub waiters: u32,
}

/// Every engine, in the C side's memory and under its lock. All zero at the start.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnFontEngines {
    pub engines: [PnFontEngine; PN_FONT_ENGINES],
    /// The places used so far.
    pub n: u32,
    /// Waits, and engines taken over between two of their owner's calls.
    pub waits: u32,
    pub takes: u32,
}

/// What a thread that asks for an engine does.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnFontStep {
    /// It has the engine: it was free, or its own.
    Enter,
    /// It has the engine, taken from the owner between two of that one's calls.
    Take,
    /// It waits for a call in progress, then asks again.
    WaitCall,
    /// It waits until the owner blocks, then asks again.
    WaitOwner,
}

/// The answer to a thread that asks for an engine.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnFontAnswer {
    pub step: PnFontStep,
    /// How many waits or take-overs there were with this one, when the log is to name it (the first and each power of two); else 0.
    pub say: u32,
    /// The owner it waits for or took the engine from.
    pub owner: u64,
}

/// What a thread that blocks gave back.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnFontRelease {
    /// It keeps an engine: it is inside a call.
    pub held: bool,
    /// A thread waits for one that is free now.
    pub wake: bool,
}

fn say(count: &mut u32) -> u32 {
    *count = count.wrapping_add(1);
    if count.is_power_of_two() { *count } else { 0 }
}

impl PnFontEngines {
    fn used(&mut self) -> &mut [PnFontEngine] {
        let n = (self.n as usize).min(PN_FONT_ENGINES);
        &mut self.engines[..n]
    }

    /// The place of `engine`, a new one when it has none; `None` when all are taken.
    pub fn place(&mut self, engine: u64) -> Option<usize> {
        let used = self.used();
        if let Some(at) = used.iter().position(|e| e.engine == engine) {
            return Some(at);
        }
        let at = match used.iter().position(|e| e.engine == 0) {
            Some(at) => at,
            None if used.len() < PN_FONT_ENGINES => {
                self.n += 1;
                self.n as usize - 1
            }
            None => return None,
        };
        self.engines[at] = PnFontEngine {
            engine,
            ..Default::default()
        };
        Some(at)
    }

    /// Thread `me` asks for the engine at `at`. `keeps`: whether Horizon's core would leave it to the owner until that one
    /// blocks; asked only between two of the owner's calls.
    pub fn ask(&mut self, at: usize, me: u64, keeps: impl FnOnce(u64) -> bool) -> PnFontAnswer {
        let e = &mut self.engines[at];
        let owner = e.owner;
        let step = if owner == 0 || owner == me {
            PnFontStep::Enter
        } else if e.inside > 0 {
            PnFontStep::WaitCall
        } else if keeps(owner) {
            PnFontStep::WaitOwner
        } else {
            PnFontStep::Take
        };
        if matches!(step, PnFontStep::Enter | PnFontStep::Take) {
            e.owner = me;
            e.inside += 1;
        }
        let say = match step {
            PnFontStep::Enter => 0,
            PnFontStep::Take => say(&mut self.takes),
            PnFontStep::WaitCall | PnFontStep::WaitOwner => say(&mut self.waits),
        };
        PnFontAnswer { step, say, owner }
    }

    /// Thread `me` blocks: the engines it has and is not inside go back.
    pub fn release(&mut self, me: u64) -> PnFontRelease {
        let mut r = PnFontRelease::default();
        let of_me = |e: &&mut PnFontEngine| e.engine != 0 && e.owner == me;
        for e in self.used().iter_mut().filter(of_me) {
            if e.inside > 0 {
                r.held = true;
            } else {
                e.owner = 0;
                r.wake |= e.waiters > 0;
            }
        }
        r
    }

    /// The owner's call into the engine at `at` ends, `finalized`: the engine's own end, which frees its place when nobody
    /// waits. Whether to wake those who wait.
    pub fn leave(&mut self, at: usize, finalized: bool) -> bool {
        let e = &mut self.engines[at];
        e.inside -= 1;
        if e.inside > 0 {
            return false;
        }
        if e.waiters == 0 && finalized {
            *e = PnFontEngine::default();
        }
        e.waiters > 0
    }
}

/// [`PnFontEngines::place`], -1 when all are taken.
///
/// # Safety
/// `s` must point to the engines, under the C side's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_font_place(s: *mut PnFontEngines, engine: u64) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { &mut *s }.place(engine).map_or(-1, |at| at as i32)
}

/// [`PnFontEngines::ask`]. After a `WaitCall` or `WaitOwner` the thread counts itself in with [`pn_sched_font_wait`].
///
/// # Safety
/// `s` must point to the engines, under the C side's lock, and `at` be a place of [`pn_sched_font_place`]; `keeps` must take a
/// thread's ID and not come back here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_font_ask(
    s: *mut PnFontEngines,
    at: i32,
    me: u64,
    keeps: unsafe extern "C" fn(u64) -> i32,
) -> PnFontAnswer {
    // SAFETY: the caller's contract.
    unsafe { (*s).ask(at as usize, me, |owner| keeps(owner) != 0) }
}

/// A thread starts (`on`) or ends its wait for the engine at `at`. The place is not freed while one waits.
///
/// # Safety
/// As [`pn_sched_font_ask`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_font_wait(s: *mut PnFontEngines, at: i32, on: bool) {
    // SAFETY: the caller's contract.
    let waiters = unsafe { &mut (*s).engines[at as usize].waiters };
    *waiters = if on { *waiters + 1 } else { *waiters - 1 };
}

/// [`PnFontEngines::release`].
///
/// # Safety
/// `s` must point to the engines, under the C side's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_font_release(s: *mut PnFontEngines, me: u64) -> PnFontRelease {
    // SAFETY: the caller's contract.
    unsafe { (*s).release(me) }
}

/// [`PnFontEngines::leave`].
///
/// # Safety
/// As [`pn_sched_font_ask`], by a thread that is inside the engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_font_leave(
    s: *mut PnFontEngines,
    at: i32,
    finalized: bool,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { (*s).leave(at as usize, finalized) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOW: u64 = 1;
    const HIGH: u64 = 2;

    fn none() -> PnFontEngines {
        PnFontEngines {
            engines: [PnFontEngine::default(); PN_FONT_ENGINES],
            n: 0,
            waits: 0,
            takes: 0,
        }
    }

    fn never(_: u64) -> bool {
        panic!("not asked while the engine is free, its own or in a call")
    }

    #[test]
    fn a_call_never_runs_beside_another() {
        let mut s = none();
        let at = s.place(0x1000).unwrap();
        assert_eq!(s.ask(at, LOW, never).step, PnFontStep::Enter);
        assert_eq!(s.ask(at, HIGH, never).step, PnFontStep::WaitCall);
        // the owner's own call from inside goes on
        assert_eq!(s.ask(at, LOW, never).step, PnFontStep::Enter);
        assert!(!s.leave(at, false));
        assert_eq!(s.ask(at, HIGH, never).step, PnFontStep::WaitCall);
        assert!(!s.leave(at, false));
        assert_eq!(s.ask(at, HIGH, |_| false).step, PnFontStep::Take);
    }

    #[test]
    fn an_engine_stays_with_its_owner_until_that_one_blocks() {
        let mut s = none();
        let at = s.place(0x1000).unwrap();
        s.ask(at, HIGH, never);
        s.leave(at, false);
        let answer = s.ask(at, LOW, |owner| owner == HIGH);
        assert_eq!((answer.step, answer.owner), (PnFontStep::WaitOwner, HIGH));
        s.engines[at].waiters += 1;
        let gone = s.release(HIGH);
        assert_eq!((gone.held, gone.wake), (false, true));
        assert_eq!(s.ask(at, LOW, never).step, PnFontStep::Enter);
    }

    #[test]
    fn a_thread_that_blocks_inside_a_call_keeps_its_engine() {
        let mut s = none();
        let (a, b) = (s.place(0x1000).unwrap(), s.place(0x2000).unwrap());
        s.ask(a, LOW, never);
        s.ask(b, LOW, never);
        s.leave(b, false);
        assert_eq!(
            s.release(LOW),
            PnFontRelease {
                held: true,
                wake: false
            }
        );
        assert_eq!((s.engines[a].owner, s.engines[b].owner), (LOW, 0));
    }

    #[test]
    fn the_end_of_an_engine_frees_its_place_when_nobody_waits() {
        let mut s = none();
        let at = s.place(0x1000).unwrap();
        s.ask(at, LOW, never);
        s.engines[at].waiters = 1;
        assert!(s.leave(at, true));
        assert_eq!(s.engines[at].engine, 0x1000);
        s.engines[at].waiters = 0;
        s.ask(at, LOW, never);
        assert!(!s.leave(at, true));
        assert_eq!(s.engines[at], PnFontEngine::default());
        assert_eq!(s.place(0x2000), Some(at));
    }

    #[test]
    fn there_is_no_place_for_one_engine_too_many() {
        let mut s = none();
        for engine in 1..=PN_FONT_ENGINES as u64 {
            assert_eq!(s.place(engine), Some(engine as usize - 1));
        }
        assert_eq!(s.place(1000), None);
        assert_eq!(s.place(3), Some(2));
    }

    #[test]
    fn the_first_wait_and_each_power_of_two_are_said() {
        let mut s = none();
        let at = s.place(0x1000).unwrap();
        s.ask(at, HIGH, never);
        let said: Vec<u32> = (0..9).map(|_| s.ask(at, LOW, never).say).collect();
        assert_eq!(said, [1, 2, 0, 4, 0, 0, 0, 8, 0]);
        s.leave(at, false);
        assert_eq!(s.ask(at, LOW, |_| false).say, 1);
    }
}
