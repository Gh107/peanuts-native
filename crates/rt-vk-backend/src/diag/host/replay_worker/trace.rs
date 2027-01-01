// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The GPU-wait trace: the last events of the queue scheduler and of the submissions, printed when a GPU hang is declared.
//! `DM_VK_QS_TRACE=n` (restart; 512 by default, 0 is off) keeps n of them.
//!
//! Mario Kart World 1.8.0 on Turnip V39 lost the device at random, 7 to 70 s into play, with GPU waits on (2026-11-10): each
//! time a compute submission of queue 6 cut at a wait and its producer on queue 1 were the work in flight, and the logs held no
//! more than that. So the trace has each submission as the worker takes it, each park, each wait that held at once and what
//! value it saw (a signal still queued on the replay, from which frame, or memory), each release and valve, each replayed event
//! signal and the value it leaves, each commit with its timeline signal, and what the completion thread and the CPU's waits do.

use super::super::{lock, red, say};
use super::{NAMES_OF_WHY, cfg, now};
use std::ffi::{c_int, c_void};
use std::sync::{Mutex, OnceLock};

/// What happened, `QT_*` of `vka.h`.
pub const SUBMISSION: c_int = 1;
pub const PARK: c_int = 2;
pub const PASS: c_int = 3;
pub const RELEASE: c_int = 4;
pub const GATE: c_int = 5;
pub const FORCE: c_int = 6;
pub const SIGNAL: c_int = 7;
pub const COMMIT: c_int = 8;
const PART: c_int = 9;
const LAND: c_int = 10;
pub const PRESENT: c_int = 11;
pub const CPU_WAIT: c_int = 12;
const SUBMIT_ERROR: c_int = 13;
const SLOT: c_int = 14;

/// The most events kept.
const MOST: u32 = 65536;

/// An event, whose numbers mean what its kind says ([`line`]).
#[derive(Clone, Copy, Default)]
pub struct Event {
    pub kind: c_int,
    pub queue: u64,
    pub fence: u64,
    pub x: u64,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
    /// An address, which is only printed.
    pub word: usize,
}

/// The last `most` events and when they were; `next` is where the next one goes once it is full.
struct Ring {
    events: Vec<(u64, Event)>,
    most: usize,
    next: usize,
}

fn ring() -> Option<&'static Mutex<Ring>> {
    static RING: OnceLock<Option<Mutex<Ring>>> = OnceLock::new();
    let made = || {
        let most = cfg().map_or(512, |c| c.dev.qs_trace).min(MOST) as usize;
        let mut events = Vec::new();
        (most > 0 && events.try_reserve_exact(most).is_ok()).then(|| {
            Mutex::new(Ring {
                events,
                most,
                next: 0,
            })
        })
    };
    RING.get_or_init(made).as_ref()
}

pub fn on() -> bool {
    ring().is_some()
}

pub fn note(event: Event) {
    let Some(ring) = ring() else { return };
    let at = now();
    let mut r = lock(ring);
    if r.events.len() < r.most {
        r.events.push((at, event));
    } else {
        let next = r.next;
        r.events[next] = (at, event);
        r.next = (next + 1) % r.most;
    }
}

/// For `vka_exec.c`, `vka_tex.c`.
#[unsafe(no_mangle)]
extern "C" fn vka_qtrace(
    kind: c_int,
    queue: u64,
    fence: u64,
    x: u64,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    word: *const c_void,
) {
    note(Event {
        kind,
        queue,
        fence,
        x,
        a,
        b,
        c,
        d,
        word: word.addr(),
    });
}

/// For `vka_exec.c`, when a hang is declared.
#[unsafe(no_mangle)]
extern "C" fn vka_qtrace_dump() {
    let Some(ring) = ring() else { return };
    let (events, now) = {
        let r = lock(ring);
        let (newer, older) = r.events.split_at(r.next);
        ([older, newer].concat(), now())
    };
    red!(
        "GPU hang: the last {} events of the GPU-wait trace (DM_VK_QS_TRACE), oldest first; times are before this line",
        events.len()
    );
    for (at, event) in &events {
        if let Some(said) = line(event) {
            say!(
                "qtrace -{:.2} ms: {said}",
                now.saturating_sub(*at) as f64 / 1e6
            );
        }
    }
}

/// A wait's mode.
pub fn sign(mode: u32) -> &'static str {
    if mode != 0 { ">=" } else { "==" }
}

fn line(e: &Event) -> Option<String> {
    let &Event {
        queue: q,
        fence: f,
        x,
        a,
        b,
        c,
        d,
        ..
    } = e;
    let word = format!("{:#x}", e.word);
    let does = if a != 0 { "ADD" } else { "WRITE" };
    Some(match e.kind {
        SUBMISSION => {
            let first = match a {
                1 => format!("; its first wait: event {word} {} {c}", sign(b)),
                2 => "; its first wait: a sync".into(),
                3 => " (a queue-level wait for a fence)".into(),
                _ => String::new(),
            };
            format!("queue {q} submission {f} (frame {x}) taken{first}")
        }
        PARK if e.word == 0 => format!("queue {q} submission {f} parked at a wait for fence {x}"),
        PARK => {
            let from = if x != 0 {
                "a signal queued by submission "
            } else {
                "memory"
            };
            format!(
                "queue {q} submission {f} parked {} at event {word} {} {b}: the replay sees {c} ({from}{x}), memory {d}",
                whole(a & 1 != 0),
                sign(a >> 1)
            )
        }
        PASS => {
            let from = [
                "?",
                "a signal queued this frame",
                "a signal queued in an earlier frame",
                "memory",
            ][(a & 3) as usize];
            format!(
                "queue {q} submission {f}: its wait on event {word} {} {b} held at once: {c} from {from} (submission {x}), memory {d}",
                sign(a >> 4)
            )
        }
        RELEASE => format!(
            "queue {q} submission {f} goes on after {:.2} ms (event {word} {} {b}: sees {c}, memory {d})",
            x as f64 / 1e3,
            sign(a)
        ),
        GATE => format!(
            "queue {q} submission {f} gated at event {word} {} {b} (memory {d})",
            sign(a)
        ),
        FORCE => format!(
            "every park released with its waits passed ({})",
            NAMES_OF_WHY.get(a as usize).unwrap_or(&"?")
        ),
        SIGNAL => format!(
            "queue {q} submission {f} replays a signal of event {word} ({does} {b}): the replay sees {c}"
        ),
        COMMIT => {
            let how = if a != 0 {
                "committed whole"
            } else {
                "cut: its part so far committed"
            };
            let signal = if x != 0 {
                "timeline signal "
            } else {
                "no timeline signal (its own fence) "
            };
            format!(
                "queue {q} submission {f} {how}: {signal}{x}; GPU done to {b}, {c} handed to the queue"
            )
        }
        PART => format!("submission {f}: part {a} handed to the queue (a part split)"),
        LAND => format!("completion: event {word} {does} {b} written, now {c} (GPU done past {f})"),
        PRESENT => format!("present {x}"),
        CPU_WAIT if a != 0 => format!("a CPU thread blocks on fence {f}"),
        CPU_WAIT => "a CPU thread's fence wait ended".into(),
        SLOT => format!(
            "pool table slot {b} of binding {a} now holds view {word} instead of {x:#x} (written at {})",
            if q == 1 {
                "a binding"
            } else {
                "a submission's start"
            }
        ),
        SUBMIT_ERROR => format!("submission {f}: a submit returned {}", a as i32),
        _ => return None,
    })
}

/// Whether a submission parked before any of it was replayed.
pub fn whole(whole: bool) -> &'static str {
    if whole { "whole" } else { "after a cut" }
}
