// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a run leaves for the next one when the driver gave up the GPU (`VK_ERROR_DEVICE_LOST`, or a fence without progress).
//!
//! The device cannot be had back within the process: every object the game uses lives in it. So the loss is written to
//! `gpu-lost.txt` in the game's temporary folder, the host lets a save in progress end, and the launcher is asked to start
//! the game again ([`pn_vkb_lost_may_restart`]: once in ten minutes, a second loss tells the player instead). The starts
//! after it take a careful path ([`careful`]): a submission goes to the queue in smaller parts, so that no job is long and the
//! log names a smaller part if it happens again, and a shader's read past a buffer returns zero. A submission has a limited
//! number of parts, so they are as small as the largest one seen allows ([`lost_draws`]). A start that gets well past the
//! place counts as good; after enough of them the fast path is back, and a loss after that asks for twice as many.
//!
//! The file is for one GPU, driver and build of the app: with another it says nothing. `DM_VK_ADAPT=0` leaves it closed.

use rt_gpu_hal::defaults::PnBackendDefaults;
use rt_pso::compile_guard::{app_build, say};
use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HEAD: &str = "pn-gpu-lost 1";
/// Good starts on the careful path after the first loss, and at most.
const CAREFUL: u32 = 3;
const CAREFUL_MOST: u32 = 24;
/// Draws a part of a submission has on the careful path (`DM_VK_CHUNK`; 150 else), at least.
const CAREFUL_DRAWS: u32 = 50;
/// Parts the draws of a submission are spread over, of the 33 it can have: what is left when they are used up is one part.
const SPREAD: u32 = 28;
/// Frames a start has to get through to be a good one: twice as far as the one that lost the GPU, within these, and past it.
const GOOD: u64 = 3600;
const GOOD_MOST: u64 = 20_000;
const PAST: u64 = 600;
/// A stall seen within so many frames before the loss is the one that led to it.
const STALL_FRAMES: u64 = 10;
/// The game is started again by itself once in this time.
const RESTART: Duration = Duration::from_secs(600);

/// What the file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Lost {
    /// GPU, driver and build the rest is about.
    stamp: String,
    losses: u32,
    /// Good starts still to come on the careful path.
    careful: u32,
    /// The frame of the last loss.
    frame: u64,
    /// When the game was last started again by itself, in seconds since 1970.
    restarted: u64,
    /// The most draws a submission had.
    draws: u32,
    why: String,
    /// What the first part ran that was not seen finished.
    part: String,
}

impl Lost {
    fn parse(text: &str) -> Self {
        let mut l = Self::default();
        let mut lines = text.lines();
        if lines.next() != Some(HEAD) {
            return l;
        }
        for (key, v) in lines.filter_map(|line| line.split_once('=')) {
            match key {
                "stamp" => l.stamp = v.into(),
                "losses" => l.losses = v.parse().unwrap_or(0),
                "careful" => l.careful = v.parse().unwrap_or(0).min(CAREFUL_MOST),
                "frame" => l.frame = v.parse().unwrap_or(0),
                "restarted" => l.restarted = v.parse().unwrap_or(0),
                "draws" => l.draws = v.parse().unwrap_or(0),
                "why" => l.why = v.into(),
                "part" => l.part = v.into(),
                _ => {}
            }
        }
        l
    }

    fn render(&self) -> String {
        let line = |s: &str| s.replace(['\n', '\r'], " ");
        format!(
            "{HEAD}\nstamp={}\nlosses={}\ncareful={}\nframe={}\nrestarted={}\ndraws={}\nwhy={}\npart={}\n",
            line(&self.stamp),
            self.losses,
            self.careful,
            self.frame,
            self.restarted,
            self.draws,
            line(&self.why),
            line(&self.part)
        )
    }

    /// The GPU was lost in `frame`.
    fn add(&mut self, frame: u64, why: String) {
        self.losses = self.losses.saturating_add(1);
        let doubled = CAREFUL.saturating_mul(1 << (self.losses - 1).min(8));
        self.careful = doubled.min(CAREFUL_MOST);
        self.frame = frame;
        self.why = why;
        self.part = String::new();
    }

    /// From which frame on this start is a good one.
    fn good_at(&self) -> u64 {
        let twice = self.frame.saturating_mul(2).clamp(GOOD, GOOD_MOST);
        twice.max(self.frame.saturating_add(PAST))
    }

    fn may_restart(&self, now: u64) -> bool {
        now.abs_diff(self.restarted) >= RESTART.as_secs()
    }

    /// What the log of a start on the careful path says. Not in the words of a loss: those who read logs take the lines of
    /// one for the end of this run (`packer/log_rules.tsv`).
    fn told(&self) -> String {
        let part = match self.part.as_str() {
            "" => String::new(),
            p => format!(
                "; the first part not seen finished had {}",
                p.trim_start_matches(": ")
            ),
        };
        format!(
            "[vk] careful path: earlier runs lost the GPU {} time(s) with this driver, the last at frame {} ({}{part}): smaller parts and checked buffer reads; {} good start(s) until the fast path (DM_VK_ADAPT=0: always the fast one)",
            self.losses,
            self.frame,
            self.why.replace(" (the device is lost)", ""),
            self.careful
        )
    }
}

struct Open {
    path: PathBuf,
    lost: Lost,
    /// This run lost the GPU: it is no good one any more.
    over: bool,
}

impl Open {
    /// Whether it was written.
    fn save(&self) -> bool {
        // A rename replaces the file whole. The process ends soon after a loss, but the system goes on: no sync is needed.
        let tmp = self.path.with_extension("tmp");
        let done = std::fs::write(&tmp, self.lost.render())
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(e) = &done {
            say(&format!(
                "[RED] vk: {} not written ({e}): the next start does not know of the lost GPU",
                self.path.display()
            ));
        }
        done.is_ok()
    }
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);
/// The frame this start is a good one from; `u64::MAX`: nobody asks.
static GOOD_AT: AtomicU64 = AtomicU64::new(u64::MAX);
/// The most draws a submission had, this run or the one that lost the GPU.
static MOST: AtomicU32 = AtomicU32::new(0);
/// On the careful path: the replay's defaults, and what they are on the fast one.
static DEFAULTS: AtomicPtr<PnBackendDefaults> = AtomicPtr::new(std::ptr::null_mut());
static FAST: Mutex<Option<PnBackendDefaults>> = Mutex::new(None);
/// The last stall: its frame, and the part it was in.
static STALL: Mutex<(u64, String)> = Mutex::new((0, String::new()));

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn with<R>(f: impl FnOnce(&mut Open) -> R) -> Option<R> {
    held(&OPEN).as_mut().map(f)
}

/// The careful path, for what the player did not set, when a submission has up to `most` draws.
fn careful(fast: &PnBackendDefaults, most: u32) -> PnBackendDefaults {
    let part = most.div_ceil(SPREAD).max(CAREFUL_DRAWS);
    PnBackendDefaults {
        chunk_draws_default: fast.chunk_draws_default.min(part),
        chunk_pass_default: fast.chunk_pass_default.min(part),
        robust_buffer_access: true,
        ..*fast
    }
}

fn open(dir: &Path, stamp: String, defaults: *mut PnBackendDefaults) {
    GOOD_AT.store(u64::MAX, Relaxed);
    DEFAULTS.store(std::ptr::null_mut(), Relaxed);
    MOST.store(0, Relaxed);
    let path = dir.join("gpu-lost.txt");
    let mut lost = match std::fs::read_to_string(&path) {
        Ok(t) => Lost::parse(&t),
        Err(_) => Lost::default(), // (none, as a rule)
    };
    if lost.stamp != stamp {
        lost = Lost {
            stamp,
            restarted: lost.restarted,
            ..Lost::default()
        };
    }
    if lost.careful != 0 {
        // SAFETY: null or the replay's defaults, as documented at `pn_vkb_lost_open`; no thread reads them yet.
        if let Some(d) = unsafe { defaults.as_mut() } {
            *held(&FAST) = Some(*d);
            *d = careful(d, lost.draws);
            MOST.store(lost.draws, Relaxed);
            DEFAULTS.store(defaults, Relaxed);
        }
        GOOD_AT.store(lost.good_at(), Relaxed);
        say(&lost.told());
    }
    *held(&OPEN) = Some(Open {
        path,
        lost,
        over: false,
    });
}

/// Before the device is made: reads what the runs before left and sets this one's path in `defaults`.
/// `temp`: the game's temporary folder, or `home` without one; `on` = `DM_VK_ADAPT`; `tag`: the driver's name when it is
/// one of the player's.
///
/// # Safety
/// `temp`, `home` and `tag` are null or NUL-terminated; `ids` are three numbers (vendor, device, driver version);
/// `defaults` is null or the replay's defaults, which stay where they are.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_lost_open(
    temp: *const c_char,
    home: *const c_char,
    tag: *const c_char,
    ids: *const u32,
    defaults: *mut PnBackendDefaults,
    on: bool,
) {
    // SAFETY: as documented.
    let text = |p: *const c_char| {
        (!p.is_null())
            .then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
    };
    let Some(dir) = text(temp).or_else(|| text(home)).filter(|_| on) else {
        return;
    };
    // SAFETY: three numbers, as documented.
    let [vendor, device, version] = unsafe { *ids.cast::<[u32; 3]>() };
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let build = app_build(&maps, pn_vkb_lost_open as *const () as u64);
    let tag = text(tag).unwrap_or_default();
    let stamp = format!("{vendor:04x}-{device:04x}-{version:08x}-{build:016x}-{tag}");
    open(Path::new(&dir), stamp, defaults);
}

/// The GPU was lost in `frame`: written at once, before anything else is asked of the driver, which may not survive it.
///
/// # Safety
/// `why` is NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_lost(frame: u64, why: *const c_char) {
    // SAFETY: as documented.
    lose(frame, &unsafe { CStr::from_ptr(why) }.to_string_lossy());
}

fn lose(frame: u64, why: &str) {
    GOOD_AT.store(u64::MAX, Relaxed);
    with(|o| {
        if !std::mem::replace(&mut o.over, true) {
            o.lost.add(frame, why.into());
            // (`u32::MAX`: not counted)
            let most = Some(MOST.load(Relaxed)).filter(|m| *m != u32::MAX);
            o.lost.draws = o.lost.draws.max(most.unwrap_or(0));
            let stall = held(&STALL);
            if !stall.1.is_empty() && frame.saturating_sub(stall.0) <= STALL_FRAMES {
                o.lost.part.clone_from(&stall.1);
            }
            o.save();
        }
    });
}

/// The GPU does not go on with a submission of `frame`; `ran`: its first part without a result.
pub(crate) fn lost_stall(frame: u64, ran: String) {
    *held(&STALL) = (frame, ran);
}

/// After a loss: what the first part ran that was not seen finished, of the submission being recorded, and the most draws a
/// submission on the queue has. A stall seen before knew the part better.
pub(crate) fn lost_part(ran: Option<String>, draws: u32) {
    with(|o| {
        if o.over {
            if o.lost.part.is_empty() {
                o.lost.part = ran.unwrap_or_default();
            }
            o.lost.draws = o.lost.draws.max(draws);
            o.save();
        }
    });
}

/// Whether the launcher may be asked to start the game again. True once in ten minutes: it is noted before the launcher is
/// asked, as the process may not come back from that.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_lost_may_restart() -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    with(|o| {
        // (not when it cannot be noted: a game that loses the GPU at every start would start for ever)
        let may = o.over && o.lost.may_restart(now);
        may && {
            o.lost.restarted = now;
            o.save()
        }
    })
    .unwrap_or(false)
}

/// A submission of `frame` begins. After a loss: this start is a good one once it is far enough.
pub(crate) fn lost_frame(frame: u64) {
    if frame < GOOD_AT.load(Relaxed) || GOOD_AT.swap(u64::MAX, Relaxed) == u64::MAX {
        return;
    }
    with(|o| {
        o.lost.careful = o.lost.careful.saturating_sub(1);
        o.save();
        say(&format!(
            "[vk] careful path: this start got past frame {frame}, {} more to come",
            o.lost.careful
        ));
    });
}

/// A submission had this many draws and dispatches. On the replay thread, which alone reads the sizes set here.
pub(crate) fn lost_draws(draws: u32) {
    if draws <= MOST.load(Relaxed) {
        return;
    }
    MOST.store(draws, Relaxed);
    let to = DEFAULTS.load(Relaxed);
    if to.is_null() {
        return;
    }
    if let Some(fast) = held(&FAST).as_ref() {
        let now = careful(fast, draws);
        // SAFETY: the replay's own defaults, which stay (`pn_vkb_lost_open`); this thread reads these two.
        unsafe {
            (*to).chunk_draws_default = now.chunk_draws_default;
            (*to).chunk_pass_default = now.chunk_pass_default;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast() -> PnBackendDefaults {
        // SAFETY: numbers and booleans, for which zero is a value.
        let zero: PnBackendDefaults = unsafe { std::mem::zeroed() };
        PnBackendDefaults {
            chunk_draws_default: 150,
            ..zero
        }
    }

    #[test]
    fn a_file_reads_as_it_was_written() {
        let mut l = Lost {
            stamp: "13b5-9093-a-b-".into(),
            restarted: 7,
            draws: 1310,
            ..Lost::default()
        };
        l.add(1323, "a submission returned -4\nx = y".into());
        l.part = ": 2 draws, 0 dispatches: 2 x a with b".into();
        let back = Lost::parse(&l.render());
        l.why = "a submission returned -4 x = y".into();
        assert_eq!(back, l);
        assert_eq!(Lost::parse(""), Lost::default());
        assert_eq!(Lost::parse("another file\nlosses=3"), Lost::default());
        let odd = Lost::parse(&format!("{HEAD}\ncareful=99999\nlosses=x\nnoise"));
        assert_eq!((odd.careful, odd.losses), (CAREFUL_MOST, 0));
    }

    #[test]
    fn a_healthy_start_does_not_read_like_a_loss() {
        let mut l = Lost::default();
        l.add(7, "vkWaitSemaphores -4 (the device is lost)".into());
        l.part = ": 1 draws".into();
        let told = l.told();
        for words in [
            "GPU hang",
            "evice lost",
            "the device is lost",
            "DEVICE_LOST",
        ] {
            assert!(!told.contains(words), "{told}");
        }
        assert!(
            told.contains("(vkWaitSemaphores -4; the first part not seen finished had 1 draws)"),
            "{told}"
        );
    }

    #[test]
    fn each_loss_asks_for_more_good_starts() {
        let mut l = Lost::default();
        let asked: Vec<u32> = (0..6)
            .map(|_| {
                l.add(10, String::new());
                l.careful
            })
            .collect();
        assert_eq!(asked, [3, 6, 12, 24, 24, 24]);
        l.losses = u32::MAX;
        l.add(10, String::new());
        assert_eq!(l.careful, CAREFUL_MOST);
    }

    #[test]
    fn a_start_is_good_well_past_the_loss() {
        for (frame, good) in [
            (0, GOOD),
            (600, GOOD),
            (5000, 10_000),
            (15_000, GOOD_MOST),
            (50_000, 50_600),
        ] {
            let l = Lost {
                frame,
                ..Lost::default()
            };
            assert_eq!(l.good_at(), good);
        }
    }

    #[test]
    fn it_starts_again_once_in_ten_minutes() {
        let l = Lost {
            restarted: 10_000,
            ..Lost::default()
        };
        // (a clock set back does not stop it for long)
        for (now, may) in [
            (10_000, false),
            (10_599, false),
            (10_600, true),
            (9_500, false),
            (0, true),
        ] {
            assert_eq!(l.may_restart(now), may, "{now}");
        }
    }

    #[test]
    fn the_parts_are_as_small_as_the_largest_submission_allows() {
        for most in [0, 1310, 1600, 2800, 4200, 9000] {
            let part = careful(&fast(), most).chunk_draws_default;
            assert!(part == 150 || part * SPREAD >= most, "{most}: {part}");
            assert!((CAREFUL_DRAWS..=150).contains(&part));
        }
        assert_eq!(
            careful(&fast(), 1310).chunk_pass_default,
            0,
            "off stays off"
        );
    }

    /// The runs of a game that loses the GPU, one after the other as they would be processes of their own. One test: they
    /// share this process's state.
    #[test]
    fn a_loss_makes_the_next_starts_careful_until_enough_were_good() {
        let dir = std::env::temp_dir().join(format!("pn-gpu-lost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let to: *mut PnBackendDefaults = Box::leak(Box::new(fast()));
        let start = |stamp: &str| {
            // SAFETY: this test's own.
            unsafe { *to = fast() };
            open(&dir, stamp.into(), to);
            // SAFETY: as above.
            unsafe { (*to).robust_buffer_access }
        };
        // SAFETY: as above.
        let part = || unsafe { (*to).chunk_draws_default };
        let lose = |frame| super::lose(frame, "a submission returned -4");
        let file = || Lost::parse(&std::fs::read_to_string(dir.join("gpu-lost.txt")).unwrap());

        assert!(!start("a"));
        lost_frame(1_000_000);
        assert!(!pn_vkb_lost_may_restart());
        assert!(
            !dir.join("gpu-lost.txt").exists(),
            "a run without a loss leaves nothing"
        );

        lost_stall(100, ": an old stall".into());
        lose(1323);
        let f = file();
        assert_eq!((f.losses, f.careful, f.frame), (1, 3, 1323));
        assert_eq!(f.part, "", "the old stall ended");
        lost_part(Some(": 1 draws".into()), 1310);
        lose(1324);
        let f = file();
        assert_eq!((f.losses, f.draws, f.part.as_str()), (1, 1310, ": 1 draws"));
        lost_frame(1_000_000);
        assert_eq!(file().careful, 3, "a run that lost the GPU is no good one");
        assert!(pn_vkb_lost_may_restart());
        assert!(!pn_vkb_lost_may_restart());

        assert!(start("a"));
        assert_eq!(part(), CAREFUL_DRAWS);
        lost_draws(2800);
        assert_eq!(part(), 100);
        lost_draws(2000);
        assert_eq!(part(), 100, "the most it had");
        lost_stall(695, ": the stall".into());
        lose(700);
        lost_part(Some(": another".into()), 0);
        assert!(
            !pn_vkb_lost_may_restart(),
            "the second loss within ten minutes tells the player"
        );
        let f = file();
        assert_eq!((f.losses, f.careful, f.draws), (2, 6, 2800));
        assert_eq!(f.part, ": the stall");

        for left in (0..6).rev() {
            assert!(start("a"));
            assert_eq!(part(), 100);
            lost_frame(GOOD - 1);
            assert_eq!(file().careful, left + 1);
            lost_frame(GOOD);
            lost_frame(GOOD + 1);
            assert_eq!(file().careful, left);
        }
        assert!(!start("a"), "the fast path again");
        lost_draws(4000);
        assert_eq!(part(), 150);
        lose(1);
        assert_eq!(file().careful, 12);
        assert!(!start("another driver"));
        assert!(!pn_vkb_lost_may_restart(), "no loss in this run");
        std::fs::remove_dir_all(&dir).unwrap();
        start("a");
        lose(1);
        assert!(!pn_vkb_lost_may_restart(), "it cannot be noted");
    }
}
