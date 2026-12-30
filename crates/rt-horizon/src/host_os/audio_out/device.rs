// SPDX-License-Identifier: GPL-3.0-only
// The feeder ring and what the callback counts are from igawa6's C implementation in engine/host/hle_audio.c.
//! An AudioOut's AAudio stream: low latency, PCM16 at 48 kHz, one an output (several at once: a game's middleware and the audio renderer).
//! A device that will not open at 48 kHz gets a stream at its own rate and [`Resampler`]. One that is disconnected (headphones out,
//! Bluetooth) stops calling back: the watchdog or `dm_audio_reset` opens a new one on the current route.
//!
//! A stream that is not low latency calls back for a whole burst at once (960 frames, 20 ms on the Thor), and a game that keeps about
//! three small blocks queued (Octopath Traveler 0's six-channel output: 2.9 blocks of 5 ms) has less than that queued at the callback:
//! 2,500 underruns per 2,000 callbacks at a steady 60 fps, 11 % of the stream zero-padded, while the game's other, two-channel output
//! (blocks of 21 ms) had none. A feeder thread takes the game's blocks at the pace the sound card plays them, 1.5 ms looks, into a ring of
//! downmixed frames holding one burst, or the mixer's 24 ms if that is more, and 5 ms ([`feed`]); the callback plays from the ring, so it
//! comes up short only when the game itself has nothing queued. A low-latency stream (a burst under 10 ms) is left as it was, and
//! `DM_AUDIO_FEED=0` / `1` turns the ring off / on for any stream (the rule: `pn_sched_audio_feed_target`).
//!
//! The callback ([`render`]) takes no lock, allocates nothing and logs nothing. Who may touch a stream's plain fields: its owner, under the
//! outputs' lock, while no callback and no feeder runs; those two while they run.

use super::super::native::{
    HostThread, QOS_USER_INTERACTIVE, helper_class, raise_to_audio, sleep_us,
};
use super::super::sched::{pn_sched_audio_conceal_fill, pn_sched_audio_feed_target};
use super::resample::Resampler;
use super::{Output, RATE, STARTED};
use rt_config::env_store;
use rt_config::log::log;
use std::cell::{Cell, UnsafeCell};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};

/// `<aaudio/AAudio.h>`; `engine/host/tests/t_media_abi.c` checks the numbers.
pub(super) type Handle = *mut c_void;
type Builder = *mut c_void;
type DataCallback = unsafe extern "C" fn(Handle, *mut c_void, *mut c_void, i32) -> i32;
type ErrorCallback = unsafe extern "C" fn(Handle, *mut c_void, i32);
pub(super) const OK: i32 = 0;
pub(super) const NO_MEMORY: i32 = -887;
const CONTINUE: i32 = 0;
const OUTPUT: i32 = 0;
const ANY_PERFORMANCE: i32 = 10;
pub(super) const LOW_LATENCY: i32 = 12;
const EXCLUSIVE: i32 = 0;
const SHARED: i32 = 1;
const PCM_I16: i32 = 1;
const USAGE_GAME: i32 = 14;
const CONTENT_MUSIC: i32 = 2;
pub(super) const STATE_STOPPED: i32 = 10;
const STATE_CLOSED: i32 = 12;
pub(super) const STATE_DISCONNECTED: i32 = 13;

unsafe extern "C" {
    fn AAudio_createStreamBuilder(builder: *mut Builder) -> i32;
    safe fn AAudio_convertResultToText(result: i32) -> *const c_char;
    safe fn AAudio_convertStreamStateToText(state: i32) -> *const c_char;
    fn AAudioStreamBuilder_setDirection(builder: Builder, direction: i32);
    fn AAudioStreamBuilder_setPerformanceMode(builder: Builder, mode: i32);
    fn AAudioStreamBuilder_setSharingMode(builder: Builder, mode: i32);
    fn AAudioStreamBuilder_setFormat(builder: Builder, format: i32);
    fn AAudioStreamBuilder_setChannelCount(builder: Builder, channels: i32);
    fn AAudioStreamBuilder_setSampleRate(builder: Builder, rate: i32);
    fn AAudioStreamBuilder_setUsage(builder: Builder, usage: i32);
    fn AAudioStreamBuilder_setContentType(builder: Builder, content: i32);
    fn AAudioStreamBuilder_setDataCallback(
        builder: Builder,
        callback: DataCallback,
        user: *mut c_void,
    );
    fn AAudioStreamBuilder_setErrorCallback(
        builder: Builder,
        callback: ErrorCallback,
        user: *mut c_void,
    );
    fn AAudioStreamBuilder_openStream(builder: Builder, stream: *mut Handle) -> i32;
    fn AAudioStreamBuilder_delete(builder: Builder) -> i32;
    fn AAudioStream_close(stream: Handle) -> i32;
    fn AAudioStream_requestStart(stream: Handle) -> i32;
    fn AAudioStream_requestStop(stream: Handle) -> i32;
    fn AAudioStream_getState(stream: Handle) -> i32;
    fn AAudioStream_waitForStateChange(
        stream: Handle,
        from: i32,
        to: *mut i32,
        timeout_ns: i64,
    ) -> i32;
    fn AAudioStream_getDeviceId(stream: Handle) -> i32;
    fn AAudioStream_getSampleRate(stream: Handle) -> i32;
    fn AAudioStream_getBufferCapacityInFrames(stream: Handle) -> i32;
    fn AAudioStream_getFramesPerBurst(stream: Handle) -> i32;
    fn AAudioStream_getPerformanceMode(stream: Handle) -> i32;
    fn AAudioStream_getSharingMode(stream: Handle) -> i32;
    fn AAudioStream_setBufferSizeInFrames(stream: Handle, frames: i32) -> i32;
}

fn text(name: *const c_char) -> std::borrow::Cow<'static, str> {
    if name.is_null() {
        return "(null)".into();
    }
    // SAFETY: a name AAudio keeps.
    unsafe { CStr::from_ptr(name) }.to_string_lossy()
}

/// The frames the ring has room for; a power of two.
const RING: u32 = 8192;
/// The most frames the feeder takes at once.
const CHUNK: u32 = 240;
const RING_CHANNELS: i32 = 8;

/// Cumulative callbacks of the sound card (the front end's lifecycle check: they must go on after a resume).
static CALLBACKS: AtomicU64 = AtomicU64::new(0);

/// The silent sink is not counted.
#[unsafe(no_mangle)]
pub extern "C" fn dm_audio_render_calls() -> u64 {
    CALLBACKS.load(Relaxed)
}

/// An output's stream on the device, open or not: each start tries to open one that is not.
pub(super) struct Device {
    /// Null for [`current_device`]'s question.
    output: *const Output,
    channels: i32,
    pub(super) stream: Cell<Handle>,
    pub(super) rate: Cell<i32>,
    resampler: Cell<Resampler>,
    /// The frames the resampler takes, pulled at 48 kHz.
    scratch: UnsafeCell<Vec<i16>>,
    scratch_frames: Cell<u32>,
    /// Told so by Android, or it would not start: the next start opens another.
    pub(super) lost: AtomicBool,
    /// [`RING`] frames of 48 kHz at the device's channels, or none; what the feeder keeps in it.
    pub(super) ring: UnsafeCell<Vec<i16>>,
    pub(super) target: Cell<u32>,
    pub(super) ring_head: AtomicU32,
    pub(super) ring_tail: AtomicU32,
    feeding: AtomicBool,
    feeder: Cell<Option<HostThread>>,
    /// Whether the callback plays from the ring.
    from_ring: Cell<bool>,
}

impl Device {
    pub(super) fn new(output: *const Output, channels: i32) -> Self {
        Self {
            output,
            channels,
            stream: Cell::new(null_mut()),
            rate: Cell::new(0),
            resampler: Cell::default(),
            scratch: UnsafeCell::default(),
            scratch_frames: Cell::new(0),
            lost: AtomicBool::new(false),
            ring: UnsafeCell::default(),
            target: Cell::new(0),
            ring_head: AtomicU32::new(0),
            ring_tail: AtomicU32::new(0),
            feeding: AtomicBool::new(false),
            feeder: Cell::new(None),
            from_ring: Cell::new(false),
        }
    }

    /// The bytes of a frame.
    fn frame(&self) -> usize {
        2 * self.channels as usize
    }

    fn id(&self) -> i32 {
        // SAFETY: the output outlives its device; null has none to name.
        unsafe { self.output.as_ref() }.map_or(-1, |output| output.id)
    }

    /// A stream at `rate`, at the device's own for 0.
    fn try_open(&self, rate: i32) -> i32 {
        let mine = !self.output.is_null();
        let user = std::ptr::from_ref(self).cast_mut().cast::<c_void>();
        // SAFETY: the builder is AAudio's until its delete; `self` outlives the stream, which `close` ends.
        unsafe {
            let mut builder = null_mut();
            let result = AAudio_createStreamBuilder(&mut builder);
            if result != OK {
                return result;
            }
            AAudioStreamBuilder_setDirection(builder, OUTPUT);
            // current_device: a low latency one may join the stream that plays and name its device
            let mode = if mine { LOW_LATENCY } else { ANY_PERFORMANCE };
            AAudioStreamBuilder_setPerformanceMode(builder, mode);
            AAudioStreamBuilder_setSharingMode(builder, SHARED);
            AAudioStreamBuilder_setFormat(builder, PCM_I16);
            AAudioStreamBuilder_setChannelCount(builder, self.channels);
            if rate != 0 {
                AAudioStreamBuilder_setSampleRate(builder, rate);
            }
            AAudioStreamBuilder_setUsage(builder, USAGE_GAME);
            AAudioStreamBuilder_setContentType(builder, CONTENT_MUSIC);
            AAudioStreamBuilder_setDataCallback(builder, render, user);
            if mine {
                // (the question's stream is gone before Android might call)
                AAudioStreamBuilder_setErrorCallback(builder, lost, user);
            }
            let mut stream = null_mut();
            let result = AAudioStreamBuilder_openStream(builder, &mut stream);
            AAudioStreamBuilder_delete(builder);
            self.stream
                .set(if result == OK { stream } else { null_mut() });
            result
        }
    }

    pub(super) fn open(&self) -> i32 {
        self.close();
        self.lost.store(false, SeqCst);
        // read here for the first time, so that no callback is the one to do it
        let _ = (env_store::audio_conceal(), env_store::audio_mute());
        let id = self.id();
        let mut result = self.try_open(RATE);
        if result != OK {
            let first = result;
            result = self.try_open(0);
            if result == OK {
                log(format_args!(
                    "[RED] audio #{id}: no 48 kHz stream ({}): resampling to the device's rate",
                    text(AAudio_convertResultToText(first))
                ));
            }
        }
        if result != OK {
            log(format_args!(
                "[RED] audio #{id}: AAudio cannot open an output stream ({})",
                text(AAudio_convertResultToText(result))
            ));
            self.lost.store(true, SeqCst);
            return result;
        }
        let stream = self.stream.get();
        let channels = self.channels;
        // SAFETY (this and the questions below): the stream just opened, not started yet.
        let rate = unsafe { AAudioStream_getSampleRate(stream) };
        self.rate.set(rate);
        if rate != RATE {
            self.resampler.set(Resampler::new(RATE, rate, channels));
            let capacity = unsafe { AAudioStream_getBufferCapacityInFrames(stream) }.max(256);
            let frames = (i64::from(capacity) * i64::from(RATE) / i64::from(rate)) as u32 + 8;
            // SAFETY: no callback runs.
            let scratch = unsafe { &mut *self.scratch.get() };
            if !zeroed(scratch, frames as usize * channels as usize) {
                self.close();
                self.lost.store(true, SeqCst);
                return NO_MEMORY;
            }
            self.scratch_frames.set(frames);
        }
        let burst = unsafe { AAudioStream_getFramesPerBurst(stream) };
        let low_latency = unsafe { AAudioStream_getPerformanceMode(stream) } == LOW_LATENCY;
        // SAFETY: the output outlives its device.
        let host_out = unsafe { self.output.as_ref() }.is_some_and(|output| output.host_out);
        // none for the audio renderer's own output: Metroid Dread's cutscenes stalled behind it
        let feed = pn_sched_audio_feed_target(
            env_store::audio_feed().map_or(-1, i32::from),
            host_out,
            low_latency,
            burst,
            rate,
        );
        // SAFETY: no callback and no feeder runs.
        let ring = unsafe { &mut *self.ring.get() };
        let has_ring = feed != 0
            && channels <= RING_CHANNELS
            && zeroed(ring, RING as usize * channels as usize);
        // 0 without a ring, also after a reopen: the log line names it
        self.target.set(if has_ring { feed } else { 0 });
        let mut want = (4 * burst).max(rate / 100);
        if let Some(frames) = env_store::audio_buffer_frames() {
            want = frames;
        }
        let got = unsafe { AAudioStream_setBufferSizeInFrames(stream, want) };
        log(format_args!(
            "audio #{id} AAudio stream: {rate} Hz, {channels} channels, burst {burst} frames, buffer {got} frames (asked {want}), feeder ring {}, {}, {}, device {}",
            self.target.get(),
            if low_latency {
                "low latency"
            } else {
                "not low latency"
            },
            if unsafe { AAudioStream_getSharingMode(stream) } == EXCLUSIVE {
                "exclusive"
            } else {
                "shared"
            },
            self.device(),
        ));
        OK
    }

    /// The device it plays on; 0 when Android does not say.
    pub(super) fn device(&self) -> i32 {
        // SAFETY: an open stream.
        unsafe { AAudioStream_getDeviceId(self.stream.get()) }
    }

    pub(super) fn start(&self) -> i32 {
        let stream = self.stream.get();
        // SAFETY: open where it is asked.
        if self.lost.load(SeqCst)
            || stream.is_null()
            || unsafe { AAudioStream_getState(stream) } == STATE_DISCONNECTED
        {
            let result = self.open();
            if result != OK {
                return result;
            }
        }
        self.start_feeder();
        // SAFETY: open, with what its callback plays in place.
        let result = unsafe { AAudioStream_requestStart(self.stream.get()) };
        if result != OK {
            self.lost.store(true, SeqCst);
            self.stop_feeder(); // the silent sink takes the queue
        }
        result
    }

    /// When it returns no callback runs, so the silent sink can take the queue over: it has one consumer at a time.
    pub(super) fn stop(&self) {
        let stream = self.stream.get();
        if stream.is_null() {
            return;
        }
        // SAFETY: an open stream; `state` is written before it is read.
        unsafe {
            if AAudioStream_requestStop(stream) != OK {
                self.lost.store(true, SeqCst);
                self.stop_feeder();
                return;
            }
            let mut state = AAudioStream_getState(stream);
            for _ in 0..20 {
                if [STATE_STOPPED, STATE_DISCONNECTED, STATE_CLOSED].contains(&state)
                    || AAudioStream_waitForStateChange(stream, state, &mut state, 50_000_000) != OK
                {
                    break;
                }
            }
            if state != STATE_STOPPED {
                log(format_args!(
                    "[RED] audio #{}: the AAudio stream did not stop (state {}): closing it",
                    self.id(),
                    text(AAudio_convertStreamStateToText(state))
                ));
                self.close();
                self.lost.store(true, SeqCst);
            }
        }
        self.stop_feeder(); // after the last callback
    }

    /// Ends the stream (AAudio waits for a callback that runs), then what the callback played from.
    pub(super) fn close(&self) {
        let stream = self.stream.replace(null_mut());
        if !stream.is_null() {
            // SAFETY: open until here.
            unsafe { AAudioStream_close(stream) };
        }
        self.stop_feeder();
        self.scratch_frames.set(0);
        // SAFETY: no callback and no feeder runs any more.
        unsafe {
            *self.scratch.get() = Vec::new();
            *self.ring.get() = Vec::new();
        }
    }

    pub(super) fn start_feeder(&self) {
        // SAFETY: nothing writes the vector itself while the stream is open.
        if unsafe { &*self.ring.get() }.is_empty() || self.from_ring.get() {
            return;
        }
        self.ring_head.store(0, SeqCst);
        self.ring_tail.store(0, SeqCst);
        self.feeding.store(true, SeqCst);
        let me = std::ptr::from_ref(self).cast_mut().cast();
        let Some(thread) = HostThread::start(feed, me, 0) else {
            self.feeding.store(false, SeqCst);
            return;
        };
        self.feeder.set(Some(thread));
        self.from_ring.set(true);
        // the ring is full, or the game has nothing queued, when the stream starts
        for _ in 0..30 {
            if self.ring_tail.load(SeqCst) >= self.target.get() {
                break;
            }
            sleep_us(1000);
        }
    }

    pub(super) fn stop_feeder(&self) {
        if let Some(thread) = self.feeder.take() {
            self.feeding.store(false, SeqCst);
            thread.join();
            self.from_ring.set(false);
        }
    }

    /// Copies `n` frames between the ring at `position` and `samples`.
    ///
    /// # Safety
    /// There is a ring; `samples` has `n` frames; the frames of the ring are this side's.
    unsafe fn copy(&self, position: u32, samples: *mut u8, n: u32, into_ring: bool) {
        let frame = self.frame();
        // SAFETY: the vector stays as it is while the feeder or the callback runs, and the positions lie in it.
        unsafe {
            let ring = (*self.ring.get()).as_ptr().cast_mut().cast::<u8>();
            for i in 0..n {
                let in_ring = ring.add((position.wrapping_add(i) & (RING - 1)) as usize * frame);
                let other = samples.add(i as usize * frame);
                let (from, to) = if into_ring {
                    (other, in_ring)
                } else {
                    (in_ring, other)
                };
                std::ptr::copy_nonoverlapping(from, to, frame);
            }
        }
    }

    /// What the callback plays: frames of the ring, then silence, counted as an underrun as [`Output::pull`] counts one.
    ///
    /// # Safety
    /// The callback's; `out` has room for `frames`.
    unsafe fn take(&self, out: *mut u8, frames: u32) {
        // SAFETY: the output outlives its device; one consumer.
        unsafe {
            let output = &*self.output;
            let frame = self.frame();
            if !self.from_ring.get() {
                output.pull_for_device(out, u64::from(frames) * frame as u64, true);
                return;
            }
            let head = self.ring_head.load(Relaxed);
            let n = self.ring_tail.load(Acquire).wrapping_sub(head).min(frames);
            self.copy(head, out, n, false);
            self.ring_head.store(head.wrapping_add(n), Release);
            let missing = frames - n;
            if missing > 0 {
                let gap = out.add(n as usize * frame);
                gap.write_bytes(0, missing as usize * frame);
                if output.state.load(Acquire) == STARTED {
                    output.count_underrun(u64::from(missing) * 2 * output.channels as u64);
                }
            }
            // fade in after a gap, fade out into this one (the feeder's pull pads nothing)
            if self.channels > 0 && env_store::audio_conceal() {
                let conceal = &raw mut (*output.player.get()).conceal;
                let (n, missing) = (u64::from(n), u64::from(missing));
                pn_sched_audio_conceal_fill(conceal, out.cast(), n, missing, self.channels as u32);
            }
        }
    }
}

/// Fills `samples` with `n` zeros; `false` without the memory.
fn zeroed(samples: &mut Vec<i16>, n: usize) -> bool {
    samples.clear();
    let room = samples.try_reserve_exact(n).is_ok();
    if room {
        samples.resize(n, 0);
    }
    room
}

/// The device a stream opened now plays on: one is opened for the question and never started. 0: Android does not say.
pub(super) fn current_device() -> i32 {
    let probe = Device::new(null(), 2);
    let id = if probe.try_open(RATE) == OK {
        probe.device()
    } else {
        0
    };
    probe.close();
    id
}

/// The feeder thread: what the game has queued goes into the ring, no silence.
extern "C" fn feed(device: *mut c_void) -> *mut c_void {
    // SAFETY: `stop_feeder` joins this thread before the device goes.
    let device = unsafe { &*device.cast::<Device>() };
    // SAFETY: as in `take`.
    let output = unsafe { &*device.output };
    let mut chunk = [0i16; (CHUNK * RING_CHANNELS as u32) as usize];
    let chunk = chunk.as_mut_ptr().cast::<u8>();
    helper_class(QOS_USER_INTERACTIVE);
    raise_to_audio();
    while device.feeding.load(Acquire) {
        let tail = device.ring_tail.load(Relaxed);
        let fill = tail.wrapping_sub(device.ring_head.load(Acquire));
        let target = device.target.get();
        if fill < target {
            let want = (target - fill).min(CHUNK);
            let frame = device.frame() as u64;
            // SAFETY: the queue's one consumer while the ring is played from; the chunk has room for CHUNK frames of any count of
            // channels a ring has, and the frames written lie past the tail.
            let n = unsafe {
                let bytes = output.pull_for_device(chunk, u64::from(want) * frame, false);
                let n = (bytes / frame) as u32;
                device.copy(tail, chunk, n, true);
                n
            };
            if n > 0 {
                device.ring_tail.store(tail.wrapping_add(n), Release);
                if fill + n < target {
                    sleep_us(500); // the queue gave less than asked: look again soon
                    continue;
                }
            }
        }
        sleep_us(1500);
    }
    null_mut()
}

/// The device's callback.
pub(super) unsafe extern "C" fn render(
    _: Handle,
    device: *mut c_void,
    data: *mut c_void,
    frames: i32,
) -> i32 {
    // SAFETY: AAudio calls it between the start and the stop of a stream, one call at a time, with room for `frames`; the device and its
    // output outlive the stream.
    unsafe {
        let device = &*device.cast::<Device>();
        let output = &*device.output;
        CALLBACKS.fetch_add(1, Relaxed);
        output.callbacks.fetch_add(1, Relaxed);
        let frames = frames as u32;
        output.count_callback(frames);
        let mut out = data.cast::<u8>();
        if device.rate.get() == RATE {
            device.take(out, frames);
        } else {
            let mut resampler = device.resampler.get();
            let scratch = (*device.scratch.get()).as_ptr().cast_mut();
            let mut left = frames;
            while left > 0 {
                let mut n = left;
                let mut need = resampler.need(n);
                while need > device.scratch_frames.get() && n > 1 {
                    n /= 2;
                    need = resampler.need(n);
                }
                device.take(scratch.cast(), need);
                let channels = device.channels as usize;
                let (source, made) = (need as usize * channels, n as usize * channels);
                resampler.run(
                    std::slice::from_raw_parts(scratch, source),
                    std::slice::from_raw_parts_mut(out.cast(), made),
                );
                out = out.add(2 * made);
                left -= n;
            }
            device.resampler.set(resampler);
        }
        if env_store::audio_mute() {
            data.cast::<u8>()
                .write_bytes(0, frames as usize * device.frame());
        }
    }
    CONTINUE
}

/// The stream is lost. No call of the stream is allowed here: the next start opens another.
unsafe extern "C" fn lost(_: Handle, device: *mut c_void, error: i32) {
    if error < 0 {
        // SAFETY: as in `render`.
        unsafe { &*device.cast::<Device>() }
            .lost
            .store(true, SeqCst);
    }
}
