// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether the driver is quicker with whole pipelines than with their parts ([`super::parts`]). RADV on an Xclipse 950
//! took 1.2 to 25.3 s for each of 103 vertex shaders of Breath of the Wild as a pre-rasterization part, 436 s in all, and
//! 10 to 68 ms for the same shaders in a whole pipeline. Meanwhile 359,814 draws were skipped, one pipeline for 193 s.
//!
//! It is measured. After a pre-rasterization part that took [`LONG`], the optimized whole pipeline of the same shader,
//! which is due anyway, is made next. If that took less than a quarter of it, a pipeline whose parts are not there is made
//! whole from then on. If not, the next long part asks again, [`ASKS`] times in all. Only time in the driver counts, not a
//! wait for its turn. What is in the caches is still linked: that takes no time, and the preparing step's parts, made for
//! the usual state, are quick on that driver too.
//!
//! What was found, and held for some pipelines more, is kept beside the pipeline cache (`<cache>.way`) for this driver
//! build. Whole pipelines that take as long after all take it back. `DM_VK_GPL_GIVEUP=0`: parts whatever they take.

use super::cache;
use super::driver::log;
use super::make::Host;
use rt_pso::cache_files::write_whole;
use rt_pso::heavy::pn_heavy_forget;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::*};

/// A part that takes this long, in ns, is worth the question.
const LONG: u64 = 1_000_000_000;
/// As many shaders are asked about, if none is quicker whole.
const ASKS: u32 = 3;
/// With as many long whole pipelines more than quick ones in between it was wrong.
const WRONG: u32 = 3;
/// After as many quick ones it is kept for later runs.
const SURE: u32 = 4;

const UNKNOWN: u8 = 0;
/// A whole pipeline of the shader is awaited.
const ASKED: u8 = 1;
const PARTS: u8 = 2;
const WHOLE: u8 = 3;

/// What is known of the driver.
struct Way {
    is: AtomicU8,
    shader: AtomicU64,
    part_ns: AtomicU64,
    /// Shaders that were as long whole.
    no: AtomicU32,
    long: AtomicU32,
    quick: AtomicU32,
}

/// What a step of [`Way`] came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Now {
    Same,
    Parts,
    Whole,
    /// It held: to be kept.
    Sure,
}

impl Way {
    const fn new() -> Self {
        Self {
            is: AtomicU8::new(UNKNOWN),
            shader: AtomicU64::new(0),
            part_ns: AtomicU64::new(0),
            no: AtomicU32::new(0),
            long: AtomicU32::new(0),
            quick: AtomicU32::new(0),
        }
    }

    /// The pre-rasterization part of `shader` took `ns`.
    fn part(&self, shader: u64, ns: u64) {
        let asks = || {
            let from = self.is.compare_exchange(UNKNOWN, ASKED, SeqCst, SeqCst);
            from.is_ok()
        };
        if ns >= LONG && shader != 0 && asks() {
            self.part_ns.store(ns, SeqCst);
            self.shader.store(shader, SeqCst);
        }
    }

    fn asks(&self, shader: u64) -> bool {
        shader != 0 && self.is.load(SeqCst) == ASKED && self.shader.load(SeqCst) == shader
    }

    /// The whole pipeline that was asked for was made in `ns`, None: it was not.
    fn answer(&self, ns: Option<u64>) -> Now {
        let (now, is) = match ns {
            Some(ns) if ns < self.part_ns.load(SeqCst) / 4 => (Now::Whole, WHOLE),
            Some(_) if self.no.fetch_add(1, SeqCst) + 1 >= ASKS => (Now::Parts, PARTS),
            _ => (Now::Same, UNKNOWN),
        };
        self.shader.store(0, SeqCst);
        self.is.store(is, SeqCst);
        now
    }

    /// A whole pipeline was made in place of its parts.
    fn whole(&self, ns: u64) -> Now {
        if self.is.load(SeqCst) != WHOLE {
            return Now::Same;
        }
        if ns < LONG {
            let n = self.long.load(SeqCst);
            // (another thread's answer meanwhile counts just as well)
            _ = self
                .long
                .compare_exchange(n, n.saturating_sub(1), SeqCst, SeqCst);
            let sure = self.quick.fetch_add(1, SeqCst) + 1 == SURE;
            return if sure { Now::Sure } else { Now::Same };
        }
        if self.long.fetch_add(1, SeqCst) + 1 != WRONG {
            return Now::Same;
        }
        self.is.store(PARTS, SeqCst);
        Now::Parts
    }
}

static WAY: Way = Way::new();

fn on(host: &Host) -> bool {
    host.defaults().is_some_and(|d| d.parts_timed)
        && host.live().is_none_or(|l| l.gpl_giveup.load(Relaxed) > 0)
}

/// `<pipeline cache>.way`, None: no cache is kept.
fn file() -> Option<String> {
    let cache = cache::path();
    (!cache.is_empty()).then(|| format!("{cache}.way"))
}

/// The file's word, for this driver build alone.
fn word(way: &str) -> Vec<u8> {
    let driver: String = cache::uuid().iter().map(|b| format!("{b:02x}")).collect();
    format!("{driver} {way}\n").into_bytes()
}

fn keep(way: &str) {
    if let Some(path) = file() {
        _ = write_whole(&path, &word(way));
    }
}

/// Reads what an earlier run found.
pub fn recall(host: &Host) {
    let Some(kept) = file()
        .filter(|_| on(host))
        .and_then(|p| std::fs::read(p).ok())
    else {
        return;
    };
    if kept == word("whole") {
        log(
            "shader parts: this driver was quicker with whole pipelines in an earlier run: one whose parts are not there is made whole (DM_VK_GPL_GIVEUP=0: from parts)",
        );
        WAY.is.store(WHOLE, SeqCst);
    } else if kept == word("parts") {
        WAY.is.store(PARTS, SeqCst);
    }
}

/// Whether a pipeline whose parts are not there is made whole.
pub fn whole() -> bool {
    WAY.is.load(Relaxed) == WHOLE
}

/// The pre-rasterization part of `shader` was compiled in `ns`.
pub fn part_took(host: &Host, shader: u64, ns: u64) {
    if ns >= LONG && on(host) {
        WAY.part(shader, ns);
    }
}

/// Whether the whole pipeline of `shader` is the answer that is awaited: it goes before all others.
pub fn asks(shader: u64) -> bool {
    WAY.asks(shader)
}

/// The answer that is due for a shader, given when dropped.
pub struct Answer {
    shader: Option<u64>,
    /// The ns its whole pipeline took, None: there is none.
    pub took: Option<u64>,
}

impl Answer {
    /// `shader`: the one that is asked about, None: none is.
    pub fn new(shader: Option<u64>) -> Self {
        Self { shader, took: None }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(shader) = self.shader {
            answer(shader, self.took);
        }
    }
}

fn answer(shader: u64, ns: Option<u64>) {
    let (part, now) = (WAY.part_ns.load(SeqCst), WAY.answer(ns));
    let Some(ns) = ns else { return };
    let ms = |ns: u64| ns as f64 / 1e6;
    if now == Now::Whole {
        // (they were long as parts, and would be held for each other as whole ones)
        // SAFETY: the cache's own string.
        unsafe { pn_heavy_forget(cache::pn_vkb_cache_path()) };
    }
    log(&format!(
        "shader parts: the pre-rasterization part of shader {shader:016x} took {:.0} ms, its whole pipeline {:.0} ms: {}",
        ms(part),
        ms(ns),
        match now {
            Now::Whole =>
                "from here on a pipeline whose parts are not there is made whole (DM_VK_GPL_GIVEUP=0: from parts)",
            Now::Parts => "this driver keeps making parts",
            _ => "parts are made as before",
        }
    ));
    if now == Now::Parts {
        keep("parts");
    }
}

/// A whole pipeline took `ns` in place of its parts.
pub fn whole_took(ns: u64) {
    match WAY.whole(ns) {
        Now::Sure => keep("whole"),
        Now::Parts => {
            if let Some(path) = file() {
                _ = std::fs::remove_file(path);
            }
            log(&format!(
                "shader parts: {WRONG} whole pipelines took over a second each: made from parts again in this run"
            ));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    #[test]
    fn a_driver_that_is_slow_at_parts_makes_whole_pipelines() {
        let w = Way::new();
        w.part(7, S - 1);
        assert!(!w.asks(7), "not long");
        w.part(0, 9 * S);
        assert!(!w.asks(0), "no shader");
        // a part of 2.7 s, its whole pipeline 43 ms; another long part meanwhile changes nothing
        w.part(7, 27 * S / 10);
        w.part(8, 25 * S);
        assert!(w.asks(7) && !w.asks(8));
        assert_eq!(w.answer(Some(43_000_000)), Now::Whole);
        assert!(!w.asks(7));
        w.part(9, 5 * S);
        assert!(!w.asks(9), "it is known");
    }

    #[test]
    fn a_shader_that_is_long_either_way_changes_nothing() {
        let w = Way::new();
        for (shader, now) in [(7, Now::Same), (8, Now::Same), (9, Now::Parts)] {
            w.part(shader, 40 * S);
            assert!(w.asks(shader));
            assert_eq!(w.answer(Some(38 * S)), now);
        }
        w.part(10, 40 * S);
        assert!(!w.asks(10));
        assert_eq!(
            w.whole(5 * S),
            Now::Same,
            "whole ones are not what it makes"
        );
    }

    #[test]
    fn a_pipeline_that_is_not_made_is_no_answer() {
        let w = Way::new();
        w.part(7, 2 * S);
        assert_eq!(w.answer(None), Now::Same);
        w.part(8, 2 * S);
        assert!(w.asks(8), "the next long part asks again");
    }

    #[test]
    fn whole_pipelines_that_take_as_long_take_it_back() {
        let w = Way::new();
        w.part(7, 4 * S);
        assert_eq!(w.answer(Some(S / 20)), Now::Whole);
        let quick = [w.whole(S / 20), w.whole(S / 20), w.whole(S / 20)];
        assert_eq!(quick, [Now::Same; 3]);
        assert_eq!(w.whole(S / 20), Now::Sure);
        // a long one now and then is that shader's own
        for _ in 0..9 {
            assert_eq!([w.whole(S), w.whole(S / 20)], [Now::Same; 2]);
        }
        assert_eq!([w.whole(2 * S), w.whole(2 * S)], [Now::Same; 2]);
        assert_eq!(w.whole(2 * S), Now::Parts);
        assert_eq!(w.whole(2 * S), Now::Same);
    }
}
