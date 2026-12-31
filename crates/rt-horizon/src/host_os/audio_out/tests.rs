// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The sound output over a stand-in for AAudio, whose streams call back in real time and are lost when the route changes, as Android's
//! are. The scenarios are those of the C's own tests (`archive/c-reference/engine/host/tests/t_audio*.c`).

use super::super::test_host::{BEFORE_CLEAR, Event, allocations, alone, in_a_process, wait_for};
use super::device::*;
use super::stream::{FLOAT, NOT_OPEN, STREAM_STARTED, STREAM_STOPPED};
use super::*;
use std::sync::atomic::AtomicUsize;
use std::thread;
use std::time::{Duration, Instant};

/// The game's call site: any address but null.
const GAME: *const c_void = std::ptr::without_provenance(0x1000);
/// AudioOutParameter, 48 kHz.
fn parameter(channels: u16) -> [u8; 8] {
    let mut parameter = [0; 8];
    parameter[4..6].copy_from_slice(&channels.to_ne_bytes());
    parameter
}

// ---------- AAudio ----------

type OnData = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> i32;
type OnError = unsafe extern "C" fn(*mut c_void, *mut c_void, i32);

#[derive(Clone, Copy)]
struct Asked {
    mode: i32,
    channels: i32,
    rate: i32,
    data: Option<OnData>,
    error: Option<OnError>,
    user: usize,
}

struct Card {
    asked: Asked,
    route: i32,
    run: AtomicBool,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

/// The device: the route new streams get, its rate and burst, and how it misbehaves.
pub(in crate::host_os) struct Phone {
    route: AtomicI32,
    rate: AtomicI32,
    burst: AtomicI32,
    low_latency: AtomicBool,
    /// The starts so far, and how many of the next ones fail.
    started: AtomicI32,
    refuse: AtomicI32,
    /// It does not tell a stream that it was left behind; it does not name its devices; a stream it runs calls back no more.
    silent: AtomicBool,
    nameless: AtomicBool,
    stuck: AtomicBool,
    /// A stop that never ends.
    hangs: AtomicBool,
    /// The low latency stream's route: another low latency one joins it.
    joined: AtomicI32,
    open: AtomicI32,
    callbacks: AtomicUsize,
    /// Allocations and frees in a callback.
    busy: AtomicUsize,
}
/// The samples a callback gave, by its output's channel count, when a test listens.
pub(in crate::host_os) static HEARD: Mutex<Option<Vec<(usize, i16)>>> = Mutex::new(None);
pub(in crate::host_os) static PHONE: Phone = Phone {
    route: AtomicI32::new(1),
    rate: AtomicI32::new(RATE),
    burst: AtomicI32::new(192),
    low_latency: AtomicBool::new(true),
    started: AtomicI32::new(0),
    refuse: AtomicI32::new(0),
    silent: AtomicBool::new(false),
    nameless: AtomicBool::new(false),
    stuck: AtomicBool::new(false),
    hangs: AtomicBool::new(false),
    joined: AtomicI32::new(0),
    open: AtomicI32::new(0),
    callbacks: AtomicUsize::new(0),
    busy: AtomicUsize::new(0),
};
impl Phone {
    pub(in crate::host_os) fn reset(&self) {
        self.route.store(1, SeqCst);
        self.rate.store(RATE, SeqCst);
        self.burst.store(192, SeqCst);
        self.low_latency.store(true, SeqCst);
        self.started.store(0, SeqCst);
        self.refuse.store(0, SeqCst);
        for flag in [&self.silent, &self.nameless, &self.stuck, &self.hangs] {
            flag.store(false, SeqCst);
        }
        self.joined.store(0, SeqCst);
        self.callbacks.store(0, SeqCst);
        self.busy.store(0, SeqCst);
        assert_eq!(self.open.load(SeqCst), 0, "a stream of another test");
    }
    fn starts(&self) -> i32 {
        self.started.load(SeqCst)
    }
    fn change_route(&self) {
        self.route.fetch_add(1, SeqCst);
    }
}

unsafe fn card<'a>(stream: *mut c_void) -> &'a Card {
    // SAFETY: an open stream.
    unsafe { &*stream.cast() }
}
unsafe fn asked<'a>(builder: *mut c_void) -> &'a mut Asked {
    // SAFETY: a builder not deleted.
    unsafe { &mut *builder.cast() }
}

macro_rules! builder_calls {
    ($($name:ident($($argument:ident: $type:ty),*) $body:expr;)*) => {$(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name(builder: *mut c_void, $($argument: $type),*) {
            // SAFETY: a builder of the device's.
            let set: fn(&mut Asked, $($type),*) = $body;
            set(unsafe { asked(builder) }, $($argument),*);
        }
    )*};
}
builder_calls! {
    AAudioStreamBuilder_setDirection(value: i32) |_, value| assert_eq!(value, 0);
    AAudioStreamBuilder_setPerformanceMode(value: i32) |asked, value| asked.mode = value;
    AAudioStreamBuilder_setSharingMode(value: i32) |_, value| assert_eq!(value, 1);
    AAudioStreamBuilder_setFormat(value: i32) |_, value| assert_eq!(value, 1);
    AAudioStreamBuilder_setChannelCount(value: i32) |asked, value| asked.channels = value;
    AAudioStreamBuilder_setSampleRate(value: i32) |asked, value| asked.rate = value;
    AAudioStreamBuilder_setUsage(value: i32) |_, value| assert_eq!(value, 14);
    AAudioStreamBuilder_setContentType(value: i32) |_, value| assert_eq!(value, 2);
    AAudioStreamBuilder_setDataCallback(call: OnData, user: *mut c_void) |asked, call, user| {
        asked.data = Some(call);
        asked.user = user.expose_provenance();
    };
    AAudioStreamBuilder_setErrorCallback(call: OnError, _user: *mut c_void) |asked, call, _| asked.error = Some(call);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn AAudio_createStreamBuilder(builder: *mut *mut c_void) -> i32 {
    let new = Asked {
        mode: 0,
        channels: 0,
        rate: 0,
        data: None,
        error: None,
        user: 0,
    };
    // SAFETY: the device's variable.
    unsafe { *builder = Box::into_raw(Box::new(new)).cast() };
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStreamBuilder_delete(builder: *mut c_void) -> i32 {
    // SAFETY: made above.
    drop(unsafe { Box::from_raw(builder.cast::<Asked>()) });
    OK
}
#[unsafe(no_mangle)]
extern "C" fn AAudio_convertResultToText(_: i32) -> *const c_char {
    c"stub".as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn AAudio_convertStreamStateToText(_: i32) -> *const c_char {
    c"stub".as_ptr()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStreamBuilder_openStream(
    builder: *mut c_void,
    stream: *mut *mut c_void,
) -> i32 {
    // SAFETY: the device's.
    let asked = *unsafe { asked(builder) };
    if asked.rate != 0 && asked.rate != PHONE.rate.load(SeqCst) {
        return -1;
    }
    let now = PHONE.route.load(SeqCst);
    let mut route = now;
    if asked.mode == LOW_LATENCY {
        let joined = PHONE.joined.load(SeqCst);
        if joined != 0 {
            route = joined;
        } else {
            PHONE.joined.store(now, SeqCst);
        }
    }
    PHONE.open.fetch_add(1, SeqCst);
    let card = Card {
        asked,
        route,
        run: AtomicBool::new(false),
        thread: Mutex::new(None),
    };
    // SAFETY: the device's variable.
    unsafe { *stream = Box::into_raw(Box::new(card)).cast() };
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStream_close(stream: *mut c_void) -> i32 {
    // SAFETY: closed once, with no callback after it.
    unsafe {
        end(card(stream));
        let card = Box::from_raw(stream.cast::<Card>());
        if card.asked.mode == LOW_LATENCY {
            PHONE.joined.store(0, SeqCst);
        }
    }
    PHONE.open.fetch_sub(1, SeqCst);
    OK
}
fn end(card: &Card) {
    card.run.store(false, SeqCst);
    if let Some(thread) = card.thread.lock().unwrap().take() {
        thread.join().unwrap();
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStream_requestStart(stream: *mut c_void) -> i32 {
    if PHONE.refuse.load(SeqCst) > 0 {
        PHONE.refuse.fetch_sub(1, SeqCst);
        return -1;
    }
    PHONE.started.fetch_add(1, SeqCst);
    // SAFETY: open.
    let card = unsafe { card(stream) };
    card.run.store(true, SeqCst);
    let at = stream.expose_provenance();
    *card.thread.lock().unwrap() = Some(thread::spawn(move || {
        let stream = std::ptr::with_exposed_provenance_mut::<c_void>(at);
        // SAFETY: `end` joins this thread before the stream goes.
        let card = unsafe { self::card(stream) };
        let user = std::ptr::with_exposed_provenance_mut::<c_void>(card.asked.user);
        let burst = PHONE.burst.load(SeqCst);
        let mut out = vec![0i16; burst as usize * card.asked.channels as usize];
        while card.run.load(SeqCst) {
            if card.route != PHONE.route.load(SeqCst) && !PHONE.silent.load(SeqCst) {
                // SAFETY: as AAudio calls it.
                unsafe { card.asked.error.unwrap()(stream, user, -899) };
                return;
            }
            if !PHONE.stuck.load(SeqCst) {
                let before = allocations();
                // SAFETY: room for a burst.
                let result = unsafe {
                    card.asked.data.unwrap()(stream, user, out.as_mut_ptr().cast(), burst)
                };
                assert_eq!(result, 0, "the stream goes on");
                PHONE.busy.fetch_add(allocations() - before, SeqCst);
                PHONE.callbacks.fetch_add(1, SeqCst);
                if let Some(heard) = &mut *HEARD.lock().unwrap() {
                    for sample in &out {
                        if heard.last() != Some(&(card.asked.user, *sample)) {
                            heard.push((card.asked.user, *sample));
                        }
                    }
                }
            }
            let us = burst as u64 * 1_000_000 / PHONE.rate.load(SeqCst) as u64;
            thread::sleep(Duration::from_micros(us));
        }
    }));
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStream_requestStop(stream: *mut c_void) -> i32 {
    // SAFETY: open.
    end(unsafe { card(stream) });
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStream_getState(stream: *mut c_void) -> i32 {
    // SAFETY: open.
    if unsafe { card(stream) }.route != PHONE.route.load(SeqCst) {
        return STATE_DISCONNECTED;
    }
    if PHONE.hangs.load(SeqCst) {
        9 // stopping
    } else {
        STATE_STOPPED
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStream_waitForStateChange(
    _: *mut c_void,
    _: i32,
    _: *mut i32,
    _: i64,
) -> i32 {
    -1
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AAudioStream_getDeviceId(stream: *mut c_void) -> i32 {
    if PHONE.nameless.load(SeqCst) {
        return 0;
    }
    // SAFETY: open.
    unsafe { card(stream) }.route
}
#[unsafe(no_mangle)]
extern "C" fn AAudioStream_getSampleRate(_: *mut c_void) -> i32 {
    PHONE.rate.load(SeqCst)
}
#[unsafe(no_mangle)]
extern "C" fn AAudioStream_getBufferCapacityInFrames(_: *mut c_void) -> i32 {
    0
}
#[unsafe(no_mangle)]
extern "C" fn AAudioStream_getFramesPerBurst(_: *mut c_void) -> i32 {
    PHONE.burst.load(SeqCst)
}
#[unsafe(no_mangle)]
extern "C" fn AAudioStream_getPerformanceMode(_: *mut c_void) -> i32 {
    if PHONE.low_latency.load(SeqCst) {
        LOW_LATENCY
    } else {
        10
    }
}
#[unsafe(no_mangle)]
extern "C" fn AAudioStream_getSharingMode(_: *mut c_void) -> i32 {
    1
}
#[unsafe(no_mangle)]
extern "C" fn AAudioStream_setBufferSizeInFrames(_: *mut c_void, frames: i32) -> i32 {
    frames
}

// ---------- The queues ----------

/// An output of the test's own, which nobody consumes but the test.
fn bare(channels: i32, event: &Event) -> Box<Output> {
    let output = Output::new(event.at(), channels, -1, false);
    output.state.store(STARTED, SeqCst);
    Box::new(output)
}

fn block(samples: &mut [i16]) -> Block {
    let size = std::mem::size_of_val(samples) as u64;
    Block {
        data: samples.as_mut_ptr().cast(),
        capacity: size,
        size,
    }
}

fn pull(output: &Output, bytes: usize) -> Vec<u8> {
    let mut out = vec![0x55u16; bytes.div_ceil(2)];
    // SAFETY: the test is the one consumer.
    let made = unsafe { output.pull(out.as_mut_ptr().cast(), bytes as u64, true) };
    assert_eq!(made, bytes as u64);
    out.iter()
        .flat_map(|v| v.to_ne_bytes())
        .take(bytes)
        .collect()
}

/// Three threads append, play and take back 100,000 blocks at once: every byte in order, every block back in order, no wake-up lost.
#[test]
fn a_hundred_thousand_blocks_through_the_queues() {
    const BLOCKS: usize = 100_000;
    let _alone = alone();
    let event = Event::default();
    let output = bare(2, &event);
    let notify = HostThread::start(notify, std::ptr::from_ref(&*output).cast_mut().cast(), 0);
    let mut random = 1u32;
    let mut next = move || {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        random as usize
    };
    let mut count = 0u8;
    let mut data = Vec::new();
    for _ in 0..BLOCKS {
        let n = 2 + 2 * (next() % 18);
        data.push(
            (0..n)
                .map(|_| {
                    count = count.wrapping_add(1);
                    count
                })
                .collect::<Vec<u8>>(),
        );
    }
    let total: usize = data.iter().map(Vec::len).sum();
    let blocks: Vec<_> = data
        .iter()
        .map(|d| Block {
            data: d.as_ptr().cast_mut().cast(),
            capacity: d.len() as u64,
            size: d.len() as u64,
        })
        .collect();
    let first = blocks.as_ptr() as usize;
    let back = AtomicUsize::new(0);
    thread::scope(|scope| {
        let (output, event, back) = (&*output, &event, &back);
        scope.spawn(move || {
            for i in 0..BLOCKS {
                let at = (first + i * size_of::<Block>()) as *mut Block;
                while i - back.load(SeqCst) >= PLACES || !output.append(at) {
                    thread::yield_now();
                }
            }
        });
        scope.spawn(move || {
            let (mut want, mut done) = (0u8, 0);
            while done < total {
                let head = output.queue.head.load(Relaxed);
                if head == output.queue.tail.load(Acquire) {
                    thread::yield_now();
                    continue;
                }
                // SAFETY: the consumer's.
                let left = unsafe {
                    (*output.queue.place(head).load(Relaxed)).size - (*output.player.get()).position
                } as usize;
                let n = (2 + 2 * (next() % 20)).min(left);
                for byte in pull(output, n) {
                    want = want.wrapping_add(1);
                    assert_eq!(byte, want);
                }
                done += n;
            }
        });
        scope.spawn(move || {
            let mut i = 0;
            while i < BLOCKS {
                if event.set.swap(0, SeqCst) == 0 {
                    thread::yield_now(); // a game that takes back one buffer a wake-up of the auto-clear event
                    continue;
                }
                let block = output.take_released();
                if output.has_released() {
                    event.set.store(1, SeqCst); // as `take_released` keeps the event
                }
                if !block.is_null() {
                    assert_eq!(block as usize, first + i * size_of::<Block>());
                    i += 1;
                    back.store(i, SeqCst);
                }
            }
        });
    });
    assert_eq!(output.played.load(SeqCst), total as u64);
    assert_eq!(output.under.load(SeqCst), 0);
    output.notify_run.store(false, SeqCst);
    output.notify.signal();
    notify.unwrap().join();
}

/// A stop returns what is queued and the partly played block, in order, across the wrap of the positions; what is appended while stopped
/// belongs to the next start. The event is set while released blocks are left, and one released between the take of the last and the clear
/// keeps it set.
#[test]
fn a_stop_gives_every_block_back() {
    let _alone = alone();
    let event = Event::default();
    let output = Box::leak(bare(2, &event));
    let (queue, released) = (&output.queue, &output.released);
    // Both rings start empty with every issued buffer already collected.
    for at in [&queue.head, &queue.tail, &released.head, &released.tail] {
        at.store(u32::MAX - 2, SeqCst);
    }
    let mut samples = [[1i16; 4]; 5];
    let mut blocks: Vec<_> = samples.iter_mut().map(|s| block(s)).collect();
    let at: Vec<*mut Block> = blocks.iter_mut().map(|b| &raw mut *b).collect();
    assert!(at.iter().all(|&b| output.append(b)));
    pull(output, 12); // one played block, and half of the next
    output.state.store(STOPPED, SeqCst);
    output.release_pending();
    assert_eq!(output.queue.len(), 0);
    // SAFETY: no consumer.
    assert_eq!(unsafe { (*output.player.get()).position }, 0);

    let key = [0u64; 8];
    let object = key.as_ptr().cast_mut().cast::<c_void>();
    objmap_put(object, std::ptr::from_ref(&*output).cast_mut().cast());
    let (mut late_samples, shared) = ([7i16; 4], std::ptr::from_ref(&*output).expose_provenance());
    let mut late = block(&mut late_samples);
    let late_at = (&raw mut late).expose_provenance();
    event.set.store(1, SeqCst);
    *BEFORE_CLEAR.lock().unwrap() = Some(Box::new(move || {
        // SAFETY: the output above, consumed by nobody else.
        let output = unsafe { &*std::ptr::with_exposed_provenance::<Output>(shared) };
        output.state.store(STARTED, SeqCst);
        assert!(output.append(std::ptr::with_exposed_provenance_mut(late_at)));
        pull(output, 8);
        output.state.store(STOPPED, SeqCst);
    }));
    for &want in &at {
        assert_eq!(take_released(object), want);
        assert!(event.is_set());
    }
    assert_eq!(take_released(object), &raw mut late);
    assert!(!event.is_set(), "clear after the last");
    assert!(take_released(object).is_null());

    assert!(output.append(at[0]));
    assert_eq!(output.queue.len(), 1);
    objmap_del(object);
}

/// A stereo device hears every channel of a 5.1 buffer, also when a block ends inside a piece of the downmix.
#[test]
fn six_channels_on_a_stereo_device() {
    const FRAMES: usize = 273;
    const SPLIT: usize = 17;
    let _alone = alone();
    let mut cases = vec![
        ([i16::MAX; 6], [i16::MAX; 2]),
        ([i16::MIN; 6], [i16::MIN; 2]),
    ];
    let alone = [
        [10000, 0],
        [0, 10000],
        [7070, 7070],
        [2509, 2509],
        [7070, 0],
        [0, 7070],
    ];
    for (i, want) in alone.into_iter().enumerate() {
        let mut frame = [0; 6];
        frame[i] = 10000;
        cases.push((frame, want));
    }
    for (frame, want) in cases {
        let event = Event::default();
        let output = bare(6, &event);
        let mut samples: Vec<i16> = frame.repeat(FRAMES);
        let (a, b) = samples.split_at_mut(SPLIT * 6);
        let (mut a, mut b) = (block(a), block(b));
        assert!(output.append(&mut a) && output.append(&mut b));
        let device = Device::new(&*output, output.device_channels());
        device.rate.set(RATE);
        let mut out = [[0x55i16; 2]; FRAMES + 2];
        let me = std::ptr::from_ref(&device).cast_mut().cast();
        // SAFETY: room for the frames.
        unsafe { render(null_mut(), me, out.as_mut_ptr().cast(), FRAMES as i32 + 2) };
        assert!(out[..FRAMES].iter().all(|frame| *frame == want));
        assert_eq!(out[FRAMES..], [[0; 2]; 2], "the rest is silence");
        assert_eq!(output.take_released(), &raw mut a);
        assert_eq!(output.take_released(), &raw mut b);
        assert_eq!(output.under.load(SeqCst), 1);
        assert_eq!(
            output.under_bytes.load(SeqCst),
            2 * 12,
            "in the game's six channels"
        );
    }
}

/// The volume saturates, and a window of callbacks is reported once it is whole; the next one waits in its place until it is read.
#[test]
fn volume_and_the_statistics_window() {
    let _alone = alone();
    let event = Event::default();
    let output = bare(1, &event);
    output.volume.store(3f32.to_bits(), SeqCst);
    let mut samples = [100i16, -100, 20000, -20000];
    let mut one = block(&mut samples);
    assert!(output.append(&mut one));
    let played: Vec<i16> = pull(&output, 8)
        .chunks(2)
        .map(|b| i16::from_ne_bytes([b[0], b[1]]))
        .collect();
    assert_eq!(played, [300, -300, i16::MAX, i16::MIN]);

    let mut depth = Depth::default();
    let calls = |n: u32| {
        for i in 0..n {
            // SAFETY: the consumer's.
            unsafe { output.count_callback(1 + (i & 1)) };
        }
    };
    calls(1999);
    assert!(output.take_report(&mut depth).is_none());
    output.count_underrun(96);
    calls(1);
    calls(4000); // two windows more, which find the first one still there
    let report = output.take_report(&mut depth).unwrap();
    let s = report.stats;
    assert_eq!(
        (s.calls, s.count, s.frames_min, s.frames_max, s.queued),
        (2000, 2000, 1, 2, 0)
    );
    assert_eq!((s.underruns, s.zero_bytes, report.blocks), (1, 96, 8));
    assert!(output.take_report(&mut depth).is_none());
    calls(2000);
    let s = output.take_report(&mut depth).unwrap().stats;
    assert_eq!((s.calls, s.count, s.underruns), (8000, 6000, 0));
}

// ---------- The hooks, on the silent sink ----------

/// Three blocks of 100 ms come back in order in real time, each with its event, and the game's object says what the SDK's would.
#[test]
fn the_silent_sink_plays_in_real_time() {
    in_a_process(
        "host_os::audio_out::tests::silent_process",
        &[("DM_AUDIO", "0")],
    );
}

#[test]
#[ignore = "a process of the_silent_sink_plays_in_real_time"]
fn silent_process() {
    // SAFETY (this test and those below): the objects, events and buffers outlive the output, as a game's do.
    unsafe {
        let event = Event::default();
        let mut object = [0u32; 16];
        let me = object.as_mut_ptr().cast::<c_void>();
        let result = open_default(me, event.at(), parameter(0).as_ptr(), GAME);
        assert_eq!((result, event.bound.load(SeqCst)), (RES_OK, 1));
        let front = || std::slice::from_raw_parts(me.cast::<i32>().cast_const(), 4);
        assert_eq!(front(), [RATE, 2, 2, STOPPED]);
        assert_eq!(
            (channel_count(me), sample_rate(me), state(me)),
            (2, RATE, STOPPED)
        );
        let mut samples = vec![[0i16; 9600]; 3];
        let mut blocks: Vec<_> = samples.iter_mut().map(|s| block(s)).collect();
        for block in &mut blocks {
            assert_eq!(append(me, block), 1);
        }
        assert!(
            take_released(me).is_null(),
            "nothing plays before the start"
        );
        assert_eq!(buffer_count(me), 3);
        let begin = Instant::now();
        start(me, GAME);
        for want in &mut blocks {
            let mut got: *mut Block = null_mut();
            while got.is_null() {
                assert!(begin.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(1));
                got = take_released(me);
            }
            assert_eq!(got, &raw mut *want);
        }
        assert!(begin.elapsed() >= Duration::from_millis(280));
        assert_eq!(played_samples(me), 14400);
        wait_for("three events", || event.signals.load(SeqCst) == 3);
        assert_eq!(volume(me), 1.0);
        set_volume(me, f32::NAN);
        assert_eq!(volume(me), 0.0);
        close(me, GAME);
        assert_eq!(front(), [RATE, 2, 2, STOPPED]);
        assert!(objmap_get(me).is_null());

        // more channels than the sink's scratch holds
        assert_eq!(
            open_default(me, null_mut(), parameter(12).as_ptr(), GAME),
            RES_FAIL
        );
        output_streams();
    }
}

/// SDK 21's OutputStream: interleaved float frames become 16-bit blocks, the free count is the capacity less what is queued, a purge drops
/// what a stopped stream has queued, and an empty stream's start signals its event once.
unsafe fn output_streams() {
    const CAPACITY: i32 = 4800;
    const FRAMES: usize = 960;
    // SAFETY: as in the test above.
    unsafe {
        let hooks = stream::pn_hle_audio_stream_force
            .iter()
            .map(|entry| (CStr::from_ptr(entry.name).to_str().unwrap(), entry.function))
            .collect::<std::collections::HashMap<_, _>>();
        let hook = |name: &str| {
            *hooks
                .iter()
                .find(|(mangled, _)| mangled.contains(name))
                .unwrap()
                .1
        };
        type Get = extern "C" fn(*const c_void) -> c_int;
        type Act = extern "C" fn(*mut c_void, *const c_void) -> u32;
        type Write = unsafe extern "C" fn(*mut c_void, *const c_void, c_int) -> c_int;
        type Open = unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            usize,
            *const c_char,
            *const [i32; 3],
            c_int,
            *const c_void,
        ) -> u32;
        use std::mem::transmute;
        let state = transmute::<*const c_void, Get>(hook("20GetOutputStreamState"));
        let free = transmute::<*const c_void, Get>(hook("29GetOutputStreamFreeFrameCount"));
        let filled = transmute::<*const c_void, Get>(hook("31GetOutputStreamFilledFrameCount"));
        let write = transmute::<*const c_void, Write>(hook("17WriteOutputStream"));
        let start = transmute::<*const c_void, Act>(hook("17StartOutputStreamE"));
        let stop = transmute::<*const c_void, Act>(hook("16StopOutputStream"));
        let purge = transmute::<*const c_void, Act>(hook("17PurgeOutputStream"));
        let close = transmute::<*const c_void, Act>(hook("17CloseOutputStream"));
        let open_hook = transmute::<*const c_void, Open>(hook(
            "16OpenOutputStreamEPNS0_16OutputStreamTypeEPNS",
        ));
        let open = |me, event, format: [i32; 3]| {
            open_hook(me, event, null_mut(), 0, null(), &format, CAPACITY, GAME)
        };

        let event = Event::default();
        let mut object = [0u64; 106];
        let me = object.as_mut_ptr().cast::<c_void>();
        assert_eq!(state(me), NOT_OPEN);
        assert_ne!(open(me, null_mut(), [FLOAT, 2, 44100]), RES_OK);
        for channels in [0, 12, 65538] {
            assert_ne!(open(me, null_mut(), [FLOAT, channels, RATE]), RES_OK);
        }
        assert_eq!(open(me, event.at(), [FLOAT, 2, RATE]), RES_OK);
        assert_eq!((state(me), free(me)), (STREAM_STOPPED, CAPACITY));

        // Xenoblade Chronicles 2's Switch 2 program: read as planar, all its sound came out an octave low
        let mut frames = vec![[0f32, -0.5]; FRAMES];
        for (i, frame) in frames.iter_mut().enumerate() {
            frame[0] = i as f32 / FRAMES as f32;
        }
        frames[1][1] = 2.0;
        let put = || write(me, frames.as_ptr().cast(), FRAMES as c_int);
        assert_eq!(put(), FRAMES as c_int);
        assert_eq!(
            (free(me), filled(me)),
            (CAPACITY - FRAMES as c_int, FRAMES as c_int)
        );
        let key = objmap_get(me);
        let written = output(key).queue.place(0).load(SeqCst);
        let written = &*written.cast::<stream::Written>();
        let got = &written.samples;
        assert_eq!(written.block.size, FRAMES as u64 * 4);
        assert_eq!(
            [got[0], got[1], got[3], got[960]],
            [0, -16383, 32767, 16383]
        );
        while put() != 0 {}
        assert_eq!(free(me), 0);

        assert_eq!((start(me, GAME), state(me)), (RES_OK, STREAM_STARTED));
        let begin = Instant::now();
        wait_for("100 ms played back", || free(me) == CAPACITY);
        assert!(begin.elapsed() >= Duration::from_millis(60));
        wait_for("a release event", || event.signals.load(SeqCst) > 0);
        assert_eq!(event.clears.load(SeqCst), 0, "it stands for room to write");

        put();
        put();
        stop(me, GAME);
        assert_eq!(state(me), STREAM_STOPPED);
        purge(me, GAME);
        assert_eq!(free(me), CAPACITY);
        close(me, GAME);
        assert_eq!(state(me), NOT_OPEN);

        for channels in [1, 8] {
            let event = Event::default();
            assert_eq!(open(me, event.at(), [FLOAT, channels, RATE]), RES_OK);
            start(me, GAME);
            start(me, GAME);
            thread::sleep(Duration::from_millis(20));
            assert_eq!(
                event.signals.load(SeqCst),
                1,
                "once, not when started again"
            );
            close(me, GAME);
        }
    }
}

// ---------- On the device ----------

fn entry<T>(key: *mut c_void, look: impl FnOnce(&mut Entry) -> T) -> T {
    look(OUTPUTS.lock().entry(output(key)))
}

/// The sound's way back after the headphones go: the watchdog finds a lost stream, the launcher tells of the change a moment later.
#[test]
fn a_change_of_the_route() {
    let _alone = alone();
    PHONE.reset();
    let second = || thread::sleep(Duration::from_millis(1100));
    let out = dm_pcmout_open(2);
    dm_pcmout_start(out);
    wait_for("the stream starts", || PHONE.starts() == 1);
    second();
    let change = Instant::now();
    PHONE.change_route();
    wait_for("a stream again", || PHONE.starts() == 2);
    assert!(
        change.elapsed() < Duration::from_millis(900),
        "it used to wait a second"
    );
    dm_audio_reset();
    dm_audio_reset();
    assert_eq!(
        PHONE.starts(),
        2,
        "one that plays where a new one would is left alone"
    );
    PHONE.silent.store(true, SeqCst);
    PHONE.change_route();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(PHONE.starts(), 2);
    dm_audio_reset();
    assert_eq!(
        PHONE.starts(),
        3,
        "one left behind on the old device is opened again"
    );
    PHONE.silent.store(false, SeqCst);
    second();
    PHONE.refuse.store(2, SeqCst);
    PHONE.change_route(); // the new device is not ready yet: the silent sink stands in
    wait_for("a refused start", || PHONE.refuse.load(SeqCst) < 2);
    assert_eq!(PHONE.starts(), 3);
    PHONE.refuse.store(0, SeqCst);
    dm_audio_reset();
    assert_eq!(
        PHONE.starts(),
        4,
        "at the launcher's word, not at the next retry"
    );
    let calls = PHONE.callbacks.load(SeqCst);
    wait_for("it calls back", || PHONE.callbacks.load(SeqCst) > calls);
    PHONE.nameless.store(true, SeqCst);
    dm_audio_reset();
    assert_eq!(
        PHONE.starts(),
        5,
        "without a name a stream could be left behind"
    );
    // SAFETY: the test's output.
    unsafe { dm_pcmout_close(out) };
    PHONE.reset();
}

/// Opens an output of the game's on the device, plays blocks that come back at once, and does `then` while it plays.
fn playing(channels: u16, frames: usize, then: impl FnOnce(*mut c_void)) -> (u64, u64) {
    let event = Event::default();
    let mut object = [0u64; 8];
    let me = object.as_mut_ptr().cast::<c_void>();
    let mut samples = vec![vec![1000i16; frames * usize::from(channels)]; 6];
    let mut blocks: Vec<_> = samples.iter_mut().map(|s| block(s)).collect();
    // SAFETY: as a game's; the output is closed before they go.
    unsafe {
        let result = open_default(me, event.at(), parameter(channels).as_ptr(), GAME);
        assert_eq!(result, RES_OK);
        for block in &mut blocks {
            append(me, block);
        }
        start(me, GAME);
        let (run, at) = (AtomicBool::new(true), me.expose_provenance());
        thread::scope(|scope| {
            scope.spawn(|| {
                let me = std::ptr::with_exposed_provenance_mut(at);
                while run.load(SeqCst) {
                    let block = take_released(me);
                    if block.is_null() {
                        thread::sleep(Duration::from_micros(300));
                    } else {
                        append(me, block);
                    }
                }
            });
            then(me);
            run.store(false, SeqCst);
        });
        let output = output(me);
        let result = (output.under.load(SeqCst), output.played.load(SeqCst));
        close(me, GAME);
        result
    }
}

/// To the background and back 20 times, with the consumer changing each time and one output opened meanwhile; then a close while the
/// callback runs.
#[test]
fn suspend_resume_and_close_while_it_plays() {
    let _alone = alone();
    PHONE.reset();
    let (_, played) = playing(2, 480, |me| {
        assert_eq!(entry(me, |e| e.consumer), Consumer::Device);
        for i in 0..20 {
            dm_audio_suspend(1);
            assert_eq!(entry(me, |e| e.consumer), Consumer::SilentSink);
            if i == 7 {
                // started in the background: the silent sink until the app is back
                let out = dm_pcmout_open(2);
                dm_pcmout_start(out);
                assert_eq!(entry(out, |e| e.consumer), Consumer::SilentSink);
                dm_audio_suspend(0);
                assert_eq!(entry(out, |e| e.consumer), Consumer::Device);
                dm_pcmout_wait(out, 1);
                // SAFETY: the test's output.
                unsafe { dm_pcmout_close(out) };
            }
            dm_audio_suspend(0);
            assert_eq!(entry(me, |e| e.consumer), Consumer::Device);
        }
        thread::sleep(Duration::from_millis(30));
    });
    assert!(played > 0);
    for _ in 0..20 {
        playing(6, 240, |_| thread::sleep(Duration::from_millis(3)));
    }
    assert!(
        OUTPUTS.lock().entries.iter().all(Option::is_none),
        "no place is kept"
    );
    assert_eq!(
        PHONE.busy.load(SeqCst),
        0,
        "a callback allocates, frees and logs nothing"
    );
    PHONE.reset();
}

/// `DM_AUDIO_CONCEAL=1`: a gap fades out from the last frame and the samples after it fade in, before the volume; in the callback's pull and
/// where it plays from the ring. `DM_AUDIO_DEPTH=1`: the blocks in flight follow the rule, which sees the underruns of each window.
#[test]
fn concealment_and_the_depth_rule() {
    in_a_process(
        "host_os::audio_out::tests::switches_process",
        &[("DM_AUDIO_CONCEAL", "1"), ("DM_AUDIO_DEPTH", "1")],
    );
}

#[test]
#[ignore = "a process of concealment_and_the_depth_rule"]
fn switches_process() {
    let event = Event::default();
    for ring in [false, true] {
        let output = bare(2, &event);
        let mut samples = [8000i16; 400];
        let device = Device::new(&*output, 2);
        device.rate.set(RATE);
        let play = |frames: usize| {
            let mut out = vec![[0x55i16; 2]; frames];
            let me = std::ptr::from_ref(&device).cast_mut().cast();
            // SAFETY: room for the frames.
            unsafe { render(null_mut(), me, out.as_mut_ptr().cast(), frames as i32) };
            out
        };
        let mut blocks: [Block; 2] = std::array::from_fn(|_| block(&mut samples));
        if ring {
            // SAFETY: no thread uses it yet.
            unsafe { *device.ring.get() = vec![0; 8192 * 2] };
            device.target.set(200);
        } else {
            output.volume.store(0.5f32.to_bits(), SeqCst);
        }
        let full = if ring { 8000 } else { 4000 };
        let feed = |block: &mut Block| {
            output.append(block);
            if ring {
                device.start_feeder();
                wait_for("the ring", || {
                    device
                        .ring_tail
                        .load(SeqCst)
                        .wrapping_sub(device.ring_head.load(SeqCst))
                        == 200
                });
            }
        };
        let [first, second] = &mut blocks;
        feed(first);
        let out = play(400);
        assert_eq!(out[199], [full; 2]);
        let gap = &out[200..];
        assert!(gap[0][0] < full && gap[0][0] > full - full / 10);
        assert!(gap.is_sorted_by(|a, b| a[0] >= b[0]));
        assert_eq!(gap[143..], [[0; 2]; 57], "silent after 3 ms");
        feed(second);
        let out = play(200);
        assert_eq!(out[0], [0; 2]);
        assert!(out.is_sorted_by(|a, b| a[0] <= b[0]) && out[199] == [full; 2]);
        device.close();
    }

    let key = dm_pcmout_open(2);
    let output = output(key);
    let window = |underruns: u32| {
        for _ in 0..underruns {
            output.count_underrun(4);
        }
        // SAFETY: nothing consumes the output, which never started.
        (0..2000).for_each(|_| unsafe { output.count_callback(192) });
        entry(key, |e| output.take_report(&mut e.depth).unwrap());
        depth(key)
    };
    assert_eq!(depth(key), 8, "before the first window");
    assert_eq!([3, 0, 3, 3, 9].map(window), [8, 8, 12, 16, 16]);
    // SAFETY: the test's output.
    unsafe { dm_pcmout_close(key) };
}

/// A device that stops calling back, one that will not start, and one whose stop never ends: the silent sink takes the queue and the
/// device is tried again.
#[test]
fn a_device_that_misbehaves() {
    in_a_process(
        "host_os::audio_out::tests::misbehaving_process",
        &[("DM_AUDIO_STALL_MS", "150"), ("DM_AUDIO_CONCEAL", "1")],
    );
}

#[test]
#[ignore = "a process of a_device_that_misbehaves"]
fn misbehaving_process() {
    PHONE.refuse.store(1, SeqCst);
    playing(2, 480, |me| {
        assert_eq!(
            entry(me, |e| (e.consumer, e.stalled)),
            (Consumer::SilentSink, true)
        );
        wait_for("the retry", || {
            entry(me, |e| e.consumer) == Consumer::Device
        });
        PHONE.stuck.store(true, SeqCst);
        wait_for("the watchdog", || entry(me, |e| e.stalled));
        let played = output(me).played.load(SeqCst);
        PHONE.stuck.store(false, SeqCst);
        wait_for("the silent sink plays on", || {
            output(me).played.load(SeqCst) > played
        });
        wait_for("the second retry", || {
            entry(me, |e| e.consumer) == Consumer::Device
        });
        PHONE.hangs.store(true, SeqCst);
        dm_audio_suspend(1);
        assert!(entry(me, |e| e
            .device
            .as_ref()
            .unwrap()
            .stream
            .get()
            .is_null()));
        PHONE.hangs.store(false, SeqCst);
        dm_audio_suspend(0);
        assert_eq!(entry(me, |e| e.consumer), Consumer::Device, "a new stream");
    });
    assert_eq!(PHONE.busy.load(SeqCst), 0, "nor with the concealment on");
    assert_eq!(PHONE.open.load(SeqCst), 0);
}

/// Octopath Traveler 0's six-channel output: three blocks of 256 frames are less than a burst of 960. The ring holds one, so the callback
/// comes up short only when the game has nothing queued. The audio renderer's own output gets no ring.
#[test]
fn the_feeder_ring_carries_a_shallow_queue_over_a_burst() {
    let _alone = alone();
    PHONE.reset();
    PHONE.burst.store(960, SeqCst);
    PHONE.low_latency.store(false, SeqCst);
    let (_, played) = playing(6, 256, |me| {
        entry(me, |e| {
            let device = e.device.as_ref().unwrap();
            assert_eq!(device.target.get(), 24 * 48 + 240);
        });
        thread::sleep(Duration::from_millis(400));
    });
    assert!(played > 0);
    let out = dm_pcmout_open(2);
    assert_eq!(entry(out, |e| e.device.as_ref().unwrap().target.get()), 0);
    // SAFETY: the test's output.
    unsafe { dm_pcmout_close(out) };
    PHONE.reset();

    // without a device's timing in it: each callback finds the ring full
    for (ring, burst, calls) in [
        (false, 960, 1),
        (true, 960, 1),
        (false, 384, 3),
        (true, 384, 3),
    ] {
        let event = Event::default();
        let output = bare(6, &event);
        let mut samples = vec![vec![0i16; 256 * 6]; 3];
        for frame in samples.iter_mut().flat_map(|s| s.chunks_exact_mut(6)) {
            (frame[0], frame[2]) = (10000, 10000); // front left and center
        }
        let mut blocks: Vec<_> = samples.iter_mut().map(|s| block(s)).collect();
        for block in &mut blocks {
            output.append(block);
        }
        let device = Device::new(&*output, 2);
        device.rate.set(RATE);
        if ring {
            // SAFETY: no thread uses it yet.
            unsafe { *device.ring.get() = vec![0; 8192 * 2] };
            device.target.set(24 * 48 + 240);
        }
        let run = AtomicBool::new(true);
        let (shared, run) = (&*output, &run);
        thread::scope(|scope| {
            scope.spawn(move || {
                while run.load(SeqCst) {
                    let block = shared.take_released();
                    if block.is_null() {
                        thread::sleep(Duration::from_micros(200));
                    } else {
                        shared.append(block);
                    }
                }
            });
            device.start_feeder();
            for call in 0..20 {
                if ring {
                    wait_for("the feeder fills the ring", || {
                        let tail = device.ring_tail.load(SeqCst);
                        tail.wrapping_sub(device.ring_head.load(SeqCst)) >= device.target.get()
                    });
                }
                let me = std::ptr::from_ref(&device).cast_mut().cast();
                for _ in 0..calls {
                    let mut out = [[0x55i16; 2]; 960];
                    // SAFETY: room for a burst.
                    unsafe { render(null_mut(), me, out.as_mut_ptr().cast(), burst) };
                    let whole = out[..burst as usize].iter().all(|f| *f == [17070, 7070]);
                    assert!(
                        !ring || whole,
                        "callback {call}: every frame is the downmix"
                    );
                }
                thread::sleep(Duration::from_millis(5));
            }
            device.close();
            run.store(false, SeqCst);
        });
        let under = output.under.load(SeqCst);
        assert!(
            // without it how many depends on when the game's thread runs between the calls
            if ring { under == 0 } else { under > 0 },
            "{under} underruns"
        );
    }
}

/// A device that opens at its own rate only.
#[test]
fn a_device_at_44100() {
    let _alone = alone();
    PHONE.reset();
    PHONE.rate.store(44100, SeqCst);
    let (_, played) = playing(2, 480, |me| {
        assert_eq!(entry(me, |e| e.device.as_ref().unwrap().rate.get()), 44100);
        thread::sleep(Duration::from_millis(100));
    });
    assert!(played > 0);
    assert_eq!(PHONE.busy.load(SeqCst), 0);
    PHONE.reset();
}

#[test]
fn resampling() {
    use super::resample::Resampler;
    // equal rates: the input two frames late, across calls
    let mut r = Resampler::new(48000, 48000, 2);
    let source: Vec<i16> = (0..600).map(|i| i * 7 - 1000).collect();
    let mut out = [0i16; 200];
    assert_eq!(r.need(100), 100);
    r.run(&source[..200], &mut out);
    assert_eq!(out[..4], [0; 4]);
    assert_eq!(out[4..], source[..196]);
    r.run(&source[200..300], &mut out[..100]);
    assert_eq!(out[..100], source[196..296]);
    // 48 to 44.1 kHz in calls of odd sizes: a ramp stays a ramp, and as many source frames as the ratio says
    let mut r = Resampler::new(48000, 44100, 1);
    let ramp: Vec<i16> = (0..48000).map(|i| (i / 2) as i16).collect();
    let (mut used, mut made, mut out) = (0, 0, vec![0i16; 44000]);
    for n in [1, 7, 96, 441, 1000, 3].into_iter().cycle() {
        let n = n.min(44000 - made);
        if n == 0 {
            break;
        }
        let need = r.need(n as u32) as usize;
        r.run(&ramp[used..used + need], &mut out[made..made + n]);
        used += need;
        made += n;
    }
    assert!((used as f64 - 44000.0 * 48000.0 / 44100.0).abs() <= 2.0);
    assert!(out[2..].is_sorted());
    // 48 to 96 kHz: every other sample lies between two
    let mut r = Resampler::new(48000, 96000, 1);
    let mut out = [0i16; 12];
    assert_eq!(r.need(12), 6);
    r.run(&[0, 100, 200, 300, 400, 500], &mut out);
    assert_eq!(out[4..8], [0, 50, 100, 150]);
}

#[test]
fn each_append_reserves_its_place_in_the_release_ring() {
    let _alone = alone();
    let event = Event::default();
    let output = bare(2, &event);
    let mut samples = [[0i16; 2]; PLACES + 1];
    let mut blocks: Vec<_> = samples.iter_mut().map(|s| block(s)).collect();
    for b in &mut blocks[..PLACES] {
        assert!(output.append(b));
    }
    pull(&output, (PLACES - 1) * 4);
    assert!(!output.append(&mut blocks[PLACES]));
    output.release_pending();
    assert!(!output.append(&mut blocks[PLACES]));
    assert_eq!(output.take_released(), &raw mut blocks[0]);
    assert!(output.append(&mut blocks[PLACES]));
    output.release_pending();
    for b in &mut blocks[1..] {
        assert_eq!(output.take_released(), std::ptr::from_mut(b));
    }
    assert!(output.take_released().is_null());
}
