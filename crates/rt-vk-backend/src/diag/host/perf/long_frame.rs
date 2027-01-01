// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay adds to a `[longframe]` line (`rt-nvn` `frame_stats.rs`): [`gpb_frame_extra`] says what the frame waited for,
//! [`gpb_gpu_extra`] the GPU's span and the three busiest threads.
//!
//! The threads come from a sampler of its own (`dm-lfthreads`), which reads `/proc/self/task/<tid>/{schedstat,stat}` every
//! `DM_LONGFRAME_THREADS` ms (250, 0 off).

use super::super::super::cfmt::cut;
use super::super::replay::gpb_gpu_ms;
use super::*;
use crate::exec::times::pn_vkb_frame_gpu_span_ms;
use rt_gpu_hal::adaptive::{PnHalThreadSample, pn_hal_top3_busiest};
use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

unsafe extern "C" {
    // vka_enc.c, replay_pipelines.rs, vka_mem.c, vka_tex.c
    safe fn vka_enc_waits() -> u64;
    fn vka_pso_waits(save_ns: *mut u64, prewarm_ns: *mut u64);
    fn vka_pso_frame_waits(kept_ns: *mut u64, skipped_draws: *mut u64, fill_ns: *mut u64);
    fn vka_mem_waits(
        place_ns: *mut u64,
        place_bytes: *mut u64,
        placed: *mut u64,
        give_ns: *mut u64,
        replay_ns: *mut u64,
        others_ns: *mut u64,
    );
    fn vka_mem_pend_waits(ns: *mut u64, n: *mut u64);
    fn vka_tex_new_stats(n: *mut u64, ns: *mut u64);
}

const THREADS: usize = 192;
const READINGS: usize = 16;
const ASKED: usize = 16;

/// What each thread ran so far, at a time.
struct Reading {
    at: u64,
    threads: Vec<PnHalThreadSample>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Free,
    Asked,
    Answered,
}

/// A long frame's question: the busiest threads since a time.
struct Question {
    frame: u64,
    since: u64,
    state: State,
    answer: String,
}

struct Sampler {
    readings: VecDeque<Reading>,
    questions: [Question; ASKED],
}

static SAMPLER: Mutex<Sampler> = Mutex::new(Sampler {
    readings: VecDeque::new(),
    questions: [const {
        Question {
            frame: 0,
            since: 0,
            state: State::Free,
            answer: String::new(),
        }
    }; ASKED],
});
static ASK: Condvar = Condvar::new();

/// A thread's run time: `schedstat`'s nanoseconds, else `stat`'s ticks.
fn ran(tid: i32, ticks: u64) -> Option<u64> {
    let file = |name| {
        let read = start_of(&format!("/proc/self/task/{tid}/{name}"), 511)?;
        Some(read.to_string_lossy().into_owned())
    };
    let number = |s: Option<&str>| s?.parse::<u64>().ok();
    let exact = file("schedstat").and_then(|s| number(s.split_ascii_whitespace().next()));
    exact.or_else(|| {
        let stat = file("stat")?;
        // the fields after the name, which may hold anything: state, 10 numbers, user and system time
        let mut fields = stat.rsplit_once(')')?.1.split_ascii_whitespace().skip(11);
        let (user, system) = (number(fields.next())?, number(fields.next())?);
        Some((user + system) * (1_000_000_000 / ticks))
    })
}

fn read() -> Option<Reading> {
    let folder = std::fs::read_dir("/proc/self/task").ok()?;
    // SAFETY: a number of the system.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let ticks = if ticks > 0 { ticks as u64 } else { 100 };
    let at = monotonic();
    let tids = folder.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<i32>().ok());
    let sample = |tid| {
        Some(PnHalThreadSample {
            tid,
            ns: ran(tid, ticks)?,
        })
    };
    let threads: Vec<_> = tids.filter_map(sample).take(THREADS).collect();
    (!threads.is_empty()).then_some(Reading { at, threads })
}

/// "busiest threads over <ms>: '<name>' <ms>, …" between two readings.
fn busiest(base: &Reading, now: &Reading) -> String {
    let (mut tids, mut ns) = ([0; 3], [0; 3]);
    // SAFETY: two lists with their counts, and room for three.
    let n = unsafe {
        pn_hal_top3_busiest(
            base.threads.as_ptr(),
            base.threads.len(),
            now.threads.as_ptr(),
            now.threads.len(),
            tids.as_mut_ptr(),
            ns.as_mut_ptr(),
        )
    };
    let mut line = format!("busiest threads over {:.0} ms:", ms(now.at - base.at));
    for (k, (tid, ns)) in tids.into_iter().zip(ns).take(n).enumerate() {
        let name = start_of(&format!("/proc/self/task/{tid}/comm"), 31);
        let name = name.map_or("?".into(), |n| n.to_string_lossy().into_owned());
        let name = name.split('\n').next().unwrap_or_default();
        let comma = if k != 0 { "," } else { "" };
        let _ = write!(line, "{comma} '{name}' {:.0}", ms(ns));
    }
    cut(&mut line, 220);
    line
}

fn every_ms() -> u32 {
    static EVERY: OnceLock<u32> = OnceLock::new();
    *EVERY.get_or_init(|| config().map_or(250, |c| c.dev.longframe_threads_ms))
}

fn sample() {
    let mut next = 0;
    let mut s = lock(&SAMPLER);
    loop {
        let asked = s.questions.iter().position(|q| q.state == State::Asked);
        let now = monotonic();
        if asked.is_none() && now < next {
            // nothing asked and not yet time for a reading: wait for either
            let left = Duration::from_nanos(next - now);
            s = ASK
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let question = asked.map(|q| (q, s.questions[q].frame, s.questions[q].since));
        drop(s);
        let reading = read();
        s = lock(&SAMPLER);
        if let Some((q, frame, since)) = question {
            // the newest reading from before the frame
            let base = s.readings.iter().rev().find(|r| r.at <= since);
            let line = base
                .zip(reading.as_ref())
                .map(|(base, now)| busiest(base, now));
            let q = &mut s.questions[q];
            // (else a newer frame took the place meanwhile: asked again)
            if q.frame == frame && q.state == State::Asked {
                (q.answer, q.state) = (line.unwrap_or_default(), State::Answered);
            }
        }
        if let Some(reading) = reading {
            if s.readings.len() == READINGS {
                s.readings.pop_front();
            }
            s.readings.push_back(reading);
            next = monotonic() + u64::from(every_ms()) * 1_000_000;
        }
    }
}

/// Whether the sampler runs; started at the first call.
fn sampling() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let thread = std::thread::Builder::new().name("dm-lfthreads".into());
        every_ms() > 0 && thread.spawn(sample).is_ok()
    })
}

/// What the frames waited for so far, in nanoseconds or as counts.
#[derive(Clone, Copy, Default)]
struct Waited {
    at: u64,
    room: u64,
    recording: u64,
    recording_cpu: u64,
    encoder: u64,
    cache_save: u64,
    prewarm: u64,
    place: u64,
    place_bytes: u64,
    placed: u64,
    give_back: u64,
    table_replay: u64,
    table_others: u64,
    images: u64,
    images_ns: u64,
    kept: u64,
    skipped: u64,
    filled: u64,
    given: u64,
    given_ns: u64,
}

impl Waited {
    fn now() -> Self {
        let mut w = Waited {
            encoder: vka_enc_waits(),
            at: monotonic(),
            recording_cpu: vka_worker_sub_cpu(),
            ..Self::default()
        };
        // SAFETY: room for each.
        unsafe {
            vka_pso_frame_waits(&mut w.kept, &mut w.skipped, &mut w.filled);
            vka_mem_pend_waits(&mut w.given_ns, &mut w.given);
            vka_tex_new_stats(&mut w.images, &mut w.images_ns);
            vka_worker_waits(&mut w.room, &mut w.recording);
            vka_pso_waits(&mut w.cache_save, &mut w.prewarm);
            vka_mem_waits(
                &mut w.place,
                &mut w.place_bytes,
                &mut w.placed,
                &mut w.give_back,
                &mut w.table_replay,
                &mut w.table_others,
            );
        }
        w
    }

    fn line(&self, before: &Self) -> String {
        let (w, b) = (self, before);
        let d = |now: u64, before: u64| ms(now.wrapping_sub(before));
        let mut line = format!(
            "game waited for the replay worker {:.1}, replay recording {:.1} (its CPU {:.1}), replay waited for the encoder {:.1}, cache save {:.1}, waited for prewarm {:.1}; pool placement {:.1} ms ({} pools, {:.1} MB), give-back {:.1} ms, the pool table's lock waited for: replay {:.1}, others {:.1}; new images {}, {:.1} ms with their first content",
            d(w.room, b.room),
            d(w.recording, b.recording),
            d(w.recording_cpu, b.recording_cpu),
            d(w.encoder, b.encoder),
            d(w.cache_save, b.cache_save),
            d(w.prewarm, b.prewarm),
            d(w.place, b.place),
            w.placed.wrapping_sub(b.placed),
            w.place_bytes.wrapping_sub(b.place_bytes) as f64 / 1048576.0,
            d(w.give_back, b.give_back),
            d(w.table_replay, b.table_replay),
            d(w.table_others, b.table_others),
            w.images.wrapping_sub(b.images),
            d(w.images_ns, b.images_ns)
        );
        // the pipelines' share the replay recording holds
        let _ = write!(
            line,
            "; kept-result pipelines waited for {:.1} ms, pipeline states filled {:.1} ms, skipped draws {}",
            d(w.kept, b.kept),
            d(w.filled, b.filled),
            w.skipped.wrapping_sub(b.skipped)
        );
        if w.given != b.given {
            let (ns, n) = (d(w.given_ns, b.given_ns), w.given.wrapping_sub(b.given));
            let _ = write!(line, "; waited for give-backs {ns:.1} ms ({n})");
        }
        line
    }
}

/// What frame `f` waited for, into `out`; empty at the first frame.
///
/// # Safety
///
/// `out` has `n` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_frame_extra(f: u64, out: *mut c_char, n: usize) {
    static BEFORE: Mutex<Option<Waited>> = Mutex::new(None);
    let now = Waited::now();
    let sampling = sampling();
    let before = lock(&BEFORE).replace(now);
    let line = before.as_ref().map(|before| now.line(before));
    // SAFETY: the caller's.
    unsafe { put(out, n, &line.unwrap_or_default()) };
    if let Some(before) = before
        && n != 0
        && sampling
        && now.at - before.at >= 100_000_000
    {
        // a long frame: the sampler names its busiest threads, read back when the line is printed
        let mut s = lock(&SAMPLER);
        s.questions[(f % ASKED as u64) as usize] = Question {
            frame: f,
            since: before.at,
            state: State::Asked,
            answer: String::new(),
        };
        ASK.notify_one();
    }
}

/// The GPU's span of frame `f` and its busiest threads, into `out`.
///
/// # Safety
///
/// `out` has `n` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_gpu_extra(f: u64, out: *mut c_char, n: usize) {
    let (span, busy) = (pn_vkb_frame_gpu_span_ms(f), gpb_gpu_ms(f));
    let mut line = String::new();
    if span >= 0.0 && busy >= 0.0 {
        let waiting = if span > busy { span - busy } else { 0.0 };
        line = format!(" (busy; span {span:.1} ms, {waiting:.1} waiting for the recording)");
    }
    let s = lock(&SAMPLER);
    let q = &s.questions[(f % ASKED as u64) as usize];
    match q.state {
        State::Answered if q.frame == f && !q.answer.is_empty() => {
            let _ = write!(line, "; {}", q.answer);
        }
        State::Asked if q.frame == f => line += "; busiest threads: not read yet",
        _ => {}
    }
    drop(s);
    // SAFETY: the caller's.
    unsafe { put(out, n, &line) };
}
