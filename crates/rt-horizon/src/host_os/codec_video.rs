// SPDX-License-Identifier: GPL-3.0-only
// The protocol, and what each game needed of it, are from igawa6's C implementation in engine/host/hle_codec_video.c.
//! `nn::codec` video decoders (the Switch 2's SDK), decoded on the host: VP8 and VP9 with libvpx, H.264 with MediaCodec (`movie_avc`), AV1 with
//! MediaCodec or dav1d (`av1_decoder.rs`). The SDK sends every call to a decoder service (IPC) the host does not serve:
//! `nn::codec::video::Initialize` crashed in it (Donkey Kong Bananza, sdk+0x2de99c, after its first punch, when the guide movie starts). The
//! SDK's protocol, read from its implementation (sdk 20.5.19 Ounce):
//!
//! - The client makes one image pool per output picture (MakeDecodeImagePreference, CalculateDecoderImagePoolBuffer,
//!   InitializeDecoderImagePool) and registers each with the decoder under an index (RegisterVp9DecoderBuffer). Registering puts the index in the
//!   decoder's queue of acquirable buffers (8 deep), with a sync handle already signalled.
//! - Acquire takes the oldest index and its sync handle (description 3604 when the queue is empty); ReleaseVp9DecoderOutputBuffer gives the
//!   buffer to the decoder to fill and puts it back in the queue at once, with a new sync handle that signals when the decoder has written a
//!   picture into it. The client polls nn::gs::TryWaitNativeSync on that handle, then reads the picture's properties (description 3604 until it
//!   is filled) and the picture (ReadDecoderOutputImageRgba / Nv12, the CPU route; Bananza's player takes that one).
//! - SubmitVp9DecoderInputBuffer takes one packet with its time and an end-of-stream flag; description 3603 when the decoder cannot take more
//!   (the client retries after the submission-ready event).
//!
//! Pictures go into the released buffers in release order. Packets decode on a thread of the decoder's own ([`worker`]; `DM_CODEC_THREAD=0`: on
//! the submitting thread); pictures with no released buffer to go into wait in a short queue, and a full queue refuses packets. The SDK's opaque
//! types hold a host pointer at +0 (pool: 0x20 bytes are the SDK's; decoder: 0x400), the decoder's event lives in its type at +0x100.
//!
//! SDK 22 (Fire Emblem Fortune's Weave's movie module, subsdk2) reaches the same protocol through other names: ByTransferMemory / ByRemoteMemory
//! initializers, a preference with an image tiling mode, a pool without its mode, and a submission event returned rather than written out. Its
//! player can take pictures the GPU route: GetDecoderImagePoolNativeImageHandle's handle goes through nvnNativeImage to an RGBA texture, so
//! each picture is kept as RGBA in the pool's own memory, which the texture is made over ([`pools`]).
//!
//! The order of the locks: [`SESSION`], a decoder's state, the armed events.

mod pools;
mod sync;
#[cfg(test)]
mod tests;

use crate::host_os::native::{HostCondition, HostGuard, HostMutex, HostThread};
use crate::host_os::{die, takeovers};
use crate::movie_convert::{Chroma, Picture, Space, room};
use crate::video_layout::*;
use crate::{av1_decoder, movie_avc, vpx};
use pools::Pool;
use rt_config::env_store;
use rt_config::log::log;
use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::ffi::{CString, c_char, c_int, c_void};
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};
use sync::Handle;

unsafe extern "C" {
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_signal_system_event(event: *mut c_void);
    fn hle_clear_system_event(event: *mut c_void);
    safe fn now_ns() -> u64;
    fn plat_thread_set_name(name: *const c_char);
}

/// 'DmCV'.
const MAGIC: u32 = 0x5643_6d44;
/// The buffers a client can register.
const BUFFERS: usize = 32;
/// The indices that wait to be acquired.
const ACQUIRABLE: usize = 8;
/// Decoded pictures waiting for a released buffer at which packets are refused. Mario Tennis Fever's player sends one packet per signal and
/// ignores the result (nro0+0xd16130), so a signal in flight when the event goes down must still find room: refused at 4, a packet about 6 s into
/// the title movie was lost, and libvpx found every frame after it corrupt.
///
/// With the decode thread, compressed packets queue apart from the decoded pictures: up to `PN_VIDEO_PACKETS`, while the thread decodes only as
/// long as the pictures have room. Counted together, 5 pictures and 7 packets refused every video packet, and the movie library's demuxer waited
/// on it with the audio packets behind it unread: Super Mario Bros. Wonder's program 1 starved its movie's AudioOut stream (1,520 underruns in
/// 2,000 callbacks) and its player, which paces the pictures by the sound, stuttered. A hardware decoder takes compressed input well ahead of the
/// pictures it keeps. The room above the point where the event goes down is for the signals in flight, as Mario Tennis Fever counts each signal
/// as a packet it may send.
const HOLD: usize = PN_VIDEO_HOLD as usize;
/// The room of frame-parallel dav1d (`DM_AV1_DAV1D=fp`): its pictures in flight come at once at the end of a stream.
const HOLD_PARALLEL: usize = HOLD + 16;
/// The submission-ready SystemEventType inside the decoder type.
const EVENT: usize = 0x100;
/// The samples a `DM_CODEC_STATS` window keeps (5 s of a 60 fps stream is 300).
const SAMPLES: usize = 512;

/// nn::codec's results (module 111).
const fn result(description: u32) -> u32 {
    0x6f | description << 9
}
const INVALID: u32 = result(2004);
/// The decoder cannot take the packet now.
const BUSY: u32 = result(3603);
/// No buffer to acquire, or no picture in the buffer yet.
const NONE: u32 = result(3604);
/// `RES_FAIL` of `hle.h`.
const FAILED: u32 = 0x2a2;

const VP8: usize = 0;
const VP9: usize = 1;
const H264: usize = 2;
const AV1: usize = 3;
const NAMES: [&str; 4] = ["VP8", "VP9", "H.264", "AV1"];

/// An address in a table that several threads look at.
struct Ptr<T>(*mut T);
impl<T> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Ptr<T> {}
// SAFETY: only an address; what it points to is reached under the table's lock.
unsafe impl<T> Send for Ptr<T> {}

struct Session {
    decoders: [Ptr<Decoder>; 16],
    /// What a native image handle names.
    pools: [Ptr<Pool>; 256],
}
static SESSION: HostMutex<Session> = HostMutex::new(Session {
    decoders: [Ptr(null_mut()); 16],
    pools: [Ptr(null_mut()); 256],
});

/// The SDK's function of a mangled name, looked up once.
macro_rules! guest {
    ($name:literal, $called:literal) => {{
        static FOUND: std::sync::atomic::AtomicPtr<c_void> =
            std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
        let mut found = FOUND.load(std::sync::atomic::Ordering::Relaxed);
        if found.is_null() {
            // SAFETY: a C string.
            #[allow(unused_unsafe)] // where the macro is used in an unsafe block
            let function = unsafe { crate::host_os::guest_sym($name.as_ptr()) };
            if function.is_null() {
                crate::host_os::die(format_args!(concat!($called, " missing")));
            }
            FOUND.store(function, std::sync::atomic::Ordering::Relaxed);
            found = function;
        }
        found
    }};
}
use guest;

/// # Safety
/// `event` is a SystemEvent of the game's.
unsafe fn destroy_system_event(event: *mut c_void) {
    type Destroy = unsafe extern "C" fn(*mut c_void);
    let destroy = guest!(
        c"_ZN2nn2os18DestroySystemEventEPNS0_15SystemEventTypeE",
        "nn::os::DestroySystemEvent"
    );
    // SAFETY: the SDK's function of that name.
    unsafe { transmute::<*mut c_void, Destroy>(destroy)(event) }
}

/// Said at most `$most` times.
macro_rules! a_few {
    ($most:literal, $($text:tt)*) => {{
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < $most {
            log(format_args!($($text)*));
        }
    }};
}

/// One host decoder for every codec the SDK has a decoder type for (Vp8 / Vp9 / H264 / Av1DecoderType: the same layout, its event at +8 in the
/// SDK, all calls taken over here).
struct Decoder {
    magic: u32,
    id: u32,
    codec: usize,
    width: u16,
    height: u16,
    /// Its place in the session, for `DM_MOVIE_SKIP`.
    order: i32,
    event: *mut c_void,
    /// The H.264 parameter sets Initialize gave.
    parameters: Vec<u8>,
    state: HostMutex<State>,
    /// A packet came, or pictures went to buffers.
    work: HostCondition,
    /// The decode thread finished a packet.
    idle: HostCondition,
    /// The thread that is [`State::busy`] has it alone, without the lock; else whoever holds the lock.
    coder: UnsafeCell<Coder>,
}

enum Coder {
    Vpx(Option<vpx::Decoder>),
    H264(Box<movie_avc::Decoder>),
    Av1(Box<av1_decoder::Decoder>),
}

#[derive(Clone, Copy)]
struct Buffer {
    pool: *mut Pool,
    picture: u32,
    registered: bool,
    filled: bool,
    /// The game read this fill's properties already (a fill counts once in the stats).
    seen: bool,
    generation: u32,
    filled_generation: u32,
    width: u16,
    height: u16,
    time: i64,
    end: bool,
}

struct Packet {
    data: Vec<u8>,
    time: i64,
    end: bool,
}

/// A decoded picture that waits for a released buffer.
struct Held {
    picture: Picture,
    time: i64,
    end: bool,
}

/// `DM_CODEC_STATS` (diagnostic, off): where a movie's pictures lose time. With `DM_CODEC_THREAD=0` packets decode on the game's submitting
/// thread, where a slow decode holds the movie player itself. Every 5 s of a stream one line: the decode time a packet, how evenly the game takes
/// pictures (the gap between the first properties reads of two fills, and how many gaps passed 1.5 times the median: the visible stutter), the
/// game's reads that found no picture yet (the decoder behind), the decoded pictures waiting for a released buffer (the decoder ahead) and the
/// packets refused for it. Ocarina of Time's AV1 opening (dav1d on the CPU, Galaxy S25) stuttered while the renderer held 60 fps.
#[derive(Default)]
struct Timing {
    since: u64,
    last_picture: u64,
    decodes: Vec<f32>,
    gaps: Vec<f32>,
    filled: u32,
    none: u32,
    refused: u32,
    held_most: usize,
    held_looks: u32,
    held_sum: u64,
}

struct State {
    buffers: Vec<Buffer>,
    /// The indices to acquire, and those released, waiting for a picture.
    acquirable: VecDeque<u32>,
    released: VecDeque<u32>,
    held: VecDeque<Held>,
    end_pending: bool,
    submits: u64,
    pictures: u64,
    /// The stream was ended by `DM_MOVIE_SKIP`: later packets are dropped until Stop / Flush.
    skipped: bool,
    /// Packets since Stop / Flush.
    stream_packets: u64,
    /// The last packet refused, its time and size, until a packet is taken: that one sent again, or another (the refused one lost).
    refused: Option<(i64, u64)>,
    timing: Timing,
    /// Which decoder decodes, for the log, and whether it does several frames at a time.
    backend: String,
    parallel: bool,
    /// The decode thread. Its last stats line still names it after its end.
    threaded: bool,
    thread: Option<HostThread>,
    quit: bool,
    busy: bool,
    packets: VecDeque<Packet>,
    /// Those and the one being decoded.
    queued: i32,
    /// Moves on at Stop / Flush and Finalize, so a packet decoded across one gives its pictures up.
    stream: u32,
}
// SAFETY: the addresses in it are of pools, reached under the state's lock, which leave the buffers before they are freed.
unsafe impl Send for State {}

impl State {
    /// A look at the queue. The worker passes readiness from before it took the packet. Even a packet that gave no picture can make room, but
    /// Submit already signalled for it.
    fn queue(&self, took: bool, was_ready: bool) -> PnVideoQueue {
        let held = self.held.len() as i32;
        pn_hz_video_queue(self.threaded, held, self.queued, took, was_ready)
    }

    fn ready(&self) -> bool {
        self.queue(false, false).ready
    }

    /// The room for more pictures.
    fn room(&self) -> usize {
        let most = if self.parallel { HOLD_PARALLEL } else { HOLD };
        most.saturating_sub(self.held.len())
    }
}

/// The host decoder of the game's decoder type.
///
/// # Safety
/// `decoder` is null or that type, which holds what [`Decoder::initialize`] put there.
unsafe fn decoder_of<'a>(decoder: *const *mut Decoder) -> Option<&'a Decoder> {
    // SAFETY: the caller's contract.
    unsafe { decoder.as_ref()?.as_ref() }.filter(|decoder| decoder.magic == MAGIC)
}

impl Decoder {
    fn name(&self) -> &'static str {
        NAMES[self.codec]
    }

    /// Without the decode thread, or while it is not busy, whoever holds the lock has the codec alone.
    #[allow(clippy::mut_from_ref)] // the lock's holder
    fn coder(&self, state: &mut State) -> &mut Coder {
        assert!(!state.busy);
        // SAFETY: as above: the busy thread is the only one that uses it without the lock.
        unsafe { &mut *self.coder.get() }
    }

    /// Makes the codec anew: a new stream starts at the next key frame.
    fn open(&self, state: &mut State) {
        let coder = self.coder(state);
        match coder {
            Coder::Av1(av1) => av1.reset(),
            Coder::H264(avc) => {
                avc.discard();
                avc.parameter_sets(&self.parameters);
            }
            Coder::Vpx(_) => {
                *coder = Coder::Vpx(None); // the old one ends first
                *coder = self.open_vpx();
            }
        }
        self.look_at_backend(state);
    }

    fn open_vpx(&self) -> Coder {
        let (w, h) = (self.width.into(), self.height.into());
        let coder = vpx::Decoder::open(self.codec == VP8, 2, w, h).ok();
        if coder.is_none() {
            log(format_args!(
                "[RED] nn::codec {} decoder: libvpx init failed",
                self.name()
            ));
        }
        Coder::Vpx(coder)
    }

    fn look_at_backend(&self, state: &mut State) {
        let (backend, parallel) = match self.coder(state) {
            Coder::Vpx(_) => ("libvpx", false),
            Coder::H264(_) => ("VideoToolbox", false),
            Coder::Av1(av1) => (av1.backend(), av1.parallel()),
        };
        state.parallel = parallel;
        if state.backend != backend {
            state.backend = backend.to_owned();
        }
    }

    #[allow(clippy::too_many_arguments)] // the SDK's
    unsafe fn initialize(
        to: *mut *mut Decoder,
        codec: usize,
        (width, height): (u16, u16),
        (input, output): (u32, u32),
        (parameters, n): (*const u8, u64),
    ) -> u32 {
        static ORDER: AtomicI32 = AtomicI32::new(0);
        let parameters = if parameters.is_null() || n >= 1 << 20 {
            vec![]
        } else {
            // SAFETY: the game's bytes.
            unsafe { std::slice::from_raw_parts(parameters, n as usize) }.to_vec()
        };
        let coder = match codec {
            AV1 => Coder::Av1(Box::new(av1_decoder::Decoder::new())),
            H264 => Coder::H264(movie_avc::Decoder::new()),
            _ => Coder::Vpx(None),
        };
        let empty = Buffer {
            pool: null_mut(),
            picture: 0,
            registered: false,
            filled: false,
            seen: false,
            generation: 0,
            filled_generation: 0,
            width: 0,
            height: 0,
            time: 0,
            end: false,
        };
        let state = State {
            buffers: vec![empty; BUFFERS],
            acquirable: VecDeque::with_capacity(ACQUIRABLE),
            released: VecDeque::with_capacity(BUFFERS),
            held: VecDeque::with_capacity(HOLD),
            end_pending: false,
            submits: 0,
            pictures: 0,
            skipped: false,
            stream_packets: 0,
            refused: None,
            timing: Timing::default(),
            backend: String::new(),
            parallel: false,
            threaded: false,
            thread: None,
            quit: false,
            busy: false,
            packets: VecDeque::new(),
            queued: 0,
            stream: 0,
        };
        let at = Box::into_raw(Box::new(Decoder {
            magic: MAGIC,
            id: 0,
            codec,
            width,
            height,
            order: ORDER.fetch_add(1, Relaxed) + 1,
            event: to.cast::<u8>().wrapping_add(EVENT).cast(),
            parameters,
            state: HostMutex::new(state),
            work: HostCondition::new(),
            idle: HostCondition::new(),
            coder: UnsafeCell::new(coder),
        }));
        // SAFETY: nobody else knows it before it is in the table, where only its lock and its buffers are looked at; the event's memory is the
        // game's decoder type.
        let decoder = unsafe {
            (*at).open(&mut (*at).state.lock());
            let mut session = SESSION.lock();
            let Some(free) = session.decoders.iter().position(|d| d.0.is_null()) else {
                die(format_args!("nn::codec: more than 16 video decoders"));
            };
            (*at).id = free as u32 + 1;
            session.decoders[free] = Ptr(at);
            drop(session);
            hle_bind_system_event((*at).event, 0);
            hle_signal_system_event((*at).event);
            &*at
        };
        let mut state = decoder.state.lock();
        if env_store::codec_thread() {
            state.thread = HostThread::start(worker, at.cast(), 0);
            state.threaded = state.thread.is_some();
            if !state.threaded {
                log(format_args!(
                    "[RED] nn::codec: the decode thread did not start: packets decode on the submitting thread"
                ));
            }
        }
        // SAFETY: the game's type.
        unsafe { *to = at };
        log(format_args!(
            "[codec] {} decoder {}: {width}x{height}, input format {input}, output format {output}{} ({} on the host, {})",
            decoder.name(),
            decoder.id,
            if decoder.parameters.is_empty() {
                ""
            } else {
                ", with parameter sets"
            },
            state.backend,
            if state.threaded {
                "on a decode thread of its own"
            } else {
                "on the submitting thread (DM_CODEC_THREAD=0)"
            }
        ));
        0
    }

    /// Queued packets are dropped, and a decode that runs finishes: nobody uses the codec then.
    fn stop_decoding(&self, state: &mut HostGuard<State>) {
        state.stream = state.stream.wrapping_add(1);
        state.queued -= state.packets.len() as i32;
        state.packets.clear();
        while state.busy {
            self.idle.wait(state);
        }
    }

    /// Stop / Flush: pictures not yet given to a buffer and a pending end of stream are dropped, the decoder starts over at the next key frame.
    fn reset(&self) {
        let mut state = self.state.lock();
        self.stop_decoding(&mut state);
        state.held.clear();
        if env_store::codec_stats() {
            self.report(&mut state, now_ns(), " (to Stop / Flush)");
            state.timing.last_picture = 0;
        }
        state.end_pending = false;
        state.skipped = false;
        state.stream_packets = 0;
        state.refused = None;
        self.open(&mut state);
        // SAFETY: the event of the game's decoder type, here and below.
        unsafe { hle_signal_system_event(self.event) };
    }

    /// Before a pool of the game's is freed.
    fn forget_pool(&self, pool: *mut Pool) {
        for buffer in &mut self.state.lock().buffers {
            if buffer.pool == pool {
                buffer.pool = null_mut();
            }
        }
    }

    fn report(&self, state: &mut State, now: u64, why: &str) {
        let timing = &mut state.timing;
        if timing.decodes.is_empty() && timing.gaps.is_empty() && timing.filled == 0 {
            timing.since = now;
            return;
        }
        let of = |samples: &mut Vec<f32>| {
            // SAFETY: its samples, which are put in order.
            unsafe { pn_hz_video_timing(samples.as_mut_ptr(), samples.len() as u32) }
        };
        let (decode, gap) = (of(&mut timing.decodes), of(&mut timing.gaps));
        log(format_args!(
            "[codec] {} decoder {}, {:.1} s{why}: {} packets decoded in p50 {:.1} / p95 {:.1} / max {:.1} ms ({}, {}); {} pictures filled, the game took them every p50 {:.1} / p95 {:.1} / max {:.1} ms ({} gaps over 1.5x the median); the game found no picture {} times; pictures waiting for a buffer {:.1} on average, {} at most; {} packets refused (DM_CODEC_STATS)",
            self.name(),
            self.id,
            (now - timing.since) as f64 / 1e9,
            timing.decodes.len(),
            decode.p50,
            decode.p95,
            decode.max,
            if state.threaded {
                "on the decode thread"
            } else {
                "on the game's thread"
            },
            state.backend,
            timing.filled,
            gap.p50,
            gap.p95,
            gap.max,
            gap.late,
            timing.none,
            timing.held_sum as f64 / f64::from(timing.held_looks.max(1)),
            timing.held_most,
            timing.refused
        ));
        *timing = Timing {
            since: now,
            last_picture: timing.last_picture,
            ..Timing::default()
        };
    }

    fn report_every_5_s(&self, state: &mut State, now: u64) {
        if state.timing.since == 0 {
            state.timing.since = now;
        } else if now.wrapping_sub(state.timing.since) >= 5_000_000_000 {
            self.report(state, now, "");
        }
    }

    /// Pictures and the end of stream into the released buffers, in order. The event says a packet can come: it rises when one was taken
    /// (`took`) or room came back, not at every release. Mario Tennis Fever's player counts each signal as one packet it may send: raised at
    /// every release, its count grew while a seek held back the samples (a skipped cutscene), and the packets it then sent overran [`HOLD`].
    fn fill(&self, state: &mut State, took: bool, was_ready: bool) {
        let before = state.held.len();
        while !(state.held.is_empty() && !state.end_pending) {
            let Some(i) = state.released.pop_front() else {
                break;
            };
            let buffer = &mut state.buffers[i as usize];
            if let Some(Held { picture, time, end }) = state.held.pop_front() {
                (buffer.width, buffer.height) = (picture.width as u16, picture.height as u16);
                (buffer.time, buffer.end) = (time, end);
                // SAFETY: null, or a pool that forgets this buffer under the lock before it is freed.
                if let Some(pool) = unsafe { buffer.pool.as_ref() } {
                    pool.put(buffer.picture, picture, state.parallel);
                }
                state.pictures += 1;
                if state.pictures == 1 {
                    log(format_args!(
                        "[codec] {} decoder {}: first picture {}x{} into buffer {i}",
                        self.name(),
                        self.id,
                        buffer.width,
                        buffer.height
                    ));
                }
            } else {
                (buffer.width, buffer.height) = (0, 0);
                (buffer.time, buffer.end) = (0, true);
                state.end_pending = false;
            }
            if buffer.end {
                log(format_args!(
                    "[codec] {} decoder {}: end of stream after {} pictures",
                    self.name(),
                    self.id,
                    state.pictures
                ));
            }
            buffer.filled = true;
            buffer.filled_generation = buffer.generation;
            buffer.seen = false;
            state.timing.filled += 1;
            sync::fire(self.id, i, buffer.filled_generation);
        }
        if state.held.len() < before && state.threaded {
            self.work.signal(); // the decode thread may have room again
        }
        let queue = state.queue(took, was_ready);
        // SAFETY: as in `reset`.
        unsafe {
            if !queue.ready {
                hle_clear_system_event(self.event);
            } else if queue.signal {
                hle_signal_system_event(self.event);
            }
        }
    }

    /// One packet's pictures, at most `most` of them, with their times.
    fn decode(
        &self,
        coder: &mut Coder,
        data: &[u8],
        (time, end): (i64, bool),
        most: usize,
    ) -> Vec<(Picture, i64)> {
        let mut out = vec![];
        let name = self.name();
        match coder {
            // DM_AV1_DAV1D=fp: pictures leave some packets after their own, each with its packet's time; all of them at the end of the stream.
            // Converted to RGBA here on the decode thread: Fire Emblem Fortune's Weave releases on the main thread. At 2560x1440 on Pad 3 a 2 ms
            // copy replaces a 7 to 13 ms conversion, using 14.7 MB per pending picture.
            Coder::Av1(av1) if av1.parallel() => {
                let mut take = |picture: &av1_decoder::Picture, time: i64| {
                    let Some(mut picture) = picture.copy() else {
                        return;
                    };
                    if out.len() >= most {
                        a_few!(
                            4,
                            "[RED] nn::codec AV1: a packet gave more pictures than the host holds: one dropped"
                        );
                        return;
                    }
                    let pixels = picture.width * picture.height;
                    if let Some(mut rgba) = room(pixels * 4) {
                        // SAFETY: room for its pixels, all of which are written.
                        unsafe {
                            let to = rgba.as_mut_ptr();
                            picture.planes().to_rgba(to, picture.width, picture.height);
                            rgba.set_len(pixels * 4);
                        }
                        picture.rgba = Some(rgba);
                    }
                    out.push((picture, time));
                };
                if !data.is_empty() {
                    let _ = av1.send(data, time, &mut take); // said by the decoder
                }
                if end {
                    av1.flush(&mut take);
                }
            }
            Coder::Av1(av1) => {
                av1.time = time;
                // a decoder whose pictures come some packets late gives each its own packet's time
                let mut decode = |out: &mut Vec<_>, unit: &[u8]| {
                    let Ok(Some(picture)) = av1.decode(unit) else {
                        return false;
                    };
                    let its = picture.time.unwrap_or(time);
                    out.extend(picture.copy().map(|picture| (picture, its)));
                    true
                };
                if !data.is_empty() && most > 0 {
                    decode(&mut out, data);
                }
                while end && out.len() < most && decode(&mut out, &[]) {}
            }
            // MediaCodec reorders: pictures leave in presentation order, all of them at the end of the stream
            Coder::H264(avc) => {
                if !data.is_empty() && !avc.decode(data, time / 1000) {
                    a_few!(
                        4,
                        "[RED] nn::codec H.264: VideoToolbox could not decode a packet"
                    );
                }
                let (w, h) = (usize::from(self.width), usize::from(self.height));
                let Some(mut nv12) = room((w * h).max(1) + (w + 1) * h.div_ceil(2)) else {
                    return out;
                };
                let at = nv12.as_mut_ptr();
                while out.len() < most {
                    // SAFETY: room for a picture of that size, which is written when there is one.
                    unsafe {
                        let Some(time) = avc.take(end, at, w, h) else {
                            break;
                        };
                        let chroma = Chroma::Pairs(at.add(w * h), w);
                        let colour = (Space::Unknown, false);
                        let picture = Picture::copy((at, w), chroma, (w, h), colour);
                        out.extend(picture.map(|picture| (picture, time * 1000)));
                    }
                }
            }
            Coder::Vpx(Some(vpx)) if !data.is_empty() => {
                if let Err((error, detail)) = vpx.decode(data) {
                    a_few!(4, "[RED] nn::codec {name}: {error} ({detail})");
                }
                vpx.pictures(|picture, _| {
                    // SAFETY: a picture of the decoder's, valid until the next packet.
                    let Some(picture) = (unsafe { Picture::of(&picture) }) else {
                        return;
                    };
                    if out.len() < most {
                        out.push((picture, time));
                    } else {
                        a_few!(4, "[RED] nn::codec {name}: a packet gave more pictures than the host holds: one dropped");
                    }
                });
            }
            Coder::Vpx(_) => {}
        }
        out
    }

    /// A packet's pictures wait for released buffers; the end of the stream marks the last one, or comes as a buffer of its own.
    fn deliver(
        &self,
        state: &mut State,
        pictures: Vec<(Picture, i64)>,
        (n, end): (usize, bool),
        ns: u64,
    ) {
        let mut got = false;
        for (picture, time) in pictures {
            if state.held.len() >= HOLD_PARALLEL {
                let name = self.name();
                a_few!(
                    4,
                    "[RED] nn::codec {name}: a packet gave more pictures than the host holds: one dropped"
                );
                continue;
            }
            state.held.push_back(Held {
                picture,
                time,
                end: false,
            });
            got = true;
        }
        if end {
            match state.held.back_mut().filter(|_| got) {
                Some(last) => last.end = true,
                None => state.end_pending = true,
            }
        }
        if env_store::codec_stats() {
            self.look_at_backend(state);
            let held = state.held.len();
            let timing = &mut state.timing;
            if (n != 0 || end) && timing.decodes.len() < SAMPLES {
                timing.decodes.push((ns as f64 / 1e6) as f32);
            }
            timing.held_sum += held as u64;
            timing.held_looks += 1;
            timing.held_most = timing.held_most.max(held);
            self.report_every_5_s(state, now_ns());
        }
    }

    /// One packet. With the decode thread: copied, queued and decoded there, Submit returns at once; without it: decoded here. The decoder
    /// reports an end of stream only for a packet the client flagged, once: after it, the client stops (or Stop / Flush starts a new stream).
    unsafe fn submit(&self, out: *mut u64, data: &[u8], time: i64, mut end: bool) -> u32 {
        let mut state = self.state.lock();
        let accept = |state: &mut State| {
            state.submits += 1;
            // SAFETY: the game's variable.
            unsafe { *out = state.submits };
        };
        if state.skipped {
            accept(&mut state); // DM_MOVIE_SKIP ended this stream: dropped, no picture and no second end of stream
            return 0;
        }
        // DM_MOVIE_SKIP (a diagnostic, off by default): `all` ends every stream after 4 packets, `1` those of the session's second decoder and
        // later. The decoder then reports the end of stream once, on the packet it ended, and drops the packets the player still sends until Stop
        // / Flush. It is not what the console does (the player did not send the end of stream and keeps feeding the file), so a player that
        // checks its frames can abort on it. On by default, with an end of stream made for every later packet as well, it aborted Donkey Kong
        // Bananza at its second guide movie (main+0xe1ae94, peanuts-docs/reference/movies.md "A movie ended by the host aborts the player").
        let skip = env_store::movie_skip();
        if (skip == 2 || skip == 1 && self.order >= 2)
            && state.stream_packets >= 4
            && state.held.len() as i32 + state.queued < PN_VIDEO_HOLD
        {
            state.skipped = true;
            end = true;
            log(format_args!(
                "[codec] DM_MOVIE_SKIP: {} decoder {} (session decoder {}) ends its stream at packet {}",
                self.name(),
                self.id,
                self.order,
                state.stream_packets + 1
            ));
        }
        // A full queue refuses the packet (description 3603), the protocol's flow control: a client sends it again after the submission-ready
        // event. The SDK's movie library takes 3603 as a busy result, not a failure (Super Mario Bros. Wonder's program 1, subsdk0+0xfe00: it
        // becomes the library's own result 0x7a, any other failure aborts), so the decoder running ahead of a player that takes its pictures at
        // the movie's pace is no fault by itself. A client that drops the refused packet loses its pictures, and libvpx finds the frames after it
        // corrupt (Mario Tennis Fever): that shows as the next packet taken not being the refused one, which is what the [RED] line below reports.
        let this = (time, data.len() as u64);
        if state.queue(false, false).full {
            let (name, id) = (self.name(), self.id);
            a_few!(
                2,
                "[codec] {name} decoder {id} ahead of the player: a packet refused (busy) with {} pictures waiting for a released buffer and {} packets for the decode thread",
                state.held.len(),
                state.queued
            );
            state.refused = Some(this);
            // SAFETY: as in `reset`.
            unsafe { hle_clear_system_event(self.event) };
            state.timing.refused += 1;
            return BUSY;
        }
        if let Some(refused) = state.refused.take().filter(|refused| *refused != this) {
            let (name, id) = (self.name(), self.id);
            a_few!(
                4,
                "[RED] nn::codec {name} decoder {id}: a refused packet (time {}, {} bytes) was not sent again; the client went on with another (time {time}, {} bytes): its pictures are lost, and the frames after it may decode corrupt until the next key frame",
                refused.0,
                refused.1,
                data.len()
            );
        }
        if state.threaded {
            let Some(mut copy) = room(data.len()) else {
                return BUSY;
            };
            copy.extend_from_slice(data);
            state.packets.push_back(Packet {
                data: copy,
                time,
                end,
            });
            state.queued += 1;
            self.work.signal();
        } else {
            let (start, most) = (now_ns(), state.room());
            let pictures = self.decode(self.coder(&mut state), data, (time, end), most);
            let ns = now_ns() - start;
            self.deliver(&mut state, pictures, (data.len(), end), ns);
        }
        accept(&mut state);
        state.stream_packets += 1;
        let ready = state.ready();
        self.fill(&mut state, true, ready);
        0
    }
}

/// The decode thread, one a decoder. Submit used to decode on the game's thread, which is the movie player's: Ocarina of Time's AV1 opening
/// (dav1d, Galaxy S25 at 2 GHz) took 47 ms a packet at the median and up to 234 ms, and while the player sat in Submit it took none of the 8
/// pictures already waiting: the gaps between its pictures reached 241 to 395 ms, each as long as the slowest decode before it
/// (`DM_CODEC_STATS`). Now Submit copies the packet and returns; this thread decodes it, while its pictures have room, and hands them to released
/// buffers.
extern "C" fn worker(decoder: *mut c_void) -> *mut c_void {
    // SAFETY: Finalize joins this thread before it frees the decoder.
    let decoder = unsafe { &*decoder.cast::<Decoder>() };
    let name = CString::new(format!("dm-codec{}", decoder.id)).unwrap_or_default();
    // SAFETY: a C string.
    unsafe { plat_thread_set_name(name.as_ptr()) };
    let mut state = decoder.state.lock();
    loop {
        // A packet is taken once its pictures have room: that room, as only this thread adds pictures and releases only take them, so it holds
        // until they are delivered. With the most the queue takes here, a packet's pictures beyond the room were dropped at delivery, most likely
        // the last ones of a stream.
        while !state.quit && (state.packets.is_empty() || state.room() == 0) {
            decoder.work.wait(&mut state);
        }
        let Some(packet) = (!state.quit).then(|| state.packets.pop_front()).flatten() else {
            return null_mut();
        };
        let (stream, most) = (state.stream, state.room());
        state.busy = true;
        drop(state);
        let start = now_ns();
        // SAFETY: `busy` keeps every other thread from the codec.
        let coder = unsafe { &mut *decoder.coder.get() };
        let Packet { data, time, end } = packet;
        let pictures = decoder.decode(coder, &data, (time, end), most);
        let ns = now_ns() - start;
        state = decoder.state.lock();
        // Submit signalled for this packet when it took it; here the event rises only if room came back. Signalling again gave two signals for one
        // packet, and Mario Tennis Fever's player counts each as a packet it may send.
        let before = state.ready();
        state.queued -= 1;
        state.busy = false;
        // decoded across a Stop / Flush or Finalize: given up
        if stream == state.stream && !state.quit {
            decoder.deliver(&mut state, pictures, (data.len(), end), ns);
            decoder.fill(&mut state, false, before);
        }
        decoder.idle.broadcast();
    }
}

// ---- The SDK's names ----

extern "C" fn succeed() -> u32 {
    0
}

/// The host decoder needs no work memory.
unsafe extern "C" fn work_size(size: *mut u64, align: *mut u64) -> u32 {
    // SAFETY: the game's variables.
    unsafe {
        *size = 0x1000;
        *align = 0x1000;
    }
    0
}

const NO_PARAMETERS: (*const u8, u64) = (std::ptr::null(), 0);
type Type = *mut *mut Decoder;

// Past the eight registers the guest's AAPCS64 gives each argument its own 8-byte slot, so those are 64 bits wide here; the 16-bit sizes are cut
// from 64 where the guest does not extend them.

#[allow(clippy::too_many_arguments)] // the SDK's, here and below
unsafe extern "C" fn initialize<const CODEC: usize>(
    to: Type,
    _work: *mut c_void,
    _work_size: u64,
    _bitstream: u64,
    w: u16,
    h: u16,
    _references: u32,
    input: u32,
    output: u32,
) -> u32 {
    // SAFETY: the game's decoder type, here and below.
    unsafe { Decoder::initialize(to, CODEC, (w, h), (input, output), NO_PARAMETERS) }
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_without_work<const CODEC: usize>(
    to: Type,
    _bitstream: u64,
    w: u16,
    h: u16,
    _references: u32,
    input: u32,
    output: u32,
) -> u32 {
    unsafe { Decoder::initialize(to, CODEC, (w, h), (input, output), NO_PARAMETERS) }
}
/// SDK 22's ByTransferMemory.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_by_transfer<const CODEC: usize>(
    to: Type,
    _work: *mut c_void,
    _work_size: u64,
    _bitstream: u64,
    w: u64,
    h: u64,
    _references: u32,
    input: u32,
    output: u64,
    _mode: u64,
) -> u32 {
    let (size, formats) = ((w as u16, h as u16), (input, output as u32));
    unsafe { Decoder::initialize(to, CODEC, size, formats, NO_PARAMETERS) }
}
/// SDK 22's ByRemoteMemory.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_by_remote<const CODEC: usize>(
    to: Type,
    _bitstream: u64,
    w: u64,
    h: u64,
    _references: u32,
    input: u32,
    output: u32,
    _mode: u32,
) -> u32 {
    let size = (w as u16, h as u16);
    unsafe { Decoder::initialize(to, CODEC, size, (input, output), NO_PARAMETERS) }
}
/// SDK 19's by remote memory, which takes two sizes before the picture's (Mario Kart World's base game, SDK 19.3.3 Ounce, whose movie player is
/// in main).
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_19<const CODEC: usize>(
    to: Type,
    _bitstream: u64,
    _memory: u64,
    w: u64,
    h: u64,
    _references: u32,
    input: u32,
    output: u32,
) -> u32 {
    let size = (w as u16, h as u16);
    unsafe { Decoder::initialize(to, CODEC, size, (input, output), NO_PARAMETERS) }
}
// H.264: these also take the stream's parameter sets (SPS / PPS, an address and a size).
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_h264(
    to: Type,
    _work: *mut c_void,
    _work_size: u64,
    _bitstream: u64,
    w: u64,
    h: u64,
    _references: u32,
    input: u32,
    output: u64,
    _mode: u64,
    sets: *const u8,
    n: u64,
) -> u32 {
    let (size, formats) = ((w as u16, h as u16), (input, output as u32));
    unsafe { Decoder::initialize(to, H264, size, formats, (sets, n)) }
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_h264_by_remote(
    to: Type,
    _bitstream: u64,
    w: u64,
    h: u64,
    _references: u32,
    input: u32,
    output: u32,
    _mode: u32,
    sets: *const u8,
    n: u64,
) -> u32 {
    let size = (w as u16, h as u16);
    unsafe { Decoder::initialize(to, H264, size, (input, output), (sets, n)) }
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn initialize_h264_19(
    to: Type,
    _bitstream: u64,
    _memory: u64,
    w: u64,
    h: u64,
    _references: u32,
    input: u32,
    output: u32,
    sets: *const u8,
    n: u64,
) -> u32 {
    let size = (w as u16, h as u16);
    unsafe { Decoder::initialize(to, H264, size, (input, output), (sets, n)) }
}

unsafe extern "C" fn finalize(from: Type) -> u32 {
    // SAFETY: the game's type.
    let Some(decoder) = (unsafe { decoder_of(from) }) else {
        return 0;
    };
    // the decode thread ends first: a packet it is decoding gives its pictures up, queued ones are dropped
    let mut state = decoder.state.lock();
    decoder.stop_decoding(&mut state);
    state.quit = true;
    decoder.work.broadcast();
    let thread = state.thread.take();
    drop(state);
    if let Some(thread) = thread {
        thread.join_as_host_work();
    }
    // no look at a sync handle is still inside
    let mut session = SESSION.lock();
    session.decoders[decoder.id as usize - 1] = Ptr(null_mut());
    let mut state = decoder.state.lock();
    if env_store::codec_stats() {
        decoder.report(&mut state, now_ns(), " (the last, at Finalize)");
    }
    drop(state);
    drop(session);
    let (at, event) = (std::ptr::from_ref(decoder).cast_mut(), decoder.event);
    // SAFETY: made by `initialize`; no thread and no table names it any more.
    unsafe {
        *decoder.coder.get() = Coder::Vpx(None);
        decoder.state.lock().held.clear();
        (*at).magic = 0;
        // The submission-ready event goes with the decoder, as in the SDK. Kept, it stayed in the host's bound-event table, so the next decoder
        // initialised in the same memory found its event "bound" and was not given one: the game had cleared that memory, and nn::os aborted on
        // the uninitialised event (Donkey Kong Bananza, its second movie).
        destroy_system_event(event);
        drop(Box::from_raw(at));
        *from = null_mut();
    }
    0
}

/// A buffer of the host decoder, acquirable at once.
unsafe extern "C" fn register(to: Type, i: u32, pool: *mut *mut Pool, picture: u32) -> u32 {
    // SAFETY: the game's types, here and below.
    let Some(decoder) = (unsafe { decoder_of(to) }).filter(|_| i < BUFFERS as u32) else {
        log(format_args!(
            "[RED] nn::codec::Register\u{2026}DecoderBuffer index {i}"
        ));
        return INVALID;
    };
    let mut state = decoder.state.lock();
    let buffer = &mut state.buffers[i as usize];
    buffer.pool =
        unsafe { pools::pool_of(pool) }.map_or(null_mut(), |p| std::ptr::from_ref(p).cast_mut());
    buffer.picture = picture;
    buffer.registered = true;
    buffer.filled = false;
    buffer.generation = 0;
    buffer.filled_generation = 0;
    if state.acquirable.len() < ACQUIRABLE {
        state.acquirable.push_back(i);
    } else {
        log(format_args!(
            "[RED] nn::codec: acquirable queue full at register {i}"
        ));
    }
    0
}

/// The buffer leaves the decoder: no longer acquirable, filled or waited for.
unsafe extern "C" fn unregister(from: Type, i: u32) -> u32 {
    let Some(decoder) = (unsafe { decoder_of(from) }).filter(|_| i < BUFFERS as u32) else {
        return INVALID;
    };
    let mut state = decoder.state.lock();
    let buffer = &mut state.buffers[i as usize];
    buffer.registered = false;
    buffer.filled = false;
    buffer.pool = null_mut();
    buffer.generation = buffer.generation.wrapping_add(1);
    state.acquirable.retain(|&other| other != i);
    state.released.retain(|&other| other != i);
    0
}

/// A started decoder that has room takes packets, whatever became of the signal Initialize gave. Mario Tennis Fever's player (nro0+0xd19d18)
/// clears that one and drops it while it is not yet started, then counts only later signals: with none at Start it never sent a packet, and every
/// movie stayed black, with the game waiting behind it.
unsafe extern "C" fn start(decoder: Type) -> u32 {
    let Some(decoder) = (unsafe { decoder_of(decoder) }) else {
        return INVALID;
    };
    let state = decoder.state.lock();
    if state.ready() {
        unsafe { hle_signal_system_event(decoder.event) };
    }
    0
}

/// Stop and Flush: drops undelivered pictures.
unsafe extern "C" fn stop(decoder: Type) -> u32 {
    if let Some(decoder) = unsafe { decoder_of(decoder) } {
        decoder.reset();
    }
    0
}

/// Signalled while the host decoder takes packets.
unsafe extern "C" fn submission_event(to: *mut *mut c_void, decoder: Type) -> u32 {
    let event = unsafe { returned_submission_event(decoder) };
    unsafe { *to = event };
    if event.is_null() { INVALID } else { 0 }
}
/// SDK 22's form.
unsafe extern "C" fn returned_submission_event(decoder: Type) -> *mut c_void {
    unsafe { decoder_of(decoder) }.map_or(null_mut(), |decoder| decoder.event)
}

unsafe extern "C" fn submit(
    out: *mut u64,
    decoder: Type,
    data: *const u8,
    size: u64,
    time: i64,
    end: u8,
) -> u32 {
    let Some(decoder) = (unsafe { decoder_of(decoder) }) else {
        return INVALID;
    };
    let data = if size == 0 {
        &[]
    } else {
        // SAFETY: the game's packet.
        unsafe { std::slice::from_raw_parts(data, size as usize) }
    };
    unsafe { decoder.submit(out, data, time, end != 0) }
}

/// Protected streams are not served.
extern "C" fn submit_encrypted() -> u32 {
    a_few!(
        1,
        "[RED] nn::codec: an encrypted input buffer: protected streams are not served"
    );
    INVALID
}

/// The oldest acquirable buffer and its sync handle.
unsafe extern "C" fn acquire(index: *mut u32, handle: *mut Handle, decoder: Type) -> u32 {
    let Some(decoder) = (unsafe { decoder_of(decoder) }) else {
        return INVALID;
    };
    let mut state = decoder.state.lock();
    let Some(i) = state.acquirable.pop_front() else {
        return NONE;
    };
    let generation = state.buffers[i as usize].generation;
    unsafe {
        *index = i;
        *handle = Handle::new(decoder.id, i, generation);
    }
    0
}

/// The buffer waits for the next picture and is acquirable again.
unsafe extern "C" fn release(decoder: Type, i: u32, _handle: Handle) {
    let red = || {
        log(format_args!(
            "[RED] nn::codec::Release\u{2026}DecoderOutputBuffer index {i}"
        ));
    };
    let Some(decoder) = (unsafe { decoder_of(decoder) }) else {
        return red();
    };
    let mut state = decoder.state.lock();
    let buffer = state
        .buffers
        .get_mut(i as usize)
        .filter(|buffer| buffer.registered);
    let Some(buffer) = buffer else {
        return red();
    };
    buffer.generation = buffer.generation.wrapping_add(1);
    buffer.filled = false;
    if state.released.len() < BUFFERS {
        state.released.push_back(i);
    }
    if state.acquirable.len() < ACQUIRABLE {
        state.acquirable.push_back(i);
    } else {
        log(format_args!(
            "[RED] nn::codec: acquirable queue full at release {i}"
        ));
    }
    let ready = state.ready();
    decoder.fill(&mut state, false, ready);
}

/// The filled buffer's picture size, time and end of stream.
#[allow(clippy::too_many_arguments)] // the SDK's, here and below
unsafe extern "C" fn properties(
    w: *mut u16,
    h: *mut u16,
    crop_w: *mut u16,
    crop_h: *mut u16,
    time: *mut i64,
    end: *mut bool,
    decoder: Type,
    i: u32,
) -> u32 {
    let Some(decoder) = (unsafe { decoder_of(decoder) }).filter(|_| i < BUFFERS as u32) else {
        return INVALID;
    };
    let mut state = decoder.state.lock();
    let buffer = &mut state.buffers[i as usize];
    let filled = buffer.filled;
    let first = filled && !std::mem::replace(&mut buffer.seen, true);
    if filled {
        // SAFETY: the game's variables.
        unsafe {
            (*w, *crop_w) = (buffer.width, buffer.width);
            (*h, *crop_h) = (buffer.height, buffer.height);
            (*time, *end) = (buffer.time, buffer.end);
        }
    }
    if env_store::codec_stats() {
        // the game taking a picture (the first read of a fill), or asking before the decoder filled the buffer
        if !filled {
            state.timing.none += 1;
        } else if first {
            let now = now_ns();
            let timing = &mut state.timing;
            if timing.last_picture != 0 && timing.gaps.len() < SAMPLES {
                let gap = (now - timing.last_picture) as f64 / 1e6;
                timing.gaps.push(gap as f32);
            }
            timing.last_picture = now;
            decoder.report_every_5_s(&mut state, now);
        }
    }
    if filled { 0 } else { NONE }
}
/// SDK 19's form takes a nn::movie::ColorSpace* before the time (nine arguments: the index is the first stack slot; the sdk's own wrapper,
/// sdk+0x2ca110, reorders them for the implementation that writes it as 32 bits). The game reads the colour space near neither call
/// (main+0x19e63d4, +0x19e702c), and it converts the NV12 pictures it reads itself, so it gets 0.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn properties_19(
    w: *mut u16,
    h: *mut u16,
    crop_w: *mut u16,
    crop_h: *mut u16,
    space: *mut u32,
    time: *mut i64,
    end: *mut bool,
    decoder: Type,
    i: u64,
) -> u32 {
    unsafe {
        *space = 0;
        properties(w, h, crop_w, crop_h, time, end, decoder, i as u32)
    }
}

takeovers! { pn_hle_codec_video_force:
    c"_ZN2nn5codec5video10InitializeEv" => succeed, c"the decoder service is the host's (codec_video.rs)";
    c"_ZN2nn5codec5video8FinalizeEv" => succeed, c"the decoder service is the host's";
    c"_ZN2nn5codec25MakeDecodeImagePreferenceEttNS0_24VideoDecoderOutputFormatENS0_9CodecModeE" => pools::preference, c"the preference only carries the size and format to the host's pool";
    c"_ZN2nn5codec25MakeDecodeImagePreferenceEttNS0_24VideoDecoderOutputFormatENS0_15ImageTilingModeE" => pools::preference, c"the preference only carries the size and format to the host's pool (SDK 22's name)";
    c"_ZN2nn5codec31CalculateDecoderImagePoolBufferEPmS1_RKNS0_27VideoDecoderImagePreferenceEj" => pools::pool_size, c"pool memory: room for RGBA pictures (a native image's texture is made over it; otherwise the host keeps its own copies)";
    c"_ZN2nn5codec26InitializeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeEPvmRKNS0_27VideoDecoderImagePreferenceEjNS0_9CodecModeE" => pools::initialize, c"a host pool of decoded pictures";
    c"_ZN2nn5codec26InitializeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeEPvmRKNS0_27VideoDecoderImagePreferenceEj" => pools::initialize, c"a host pool of decoded pictures (SDK 22's name)";
    c"_ZN2nn5codec24FinalizeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeE" => pools::finalize, c"frees the host pool";
    c"_ZN2nn5codec36GetDecoderImagePoolNativeImageHandleEPKNS0_25VideoDecoderImagePoolTypeEj" => pools::native_handle, c"a handle the host's nvnNativeImage knows; the pool keeps its pictures as RGBA from now on";
    c"_ZN2nn5codec29ReadDecoderOutputImageRgbaHdrEPKNS0_25VideoDecoderImagePoolTypeEjttttPvmm" => pools::read_rgba_hdr, c"HDR pictures are not served: black";
    c"_ZN2nn5codec34ReadDecoderOutputImageRgbaHdrFloatEPKNS0_25VideoDecoderImagePoolTypeEjttttPvmm" => pools::read_rgba_hdr_float, c"HDR pictures are not served: black";
    c"_ZN2nn5codec31InitializeDecoderAliasImagePoolEPNS0_25VideoDecoderImagePoolTypeENS_2gs17NativeImageHandleEj" => pools::initialize_alias, c"alias pools (the GPU route) are not served";
    c"_ZN2nn5codec26ReadDecoderOutputImageRgbaEPKNS0_25VideoDecoderImagePoolTypeEjttttPvmm" => pools::read_rgba, c"converts the host's picture (to_rgba)";
    c"_ZN2nn5codec26ReadDecoderOutputImageNv12EPKNS0_25VideoDecoderImagePoolTypeEjttttPvmmS4_mm" => pools::read_nv12, c"converts the host's picture (to_nv12)";
    c"_ZN2nn5codec29CalculateVp9DecoderWorkBufferEPmS1_mtt" => work_size, c"the host decoder needs no work memory";
    c"_ZN2nn5codec20InitializeVp9DecoderEPNS0_14Vp9DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize::<VP9>, c"decoded on the host";
    c"_ZN2nn5codec20InitializeVp9DecoderEPNS0_14Vp9DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize_without_work::<VP9>, c"decoded on the host";
    c"_ZN2nn5codec18FinalizeVp9DecoderEPNS0_14Vp9DecoderTypeE" => finalize, c"frees the host decoder";
    c"_ZN2nn5codec24RegisterVp9DecoderBufferEPNS0_14Vp9DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj" => register, c"a buffer of the host decoder, acquirable at once";
    c"_ZN2nn5codec26UnregisterVp9DecoderBufferEPNS0_14Vp9DecoderTypeEj" => unregister, c"the buffer leaves the host decoder";
    c"_ZN2nn5codec15StartVp9DecoderEPNS0_14Vp9DecoderTypeE" => start, c"the host decoder decodes on submission; ready for packets from here on";
    c"_ZN2nn5codec14StopVp9DecoderEPNS0_14Vp9DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec15FlushVp9DecoderEPNS0_14Vp9DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec33GetVp9DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_14Vp9DecoderTypeE" => submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec27SubmitVp9DecoderInputBufferEPmPNS0_14Vp9DecoderTypeEPKvmNS_8TimeSpanEb" => submit, c"decodes the packet on the submitting thread";
    c"_ZN2nn5codec36SubmitEncryptedVp9DecoderInputBufferEPmPNS0_14Vp9DecoderTypeEPKNS0_18EncryptionPropertyEPKvmNS_8TimeSpanEb" => submit_encrypted, c"protected streams are not served";
    c"_ZN2nn5codec29AcquireVp9DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Vp9DecoderTypeE" => acquire, c"the oldest acquirable buffer and its sync handle";
    c"_ZN2nn5codec29ReleaseVp9DecoderOutputBufferEPNS0_14Vp9DecoderTypeEjNS_2gs16NativeSyncHandleE" => release, c"the buffer waits for the next picture and is acquirable again";
    c"_ZN2nn5codec35GetVp9DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_8TimeSpanEPbPNS0_14Vp9DecoderTypeEj" => properties, c"the filled buffer's picture size, time and end of stream";
    c"_ZN2nn5codec29CalculateVp8DecoderWorkBufferEPmS1_mtt" => work_size, c"the host decoder needs no work memory";
    c"_ZN2nn5codec20InitializeVp8DecoderEPNS0_14Vp8DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize::<VP8>, c"decoded on the host";
    c"_ZN2nn5codec20InitializeVp8DecoderEPNS0_14Vp8DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize_without_work::<VP8>, c"decoded on the host";
    c"_ZN2nn5codec18FinalizeVp8DecoderEPNS0_14Vp8DecoderTypeE" => finalize, c"frees the host decoder";
    c"_ZN2nn5codec24RegisterVp8DecoderBufferEPNS0_14Vp8DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj" => register, c"a buffer of the host decoder, acquirable at once";
    c"_ZN2nn5codec26UnregisterVp8DecoderBufferEPNS0_14Vp8DecoderTypeEj" => unregister, c"the buffer leaves the host decoder";
    c"_ZN2nn5codec15StartVp8DecoderEPNS0_14Vp8DecoderTypeE" => start, c"the host decoder decodes on submission; ready for packets from here on";
    c"_ZN2nn5codec14StopVp8DecoderEPNS0_14Vp8DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec15FlushVp8DecoderEPNS0_14Vp8DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec33GetVp8DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_14Vp8DecoderTypeE" => submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec27SubmitVp8DecoderInputBufferEPmPNS0_14Vp8DecoderTypeEPKvmNS_8TimeSpanEb" => submit, c"decodes the packet on the submitting thread";
    c"_ZN2nn5codec36SubmitEncryptedVp8DecoderInputBufferEPmPNS0_14Vp8DecoderTypeEPKNS0_18EncryptionPropertyEPKvmNS_8TimeSpanEb" => submit_encrypted, c"protected streams are not served";
    c"_ZN2nn5codec29AcquireVp8DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Vp8DecoderTypeE" => acquire, c"the oldest acquirable buffer and its sync handle";
    c"_ZN2nn5codec29ReleaseVp8DecoderOutputBufferEPNS0_14Vp8DecoderTypeEjNS_2gs16NativeSyncHandleE" => release, c"the buffer waits for the next picture and is acquirable again";
    c"_ZN2nn5codec35GetVp8DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_8TimeSpanEPbPNS0_14Vp8DecoderTypeEj" => properties, c"the filled buffer's picture size, time and end of stream";
    c"_ZN2nn5codec30CalculateH264DecoderWorkBufferEPmS1_mtt" => work_size, c"the host decoder needs no work memory";
    c"_ZN2nn5codec21InitializeH264DecoderEPNS0_15H264DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatEPKvm" => initialize::<H264>, c"decoded on the host";
    c"_ZN2nn5codec21InitializeH264DecoderEPNS0_15H264DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatEPKvm" => initialize_without_work::<H264>, c"decoded on the host";
    c"_ZN2nn5codec19FinalizeH264DecoderEPNS0_15H264DecoderTypeE" => finalize, c"frees the host decoder";
    c"_ZN2nn5codec25RegisterH264DecoderBufferEPNS0_15H264DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj" => register, c"a buffer of the host decoder, acquirable at once";
    c"_ZN2nn5codec27UnregisterH264DecoderBufferEPNS0_15H264DecoderTypeEj" => unregister, c"the buffer leaves the host decoder";
    c"_ZN2nn5codec16StartH264DecoderEPNS0_15H264DecoderTypeE" => start, c"the host decoder decodes on submission; ready for packets from here on";
    c"_ZN2nn5codec15StopH264DecoderEPNS0_15H264DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec16FlushH264DecoderEPNS0_15H264DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec34GetH264DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_15H264DecoderTypeE" => submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec28SubmitH264DecoderInputBufferEPmPNS0_15H264DecoderTypeEPKvmNS_8TimeSpanEb" => submit, c"decodes the packet on the submitting thread";
    c"_ZN2nn5codec37SubmitEncryptedH264DecoderInputBufferEPmPNS0_15H264DecoderTypeEPKNS0_18EncryptionPropertyEPKvmNS_8TimeSpanEb" => submit_encrypted, c"protected streams are not served";
    c"_ZN2nn5codec30AcquireH264DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_15H264DecoderTypeE" => acquire, c"the oldest acquirable buffer and its sync handle";
    c"_ZN2nn5codec30ReleaseH264DecoderOutputBufferEPNS0_15H264DecoderTypeEjNS_2gs16NativeSyncHandleE" => release, c"the buffer waits for the next picture and is acquirable again";
    c"_ZN2nn5codec36GetH264DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_8TimeSpanEPbPNS0_15H264DecoderTypeEj" => properties, c"the filled buffer's picture size, time and end of stream";
    c"_ZN2nn5codec29CalculateAv1DecoderWorkBufferEPmS1_mtt" => work_size, c"the host decoder needs no work memory";
    c"_ZN2nn5codec20InitializeAv1DecoderEPNS0_14Av1DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize::<AV1>, c"decoded on the host";
    c"_ZN2nn5codec20InitializeAv1DecoderEPNS0_14Av1DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize_without_work::<AV1>, c"decoded on the host";
    c"_ZN2nn5codec18FinalizeAv1DecoderEPNS0_14Av1DecoderTypeE" => finalize, c"frees the host decoder";
    c"_ZN2nn5codec24RegisterAv1DecoderBufferEPNS0_14Av1DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj" => register, c"a buffer of the host decoder, acquirable at once";
    c"_ZN2nn5codec26UnregisterAv1DecoderBufferEPNS0_14Av1DecoderTypeEj" => unregister, c"the buffer leaves the host decoder";
    c"_ZN2nn5codec15StartAv1DecoderEPNS0_14Av1DecoderTypeE" => start, c"the host decoder decodes on submission; ready for packets from here on";
    c"_ZN2nn5codec14StopAv1DecoderEPNS0_14Av1DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec15FlushAv1DecoderEPNS0_14Av1DecoderTypeE" => stop, c"drops undelivered pictures";
    c"_ZN2nn5codec33GetAv1DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_14Av1DecoderTypeE" => submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec27SubmitAv1DecoderInputBufferEPmPNS0_14Av1DecoderTypeEPKvmNS_8TimeSpanEb" => submit, c"decodes the packet on the submitting thread";
    c"_ZN2nn5codec36SubmitEncryptedAv1DecoderInputBufferEPmPNS0_14Av1DecoderTypeEPKNS0_18EncryptionPropertyEPKvmNS_8TimeSpanEb" => submit_encrypted, c"protected streams are not served";
    c"_ZN2nn5codec29AcquireAv1DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Av1DecoderTypeE" => acquire, c"the oldest acquirable buffer and its sync handle";
    c"_ZN2nn5codec29ReleaseAv1DecoderOutputBufferEPNS0_14Av1DecoderTypeEjNS_2gs16NativeSyncHandleE" => release, c"the buffer waits for the next picture and is acquirable again";
    c"_ZN2nn5codec35GetAv1DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_8TimeSpanEPbPNS0_14Av1DecoderTypeEj" => properties, c"the filled buffer's picture size, time and end of stream";
    c"_ZN2nn5codec21InitializeH264DecoderEPNS0_15H264DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeEPKvm" => initialize_h264, c"decoded with VideoToolbox on the host";
    c"_ZN2nn5codec36InitializeVp9DecoderByTransferMemoryEPNS0_14Vp9DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE" => initialize_by_transfer::<VP9>, c"decoded on the host";
    c"_ZN2nn5codec34InitializeVp9DecoderByRemoteMemoryEPNS0_14Vp9DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE" => initialize_by_remote::<VP9>, c"decoded on the host";
    c"_ZN2nn5codec33GetVp9DecoderSubmissionReadyEventEPNS0_14Vp9DecoderTypeE" => returned_submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec36InitializeVp8DecoderByTransferMemoryEPNS0_14Vp8DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE" => initialize_by_transfer::<VP8>, c"decoded on the host";
    c"_ZN2nn5codec34InitializeVp8DecoderByRemoteMemoryEPNS0_14Vp8DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE" => initialize_by_remote::<VP8>, c"decoded on the host";
    c"_ZN2nn5codec33GetVp8DecoderSubmissionReadyEventEPNS0_14Vp8DecoderTypeE" => returned_submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec36InitializeAv1DecoderByTransferMemoryEPNS0_14Av1DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE" => initialize_by_transfer::<AV1>, c"decoded on the host";
    c"_ZN2nn5codec34InitializeAv1DecoderByRemoteMemoryEPNS0_14Av1DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE" => initialize_by_remote::<AV1>, c"decoded on the host";
    c"_ZN2nn5codec33GetAv1DecoderSubmissionReadyEventEPNS0_14Av1DecoderTypeE" => returned_submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec37InitializeH264DecoderByTransferMemoryEPNS0_15H264DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeEPKvm" => initialize_h264, c"decoded with VideoToolbox on the host";
    c"_ZN2nn5codec35InitializeH264DecoderByRemoteMemoryEPNS0_15H264DecoderTypeEmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeEPKvm" => initialize_h264_by_remote, c"decoded with VideoToolbox on the host";
    c"_ZN2nn5codec34GetH264DecoderSubmissionReadyEventEPNS0_15H264DecoderTypeE" => returned_submission_event, c"signalled while the host decoder takes packets";
    c"_ZN2nn5codec20InitializeVp9DecoderEPNS0_14Vp9DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize_19::<VP9>, c"decoded on the host";
    c"_ZN2nn5codec35GetVp9DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_14Vp9DecoderTypeEj" => properties_19, c"the filled buffer's picture size, time and end of stream; colour space 0";
    c"_ZN2nn5codec20InitializeVp8DecoderEPNS0_14Vp8DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize_19::<VP8>, c"decoded on the host";
    c"_ZN2nn5codec35GetVp8DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_14Vp8DecoderTypeEj" => properties_19, c"the filled buffer's picture size, time and end of stream; colour space 0";
    c"_ZN2nn5codec20InitializeAv1DecoderEPNS0_14Av1DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE" => initialize_19::<AV1>, c"decoded on the host";
    c"_ZN2nn5codec35GetAv1DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_14Av1DecoderTypeEj" => properties_19, c"the filled buffer's picture size, time and end of stream; colour space 0";
    c"_ZN2nn5codec21InitializeH264DecoderEPNS0_15H264DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatEPKvm" => initialize_h264_19, c"decoded with VideoToolbox on the host";
    c"_ZN2nn5codec36GetH264DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_15H264DecoderTypeEj" => properties_19, c"the filled buffer's picture size, time and end of stream; colour space 0";
    c"_ZN2nn5codec3sdk34MakeDecodeImagePreferenceForCompatEttNS0_24VideoDecoderOutputFormatENS0_9CodecModeE" => pools::preference, c"the preference only carries the size and format to the host's pool (SDK 19)";
    c"_ZN2nn2gs17TryWaitNativeSyncERKNS0_16NativeSyncHandleE" => sync::try_wait, c"decoder sync handles are the host's (codec_video.rs)";
    c"_ZN2nn6syncpt3sdk20CreateSyncPointEventEPNS1_18SyncPointEventTypeE" => sync::create, c"a host-bound SystemEvent inside the event type";
    c"_ZN2nn6syncpt3sdk25InitializeMultiWaitHolderEPNS_2os19MultiWaitHolderTypeEPNS1_18SyncPointEventTypeE" => sync::initialize_holder, c"links the event's SystemEvent";
    c"_ZN2nn6syncpt3sdk21RequestSyncPointEventEPNS1_18SyncPointEventTypeERKNS1_15SyncPointHandleE" => sync::request, c"signalled when the decoder fills the awaited buffer";
    c"_ZN2nn6syncpt3sdk20CancelSyncPointEventEPNS1_18SyncPointEventTypeE" => sync::cancel, c"disarms the event";
    c"_ZN2nn6syncpt3sdk21TryWaitSyncPointEventEPKNS1_18SyncPointEventTypeE" => sync::try_wait_event, c"the event's SystemEvent is signalled";
    c"_ZN2nn6syncpt3sdk21DestroySyncPointEventEPNS1_18SyncPointEventTypeE" => sync::destroy, c"destroys the event's SystemEvent";
}
