// SPDX-License-Identifier: GPL-3.0-only
//! The audio renderer's output follows the game's pace.
//!
//! A Switch game whose logic counts frames runs its timeline at 1/60 s per presented frame, while its sound plays in real time.
//! On the console both come from one clock. Here the panel can refresh slower than 60 Hz (the AYN Thor: 59.84 Hz) and a heavy
//! scene runs slower than 60 fps, so the timeline falls behind the sound, and a game that keeps them in step catches up itself:
//! Super Mario Odyssey pauses its synced streams for about 100 ms each time the sound is about 100 ms ahead. The host plays the
//! sound at the game's pace instead. The pitch stays: a time-stretch (WSOLA) changes the tempo, a resampler takes only the last
//! 1 % (inaudible). Loads, pauses and menus play in real time.
//!
//! By default (`PN_AUDIO_FOLLOW=1`) every game's output follows within that 1 % only; 2 follows in full from the start, 0 turns
//! it off. 0.1.8 followed in full once a game paused and restarted a group of voices within 300 ms twice within 60 s while it
//! ran slow, and on later starts (`<DM_TEMP>/audio_follow`); with a frame rate cap below the game's own rate that slowed and
//! stretched the sound (#600), so the finding is only logged and an old file is ignored.
//!
//! Measured by the render thread of renderer 0, every call:
//! - game time: each presented frame adds 1 / fps, or what the game stepped (present thread);
//! - the pace: game time / real time over the last 0.5 s;
//! - the lead: sound taken from the renderer minus game time, summed while the pace is the game's. A load, a pause, no frame
//!   for 250 ms or a pace outside 0.45-1.05 is not, and starts it over: the game shows no timeline then.
//!
//! The tempo is the pace minus lead / 2 s (at most 5 %), within 0.5-1.03, or 0.99-1 without `PN_AUDIO_FOLLOW=2`, moving at
//! most 30 % a second; outside the game's pace it goes back to 1. `stretch` plays each renderer's sound at it.

mod stretch;

use rt_config::env_store::audio_follow;
use rt_config::log::log;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use stretch::{LOOK_AHEAD, PITCH_MIN, Stretch, Taps, fused, taps};

const RENDERERS: usize = 4;
/// A frame of the renderer's 48 kHz output, in ns.
const FRAME_NS: f64 = 1e9 / 48000.0;
/// Samples of (real, game) time, one every 50 ms: a 0.5 s window.
const SAMPLES: usize = 11;
const SAMPLE_NS: u64 = 50_000_000;
/// No frame for this long: not the game's pace.
const STALE_NS: u64 = 250_000_000;
/// The lead is taken back over this long.
const TAKE_BACK_NS: f64 = 2e9;
/// A lead this large is not drift: start over.
const LEAD_MOST_NS: f64 = 400e6;
const TEMPO_PER_S: f64 = 0.30;
const LOG_NS: u64 = 5_000_000_000;
/// Two resyncs within this are the game's habit.
const RESYNC_NS: u64 = 60_000_000_000;

struct Setup {
    /// `PN_AUDIO_FOLLOW=2`: in full, not only the inaudible part.
    full: bool,
    taps: Box<Taps>,
}

fn setup(mode: u8) -> Option<Setup> {
    // #600: a finding an earlier version kept in <DM_TEMP>/audio_follow does not turn full following on. With a frame rate cap
    // below the game's own rate the game itself runs slower, and following it in full slowed and stretched the sound (Breath of
    // the Wild, Tears of the Kingdom at a 30 fps cap)
    log(format_args!(
        "peanuts: the sound follows the game's pace: {}",
        match mode {
            0 => "off (PN_AUDIO_FOLLOW=0)",
            2 => "in full (PN_AUDIO_FOLLOW=2)",
            _ => "within 1 % (PN_AUDIO_FOLLOW=1; 2 follows in full, 0 off)",
        }
    ));
    (mode != 0).then(|| Setup {
        full: mode == 2,
        taps: taps(),
    })
}

struct Pace {
    /// The samples, the oldest at `next` once all are there.
    samples: [(u64, u64); SAMPLES],
    count: usize,
    next: usize,
    last_sample: u64,
    /// 0: before the first step.
    last_step: u64,
    last_log: u64,
    last_game: u64,
    lead: f64,
    tempo: f64,
    /// The pace smoothed over about 2 s.
    smooth: f64,
}

struct Follower {
    /// `None`: off.
    setup: OnceLock<Option<Setup>>,
    // from the present thread
    game: AtomicU64,
    last_frame: AtomicU64,
    pace: Mutex<Pace>,
    /// `Pace::smooth`'s bits for the game's thread, 0 = none yet.
    smooth: AtomicU64,
    /// The last resync seen while the game ran slow.
    resync: AtomicU64,
    told: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Follower {
    const fn new() -> Self {
        Self {
            setup: OnceLock::new(),
            game: AtomicU64::new(0),
            last_frame: AtomicU64::new(0),
            pace: Mutex::new(Pace {
                samples: [(0, 0); SAMPLES],
                count: 0,
                next: 0,
                last_sample: 0,
                last_step: 0,
                last_log: 0,
                last_game: 0,
                lead: 0.0,
                tempo: 1.0,
                smooth: 1.0,
            }),
            smooth: AtomicU64::new(0),
            resync: AtomicU64::new(0),
            told: AtomicBool::new(false),
        }
    }

    fn setup(&self) -> Option<&Setup> {
        self.setup.get_or_init(|| setup(audio_follow())).as_ref()
    }

    fn frame(&self, now: u64, step: u64) {
        self.game.fetch_add(step, Relaxed);
        self.last_frame.store(now, Relaxed);
    }

    /// The tempo at `now`. `taken`: the sound renderer 0 just handed over, in ns; `None` for the other renderers.
    fn tempo(&self, p: &mut Pace, full: bool, now: u64, taken: Option<f64>) -> f64 {
        let game = self.game.load(Relaxed);
        if p.last_step == 0 {
            p.last_step = now;
            p.last_game = game;
        }
        if now - p.last_sample >= SAMPLE_NS {
            p.last_sample = now;
            p.samples[p.next] = (now, game);
            p.next = (p.next + 1) % SAMPLES;
            p.count = (p.count + 1).min(SAMPLES);
        }
        let last_frame = self.last_frame.load(Relaxed);
        let mut pace = 1.0;
        let mut in_pace = false;
        if p.count == SAMPLES && last_frame != 0 && now.wrapping_sub(last_frame) < STALE_NS {
            let (real_new, game_new) = p.samples[(p.next + SAMPLES - 1) % SAMPLES];
            let (real_old, game_old) = p.samples[p.next];
            pace = game_new.wrapping_sub(game_old) as f64 / (real_new - real_old) as f64;
            in_pace = (0.45..=1.05).contains(&pace);
        }
        if let Some(taken) = taken {
            p.lead += taken - game.wrapping_sub(p.last_game) as f64;
            if !in_pace || p.lead.abs() > LEAD_MOST_NS {
                p.lead = 0.0;
            }
            p.last_game = game;
        }
        let mut target = 1.0;
        if in_pace {
            target = (pace - (p.lead / TAKE_BACK_NS).clamp(-0.05, 0.05)).clamp(0.5, 1.03);
        }
        if !full {
            target = target.clamp(PITCH_MIN, 1.0);
        }
        let dt = ((now - p.last_step) as f64 / 1e9).min(0.1);
        p.last_step = now;
        if taken.is_some() {
            let pace = if in_pace { pace } else { 1.0 };
            p.smooth = fused!(pace - p.smooth, dt / 2.0, p.smooth);
            self.smooth.store(p.smooth.to_bits(), Relaxed);
        }
        let step = TEMPO_PER_S * dt;
        p.tempo = if p.tempo < target {
            (p.tempo + step).min(target)
        } else {
            (p.tempo - step).max(target)
        };
        if taken.is_some()
            && now - p.last_log >= LOG_NS
            && ((p.tempo - 1.0).abs() > 0.001 || p.lead.abs() > 20e6)
        {
            p.last_log = now;
            log(format_args!(
                "peanuts: the sound follows the game's pace: game {pace:.3} of real time over 0.5 s, sound {:.0} ms ahead, tempo {:.3}",
                p.lead / 1e6,
                p.tempo
            ));
        }
        p.tempo
    }

    /// [`pn_audio_follow`] for one renderer; the first one (`leads`) measures.
    fn play(
        &self,
        sound: &Mutex<Stretch>,
        leads: bool,
        buf: &mut [[i16; 2]],
        n: usize,
        cap: usize,
        now: u64,
    ) -> usize {
        let Some(setup) = self.setup() else { return n };
        let taken = leads.then_some(n as f64 * FRAME_NS);
        let tempo = self.tempo(&mut lock(&self.pace), setup.full, now, taken);
        let (n, began) = lock(sound).play(buf, n, cap, tempo, &setup.taps);
        if began && leads {
            lock(&self.pace).lead -= LOOK_AHEAD as f64 * FRAME_NS;
        }
        n
    }

    fn resync(&self, now: u64) {
        if self.setup().is_none_or(|s| s.full) || self.told.load(Relaxed) {
            return;
        }
        let bits = self.smooth.load(Relaxed);
        let pace = f64::from_bits(bits);
        if bits == 0 || pace >= 0.98 {
            return; // the inaudible part keeps up with such a pace: this resync has another reason
        }
        let last = self.resync.swap(now, Relaxed);
        if last == 0 || now.wrapping_sub(last) > RESYNC_NS {
            return;
        }
        // #600: only said, not acted on; a frame rate cap below the game's rate is the usual reason
        self.told.store(true, Relaxed);
        log(format_args!(
            "peanuts: the game paused and restarted its sound twice within {:.1} s while it ran at {pace:.3} of its pace: it may keep its sound in step with its frames; the sound keeps its speed (PN_AUDIO_FOLLOW=2 follows the game's pace in full)",
            now.wrapping_sub(last) as f64 / 1e9
        ));
    }
}

static FOLLOWER: Follower = Follower::new();
static SOUNDS: [Mutex<Stretch>; RENDERERS] = [const { Mutex::new(Stretch::new()) }; RENDERERS];

/// One presented game frame (present thread); `fps` is the game's own frame rate, 60 where it is not known.
#[unsafe(no_mangle)]
pub extern "C" fn pn_as_frame(now_ns: u64, fps: i32) {
    let fps = if fps > 0 { fps as u64 } else { 60 };
    FOLLOWER.frame(now_ns, 1_000_000_000 / fps);
}

/// The same for a game that steps its world by the time between frames: the frame adds `dt_ns` of game time.
#[unsafe(no_mangle)]
pub extern "C" fn pn_as_frame_ns(now_ns: u64, dt_ns: u64) {
    FOLLOWER.frame(now_ns, dt_ns);
}

/// The render thread of renderer `index`: replaces the `n` stereo frames of its 48 kHz output in `buf` by what to play now, at
/// most `cap` frames (0 while the stretch fills its look-ahead). Returns how many.
///
/// # Safety
/// `buf` holds `n` and has room for `cap` stereo frames, all initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_audio_follow(
    index: i32,
    buf: *mut i16,
    n: i32,
    cap: i32,
    now_ns: u64,
) -> i32 {
    let (Ok(i), Ok(frames)) = (usize::try_from(index), usize::try_from(n)) else {
        return n;
    };
    let Some(sound) = SOUNDS.get(i) else { return n };
    let cap = cap.max(0) as usize;
    // SAFETY: the caller's contract.
    let buf = unsafe { std::slice::from_raw_parts_mut(buf.cast(), frames.max(cap)) };
    FOLLOWER.play(sound, i == 0, buf, frames, cap, now_ns) as i32
}

/// A group of the game's voices was paused and started again within 300 ms (`audio_voice`, the game's thread).
#[unsafe(no_mangle)]
pub extern "C" fn pn_as_resync(now_ns: u64) {
    FOLLOWER.resync(now_ns);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    const BLOCKS: i32 = 800;

    /// 440 Hz at 12000 through the blocks at a fixed tempo: the length against the input's, the pitch and the largest step.
    fn sine(tempo: f64) -> (f64, f64, f64) {
        let mut sound = Box::new(Stretch::new());
        let taps = taps();
        let (mut out, mut crossings, mut largest, mut last) = (0, 0, 0.0f64, None);
        let mut held = 0;
        for block in 0..BLOCKS {
            let mut buf = [[0; 2]; 1024];
            for (i, f) in buf[..240].iter_mut().enumerate() {
                let t = f64::from(block * 240 + i as i32) / 48000.0;
                *f = [(12000.0 * (std::f64::consts::TAU * 440.0 * t).sin()).round() as i16; 2];
            }
            let (n, began) = sound.play(&mut buf, 240, 1024, tempo, &taps);
            if began {
                held = LOOK_AHEAD;
            }
            for f in &buf[..n] {
                if let Some(last) = last.replace(f[0]) {
                    crossings += i32::from((last < 0) != (f[0] < 0));
                    largest = largest.max((f64::from(f[0]) - f64::from(last)).abs());
                }
            }
            out += n;
        }
        let length = (out as f64 + held as f64 / tempo) / f64::from(BLOCKS * 240);
        (
            length,
            f64::from(crossings) / 2.0 / (out as f64 / 48000.0),
            largest,
        )
    }

    #[test]
    fn a_tempo_changes_the_length_and_keeps_the_pitch_without_clicks() {
        let steepest = 12000.0 * std::f64::consts::TAU * 440.0 / 48000.0;
        for tempo in [0.995, 0.9, 0.8, 0.5, 1.03] {
            let (length, pitch, largest) = sine(tempo);
            let want = 440.0 * tempo.clamp(PITCH_MIN, 1.0);
            assert!(
                (length - 1.0 / tempo).abs() < 0.007,
                "{tempo}: length x{length}"
            );
            assert!(
                (pitch - want).abs() < 1.0,
                "{tempo}: {pitch} Hz, not {want}"
            );
            assert!(largest <= steepest * 1.01, "{tempo}: a step of {largest}");
        }
    }

    /// Frames presented at `fps` for `ms`, each counted as `step` ns of game time, and a block of sound every 5 ms.
    struct Game {
        follower: Follower,
        sound: Box<Mutex<Stretch>>,
        now: u64,
        shown: u64,
    }

    impl Game {
        fn new(mode: u8) -> Self {
            let follower = Follower::new();
            let _ = follower.setup.set(setup(mode));
            Self {
                follower,
                sound: Box::new(Mutex::new(Stretch::new())),
                now: 1000 * MS,
                shown: 1000 * MS,
            }
        }

        fn play(&mut self, ms: u64, fps: u64, step: u64) -> f64 {
            for _ in 0..ms / 5 {
                while self.shown + 1000 * MS / fps <= self.now {
                    self.shown += 1000 * MS / fps;
                    self.follower.frame(self.now, step);
                }
                let mut buf = [[0; 2]; 1024];
                self.follower
                    .play(&self.sound, true, &mut buf, 240, 1024, self.now);
                self.now += 5 * MS;
            }
            lock(&self.follower.pace).tempo
        }
    }

    const SIXTIETH: u64 = 1_000_000_000 / 60;

    #[test]
    fn automatic_keeps_to_the_inaudible_part_whatever_the_game_shows() {
        let mut game = Game::new(1);
        assert_eq!(game.play(3000, 51, SIXTIETH), PITCH_MIN);
        for _ in 0..2 {
            assert!(!game.follower.told.load(Relaxed));
            game.follower.resync(game.now);
            assert_eq!(game.play(3000, 51, SIXTIETH), PITCH_MIN); // #600
        }
        assert!(game.follower.told.load(Relaxed));
    }

    #[test]
    fn a_game_at_its_pace_has_other_reasons_to_resync() {
        let mut game = Game::new(1);
        for _ in 0..3 {
            assert!((PITCH_MIN..=1.0).contains(&game.play(3000, 60, SIXTIETH)));
            game.follower.resync(game.now);
        }
        assert!(!game.follower.told.load(Relaxed));
    }

    #[test]
    fn in_full_the_tempo_is_the_games_pace() {
        let tempo = Game::new(2).play(5000, 51, SIXTIETH);
        assert!((0.80..=0.90).contains(&tempo), "{tempo}");
        // a 30 fps cap counted at its own rate, and by the time between frames
        for step in [2 * SIXTIETH, 1000 * MS / 30] {
            let tempo = Game::new(2).play(5000, 30, step);
            assert!((0.95..=1.03).contains(&tempo), "{tempo}");
        }
    }

    #[test]
    fn off_and_without_frames_the_sound_passes_untouched() {
        for mode in 0..3 {
            let game = Game::new(mode);
            for block in 0..400u64 {
                let mut buf = [[7, -9]; 240];
                let now = game.now + block * 5 * MS;
                assert_eq!(
                    game.follower
                        .play(&game.sound, true, &mut buf, 240, 240, now),
                    240
                );
                assert_eq!(buf, [[7, -9]; 240]);
            }
        }
    }
}
