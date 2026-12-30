// SPDX-License-Identifier: GPL-3.0-only
//! The activity's lifecycle. The app is suspended while it is in the background or paused (the player's Pause, or the screen coming back with pause-on-return on): the guest clock frozen, the
//! graphics drained and gated, the guest threads stopped at their next SVC, the sound suspended, and the game told Background, after OutOfFocus as the system does. Out of it the
//! game is OutOfFocus, and InFocus only once the activity is resumed as well.

use super::super::lock;
use super::super::oe::dm_focus_set;
use super::{input, log, now_ns};
use crate::haptics::dm_haptics_suspend;
use std::ffi::c_int;
use std::fmt::Write;
use std::sync::Mutex;

unsafe extern "C" {
    // audio_out.rs, guest_clock.rs
    safe fn dm_audio_suspend(on: c_int);
    safe fn dm_audio_reset();
    safe fn guest_clock_freeze_for(reason: c_int, on: c_int);
    safe fn dm_guest_suspend(on: c_int);
    // rt-nvn, rt-vk-backend
    safe fn dm_gfx_suspend(on: c_int);
    safe fn vka_pso_pause(on: c_int);
    /// `crash.c`: the watchdog counts no stall meanwhile.
    safe fn crash_watch_hold(on: c_int);
    /// The companion's runtime (engine/peanuts).
    safe fn peanuts_lifecycle(suspended: c_int);
}

/// Why nothing is sent to the motors (`dm_haptics_suspend`).
const INACTIVE: u32 = 1;
const INTERRUPTED: u32 = 2;

struct Activity {
    background: bool,
    /// Another app has the sound.
    interrupted: bool,
    paused: bool,
    suspended: bool,
    resumed: bool,
    threads: Threads,
}
static ACTIVITY: Mutex<Activity> = Mutex::new(Activity {
    background: false,
    interrupted: false,
    paused: false,
    suspended: false,
    resumed: false,
    threads: Threads {
        ticks: Vec::new(),
        at: 0,
    },
});

impl Activity {
    fn sound(&self) {
        dm_audio_suspend((self.suspended || self.interrupted).into());
    }

    fn apply(&mut self, why: &str) {
        let suspend = self.background || self.paused;
        if suspend == self.suspended {
            return;
        }
        self.suspended = suspend;
        if suspend {
            dm_focus_set(2);
            dm_focus_set(3);
            self.sound();
            guest_clock_freeze_for(1, 1);
            dm_gfx_suspend(1);
            dm_guest_suspend(1);
            crash_watch_hold(1);
            // the companion learns of the pause after the game is told to stop (its mailbox's epoch, its tick)
            peanuts_lifecycle(1);
            self.threads.tell(why);
        } else {
            self.threads.tell(why);
            // and of the resume before the game runs again
            peanuts_lifecycle(0);
            crash_watch_hold(0);
            dm_guest_suspend(0);
            dm_gfx_suspend(0);
            guest_clock_freeze_for(1, 0);
            self.sound();
            dm_focus_set(2);
            vka_pso_pause(0); // a resume can come before the first frame: shader preparation must finish so that the guest can start
            if self.resumed {
                dm_focus_set(1);
            }
        }
    }
}

/// What is held when the app leaves the screen is let go: the game must not see a button stuck down.
fn let_go() {
    let mut input = input();
    input.devices.release(false);
    input.touches.release();
}

/// 0 onPause, 1 onStop, 2 onStart after onStop, 3 onResume, 4 pause, 5 continue. The app is suspended while it is stopped (1 until 2) or paused (4 until 5). Each change logs a line with the
/// threads' CPU time since the last one.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_lifecycle(event: c_int) {
    let mut activity = lock(&ACTIVITY);
    match event {
        0 => {
            activity.resumed = false;
            let_go();
            if !activity.suspended {
                dm_focus_set(2);
            }
            dm_haptics_suspend(INACTIVE, 1);
        }
        1 => {
            activity.background = true;
            let paused = activity.paused;
            activity.apply(if paused {
                "background (paused)"
            } else {
                "background"
            });
        }
        2 => {
            activity.background = false;
            activity.apply("foreground");
            if activity.paused {
                log(format_args!(
                    "[lifecycle] foreground, paused: the game waits for a tap"
                ));
            }
        }
        3 => {
            activity.resumed = true;
            dm_haptics_suspend(INACTIVE, 0);
            if !activity.suspended {
                dm_focus_set(1);
            }
        }
        4 if !activity.paused => {
            activity.paused = true;
            let_go();
            activity.apply("paused");
        }
        5 if activity.paused => {
            activity.paused = false;
            activity.apply("continued");
        }
        4 | 5 => {}
        event => log(format_args!(
            "[RED] nxhost_lifecycle: unknown event {event}"
        )),
    }
}

/// Whether the game is paused (4 until 5), whatever the screen: a game screen made again while the game runs (the activity recreated) shows the pause it finds.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_paused() -> c_int {
    lock(&ACTIVITY).paused.into()
}

/// AUDIOFOCUS_LOSS and LOSS_TRANSIENT are an interruption, which ends when the focus comes back.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_audio_interrupt(on: bool) {
    let mut activity = lock(&ACTIVITY);
    if activity.interrupted != on {
        activity.interrupted = on;
        log(format_args!(
            "audio: {}",
            if on {
                "focus lost (interruption)"
            } else {
                "focus back"
            }
        ));
        activity.sound();
        dm_haptics_suspend(INTERRUPTED, on.into());
    }
}

/// AudioDeviceCallback, headphones in or out: the streams are opened again on the new route. The host also notices a disconnected stream by itself.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_audio_route_changed() {
    log(format_args!("audio: the output device changed"));
    dm_audio_reset();
}

/// The CPU time of every thread of the process, from /proc/self/task/<tid>/stat.
struct Threads {
    /// At the last line, by thread.
    ticks: Vec<(u32, u64)>,
    at: u64,
}
const THREADS: usize = 512;

/// A thread's name, and its user and system time in ticks.
fn thread_time(tid: u32) -> Option<(String, u64)> {
    let stat = std::fs::read(format!("/proc/self/task/{tid}/stat")).ok()?;
    let from = stat.iter().position(|c| *c == b'(')? + 1;
    let to = stat.iter().rposition(|c| *c == b')')?;
    let name = String::from_utf8_lossy(stat.get(from..to)?).into_owned();
    // fields 14 and 15; the one after the name is the third
    let rest = String::from_utf8_lossy(stat.get(to + 1..)?).into_owned();
    let mut fields = rest.split_ascii_whitespace().skip(11);
    let mut next = || fields.next()?.parse::<u64>().ok();
    Some((name, next()? + next()?))
}

impl Threads {
    fn tell(&mut self, what: &str) {
        // SAFETY: a number of the system's.
        let hz = match unsafe { libc::sysconf(libc::_SC_CLK_TCK) } {
            hz @ 1.. => hz as f64,
            _ => 100.0,
        };
        let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
            return;
        };
        let now = now_ns();
        let tids = tasks.filter_map(|task| task.ok()?.file_name().to_str()?.parse::<u32>().ok());
        let mut ticks = Vec::new();
        let mut spent = Vec::new();
        for tid in tids {
            if ticks.len() == THREADS {
                break;
            }
            let Some((name, time)) = thread_time(tid) else {
                continue;
            };
            let was = self.ticks.iter().find(|(known, _)| *known == tid);
            spent.push((time.saturating_sub(was.map_or(0, |(_, was)| *was)), name));
            ticks.push((tid, time));
        }
        let total: u64 = spent.iter().map(|(time, _)| time).sum();
        spent.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
        let mut busiest = String::new();
        for (time, name) in spent.iter().take(6).filter(|(time, _)| *time > 0) {
            let first = busiest.is_empty();
            let before = if first { "; busiest: " } else { ", " };
            let _ = write!(busiest, "{before}'{name}' {:.2} s", *time as f64 / hz);
        }
        let (total, threads) = (total as f64 / hz, ticks.len());
        if self.at != 0 {
            let wall = now.wrapping_sub(self.at) as f64 / 1e9;
            log(format_args!(
                "[lifecycle] {what}: threads' CPU since the last pause or resume {total:.2} s in {wall:.1} s ({threads} threads){busiest}"
            ));
        } else {
            log(format_args!(
                "[lifecycle] {what}: threads' CPU since the process started {total:.2} s ({threads} threads){busiest}"
            ));
        }
        (self.ticks, self.at) = (ticks, now);
    }
}
