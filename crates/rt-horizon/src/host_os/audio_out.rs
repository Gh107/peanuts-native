// SPDX-License-Identifier: GPL-3.0-only
// The queues, the silent sink and what the hooks answer are from igawa6's C implementation in engine/host/hle_audio.c.
//! nn::audio's AudioOut: the game (FMOD's nx output layer) appends PCM buffers block by block; once played, the system puts them on the
//! "released" queue and signals the event. The host plays them through AAudio ([`device`]), or with `DM_AUDIO=0` a silent sink consumes
//! them in real time.
//!
//! The contents of AudioOut, AudioOutBuffer and AudioOutParameter are read and written only through the interfaces here; the host keeps an
//! [`Output`] of its own and writes only the front of the game's structs (AudioOut: the SDK's own fields, [`write_info`]).
//!
//! Which threads there are, and what each may touch:
//!
//! - One consumer an output: the device's callback, the feeder thread of its ring, or the silent sink. It alone moves `queue_head`,
//!   `released_tail` and [`Player`]. The outputs' lock ([`OUTPUTS`]) makes every change of the consumer, and a change waits until the old one
//!   has ended ([`Device::stop`], [`stop_silent`]). The consumer takes no lock, so ending it under that lock cannot deadlock.
//! - The game: appends and takes back under `Output::game`, which the consumer never takes.
//! - The notify thread: signals the game's event, so that the consumer does not.
//! - The watchdog, one for all: looks after streams that stopped calling back, and writes the statistics lines.

mod device;
mod resample;
mod stream;
#[cfg(test)]
pub(super) mod tests;

use super::native::{
    HostMutex, HostThread, QOS_USER_INTERACTIVE, Semaphore, call_site, helper_class,
    raise_to_audio, sleep_us,
};
use super::sched::{
    Conceal, Depth, pn_sched_audio_conceal_fill, pn_sched_audio_depth_in_effect,
    pn_sched_audio_depth_window,
};
use super::{Text, die, from_call_site, from_call_site_on_big_stack, takeovers};
use crate::audren_mix::pn_hz_audioout_downmix;
use device::{Device, OK};
use rt_config::env_store;
use rt_config::log::log;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Write;
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
};
use std::sync::{Mutex, Once, OnceLock};

unsafe extern "C" {
    // hle_thread.c, guest_clock.rs, objmap.rs
    fn hle_signal_system_event(event: *mut c_void);
    fn hle_signal_bound_system_event(event: *mut c_void) -> c_int;
    fn hle_clear_system_event(event: *mut c_void);
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    safe fn dm_guest_suspended() -> c_int;
    safe fn now_ns() -> u64;
    safe fn objmap_get(guest: *const c_void) -> *mut c_void;
    safe fn objmap_put(guest: *const c_void, host: *mut c_void);
    safe fn objmap_del(guest: *const c_void) -> *mut c_void;
}

const RATE: i32 = 48000;
/// The most channels an AudioOut takes (the silent sink's scratch holds that many).
const MOST_CHANNELS: usize = 8;
const FORMAT_PCM16: i32 = 2;
/// The SDK's playback states.
const STARTED: i32 = 0;
const STOPPED: i32 = 1;
/// The buffers in flight: the game must take one back before it can append again, so the released queue needs no more places.
const PLACES: usize = 64;
/// The outputs that can be open at once.
const MOST_OUTPUTS: usize = 8;
/// 5 ms of silence at a time.
const SINK_FRAMES: usize = RATE as usize / 200;
const UNITY: u32 = 1.0f32.to_bits();
const RES_OK: u32 = 0;
const RES_FAIL: u32 = 0x2a2;

/// The first 24 bytes of the game's AudioOutBuffer.
#[repr(C)]
pub(super) struct Block {
    pub data: *mut c_void,
    pub capacity: u64,
    pub size: u64,
}

/// One producer and one consumer of buffers.
struct Queue {
    places: [AtomicPtr<Block>; PLACES],
    head: AtomicU32,
    tail: AtomicU32,
}

impl Queue {
    const fn new() -> Self {
        Self {
            places: [const { AtomicPtr::new(null_mut()) }; PLACES],
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
        }
    }

    fn place(&self, position: u32) -> &AtomicPtr<Block> {
        &self.places[position as usize % PLACES]
    }

    fn len(&self) -> u32 {
        let tail = self.tail.load(Acquire);
        tail.wrapping_sub(self.head.load(Acquire))
    }

    /// The producer's; `false` when it is full.
    fn push(&self, block: *mut Block) -> bool {
        let tail = self.tail.load(Relaxed);
        if tail.wrapping_sub(self.head.load(Acquire)) >= PLACES as u32 {
            return false;
        }
        self.place(tail).store(block, Relaxed);
        self.tail.store(tail.wrapping_add(1), Release);
        true
    }

    /// The consumer's.
    fn pop(&self) -> Option<*mut Block> {
        let head = self.head.load(Relaxed);
        if head == self.tail.load(Acquire) {
            return None;
        }
        let block = self.place(head).load(Relaxed);
        self.head.store(head.wrapping_add(1), Release);
        Some(block)
    }
}

/// A window of callbacks, for the statistics line.
#[derive(Clone, Copy, Default)]
struct Stats {
    calls: u64,
    count: u64,
    queued: u64,
    underruns: u64,
    zero_bytes: u64,
    frames_min: u32,
    frames_max: u32,
}

/// What belongs to the output's consumer.
#[derive(Default)]
struct Player {
    /// Bytes already played of the current block.
    position: u64,
    conceal: Conceal,
    window: Stats,
    /// The underruns and their bytes when the window began.
    under_before: (u64, u64),
}

pub(super) struct Output {
    /// The game's SystemEvent, signalled whenever a buffer is released; null for a game that polls, and for the host's own output.
    event: *mut c_void,
    channels: i32,
    /// Open sequence number (`#N` in the log): tells simultaneous outputs apart, such as Engage's Wwise and Unity's built-in FMOD.
    id: i32,
    /// The in-process audio renderer's output ([`dm_pcmout_open`]): no feeder ring by default.
    host_out: bool,
    state: AtomicI32,
    /// SetAudioOutVolume's gain as float bits, applied to the samples as they are pulled.
    volume: AtomicU32,
    /// Appended and not played: from the game to the consumer.
    queue: Queue,
    /// Played: from the consumer to the game.
    released: Queue,
    /// Append against take back and stop, on the game's side.
    game: HostMutex<()>,
    notify: Semaphore,
    notify_run: AtomicBool,
    notify_pending: AtomicBool,
    notify_armed: AtomicBool,
    /// Signalled for each release of a host output, so that the renderer sleeps instead of polling ([`dm_pcmout_wait`]).
    release: OnceLock<Semaphore>,
    /// Start, Stop and Close lines logged so far.
    notes: AtomicI32,
    /// Times the queue was empty when the callback needed data, and the bytes zero-filled then.
    under: AtomicU64,
    under_bytes: AtomicU64,
    /// Callbacks of the device: the watchdog's evidence that it still plays.
    callbacks: AtomicU64,
    /// Bytes consumed from the game's buffers since the open.
    played: AtomicU64,
    /// The depth rule's blocks after the last window, for the in-process renderer ([`dm_pcmout_depth`]).
    depth: AtomicU32,
    silent_run: AtomicBool,
    player: UnsafeCell<Player>,
    /// A window for the watchdog or Close, there while `report_pending` is set: the consumer writes it only when it is not.
    report: UnsafeCell<Stats>,
    report_pending: AtomicBool,
}
// SAFETY: the cells have one owner at a time, as their comments say.
unsafe impl Sync for Output {}

/// What consumes an output's queue.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Consumer {
    Nobody,
    Device,
    SilentSink,
}

/// An open output with what only the outputs' lock may change.
struct Entry {
    output: *const Output,
    device: Option<Box<Device>>,
    /// Start, Stop and the suspend act on it rather than deriving it from the state again.
    consumer: Consumer,
    silent: Option<HostThread>,
    notify: Option<HostThread>,
    /// The watchdog's: the callback count last seen, and when it last moved.
    seen: u64,
    seen_at: u64,
    /// When the device was last started.
    started_at: u64,
    /// The device stopped calling back, or would not start: the silent sink stands in, and the watchdog tries the device again at
    /// `retry_at`, backing off.
    stalled: bool,
    retry_ms: i32,
    retry_at: u64,
    depth: Depth,
}
// SAFETY: its output is shared, and its device is only touched under the lock (and by its own threads).
unsafe impl Send for Entry {}

struct Outputs {
    entries: [Option<Entry>; MOST_OUTPUTS],
    suspended: bool,
}

/// The open outputs, suspended and resumed all at once by the front end. The lock also serializes every change of a consumer. Start used to
/// mark the output started and pick its consumer outside it: a suspend in between started a silent sink, then Start started a second one
/// over the same single-consumer queues (or the device beside it); a Stop racing a suspend joined a sink that never existed.
static OUTPUTS: HostMutex<Outputs> = HostMutex::new(Outputs {
    entries: [const { None }; MOST_OUTPUTS],
    suspended: false,
});

impl Outputs {
    fn entry(&mut self, output: &Output) -> &mut Entry {
        let mine = |entry: &&mut Entry| std::ptr::eq(entry.output, output);
        match self.entries.iter_mut().flatten().find(mine) {
            Some(entry) => entry,
            None => die(format_args!("AudioOut #{} is not open", output.id)),
        }
    }
}

fn output<'a>(object: *const c_void) -> &'a Output {
    // SAFETY: null or the output `open` put there; it goes in Close, after which a game does not use the object.
    match unsafe { objmap_get(object).cast::<Output>().as_ref() } {
        Some(output) => output,
        None => die(format_args!(
            "AudioOut {object:p} was not created by the host"
        )),
    }
}

/// A stop or the like that the host itself asks for has a null call site.
fn note(output: &Output, what: &str, from: *const c_void) {
    if output.notes.load(Relaxed) >= 32 {
        return;
    }
    // middleware calls them only at init, suspend and resume: more means it keeps toggling
    let last = output.notes.fetch_add(1, Relaxed) == 31;
    log(format_args!(
        "audio #{} {what} (call site {}){}",
        output.id,
        call_site(from),
        if last {
            "; not logged from here on"
        } else {
            ""
        }
    ));
}

impl Output {
    fn new(event: *mut c_void, channels: i32, id: i32, host_out: bool) -> Self {
        Self {
            event,
            channels,
            id,
            host_out,
            state: AtomicI32::new(STOPPED),
            volume: AtomicU32::new(UNITY),
            queue: Queue::new(),
            released: Queue::new(),
            game: HostMutex::new(()),
            notify: Semaphore::new(),
            notify_run: AtomicBool::new(true),
            notify_pending: AtomicBool::new(false),
            notify_armed: AtomicBool::new(false),
            release: OnceLock::new(),
            notes: AtomicI32::new(0),
            under: AtomicU64::new(0),
            under_bytes: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            played: AtomicU64::new(0),
            depth: AtomicU32::new(0),
            silent_run: AtomicBool::new(false),
            player: UnsafeCell::default(),
            report: UnsafeCell::default(),
            report_pending: AtomicBool::new(false),
        }
    }

    fn notify_release(&self) {
        if let Some(release) = self.release.get() {
            release.signal();
        }
        if self.event.is_null() {
            return; // outputs without one (the host's, games that poll) need no wake-up
        }
        self.notify_pending.store(true, Release);
        if !self.notify_armed.swap(true, AcqRel) {
            self.notify.signal();
        }
    }

    fn count_underrun(&self, bytes: u64) {
        self.under.fetch_add(1, SeqCst);
        self.under_bytes.fetch_add(bytes, SeqCst);
    }

    /// The callback's, for the watchdog's statistics line.
    ///
    /// # Safety
    /// The consumer's.
    unsafe fn count_callback(&self, frames: u32) {
        // SAFETY: the consumer's own.
        let player = unsafe { &mut *self.player.get() };
        let window = &mut player.window;
        if window.calls == 0 || frames < window.frames_min {
            window.frames_min = frames;
        }
        window.frames_max = window.frames_max.max(frames);
        window.queued += u64::from(self.queue.len());
        window.count += 1;
        window.calls += 1;
        if window.calls % 2000 == 0 && !self.report_pending.load(Acquire) {
            let under = (self.under.load(SeqCst), self.under_bytes.load(SeqCst));
            let before = std::mem::replace(&mut player.under_before, under);
            let report = Stats {
                underruns: under.0 - before.0,
                zero_bytes: under.1 - before.1,
                ..*window
            };
            // SAFETY: nobody reads it while nothing is pending.
            unsafe { *self.report.get() = report };
            self.report_pending.store(true, Release);
            *window = Stats {
                calls: window.calls,
                frames_min: u32::MAX,
                ..Stats::default()
            };
        }
    }

    /// Takes `bytes` from the queue into `out`; a block played to its end goes to the released queue. With `pad` (the callback's) a short
    /// queue is counted and filled up with silence; without it (the feeder's) it is not. Returns the bytes made.
    ///
    /// # Safety
    /// The consumer's; `out` has room for `bytes` and is aligned for samples, and the game keeps an appended buffer until it takes it back.
    unsafe fn pull(&self, out: *mut u8, bytes: u64, pad: bool) -> u64 {
        // SAFETY: the consumer's own.
        let player = unsafe { &mut *self.player.get() };
        let (mut to, mut left) = (out, bytes);
        let mut released = false;
        let mut head = self.queue.head.load(Relaxed);
        while left > 0 {
            let empty = head == self.queue.tail.load(Acquire);
            if empty || self.state.load(Acquire) != STARTED {
                if pad {
                    if empty && self.state.load(Acquire) == STARTED {
                        self.count_underrun(left);
                    }
                    // SAFETY: the rest of `out`.
                    unsafe { to.write_bytes(0, left as usize) };
                }
                break;
            }
            let block = self.queue.place(head).load(Relaxed);
            // SAFETY: the game's buffer, with `size` bytes at `data`.
            unsafe {
                let size = (*block).size;
                let n = (size.wrapping_sub(player.position)).min(left);
                let from = (*block).data.cast::<u8>().add(player.position as usize);
                std::ptr::copy_nonoverlapping(from, to, n as usize);
                to = to.add(n as usize);
                left -= n;
                player.position += n;
                if player.position < size {
                    continue;
                }
            }
            if !self.released.push(block) {
                die(format_args!("AudioOut released queue overflow"));
            }
            head = head.wrapping_add(1);
            self.queue.head.store(head, Release);
            player.position = 0;
            released = true;
        }
        let taken = bytes - left;
        let samples = out.cast::<i16>();
        if pad && self.channels > 0 && env_store::audio_conceal() {
            let frame = 2 * self.channels as u64;
            // SAFETY: the frames taken, then the zeroed ones: fade in after a gap, fade out into this one.
            unsafe {
                pn_sched_audio_conceal_fill(
                    &mut player.conceal,
                    samples,
                    taken / frame,
                    left / frame,
                    self.channels as u32,
                );
            }
        }
        let made = if pad { bytes } else { taken };
        let volume = self.volume.load(Relaxed);
        if volume != UNITY {
            // as the audout session applies it to the PCM16 it plays; saturating
            let volume = f32::from_bits(volume);
            for i in 0..(made / 2) as usize {
                // SAFETY: a sample made above.
                unsafe {
                    let sample = samples.add(i);
                    *sample = (f32::from(*sample) * volume) as i16;
                }
            }
        }
        self.played.fetch_add(taken, Relaxed);
        if released {
            self.notify_release();
        }
        made
    }

    /// The channels of its stream. A six-channel output (front-left front-right center LFE back-left back-right) goes to the device as
    /// stereo, downmixed here with the audio renderer's default Q15 coefficients: a device's own 6 → 2 mapping can keep only the front pair,
    /// so voices on the center (Luigi's Mansion 3) and the back channels were silent.
    fn device_channels(&self) -> i32 {
        if self.channels == 6 { 2 } else { self.channels }
    }

    /// [`Self::pull`] in the device's channels. The queue still takes all six guest channels, in blocks through a stack buffer.
    ///
    /// # Safety
    /// As [`Self::pull`].
    unsafe fn pull_for_device(&self, out: *mut u8, bytes: u64, pad: bool) -> u64 {
        const FRAMES: usize = 128;
        if self.channels != 6 {
            // SAFETY: the caller's contract.
            return unsafe { self.pull(out, bytes, pad) };
        }
        let mut guest = [0i16; FRAMES * 6];
        let guest = guest.as_mut_ptr();
        let mut to = out.cast::<i16>();
        let frames = bytes / 4;
        let mut left = frames;
        while left > 0 {
            let want = left.min(FRAMES as u64);
            // SAFETY: the buffer holds FRAMES guest frames, and `to` has `left` of the device's.
            let got = unsafe {
                let got = self.pull(guest.cast(), want * 12, pad) / 12;
                pn_hz_audioout_downmix(guest, to, got as usize);
                to = to.add(2 * got as usize);
                got
            };
            left -= got;
            if got < want {
                break; // nothing more is queued: these were the last frames made
            }
        }
        (frames - left) * 4
    }

    /// A finished window, for the log; the depth rule sees its underruns.
    fn take_report(&self, depth: &mut Depth) -> Option<Report> {
        if !self.report_pending.load(Acquire) {
            return None;
        }
        // SAFETY: pending: the consumer leaves it alone.
        let stats = unsafe { *self.report.get() };
        let blocks = pn_sched_audio_depth_window(depth, stats.underruns as u32);
        self.depth.store(blocks, Relaxed);
        self.report_pending.store(false, Release);
        Some(Report {
            stats,
            id: self.id,
            channels: self.channels,
            blocks,
        })
    }

    /// After the consumer has stopped, returns even its partly played buffer. FMOD can wait for these releases before it joins its output
    /// thread (Pokémon Brilliant Diamond 1.0.0). Buffers appended while already stopped belong to the next Start, so only a change from
    /// started to stopped, or a flush, calls it. The outputs' lock keeps a consumer out, `game` an append and a take.
    fn release_pending(&self) {
        let game = self.game.lock();
        let mut any = false;
        while let Some(block) = self.queue.pop() {
            if !self.released.push(block) {
                die(format_args!(
                    "AudioOut released queue overflow while stopping"
                ));
            }
            any = true;
        }
        // SAFETY: there is no consumer.
        unsafe { (*self.player.get()).position = 0 };
        drop(game);
        if any {
            self.notify_release();
        }
    }

    fn append(&self, block: *mut Block) -> bool {
        let _game = self.game.lock();
        // Both counters belong to the game under this lock. Moving a buffer to the
        // release ring does not free its place until the game collects it.
        let issued = self.queue.tail.load(Relaxed);
        let returned = self.released.head.load(Relaxed);
        issued.wrapping_sub(returned) < PLACES as u32 && self.queue.push(block)
    }

    fn has_released(&self) -> bool {
        self.released.head.load(Relaxed) != self.released.tail.load(Acquire)
    }

    fn take_released(&self) -> *mut Block {
        let _game = self.game.lock();
        self.released.pop().unwrap_or(null_mut())
    }
}

/// Signals the game's event for the consumer: its audio thread waits on it.
extern "C" fn notify(output: *mut c_void) -> *mut c_void {
    // SAFETY: Close joins this thread before the output goes.
    let output = unsafe { &*output.cast::<Output>() };
    helper_class(QOS_USER_INTERACTIVE);
    raise_to_audio();
    loop {
        output.notify.wait_ns(-1);
        if output.notify_pending.swap(false, AcqRel) && !output.event.is_null() {
            // SAFETY: the game's event, there until it closed the output.
            unsafe { hle_signal_system_event(output.event) };
        }
        // An exchange, not a store: it acquires a producer that saw the old `armed`, so that the look at `pending` below cannot miss its
        // release. With a store, pending and not armed was possible with both sides asleep.
        output.notify_armed.swap(false, AcqRel);
        if !output.notify_run.load(Acquire) {
            return null_mut();
        }
        if output.notify_pending.load(Acquire) && !output.notify_armed.swap(true, AcqRel) {
            output.notify.signal();
        }
    }
}

/// The silent sink consumes 5 ms at a time in real time. When it is more than 100 ms behind (the process was stopped), it counts from now
/// and does not make up the time: that would release all of the game's buffers at once and log hundreds of underruns, and a suspended
/// console does not play that stretch either.
extern "C" fn silent_sink(output: *mut c_void) -> *mut c_void {
    // SAFETY: `stop_silent` joins this thread before the output goes.
    let output = unsafe { &*output.cast::<Output>() };
    let mut scratch = [0i16; SINK_FRAMES * MOST_CHANNELS];
    helper_class(QOS_USER_INTERACTIVE);
    let bytes = (SINK_FRAMES * 2) as u64 * output.channels as u64;
    let mut time = now_ns();
    while output.silent_run.load(Acquire) {
        // The app is suspended: the game's audio threads stand still and nothing needs pacing. It looks again every 100 ms and starts its
        // count afresh on the resume.
        if dm_guest_suspended() != 0 {
            sleep_us(100_000);
            time = now_ns();
            continue;
        }
        time += 5_000_000;
        let now = now_ns();
        if time > now {
            sleep_us(((time - now) / 1000) as u32);
        } else if now - time > 100_000_000 {
            time = now;
        }
        // SAFETY: the consumer while it runs; `open` lets no more channels in than the scratch holds.
        unsafe { output.pull(scratch.as_mut_ptr().cast(), bytes, true) };
    }
    null_mut()
}

impl Entry {
    fn new(output: *const Output, device: Option<Box<Device>>, notify: Option<HostThread>) -> Self {
        Self {
            output,
            device,
            notify,
            consumer: Consumer::Nobody,
            silent: None,
            seen: 0,
            seen_at: 0,
            started_at: 0,
            stalled: false,
            retry_ms: 0,
            retry_at: 0,
            depth: Depth::default(),
        }
    }

    fn output(&self) -> &'static Output {
        // SAFETY: an output leaves the registry before it is freed.
        unsafe { &*self.output }
    }

    fn start_silent(&mut self) {
        self.output().silent_run.store(true, Release);
        self.silent = HostThread::start(silent_sink, self.output.cast_mut().cast(), 0);
        self.consumer = Consumer::SilentSink;
    }

    fn stop_silent(&mut self) {
        self.output().silent_run.store(false, Release);
        if let Some(thread) = self.silent.take() {
            thread.join();
        }
        self.consumer = Consumer::Nobody;
    }

    fn stop_device(&mut self) {
        if let Some(device) = &self.device {
            device.stop();
        }
        self.consumer = Consumer::Nobody;
    }

    fn stop(&mut self) {
        match self.consumer {
            Consumer::Nobody => {}
            Consumer::Device => self.stop_device(),
            Consumer::SilentSink => self.stop_silent(),
        }
    }

    /// Starts the device of an output nobody consumes. When it refuses (a call holds the sound, or the device is changing), the silent sink
    /// stands in and the watchdog tries again.
    fn start_device(&mut self, now: u64) {
        let result = self.device.as_ref().map_or(-1, |device| device.start());
        self.seen = self.output().callbacks.load(Relaxed);
        self.seen_at = now;
        self.started_at = now_ns(); // opening it can take a second itself
        if result == OK {
            self.consumer = Consumer::Device;
            self.stalled = false;
            return;
        }
        self.start_silent();
        if !self.stalled {
            self.stalled = true;
            self.retry_ms = 1000;
            log(format_args!(
                "[RED] audio #{}: the AudioUnit did not start (status {result}): the silent sink stands in, retrying",
                self.output().id
            ));
        } else if self.retry_ms < 8000 {
            self.retry_ms *= 2;
        }
        self.retry_at = now + self.retry_ms as u64 * 1_000_000;
    }

    fn start(&mut self, suspended: bool) {
        if self.device.is_some() && !suspended {
            self.stalled = false;
            self.start_device(now_ns());
        } else {
            self.start_silent();
        }
    }

    /// The watchdog's look at one output.
    fn watch(&mut self, now: u64, suspended: bool) {
        let Some(device) = &self.device else { return };
        let output = self.output();
        let calls = output.callbacks.load(Relaxed);
        let lost = device.lost.load(SeqCst);
        if self.consumer != Consumer::Device || suspended {
            if suspended {
                (self.seen, self.seen_at) = (calls, now);
            }
        } else if lost
            || (calls == self.seen && now.wrapping_sub(self.seen_at) > env_store::audio_stall_ns())
        {
            log(format_args!(
                "[RED] audio #{}: the device has not called back for {:.0} ms while playing{}: the silent sink stands in, retrying the AudioUnit",
                output.id,
                now.wrapping_sub(self.seen_at) as f64 / 1e6,
                if lost { " (stream lost/error)" } else { "" }
            ));
            self.stop_device();
            self.start_silent();
            self.stalled = true;
            // A stream lost after more than a second is a new route (headphones out, a Bluetooth headset on): the look below opens a stream
            // on it at once. It used to wait a second in silence.
            if lost && now.wrapping_sub(self.started_at) > 1_000_000_000 {
                self.retry_ms = 500;
                self.retry_at = now;
            } else {
                self.retry_ms = match self.retry_ms {
                    0 => 1000,
                    ms @ ..8000 => ms * 2,
                    _ => 8000,
                };
                self.retry_at = now + self.retry_ms as u64 * 1_000_000;
            }
        } else if calls != self.seen {
            self.retry_ms = 0;
            (self.seen, self.seen_at) = (calls, now);
        }
        if self.stalled
            && self.consumer == Consumer::SilentSink
            && !suspended
            && now >= self.retry_at
        {
            self.stop_silent();
            self.start_device(now);
            if self.consumer == Consumer::Device {
                log(format_args!("audio #{}: AudioUnit restarted", output.id));
            }
        }
    }
}

/// A finished window of one output: it owns every argument of its line, so that a slow log cannot hold up the outputs' lock or keep a
/// closed output.
struct Report {
    stats: Stats,
    id: i32,
    channels: i32,
    blocks: u32,
}

impl Report {
    fn write(&self) {
        let s = &self.stats;
        log(format_args!(
            "audio #{} device callbacks {}: {}–{} frames each, {:.1} blocks queued on average at callback; in these {}, {} underruns, {:.1} ms zero-padded; the depth rule (rt-scheduler; 0: not linked) says {} blocks (kept in flight by the in-process renderer with DM_AUDIO_DEPTH=1)",
            self.id,
            s.calls,
            s.frames_min,
            s.frames_max,
            s.queued as f64 / s.count as f64,
            s.count,
            s.underruns,
            s.zero_bytes as f64 / (2.0 * f64::from(self.channels)) / (f64::from(RATE) / 1000.0),
            self.blocks
        ));
    }
}

/// Looks after the outputs on a device: a stream that is started while the app is in focus must keep calling back. Without it the output's
/// buffers were never released, and a game whose audio thread waits for them (Wwise's poll-only output, FMOD) stayed silent for good. After
/// `DM_AUDIO_STALL_MS` (default 3000) without a callback the silent sink takes over, so that the game's audio keeps its real-time pace, and
/// the stream is tried again after 1, 2, 4 and 8 s. The time is read under the lock, as [`Entry::start_device`] stamps it there: read before
/// it, it was older than the stamp of a stream just started.
extern "C" fn watchdog(_: *mut c_void) -> *mut c_void {
    loop {
        // suspended: every 0.5 s, the outputs stand still
        let slow = if dm_guest_suspended() != 0 { 10 } else { 1 };
        sleep_us(slow * 50_000);
        let mut outputs = OUTPUTS.lock();
        let now = now_ns();
        let suspended = outputs.suspended;
        for entry in outputs.entries.iter_mut().flatten() {
            entry.watch(now, suspended);
        }
        let reports = std::array::from_fn::<_, MOST_OUTPUTS, _>(|i| {
            let entry = outputs.entries[i].as_mut()?;
            entry.output().take_report(&mut entry.depth)
        });
        drop(outputs);
        reports.iter().flatten().for_each(Report::write);
    }
}

fn start_watchdog() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Some(thread) = HostThread::start(watchdog, null_mut(), 0) {
            thread.detach();
        }
    });
}

/// Opening a stream takes more stack than some game threads have (Super Mario 3D World's save thread: 8 KB in all; Pokémon: Let's Go
/// overflowed here), so it is done on a host thread. A missing device does not fail it: the output then has no stream, and each start tries
/// to open one.
fn open_device(output: *const Output) -> Box<Device> {
    extern "C" fn open(device: *mut c_void) -> *mut c_void {
        // SAFETY: joined below, while the device is there.
        unsafe { &*device.cast::<Device>() }.open();
        null_mut()
    }
    // SAFETY: the output just made.
    let channels = unsafe { &*output }.device_channels();
    let device = Box::new(Device::new(output, channels));
    let argument = std::ptr::from_ref(&*device).cast_mut().cast();
    match HostThread::start(open, argument, 0) {
        Some(thread) => thread.join_as_host_work(),
        None => die(format_args!("AudioUnit setup: cannot start its thread")),
    }
    device
}

/// The front of the game's AudioOut as the SDK's OpenAudioOut fills it from the service's answer: sample rate, channel count, sample
/// format, state (+0 / +4 / +8 / +0xc, the same in SDK 8, 12, 18 and 20; its getters are single loads from there); CloseAudioOut sets the
/// state to stopped and leaves the rest. Code outside the SDK reads these fields too: middleware that checks the first word before it stops
/// and closes its output skipped the close while the host left it zero, freed the PCM buffers, and the host's consumer read freed memory
/// (Luigi's Mansion 3).
///
/// # Safety
/// `object` is an AudioOut of the game's.
unsafe fn write_info(object: *mut c_void, channels: i32, state: i32) {
    // SAFETY: the caller's contract.
    unsafe {
        object
            .cast::<[i32; 4]>()
            .write([RATE, channels, FORMAT_PCM16, state])
    };
}

/// AudioOutParameter: a 32-bit sample rate, a 16-bit channel count and the rest; 0 is the system's default, 48 kHz and 2 channels.
///
/// # Safety
/// `object` is an AudioOut of the game's, `event` null or an event of its, `name` null or a C string, `parameter` an AudioOutParameter.
/// `from` is null for the host's own output.
unsafe fn open(
    object: *mut c_void,
    event: *mut c_void,
    name: *const c_char,
    parameter: *const u8,
    from: *const c_void,
) -> u32 {
    static OPENED: AtomicI32 = AtomicI32::new(0);
    // SAFETY: the caller's contract.
    let (rate, channels) = unsafe {
        (
            parameter.cast::<i32>().read_unaligned(),
            parameter.add(4).cast::<u16>().read_unaligned(),
        )
    };
    let channels = if channels == 0 {
        2
    } else {
        i32::from(channels)
    };
    if channels > MOST_CHANNELS as i32 {
        log(format_args!(
            "[RED] AudioOut channel count {channels}: not supported ({MOST_CHANNELS} at most), the open fails"
        ));
        return RES_FAIL;
    }
    if rate != 0 && rate != RATE {
        die(format_args!(
            "AudioOut sample rate {rate} not supported (48 kHz only)"
        ));
    }
    let id = OPENED.fetch_add(1, SeqCst);
    let new = Box::into_raw(Box::new(Output::new(event, channels, id, from.is_null())));
    let notify_thread = HostThread::start(notify, new.cast(), 0);
    if !event.is_null() {
        // a kernel event (auto-clear), bound on the game's thread; the notify thread signals it
        // SAFETY: the game's event.
        unsafe { hle_bind_system_event(event, 1) };
    }
    let real = env_store::audio_output();
    log(format_args!(
        "audio #{id} OpenAudioOut {} channels {channels} {}{} (call site {})",
        if name.is_null() {
            Text(c"(default)".as_ptr())
        } else {
            Text(name)
        },
        if real { "real output" } else { "silent sink" },
        if event.is_null() {
            ", no release event (the game polls)"
        } else {
            ""
        },
        call_site(from)
    ));
    // The helper thread ends before the front end or the watchdog can find this output. Outside the outputs' lock: the join can give the
    // guest core away.
    let device = real.then(|| open_device(new));
    objmap_put(object, new.cast());
    let mut outputs = OUTPUTS.lock();
    match outputs.entries.iter_mut().find(|entry| entry.is_none()) {
        Some(free) => *free = Some(Entry::new(new, device, notify_thread)),
        None => die(format_args!(
            "more than {MOST_OUTPUTS} AudioOuts open at once"
        )),
    }
    drop(outputs);
    if real {
        start_watchdog();
    }
    // SAFETY: the caller's contract.
    unsafe { write_info(object, channels, STOPPED) };
    RES_OK
}

unsafe extern "C" fn open_named(
    object: *mut c_void,
    event: *mut c_void,
    name: *const c_char,
    parameter: *const u8,
    from: *const c_void,
) -> u32 {
    // SAFETY: the game's, as the SDK takes them.
    unsafe { open(object, event, name, parameter, from) }
}

unsafe extern "C" fn open_without_event(
    object: *mut c_void,
    name: *const c_char,
    parameter: *const u8,
    from: *const c_void,
) -> u32 {
    // SAFETY: as above.
    unsafe { open(object, null_mut(), name, parameter, from) }
}

unsafe extern "C" fn open_default(
    object: *mut c_void,
    event: *mut c_void,
    parameter: *const u8,
    from: *const c_void,
) -> u32 {
    // SAFETY: as above.
    unsafe { open(object, event, null(), parameter, from) }
}

unsafe extern "C" fn open_default_without_event(
    object: *mut c_void,
    parameter: *const u8,
    from: *const c_void,
) -> u32 {
    // SAFETY: as above.
    unsafe { open(object, null_mut(), null(), parameter, from) }
}

extern "C" fn start(object: *mut c_void, from: *const c_void) -> u32 {
    let output = output(object);
    let mut outputs = OUTPUTS.lock();
    let suspended = outputs.suspended;
    let was = output.state.swap(STARTED, AcqRel);
    let what = if was == STARTED {
        "Start (already playing)"
    } else if suspended {
        "Start (app in the background: the silent sink takes over for now)"
    } else {
        "Start"
    };
    note(output, what, from);
    if was != STARTED {
        outputs.entry(output).start(suspended);
    }
    RES_OK
}

/// `from` null: the stop inside Close, which has no line of its own.
fn stop_playing(object: *mut c_void, from: *const c_void) {
    let output = output(object);
    let mut outputs = OUTPUTS.lock();
    let was = output.state.swap(STOPPED, AcqRel);
    if !from.is_null() {
        let what = if was == STARTED {
            "Stop"
        } else {
            "Stop (already stopped)"
        };
        note(output, what, from);
    }
    // the device, or the silent sink (including one that took over during a suspend)
    outputs.entry(output).stop();
    if was == STARTED {
        output.release_pending();
    }
}

extern "C" fn stop(object: *mut c_void, from: *const c_void) {
    stop_playing(object, from);
}

unsafe extern "C" fn close(object: *mut c_void, from: *const c_void) {
    note(output(object), "Close", from);
    stop_playing(object, null());
    let closed = objmap_del(object).cast::<Output>();
    // SAFETY: `open` made it, and it stays until the last line here: no call of the game's for it is under way in its Close.
    let output = unsafe { &*closed };
    let notify = OUTPUTS.lock().entry(output).notify.take();
    output.notify_run.store(false, Release);
    output.notify.signal();
    if let Some(thread) = notify {
        thread.join();
    }
    let mut outputs = OUTPUTS.lock();
    let mut mine = None;
    for entry in &mut outputs.entries {
        if entry.as_ref().is_some_and(|entry| entry.output == closed) {
            mine = entry.take();
        }
    }
    let report = mine
        .as_mut()
        .and_then(|entry| output.take_report(&mut entry.depth));
    drop(outputs);
    if let Some(report) = report {
        report.write();
    }
    if let Some(device) = mine.and_then(|entry| entry.device) {
        device.close();
    }
    let channels = output.channels;
    // SAFETY: nobody has it any more: not the game's object, not the registry, and its threads have ended. The object is the game's.
    unsafe {
        drop(Box::from_raw(closed));
        write_info(object, channels, STOPPED);
    }
}

unsafe extern "C" fn init_parameter(parameter: *mut [u8; 8]) {
    // SAFETY: the game's AudioOutParameter.
    unsafe { parameter.write([0; 8]) };
}

/// AudioOutInfo is a name of 256 bytes.
unsafe extern "C" fn list(info: *mut c_char, n: c_int) -> c_int {
    if n < 1 {
        return 0;
    }
    // SAFETY: room for `n` of them.
    unsafe { write_name(info, DEVICE_NAME) };
    1
}

const DEVICE_NAME: &CStr = c"DeviceOut";

/// Fills a name field of 256 bytes.
///
/// # Safety
/// `to` has 256 bytes.
pub(super) unsafe fn write_name(to: *mut c_char, name: &CStr) {
    // SAFETY: the caller's contract; the names here are shorter.
    unsafe {
        to.write_bytes(0, 0x100);
        to.copy_from_nonoverlapping(name.as_ptr(), name.count_bytes());
    }
}

extern "C" fn state(object: *const c_void) -> c_int {
    output(object).state.load(Acquire)
}

/// Pokémon Legends: Z-A (SDK 19): Wwise's sink wakeup thread (main+0x30faae8) asks after every release event and marks the sink starved at
/// 0; the SDK's own version read the audout session the host never made.
extern "C" fn buffer_count(object: *const c_void) -> u32 {
    output(object).queue.len()
}

extern "C" fn played_samples(object: *const c_void) -> u64 {
    let output = output(object);
    output.played.load(Acquire) / (2 * output.channels as u64)
}

extern "C" fn sample_rate(object: *const c_void) -> c_int {
    output(object);
    RATE
}

extern "C" fn channel_count(object: *const c_void) -> c_int {
    output(object).channels
}

extern "C" fn name() -> *const c_char {
    DEVICE_NAME.as_ptr()
}

extern "C" fn sample_format(object: *const c_void) -> c_int {
    output(object);
    FORMAT_PCM16
}

/// STEINS;GATE RE:BOOT (SDK 20) sets its movie sound's output volume right after opening it; the SDK's versions call the audout session the
/// host never made (a null read at sdk+0x1f2314).
extern "C" fn set_volume(object: *mut c_void, volume: f32) {
    let volume = if volume >= 0.0 { volume } else { 0.0 };
    output(object).volume.store(volume.to_bits(), Relaxed);
}

extern "C" fn volume(object: *const c_void) -> f32 {
    f32::from_bits(output(object).volume.load(Relaxed))
}

unsafe extern "C" fn set_buffer(block: *mut Block, data: *mut c_void, capacity: u64, size: u64) {
    // SAFETY: the game's AudioOutBuffer.
    unsafe {
        block.write(Block {
            data,
            capacity,
            size,
        });
    }
}

unsafe extern "C" fn buffer_data(block: *const Block) -> *mut c_void {
    // SAFETY: as above.
    unsafe { (*block).data }
}

unsafe extern "C" fn buffer_size(block: *const Block) -> u64 {
    // SAFETY: as above.
    unsafe { (*block).size }
}

/// `DM_AUDIO_DUMP=<file>`: every PCM block the game appends is written out as it is (16-bit, 48 kHz, the channels of the OpenAudioOut line,
/// usually 6). It tells whether a sound played: cross-correlate the original game's audio against it.
unsafe fn dump(block: *const Block) {
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = env_store::audio_dump()?;
        let file = std::fs::File::create(&path);
        if file.is_err() {
            log(format_args!("[RED] DM_AUDIO_DUMP cannot open {path}"));
        }
        file.ok().map(Mutex::new)
    });
    // SAFETY: null or a buffer of the game's with `size` bytes at `data`.
    if let (Some(file), Some(block)) = (file, unsafe { block.as_ref() })
        && !block.data.is_null()
    {
        let bytes =
            unsafe { std::slice::from_raw_parts(block.data.cast::<u8>(), block.size as usize) };
        let _ = super::lock(file).write_all(bytes);
    }
}

/// `false` when the queue is full: a console has a limit too.
pub(super) unsafe extern "C" fn append(object: *mut c_void, block: *mut Block) -> u32 {
    let output = output(object);
    // SAFETY: the game's buffer.
    unsafe { dump(block) };
    output.append(block).into()
}

/// The buffer event follows the queue, as the service keeps it: set while released buffers are left (the notify thread signals once for
/// several, and a game may take one a wake-up), clear when none is. The second look comes after the clear: a release puts its buffer in the
/// queue before it signals, so one whose signal the clear undid is seen here.
pub(super) extern "C" fn take_released(object: *mut c_void) -> *mut Block {
    let output = output(object);
    let block = output.take_released();
    if !output.event.is_null() {
        // SAFETY: the game's event; not one it has destroyed (`bound`).
        unsafe {
            if !output.has_released() {
                hle_clear_system_event(output.event);
            }
            if output.has_released() {
                hle_signal_bound_system_event(output.event);
            }
        }
    }
    block
}

/// Devil May Cry 3 Special Edition (SDK 8.2.0) calls it right after StopAudioOut; the SDK's own reads a null audout session (sdk+0x9a3e4).
extern "C" fn flush(object: *mut c_void, from: *const c_void) -> u32 {
    let output = output(object);
    let _outputs = OUTPUTS.lock();
    let playing = output.state.load(Acquire) == STARTED;
    note(
        output,
        if playing { "Flush (playing)" } else { "Flush" },
        from,
    );
    if !playing {
        output.release_pending();
    }
    (!playing).into()
}

// ---------- Audio input ----------
// The host has no microphone. SDL3's Switch audio driver lists the input devices when its audio starts (Absolum); the SDK's versions reach
// the audin service. No device is listed and an open fails, so the calls that need an open AudioIn are never reached; they still answer
// without touching the game's object, in case a game ignores the open's result. The buffer descriptor functions (SetAudioInBufferInfo,
// GetAudioInBufferDataPointer / Size) only fill and read the game's own struct and run in the SDK.

fn input_open(name: *const c_char, from: *const c_void) -> u32 {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        log(format_args!(
            "audio input {}: the host has no microphone, the open fails (call site {})",
            if name.is_null() {
                Text(c"(default)".as_ptr())
            } else {
                Text(name)
            },
            call_site(from)
        ));
    }
    RES_FAIL
}

extern "C" fn input_open_named(
    _: *mut c_void,
    _: *mut c_void,
    name: *const c_char,
    _: *const c_void,
    from: *const c_void,
) -> u32 {
    input_open(name, from)
}

/// Patrick's Parabox imports this one.
extern "C" fn input_open_without_event(
    _: *mut c_void,
    name: *const c_char,
    _: *const c_void,
    from: *const c_void,
) -> u32 {
    input_open(name, from)
}

extern "C" fn input_open_default(
    _: *mut c_void,
    _: *mut c_void,
    _: *const c_void,
    from: *const c_void,
) -> u32 {
    input_open(null(), from)
}

extern "C" fn nothing() {}
/// None, false or a null pointer.
extern "C" fn none() -> usize {
    0
}
extern "C" fn fails() -> u32 {
    RES_FAIL
}
extern "C" fn input_rate() -> c_int {
    RATE
}
extern "C" fn input_channels() -> c_int {
    2
}
extern "C" fn input_format() -> c_int {
    FORMAT_PCM16
}

// ---------- The host's own output ----------
// The in-process audio renderers' (`audio_renderer.rs`, `audren_service.rs`): the same machinery (device, silent sink, taking over in the
// background), under an object the host makes. They reach it by these names, as a test of theirs brings its own.

#[unsafe(no_mangle)]
pub(super) extern "C" fn dm_pcmout_open(channels: c_int) -> *mut c_void {
    let key = Box::into_raw(Box::new([0u64; 8])).cast::<c_void>();
    let mut parameter = [0u32; 2];
    parameter[1] = channels as u16 as u32;
    // SAFETY: an object and a parameter of the host's.
    if unsafe {
        open(
            key,
            null_mut(),
            c"AudioRenderer".as_ptr(),
            parameter.as_ptr().cast(),
            null(),
        )
    } != RES_OK
    {
        die(format_args!("host PCM output cannot be opened"));
    }
    output(key).release.get_or_init(Semaphore::new);
    key
}

/// Waits until the output releases a block, at most `ms` milliseconds. It can return for nothing: the caller asks
/// [`dm_pcmout_released`] again.
#[unsafe(no_mangle)]
pub(super) extern "C" fn dm_pcmout_wait(key: *mut c_void, ms: c_int) {
    if let Some(release) = output(key).release.get() {
        release.wait_ns(i64::from(ms) * 1_000_000);
    }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn dm_pcmout_start(key: *mut c_void) {
    start(key, null());
}

/// Stops it, frees its place among the outputs, itself and its key.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn dm_pcmout_close(key: *mut c_void) {
    // SAFETY: `dm_pcmout_open` made both.
    unsafe {
        close(key, null());
        drop(Box::from_raw(key.cast::<[u64; 8]>()));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dm_pcmout_append(key: *mut c_void, block: *mut c_void) -> c_int {
    // SAFETY: the caller's block, which stays until it takes it back.
    unsafe { append(key, block.cast()) as c_int }
}

#[unsafe(no_mangle)]
extern "C" fn dm_pcmout_released(key: *mut c_void) -> *mut c_void {
    take_released(key).cast()
}

/// The blocks the in-process renderer keeps in flight here: the depth rule's with `DM_AUDIO_DEPTH=1` (off by default), else its fixed 8.
pub(super) fn depth(key: *mut c_void) -> u32 {
    let rule = output(key).depth.load(Relaxed);
    pn_sched_audio_depth_in_effect(env_store::audio_depth(), rule)
}

// ---------- The front end ----------

/// 1 when the app goes to the background or a call interrupts it, 0 when it is back. Meanwhile the silent sink consumes in real time:
/// otherwise buffers are not released, FMOD's output thread waits for good and the game's audio pacing stalls.
#[unsafe(no_mangle)]
extern "C" fn dm_audio_suspend(on: c_int) {
    let on = on != 0;
    let mut outputs = OUTPUTS.lock();
    if outputs.suspended == on {
        return;
    }
    outputs.suspended = on;
    let mut failed = false;
    for entry in outputs.entries.iter_mut().flatten() {
        if entry.device.is_none() {
            continue;
        }
        if on {
            if entry.consumer == Consumer::Device {
                entry.stop_device();
                entry.start_silent();
            }
        } else if entry.consumer == Consumer::SilentSink {
            // Someone else may still hold the sound (back in the game with a call not yet hung up): the silent sink goes on and the
            // watchdog tries again.
            entry.stop_silent();
            entry.stalled = false;
            entry.start_device(now_ns());
            failed |= entry.consumer != Consumer::Device;
        }
    }
    log(format_args!(
        "audio {}",
        if on {
            "suspended (background / interruption)"
        } else if failed {
            "resumed, an AudioUnit still refuses to start (retrying)"
        } else {
            "resumed (foreground / interruption ended)"
        }
    ));
}

/// An output device came or went (`nxhost_audio_route_changed`): the outputs whose sound belongs elsewhere now are opened again there.
#[unsafe(no_mangle)]
extern "C" fn dm_audio_reset() {
    let now_on = device::current_device();
    let mut again = 0;
    let mut outputs = OUTPUTS.lock();
    let suspended = outputs.suspended;
    for entry in outputs.entries.iter_mut().flatten() {
        let Some(device) = &entry.device else {
            continue;
        };
        let mut playing = entry.consumer == Consumer::Device;
        // It plays where a new one would: opened once more it would only drop out. In players' logs that were 61 of 72 (some device came or
        // went, not this one; or the watchdog was first).
        if playing && now_on > 0 && !device.lost.load(SeqCst) && device.device() == now_on {
            continue;
        }
        // the silent sink stands in for a stream that was lost: it plays on the new route too
        playing |= entry.consumer == Consumer::SilentSink && entry.stalled;
        if playing {
            entry.stop();
        }
        again += 1;
        if let Some(old) = entry.device.take() {
            old.close();
        }
        let output = entry.output();
        let new = Box::new(Device::new(output, output.device_channels()));
        new.open();
        entry.device = Some(new);
        if playing {
            entry.start(suspended);
        }
    }
    log(format_args!(
        "audio: an output device came or went, sound goes to device {now_on}: {again} outputs opened again"
    ));
}

from_call_site! {
    open_named_at "pn_au_open_at" open_named "x4";
    open_without_event_at "pn_au_open4_at" open_without_event "x3";
    open_default_at "pn_au_opendef_at" open_default "x3";
    open_default_without_event_at "pn_au_opendef0_at" open_default_without_event "x2";
    flush_at "pn_au_flush_at" flush "x1";
    input_open_named_at "pn_ai_open_at" input_open_named "x4";
    input_open_without_event_at "pn_ai_open4_at" input_open_without_event "x3";
    input_open_default_at "pn_ai_opendef_at" input_open_default "x3";
}

// Start, Stop and Close run on the game's thread and call into the system's audio, which needs more stack than a game thread may have left.
from_call_site_on_big_stack! {
    start_big "pn_au_start_bs" start "x1";
    stop_big "pn_au_stop_bs" stop "x1";
    close_big "pn_au_close_bs" close "x1";
}

takeovers! { pn_hle_audio_force:
    c"_ZN2nn5audio27InitializeAudioOutParameterEPNS0_17AudioOutParameterE" => init_parameter, c"audio output parameter defaults";
    c"_ZN2nn5audio13ListAudioOutsEPNS0_12AudioOutInfoEi" => list, c"audio output device list; 1 on the host";
    c"_ZN2nn5audio12OpenAudioOutEPNS0_8AudioOutEPNS_2os11SystemEventEPKcRKNS0_17AudioOutParameterE" => open_named_at, c"connect to the audout service; host AudioUnit / silent sink";
    // SDK 22 dropped the release event from the overload with a parameter (Well Dweller calls this one; unbound it reached the SDK's audout
    // session, which fails with 0xe15, and the game aborts)
    c"_ZN2nn5audio12OpenAudioOutEPNS0_8AudioOutEPKcRKNS0_17AudioOutParameterE" => open_without_event_at, c"connect to the audout service, no release event (SDK 22 overload)";
    // the two default-device overloads (Engage, SDK 12); without an event the game polls GetReleasedAudioOutBuffer
    c"_ZN2nn5audio19OpenDefaultAudioOutEPNS0_8AudioOutEPNS_2os11SystemEventERKNS0_17AudioOutParameterE" => open_default_at, c"connect to the audout service (default device); same as OpenAudioOut";
    c"_ZN2nn5audio19OpenDefaultAudioOutEPNS0_8AudioOutERKNS0_17AudioOutParameterE" => open_default_without_event_at, c"connect to the audout service (default device, no event); same as OpenAudioOut";
    c"_ZN2nn5audio13StartAudioOutEPNS0_8AudioOutE" => start_big, c"start playback";
    c"_ZN2nn5audio12StopAudioOutEPNS0_8AudioOutE" => stop_big, c"stop playback";
    c"_ZN2nn5audio13CloseAudioOutEPNS0_8AudioOutE" => close_big, c"close the audio output";
    c"_ZN2nn5audio16GetAudioOutStateEPKNS0_8AudioOutE" => state, c"playback state";
    c"_ZN2nn5audio22GetAudioOutBufferCountEPKNS0_8AudioOutE" => buffer_count, c"buffers appended and not yet played to the end (the one playing included)";
    c"_ZN2nn5audio28GetAudioOutPlayedSampleCountEPKNS0_8AudioOutE" => played_samples, c"sample-frames played since open";
    c"_ZN2nn5audio21GetAudioOutSampleRateEPKNS0_8AudioOutE" => sample_rate, c"sample rate";
    c"_ZN2nn5audio23GetAudioOutChannelCountEPKNS0_8AudioOutE" => channel_count, c"channel count";
    c"_ZN2nn5audio15GetAudioOutNameEPKNS0_8AudioOutE" => name, c"device name; the host has only the default device";
    c"_ZN2nn5audio23GetAudioOutSampleFormatEPKNS0_8AudioOutE" => sample_format, c"sample format; PCM16 only";
    c"_ZN2nn5audio17SetAudioOutVolumeEPNS0_8AudioOutEf" => set_volume, c"output volume; a gain on the samples the host plays";
    c"_ZN2nn5audio17GetAudioOutVolumeEPKNS0_8AudioOutE" => volume, c"output volume";
    c"_ZN2nn5audio21SetAudioOutBufferInfoEPNS0_14AudioOutBufferEPvmm" => set_buffer, c"buffer description; written into the first 24 bytes of the guest struct";
    c"_ZN2nn5audio28GetAudioOutBufferDataPointerEPKNS0_14AudioOutBufferE" => buffer_data, c"buffer data pointer";
    c"_ZN2nn5audio25GetAudioOutBufferDataSizeEPKNS0_14AudioOutBufferE" => buffer_size, c"buffer data size";
    c"_ZN2nn5audio20AppendAudioOutBufferEPNS0_8AudioOutEPNS0_14AudioOutBufferE" => append, c"append a buffer to play";
    c"_ZN2nn5audio25GetReleasedAudioOutBufferEPNS0_8AudioOutE" => take_released, c"get a played buffer; NULL if none";
    c"_ZN2nn5audio20FlushAudioOutBuffersEPNS0_8AudioOutE" => flush_at, c"flush appended buffers to the released queue when stopped";
    c"_ZN2nn5audio12ListAudioInsEPNS0_11AudioInInfoEi" => none, c"audio input device list; the host has no microphone: 0 entries";
    c"_ZN2nn5audio11OpenAudioInEPNS0_7AudioInEPNS_2os11SystemEventEPKcRKNS0_16AudioInParameterE" => input_open_named_at, c"connect to the audin service; no microphone on the host: fails";
    c"_ZN2nn5audio11OpenAudioInEPNS0_7AudioInEPKcRKNS0_16AudioInParameterE" => input_open_without_event_at, c"connect to the audin service (no buffer event: Patrick's Parabox imports this one); no microphone on the host: fails";
    c"_ZN2nn5audio18OpenDefaultAudioInEPNS0_7AudioInEPNS_2os11SystemEventERKNS0_16AudioInParameterE" => input_open_default_at, c"connect to the audin service (default device); no microphone on the host: fails";
    c"_ZN2nn5audio12StartAudioInEPNS0_7AudioInE" => fails, c"start recording; never opened on the host: fails";
    c"_ZN2nn5audio11StopAudioInEPNS0_7AudioInE" => nothing, c"stop recording; never opened on the host";
    c"_ZN2nn5audio12CloseAudioInEPNS0_7AudioInE" => nothing, c"close the audio input; never opened on the host";
    c"_ZN2nn5audio19AppendAudioInBufferEPNS0_7AudioInEPNS0_13AudioInBufferE" => none, c"append a recording buffer; never opened on the host: refused";
    c"_ZN2nn5audio24GetReleasedAudioInBufferEPNS0_7AudioInE" => none, c"get a recorded buffer; never opened on the host: none";
    c"_ZN2nn5audio20GetAudioInSampleRateEPKNS0_7AudioInE" => input_rate, c"recording sample rate";
    c"_ZN2nn5audio22GetAudioInChannelCountEPKNS0_7AudioInE" => input_channels, c"recording channel count";
    c"_ZN2nn5audio22GetAudioInSampleFormatEPKNS0_7AudioInE" => input_format, c"recording sample format";
}
