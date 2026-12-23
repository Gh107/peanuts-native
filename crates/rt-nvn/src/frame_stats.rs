// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a frame took, for the log (`engine/gfx/nvn/nvn_present.c`): it only measures, no game sees any of it.
//!
//! - Every [`WINDOW`] frames a summary: the timings' median, 95th percentile and maximum, how many frames were longer than
//!   the target's period, and how long frames stayed on the screen.
//! - `DM_NVN_TSV` writes a file with one row per frame and value; `DM_NVN_TSV_CALLS` adds the calls of each NVN function.
//! - `DM_SLOWFRAME` logs a dropped frame's rows. They are kept for the last 16 frames and judged 8 frames late, when the GPU
//!   and screen times are back. No file is written then: the log's writer syncs every line, and a line per row would disturb
//!   the readings.
//! - The long-frame log (on by default) names a long frame's cause: what the frame's thread waited for and what else ran, so
//!   a long frame with no new pipeline, no upload and no GPU time names it too.
//! - `DM_NVN_PROF` lists the functions that took the most time.

use rt_config::log::{Lines, log};
use std::ffi::{CStr, CString, c_char};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The frames of a summary.
const WINDOW: usize = 300;
/// A frame's GPU and screen times are read 8 frames late.
const KEPT: usize = 16;
/// The most rows a slow frame's line has.
const ROWS: usize = 64;

/// The timings of the summary.
const TIMINGS: [&str; 6] = [
    "frame time",
    "frame work",
    "NVN submit+present",
    "GPU",
    "translation layer recording",
    "translation layer submit",
];
const FRAME: usize = 0;
const WORK: usize = 1;
const SUBMIT: usize = 2;
const GPU: usize = 3;
const RECORDING: usize = 4;
const REPLAY: usize = 5;

/// How many kinds of texture-follow decisions the replay counts (`nvn_obj.h` `NVN_TF_N`).
pub const PN_NVN_FS_FOLLOW: usize = 9;

fn sorted(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<_> = values.collect();
    v.sort_by(f64::total_cmp);
    v
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    sorted[sorted.len() * percent / 100]
}

/// The rows of one of the last frames, for `DM_SLOWFRAME`.
#[derive(Clone, Default)]
struct Rows {
    frame: u64,
    rows: Vec<(&'static str, f64)>,
}

/// One of the last frames, for the long-frame log: its GPU time comes later.
#[derive(Clone, Default)]
struct Long {
    frame: u64,
    ms: f64,
    submit_ms: f64,
    at_s: f64,
    pipelines: u64,
    libraries: u64,
    make_ms: f64,
    uploads: u64,
    reuploads: u64,
    upload_mb: f64,
    upload_ms: f64,
    hybrid: u64,
    /// Where its time went.
    why: String,
}

/// A frame's readings. The times are in ns, and what is not named so is a count since the start.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnFrame {
    pub frame: u64,
    /// This present and now, since the process started.
    pub called: u64,
    pub now: u64,
    /// Since the last present came in, and since it returned.
    pub took: u64,
    pub worked: u64,
    /// Of this frame: submit and present, `SyncWait`, the acquire's waits for its time and for the present queue, submit's
    /// wall clock and CPU time, uploads, waits for a drawable.
    pub submit: u64,
    pub sync: u64,
    pub acquire: u64,
    pub queue: u64,
    pub submit_wall: u64,
    pub submit_cpu: u64,
    pub upload: u64,
    pub drawable: u64,
    /// The vsyncs it is held.
    pub interval: i32,
    /// Passes and draws of this frame.
    pub passes: u64,
    pub draws: u64,
    /// The presenting thread and its CPU time, and the process's.
    pub thread: u64,
    pub thread_cpu: u64,
    pub process_cpu: u64,
    pub major_faults: u64,
    pub minor_faults: u64,
    /// The dirty tracker's write faults, its `mprotect` calls, their pages and time.
    pub write_faults: u64,
    pub protects: u64,
    pub protected_pages: u64,
    pub protect_time: u64,
    /// Packaged textures uploaded and uploaded again, and all uploads' bytes.
    pub uploads: u64,
    pub reuploads: u64,
    pub upload_bytes: u64,
    /// Shader libraries and pipelines made on the submitting thread, and the time it took.
    pub libraries: u64,
    pub pipelines: u64,
    pub library_time: u64,
    pub pipeline_time: u64,
    /// Draws with a hybrid (pulling) pipeline.
    pub hybrid: u64,
    pub follow: [u64; PN_NVN_FS_FOLLOW],
    /// The host's file accesses.
    pub open_time: u64,
    pub read_time: u64,
    pub read_bytes: u64,
    /// This thread's guest waits in this frame, the longest one and what it was for (null: no waits), its sleeps and its
    /// waits for services.
    pub waits: u64,
    pub longest_wait: u64,
    pub waited_for: *const c_char,
    pub sleeps: u64,
    pub services: u64,
    /// What the replay adds to a long frame's line; may be empty.
    pub replay: *const c_char,
}

/// The host's state for a summary.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnFrameHost {
    /// The frame rate presentation aims at, and the host's own limit; 0: none.
    pub target: i32,
    pub limit: i32,
    /// The process's memory in MiB, and the screen's brightness; negative: not known.
    pub memory: f64,
    pub brightness: f64,
    pub thermal: i32,
}

struct Stats {
    slow: bool,
    tsv: Option<BufWriter<File>>,
    /// `DM_NVN_FRAMES`: the first frames whose calls are listed in the log. `DM_NVN_TSV_CALLS`.
    listed: u64,
    with_calls: bool,
    calls: Vec<u64>,
    timings: [Vec<f64>; 6],
    /// How long frames stayed on screen (-1 dropped by the system, 0 not known) and should have.
    on_screen: Vec<f64>,
    expected: Vec<f64>,
    last_expected: f64,
    /// By present number: the vsyncs it is held, and its ticket (0: it showed nothing).
    holds: [i32; KEPT],
    tickets: [u64; KEPT],
    rows: Vec<Rows>,
    long: Vec<Long>,
    /// The sliding means of a frame's and the GPU's time.
    usual: (f64, f64),
    before: Option<PnNvnFrame>,
    /// Frames judged by `DM_SLOWFRAME`, and the slow ones.
    judged: u64,
    slow_ones: u64,
    /// The last summary's frame, submit CPU time and draws.
    summary: (u64, u64, u64),
    /// `DM_NVN_PROF`: ns by function in this window.
    spent: Vec<f64>,
}

// SAFETY: its pointers are not kept for reading: only the counts of the last frame are.
unsafe impl Send for Stats {}

static STATS: Mutex<Stats> = Mutex::new(Stats::new());

impl Stats {
    const fn new() -> Self {
        Self {
            slow: false,
            tsv: None,
            listed: 0,
            with_calls: false,
            calls: Vec::new(),
            timings: [const { Vec::new() }; 6],
            on_screen: Vec::new(),
            expected: Vec::new(),
            last_expected: 0.0,
            holds: [0; KEPT],
            tickets: [0; KEPT],
            rows: Vec::new(),
            long: Vec::new(),
            usual: (16.7, 8.0),
            before: None,
            judged: 0,
            slow_ones: 0,
            summary: (0, 0, 0),
            spent: Vec::new(),
        }
    }
}

fn stats() -> MutexGuard<'static, Stats> {
    STATS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

/// Cuts a line as C's buffer of `size` bytes did.
fn cut(line: &mut String, size: usize) {
    let mut end = line.len().min(size - 1);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line.truncate(end);
}

/// # Safety
/// `s` must be null or a C string that lives as long as `'a`.
unsafe fn text<'a>(s: *const c_char) -> &'a str {
    if s.is_null() {
        return "";
    }
    // SAFETY: the caller's contract.
    unsafe { CStr::from_ptr(s) }.to_str().unwrap_or("?")
}

impl Stats {
    fn row(&mut self, frame: u64, name: &'static str, v: f64) {
        if let Some(tsv) = &mut self.tsv {
            let _ = writeln!(tsv, "{frame}\t{name}\t{v:.3}");
        }
        if self.slow {
            self.rows.resize(KEPT, Rows::default());
            let kept = &mut self.rows[frame as usize % KEPT];
            if kept.frame != frame {
                kept.frame = frame;
                kept.rows.clear();
            }
            if kept.rows.len() < ROWS {
                kept.rows.push((name, v));
            }
        }
    }

    fn kept(&self, frame: u64) -> &[(&'static str, f64)] {
        let kept = self.rows.get(frame as usize % KEPT);
        kept.filter(|r| r.frame == frame).map_or(&[], |r| &r.rows)
    }

    fn kept_value(&self, frame: u64, name: &str) -> f64 {
        let mut rows = self.kept(frame).iter();
        rows.find(|(n, _)| *n == name).map_or(0.0, |&(_, v)| v)
    }

    fn frame(&mut self, n: &PnNvnFrame) {
        let f = n.frame;
        // SAFETY: null pointers and zeros: what the first frame is compared with.
        let zero = || unsafe { std::mem::zeroed() };
        let was: PnNvnFrame = self.before.unwrap_or_else(zero);
        let first = self.before.is_none();
        let since = |of: fn(&PnNvnFrame) -> u64| of(n).wrapping_sub(of(&was));
        for (timing, v) in [(FRAME, n.took), (WORK, n.worked), (SUBMIT, n.submit)] {
            self.timings[timing].push(ms(v));
        }
        self.row(f, "@frame_ms", ms(n.took));
        self.row(f, "@work_ms", ms(n.worked));
        self.row(f, "@nvn_ms", ms(n.submit));
        self.row(f, "@sync_ms", ms(n.sync));
        self.row(f, "@itv", n.interval.into());
        self.row(f, "@wait_ms", ms(n.acquire));
        self.row(f, "@pq_wait_ms", ms(n.queue));
        // The CPU clock is the thread's: with another one presenting there is no reading.
        let same = n.thread == was.thread;
        let cpu = |known: bool| match known && same {
            true => ms(since(|n| n.thread_cpu)),
            false => -1.0,
        };
        if self.slow || self.tsv.is_some() {
            self.row(f, "@cpu_ms", cpu(was.thread_cpu != 0));
            if was.process_cpu != 0 {
                self.row(f, "@proc_cpu_ms", ms(since(|n| n.process_cpu)));
            }
            self.row(f, "@call_ms", ms(n.called));
        }
        self.row(f, "@passes", n.passes as f64);
        self.row(f, "@draws", n.draws as f64);
        self.row(f, "@faults", since(|n| n.write_faults) as f64);
        self.row(f, "@reuploads", since(|n| n.reuploads) as f64);
        // Texture follow: first uses the rule tracks, marks by a flush, uploads again, and those declined after a GPU write.
        self.row(f, "@tf_first", since(|n| n.follow[1]) as f64);
        let flushed = since(|n| n.follow[4].wrapping_add(n.follow[5]));
        self.row(f, "@tf_flush", flushed as f64);
        self.row(f, "@tf_reup", since(|n| n.follow[7]) as f64);
        self.row(f, "@tf_skip", since(|n| n.follow[8]) as f64);
        self.row(f, "@mprotect_calls", since(|n| n.protects) as f64);
        self.row(f, "@mprotect_pages", since(|n| n.protected_pages) as f64);
        self.row(f, "@mprotect_ms", ms(since(|n| n.protect_time)));
        self.row(f, "@upload_ms", ms(n.upload));
        self.row(f, "@lib_new", since(|n| n.libraries) as f64);
        self.row(f, "@pso_new", since(|n| n.pipelines) as f64);

        let mut why = String::new();
        if !first {
            let _ = write!(
                why,
                "; waits: GPU fences {:.1}, acquire {:.1}; this thread's CPU {:.1}, process CPU {:.1}; page faults {} major / {} minor; files: read {:.1} MB {:.1} ms, opens {:.1} ms; write faults {}{}",
                ms(n.sync),
                ms(n.acquire + n.queue),
                cpu(true),
                ms(since(|n| n.process_cpu)),
                since(|n| n.major_faults),
                since(|n| n.minor_faults),
                mb(since(|n| n.read_bytes)),
                ms(since(|n| n.read_time)),
                ms(since(|n| n.open_time)),
                since(|n| n.write_faults),
                waits(n)
            );
            // SAFETY: a C string of the caller's, for this call.
            let replay = unsafe { text(n.replay) };
            if !replay.is_empty() {
                why.push_str("; ");
                why.push_str(replay);
            }
            cut(&mut why, 1160);
        }
        self.long.resize(KEPT, Long::default());
        self.long[f as usize % KEPT] = Long {
            frame: f,
            ms: ms(n.took),
            submit_ms: ms(n.submit),
            at_s: n.now as f64 / 1e9,
            pipelines: since(|n| n.pipelines) & 0xffff_ffff,
            libraries: since(|n| n.libraries) & 0xffff_ffff,
            make_ms: ms(since(|n| n.library_time).wrapping_add(since(|n| n.pipeline_time))),
            uploads: since(|n| n.uploads) & 0xffff_ffff,
            reuploads: since(|n| n.reuploads) & 0xffff_ffff,
            upload_mb: mb(since(|n| n.upload_bytes)),
            upload_ms: ms(n.upload),
            hybrid: since(|n| n.hybrid) & 0xffff_ffff,
            why,
        };

        self.row(f, "@t_s", n.now as f64 / 1e9);
        self.row(f, "@drawable_ms", ms(n.drawable));
        self.row(f, "@sub_wall_ms", ms(n.submit_wall));
        self.row(f, "@sub_cpu_ms", ms(n.submit_cpu));
        self.before = Some(*n);
    }

    /// A frame's GPU time is back (negative: not known): whether it was a long one.
    ///
    /// Long is relative to recent conditions: at a steady 30 fps (menus, a host without a window) or under sustained overload
    /// every frame is over 20 ms; those must not flood the log. A frame counts when it is 40 % over the sliding mean of the
    /// last 16 frames, the GPU's time when it is 30 % over its own.
    fn is_long(&mut self, frame: u64, gpu: f64) -> Option<Long> {
        if gpu >= 0.0 {
            self.timings[GPU].push(gpu);
            self.row(frame, "@gpu_ms", gpu);
        }
        let kept = self.long.get(frame as usize % KEPT)?;
        if kept.frame != frame {
            return None;
        }
        let (usual, usual_gpu) = self.usual;
        let long = kept.ms > 20.0 && kept.ms > 1.4 * usual;
        let long_gpu = gpu > 16.7 && gpu > 1.3 * usual_gpu;
        let toward = |mean: f64, v: f64| mean + (v.min(3.0 * mean) - mean) / 16.0;
        self.usual = (toward(usual, kept.ms), toward(usual_gpu, gpu));
        (frame > 0 && (long || long_gpu)).then(|| kept.clone())
    }

    /// How long present `n - 1` should have stayed, in ms.
    ///
    /// The interval between two presents shows the first of them; it is judged against the holds of its own presents, the
    /// larger of the two: with the frame step at 2 vsyncs every frame stays 33.3 ms, which is no dropped frame. At least one
    /// period of the target (33.3 ms when the game itself asks for 30).
    fn expected(&self, n: u64, target: i32) -> f64 {
        let hold = |n: u64| self.holds[n as usize % KEPT];
        let held = f64::from(hold(n).max(hold(n.wrapping_sub(1))).max(1)) * 1000.0 / 60.0;
        held.max(1000.0 / f64::from(target))
    }

    /// The summary's lines on frame intervals and screen times.
    fn shown(&self, frame: u64, host: &PnNvnFrameHost) -> Lines {
        let mut lines = Lines::new();
        let target = 1000.0 / f64::from(host.target);
        let frames = sorted(self.timings[FRAME].iter().copied());
        if !frames.is_empty() {
            lines.say(format_args!(
                "[nvn] frame interval up to frame {frame}: >{target:.1}ms {} / {} frames, p99 {:.2} ms",
                frames.iter().filter(|&&v| v > target).count(),
                frames.len(),
                percentile(&frames, 99)
            ));
        }
        let shown = || self.on_screen.iter().copied().filter(|&v| v > 0.0);
        let discarded = self.on_screen.iter().filter(|&&v| v < 0.0).count();
        let times = sorted(shown());
        if times.is_empty() {
            return lines;
        }
        // A dropped frame was on screen 1.5 times as long as it should have been. Paced by the host's own limiter a frame is
        // held as long as the game takes, so the hold of one interval would call every frame under 60 fps dropped: there it is
        // 1.5 times the limiter's period or this window's median, whichever is longer. That counts the hitches, not a steady
        // 36 fps.
        let late = if host.limit > 0 {
            let usual = times[times.len() / 2].max(1000.0 / f64::from(host.limit));
            shown().filter(|&v| v > usual * 1.5).count()
        } else {
            let pairs = self.on_screen.iter().zip(&self.expected);
            pairs.filter(|&(&v, &e)| v > 0.0 && v > e * 1.5).count()
        };
        lines.say(format_args!(
            "[nvn] on-screen up to frame {frame}: {} frames, dropped {} (discarded {discarded}), p99 {:.2} ms; footprint {:.0} MiB; brightness {:.2}; thermal {}",
            times.len() + discarded,
            late + discarded,
            percentile(&times, 99),
            host.memory,
            host.brightness,
            host.thermal
        ));
        lines
    }

    /// `DM_SLOWFRAME`: judges a frame. Without a window there is no screen time, and the time between presents stands in.
    fn slow(&mut self, frame: u64, window: bool, target: i32) -> String {
        let (shown, took) = (
            self.kept_value(frame, "@presented_ms"),
            self.kept_value(frame, "@frame_ms"),
        );
        let expected = match self.last_expected {
            e if e > 0.0 => e,
            _ => 1000.0 / f64::from(target),
        };
        let limit = expected * 1.5;
        let v = if window { shown } else { took };
        self.judged += u64::from(v != 0.0);
        let mut lines = String::new();
        if v > limit || (window && v < 0.0) {
            self.slow_ones += 1;
            let _ = write!(lines, "[slowframe]\t{frame}");
            for (name, v) in self.kept(frame) {
                if lines.len() >= 4096 - 64 {
                    break;
                }
                let _ = write!(lines, "\t{name}={v:.3}");
            }
            let earlier = frame.saturating_sub(3)..frame;
            let longest = earlier
                .map(|f| self.kept_value(f, "@frame_ms"))
                .fold(0.0, f64::max);
            let _ = write!(lines, "\t@prev3_max_frame_ms={longest:.3}");
            cut(&mut lines, 4096);
            lines.push('\n');
        }
        if frame % WINDOW as u64 == 0 {
            let _ = writeln!(
                lines,
                "[slowframe]\t#\tup to frame {frame}\tjudged={}\tslow={}\tcriterion={}",
                self.judged,
                self.slow_ones,
                if window {
                    "on-screen interval"
                } else {
                    "present call interval (no window)"
                }
            );
        }
        lines
    }

    /// How often each NVN function was called since the last frame.
    fn calls<'a>(&mut self, frame: u64, counts: impl Iterator<Item = (&'a str, u64)>) -> Lines {
        let mut lines = Lines::new();
        let (mut total, mut functions, mut line) = (0u64, 0, String::new());
        let listed = frame <= self.listed;
        for (i, (name, count)) in counts.enumerate() {
            if i == self.calls.len() {
                self.calls.push(0);
            }
            let made = count.wrapping_sub(std::mem::replace(&mut self.calls[i], count));
            if made == 0 {
                continue;
            }
            total += made;
            functions += 1;
            if let Some(tsv) = self.tsv.as_mut().filter(|_| self.with_calls) {
                let _ = writeln!(tsv, "{frame}\t{name}\t{made}");
            }
            if listed && line.len() < 8192 - 96 {
                let _ = write!(line, " {}={made}", name.get(3..).unwrap_or(name));
            }
        }
        let what = if frame == 0 { "init" } else { "frame" };
        if listed {
            lines.say(format_args!(
                "[nvn] {what} {frame}: {functions} functions {total} calls |{line}"
            ));
        } else if frame % WINDOW as u64 == 0 {
            lines.say(format_args!(
                "[nvn] frame {frame}: {functions} functions {total} calls"
            ));
        }
        lines
    }
}

/// This thread's guest waits, for a long frame's line: one whose thread neither ran nor waited on the GPU or the acquire stood
/// there, waiting for another thread of the game.
fn waits(n: &PnNvnFrame) -> String {
    if n.waited_for.is_null() {
        return String::new();
    }
    // SAFETY: a C string of the caller's, for this call.
    let what = unsafe { text(n.waited_for) };
    let colon = if what.is_empty() { "" } else { ": " };
    let mut line = format!(
        "; guest waits {:.1} (longest {:.1}{colon}{what}), sleeps {:.1}, service waits {:.1}",
        ms(n.waits),
        ms(n.longest_wait),
        ms(n.sleeps),
        ms(n.services)
    );
    cut(&mut line, 200);
    line
}

/// `DM_SLOWFRAME`, before the first row.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_setup(slow: bool) {
    stats().slow = slow;
}

/// `DM_NVN_FRAMES`, `DM_NVN_TSV_CALLS` and `DM_NVN_TSV` (null: no file), at the first present.
///
/// # Safety
/// `path` must be null or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_open(listed: u64, with_calls: bool, path: *const c_char) {
    let mut s = stats();
    (s.listed, s.with_calls) = (listed, with_calls);
    if path.is_null() {
        return;
    }
    // SAFETY: the caller's contract.
    let path = unsafe { text(path) };
    match File::create(path) {
        Ok(file) => {
            let mut tsv = BufWriter::new(file);
            let _ = tsv.write_all(b"# kind: nvn-per-frame  value = call count when name is an NVN function name; names starting with @ are timing probes (ms / count)\nframe\tname\tvalue\n");
            s.tsv = Some(tsv);
        }
        Err(_) => log(format_args!("[RED] cannot open {path}")),
    }
}

/// Writes out what the file does not have yet. 0: done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_flush() -> i32 {
    let flushed = stats().tsv.as_mut().is_some_and(|tsv| tsv.flush().is_ok());
    i32::from(!flushed)
}

/// A row of a frame.
///
/// # Safety
/// `name` must be a C string that lives as long as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_row(frame: u64, name: *const c_char, v: f64) {
    // SAFETY: the caller's contract.
    stats().row(frame, unsafe { text(name) }, v);
}

/// The readings of a frame, at its present.
///
/// # Safety
/// `n` must point to them, with its C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_frame(n: *const PnNvnFrame) {
    // SAFETY: the caller's contract.
    stats().frame(unsafe { &*n });
}

/// The GPU time of a frame 8 frames ago, negative when not known. For a long frame `note` gets its line, to which
/// `extra` adds the GPU's; null: no long-frame log (`DM_LONGFRAME=0`).
///
/// During the time a long frame comes out late, what stays on screen is the previous one; if that was a loading screen (or this
/// one is), all the player sees is the loading screen staying a bit longer.
///
/// # Safety
/// `extra` must write a C string of at most the bytes it is given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_gpu(
    frame: u64,
    gpu: f64,
    extra: unsafe extern "C" fn(frame: u64, out: *mut c_char, n: usize),
    note: Option<unsafe extern "C" fn(line: *const c_char)>,
) {
    let long = stats().is_long(frame, gpu);
    let (Some(l), Some(note)) = (long, note) else {
        return;
    };
    let mut more = [0; 360];
    // SAFETY: the caller's contract.
    let more = unsafe {
        extra(frame, more.as_mut_ptr(), more.len());
        text(more.as_ptr())
    };
    let mut line = format!(
        "frame {frame} ({:.2} s) whole frame {:.1} ms, submit+present {:.1} ms, GPU {gpu:.1} ms{more}; new pipelines {} + shader libraries {}, {:.1} ms in all; texture uploads {} first + {} re-uploads, {:.1} MB / {:.1} ms; draws with a hybrid pipeline {}{}",
        l.at_s,
        l.ms,
        l.submit_ms,
        l.pipelines,
        l.libraries,
        l.make_ms,
        l.uploads,
        l.reuploads,
        l.upload_mb,
        l.upload_ms,
        l.hybrid,
        l.why
    );
    cut(&mut line, 1700);
    if let Ok(line) = CString::new(line) {
        // SAFETY: the caller's contract.
        unsafe { note(line.as_ptr()) };
    }
}

/// A present: how many vsyncs it is held and its ticket (0: it showed nothing), by the window's count of presents.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_present(present: u64, hold: i32, ticket: u64) {
    let mut s = stats();
    let at = present as usize % KEPT;
    (s.holds[at], s.tickets[at]) = (hold, ticket);
    // The file is whole up to this frame, however the process ends.
    if let Some(tsv) = &mut s.tsv {
        let _ = tsv.flush();
    }
}

/// The ticket of one of the last presents.
///
/// A present's screen time is asked for by its ticket, which counts for the whole run, not by the window's count of presents:
/// that starts again at 1 when the game makes its window again (Final Fantasy Resonance when the operation mode changes). From
/// then on every frame read as "no reading" and the on-screen line stopped.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_ticket(present: u64) -> u64 {
    stats().tickets[present as usize % KEPT]
}

/// When present `n` and the one before it came on screen, in seconds (negative: dropped by the system, 0: not known), as rows
/// of `frame`. `start` is the process's start on the same clock, in ms.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_on_screen(
    frame: u64,
    n: u64,
    at: f64,
    before: f64,
    target: i32,
    start: f64,
) {
    let mut s = stats();
    let known = at > 0.0 && before > 0.0;
    let stayed = match (at < 0.0, known) {
        (true, _) => -1.0,
        (_, true) => (at - before) * 1e3,
        _ => 0.0,
    };
    if at < 0.0 || known {
        s.row(frame, "@presented_ms", stayed);
    }
    let expected = s.expected(n, target);
    s.last_expected = expected;
    if s.on_screen.len() < WINDOW {
        s.on_screen.push(stayed);
        s.expected.push(expected);
    }
    if at > 0.0 {
        s.row(frame, "@pres_at_ms", at * 1e3 - start);
    }
}

/// Judges a frame 8 frames ago, with `DM_SLOWFRAME`. `target` is the frame rate presentation aims at.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_judge(frame: u64, window: bool, target: i32) {
    let mut s = stats();
    if s.slow {
        let lines = s.slow(frame, window, target);
        drop(s);
        let _ = std::io::stderr().write_all(lines.as_bytes());
    }
}

/// The calls of the NVN functions since the last present: `n` counters `step` bytes apart from `counts`, and their names.
///
/// # Safety
/// `counts` must point to that many aligned counters, which other threads raise atomically, and `names` to as many C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_calls(
    frame: u64,
    counts: *mut u64,
    step: usize,
    names: *const *const c_char,
    n: usize,
) {
    // SAFETY: the caller's contract.
    let one = |i: usize| unsafe {
        let count = AtomicU64::from_ptr(counts.byte_add(i * step));
        (text(*names.add(i)), count.load(SeqCst))
    };
    let lines = stats().calls(frame, (0..n).map(one));
    lines.write();
}

/// `DM_NVN_PROF`: takes the ns each function took since the last present. `submit` is the function that replays; all others
/// record.
///
/// # Safety
/// `ticks` must point to `n` aligned counters, which other threads raise atomically, and `names` to as many C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_prof(
    frame: u64,
    ticks: *mut u64,
    names: *const *const c_char,
    n: usize,
    ns_per_tick: f64,
) {
    // SAFETY: the caller's contract.
    let name = |i: usize| unsafe { text(*names.add(i)) };
    let (mut recording, mut replay) = (0, 0);
    let mut lines = Lines::new();
    let mut s = stats();
    s.spent.resize(n, 0.0);
    for (i, spent) in s.spent.iter_mut().enumerate() {
        // SAFETY: as above.
        let took = unsafe { AtomicU64::from_ptr(ticks.add(i)) }.swap(0, SeqCst);
        *spent += took as f64;
        if name(i) == "nvnQueueSubmitCommands" {
            replay = took;
        } else {
            recording += took;
        }
    }
    if (frame + 1) % WINDOW as u64 == 0 {
        let mut spent: Vec<_> = std::mem::take(&mut s.spent)
            .into_iter()
            .enumerate()
            .collect();
        spent.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut line = String::new();
        for (i, ticks) in spent.into_iter().filter(|&(_, v)| v > 0.0).take(5) {
            let name = name(i);
            let took = ticks * ns_per_tick / 1e6;
            let _ = write!(line, " {} {took:.2} ms;", name.get(3..).unwrap_or(name));
        }
        lines.say(format_args!(
            "[nvn] translation layer top 5 by time (sum over the last 300 frames):{line}"
        ));
    }
    for (timing, row, ticks) in [
        (RECORDING, "@rec_ms", recording),
        (REPLAY, "@submit_ms", replay),
    ] {
        let took = ticks as f64 * ns_per_tick / 1e6;
        s.row(frame, row, took);
        s.timings[timing].push(took);
    }
    drop(s);
    lines.write();
}

/// Whether a summary is due after this many frames.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_due(frames: u64) -> bool {
    frames % WINDOW as u64 == 0
}

/// The summary's line of the timings.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_timings(frame: u64) {
    let mut line = String::new();
    for (name, timing) in TIMINGS.iter().zip(&stats().timings) {
        let v = sorted(timing.iter().copied());
        if let Some(most) = v.last() {
            let _ = write!(
                line,
                " {name} p50 {:.2} / p95 {:.2} / max {most:.2} ms ({} frames);",
                v[v.len() / 2],
                percentile(&v, 95),
                v.len()
            );
        }
    }
    log(format_args!("[nvn] timing up to frame {frame}:{line}"));
}

/// The summary's lines of the frame intervals and the time on screen. `times` takes the times on screen of the window (room for
/// 300); how many there are.
///
/// # Safety
/// `host` must point to the host's state, `times` to room for 300 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fs_shown(
    frame: u64,
    host: *const PnNvnFrameHost,
    times: *mut f64,
) -> u32 {
    let mut s = stats();
    // SAFETY: the caller's contract.
    let lines = s.shown(frame, unsafe { &*host });
    // SAFETY: as above.
    unsafe {
        times.copy_from_nonoverlapping(s.on_screen.as_ptr(), s.on_screen.len());
    }
    s.expected.clear();
    let n = s.on_screen.drain(..).count() as u32;
    drop(s);
    lines.write();
    n
}

/// The summary's line of what a frame's submits cost and drew, from the counts since the start; the timings start again.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fs_submits(frame: u64, cpu: u64, draws: u64) {
    let mut s = stats();
    let (frame_was, cpu_was, draws_was) = std::mem::replace(&mut s.summary, (frame, cpu, draws));
    s.timings.iter_mut().for_each(Vec::clear);
    drop(s);
    if frame_was != 0 && frame > frame_was && draws > draws_was {
        let frames = (frame - frame_was) as f64;
        log(format_args!(
            "[nvn] translation up to frame {frame}: submit per frame CPU {:.3} ms, {:.0} draws per frame",
            ms(cpu - cpu_was) / frames,
            (draws - draws_was) as f64 / frames
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(frame: u64, ms: u64) -> PnNvnFrame {
        // SAFETY: null pointers and zeros: a frame that did nothing.
        let none: PnNvnFrame = unsafe { std::mem::zeroed() };
        PnNvnFrame {
            frame,
            took: ms * 1_000_000,
            ..none
        }
    }

    /// The numbers of the frames of these lengths the long-frame log names.
    fn long(lengths: impl IntoIterator<Item = u64>) -> Vec<u64> {
        let mut s = Stats::new();
        let mut named = Vec::new();
        for (f, ms) in (1..).zip(lengths) {
            s.frame(&frame(f, ms));
            named.extend(s.is_long(f, 5.0).map(|l| l.frame));
        }
        named
    }

    #[test]
    fn a_frame_is_long_by_what_came_before_it() {
        let at_60 = std::iter::repeat_n(17, 40);
        let at_30 = std::iter::repeat_n(33, 100);
        assert_eq!(long(at_60.clone().chain([40]).chain(at_60.clone())), [41]);
        assert_eq!(long(at_60.clone().chain([19])), [], "under 20 ms");
        // A change to a steady 30 fps is named until the mean follows.
        let named = long(at_60.chain(at_30));
        assert!(named[0] == 41 && *named.last().unwrap() < 60, "{named:?}");
    }

    #[test]
    fn a_frame_should_stay_for_the_longer_hold_and_the_targets_period() {
        let mut s = Stats::new();
        s.holds[3..6].copy_from_slice(&[1, 2, 1]);
        let ms = |n, target| (s.expected(n, target) * 10.0).round() / 10.0;
        assert_eq!([3, 4, 5, 6].map(|n| ms(n, 60)), [16.7, 33.3, 33.3, 16.7]);
        assert_eq!(ms(3, 30), 33.3);
    }

    #[test]
    fn a_slow_frames_rows_are_those_of_its_frame() {
        let mut s = Stats::new();
        s.slow = true;
        for f in [1, 2, 17] {
            s.row(f, "@frame_ms", f as f64);
        }
        assert_eq!(s.kept_value(17, "@frame_ms"), 17.0);
        assert_eq!(s.kept(1), [], "17 took its place");
        assert_eq!(
            (s.kept_value(2, "@frame_ms"), s.kept_value(2, "@other")),
            (2.0, 0.0)
        );
    }

    #[test]
    fn the_file_has_every_frame_that_was_presented() {
        let path = std::env::temp_dir().join(format!("pn_nvn_fs_{}.tsv", std::process::id()));
        let name = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: C strings; the row's name is a constant.
        unsafe {
            pn_nvn_fs_open(0, false, name.as_ptr());
            pn_nvn_fs_row(7, c"@upload_ms".as_ptr(), 1.5);
        }
        pn_nvn_fs_present(7, 1, 1);
        let text = std::fs::read_to_string(&path).unwrap();
        stats().tsv = None;
        std::fs::remove_file(path).unwrap();
        assert!(text.ends_with("\n7\t@upload_ms\t1.500\n"), "{text}");
    }

    #[test]
    fn a_line_is_cut_between_characters() {
        let cut_to = |size| {
            let mut line = String::from("ab×c");
            cut(&mut line, size);
            line
        };
        assert_eq!([2, 4, 5, 9].map(cut_to), ["a", "ab", "ab×", "ab×c"]);
    }
}
