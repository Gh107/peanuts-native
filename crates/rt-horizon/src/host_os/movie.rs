// SPDX-License-Identifier: GPL-3.0-only
// The protocol, and what each game needed of it, are from igawa6's C implementation in engine/host/hle_movie.c.
//! The SDK's movie library (subsdk0 = NintendoSDK_movie, Engage): `movie::Extractor` demuxes, `movie::Decoder` uses NVIDIA's hardware decoder
//! (NVOMX, NvRmChannelOpen opens the nvdrv device). The host has no nvdrv: the SDK aborts when the decoder thread opens the device.
//! Extractor::SetDataSource returns 0x1000 (the same code the SDK returns when it has no implementation object); Engage's Unity demuxes WebM
//! itself and does not use it. The host takes over the Decoder: VP8 and VP9 with libvpx (`vpx.rs`), H.264 with MediaCodec (`movie_avc`), Vorbis
//! with stb_vorbis (`movie_vorbis.rs`), AAC with MediaCodec (`movie_aac.rs`). Engage's movies are 103 VP9 WebM files (2.7 GB, no audio track), and
//! the game does not go on until the opening movie S01F has played.
//!
//! The SDK's Decoder is a thin wrapper over Android's MediaCodec (DecoderImpl wraps android::MediaCodec):
//! - The client registers four nn::os events DecoderEvents {input available, output ready, format changed, error}, signalled with SignalEvent.
//! - Input: AcquireInputBufferIndex takes a free input index (none: 0x1011), GetInputBuffer hands its data area to the client's movie::Buffer,
//!   SendInputBufferForDecode(index, offset, size, time in us, flags).
//! - Output: AcquireOutputBufferIndex(index, time, flags, remaining) (none: 0x100e), GetOutputBufferFormat / GetOutputBuffer copy one NV12 frame
//!   into a buffer the client allocated, ReleaseOutputBufferIndex. Unity (mode 1, output format 4 = NV12) allocates its output buffers by
//!   GetOutputBufferSize and reads width / height / crop / nv12-y-stride / nv12-y-offset / nv12-uv-offset / slice-height from the MediaData.
//!
//! The host implements the same protocol. Input packets queue in arrival order; whenever an output slot is free, the head packet is decoded and
//! its input index returned, and a picture goes to the ready-output queue with its time and flags copied (the end-of-stream flag comes back with
//! the last frame). While the client holds every output slot, packets stay queued and their input indices are not returned (as with MediaCodec:
//! a decoder only consumes input when it has a free output); each output index the client returns lets one more packet be decoded. The size comes
//! from Configure's MediaData, or else from the VP9 header of the first key frame. Unity allocates its output buffers itself as width x height x
//! 1.5 (it does not call GetOutputBufferSize), so the stride is the width and the plane height the height, unaligned.
//!
//! Decoding runs on each decoder's own host thread ([`Worker`]), and the thread that pumps waits for it: guest threads run on guest stacks given
//! by the SDK, and libvpx's stack frames are large. Events are signalled by guest threads (SignalEvent is guest code). Buffer / MediaData / event
//! operations call the SDK's own functions, so the host needs no knowledge of their layouts.
//!
//! Every hook runs on the big host stack, as those of the file system: a player may call its decoder from a thread with a 4 KB stack (The Binding of
//! Isaac's ending movies), and one log line needs more than is left of it.
//!
//! The order of the locks: [`DEFERRED`], a decoder's codec, its queues, its worker's job. The first two are held while guest code signals events,
//! so guest threads take them with `dm_host_lock`: a thread waiting for one counts as blocked, and the signaller's handoff does not wait for it
//! (Kirby and the Forgotten Land froze at its first guide movie: the handoff waited for the input thread, which waited for the codec). A wait for
//! the others counts as host work: a callback can wake a higher-priority guest thread that then waits for the decoder lock held by its signaller.
//! That thread is blocked, not runnable guest work; counting it as runnable deadlocked Xenoblade Chronicles 3 at the first released output. The
//! locks stay held across signalling for the lifetime of the decoder and its events.

#[cfg(test)]
mod tests;

use crate::host_os::native::*;
use crate::host_os::{die, guest_sym, on_big_stack, takeovers};
use crate::movie_aac::*;
use crate::movie_colour::{NV12_COLORSPACE, pn_hz_movie_colorspace};
use crate::movie_convert::Space;
use crate::movie_events::*;
use crate::movie_stream::{pn_hz_movie_vp8_size, pn_hz_movie_vp9_size};
use crate::movie_vorbis::Vorbis;
use crate::{movie_avc, vpx};
use rt_config::env_store;
use rt_config::log::{Hex, log};
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::transmute;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed,
};

unsafe extern "C" {
    safe fn now_ns() -> u64;
    fn plat_thread_set_name(name: *const c_char);
    fn plat_mem_read(at: u64, to: *mut c_void, n: usize) -> c_int;
    // hle_thread.c
    fn dm_guest_thread_spawn(
        run: unsafe extern "C" fn(*mut c_void),
        argument: *mut c_void,
        priority: c_int,
        stack: usize,
    ) -> *mut c_void;
    /// The first address of the range the guest has not mapped, 0 for none.
    safe fn dm_guest_unmapped(from: usize, n: usize) -> u64;
    // rt-nvn
    fn nvn_host_write_texture(
        texture: *const c_void,
        pixels: *const c_void,
        w: c_int,
        h: c_int,
        row: usize,
        texture_w: *mut c_int,
        texture_h: *mut c_int,
    ) -> c_int;
    fn nvn_host_signal_sync(sync: *mut c_void) -> c_int;
}

const INPUTS: usize = 4;
/// Bytes of an input buffer: a 1080p VP9 packet is far smaller.
const INPUT_SIZE: usize = 4 << 20;
/// How long an input the client held across a flush stays withheld ([`acquire_input`]).
const WITHHELD_NS: u64 = 250_000_000;
/// Bytes of an audio output: a Vorbis packet gives at most 4096 samples per channel (blocksize 8192), 8 channels at most.
const PCM_SIZE: usize = 8192 * 8 * 2;

/// The output slots of a decoder. A Vorbis decoder keeps 64, an AAC decoder 32 (about 0.7 s), a video decoder 16. The host decodes far faster than
/// the Switch, and a player that feeds its decoders in file order stops at the first track with no free input. DRAGON QUEST XI S's player fills
/// every track before it plays (IsPreDecodingCompleted: one output queued on each, polled once a frame), while its render thread's first fetch takes
/// every decoded picture and shows the newest. With 8 audio outputs, both audio tracks were full before 240 ms of video was decoded: the extractor
/// waited for an audio input, no picture followed the ones that fetch took, and the opening movie never started (in about half the boots on the
/// Mac: whichever of the poll and the fetch came first).
///
/// Unity 2022.3's movie player (Monster Train 2's intro, an MP4 of H.264 and AAC interleaved packet by packet) takes every output it is offered and
/// starts playing once it holds about half a second of audio: measured with 64 audio and 8 video slots, it starts holding 27 audio and 8 video
/// outputs and peaks at 30 audio, close to 32 (8 audio slots hang it on a black screen whatever the video count: 32 video slots did not help). An
/// audio slot is a PCM buffer allocated when first used, so 64 cost at most 8 MB.
///
/// AAC no more than 32: Mario vs. Donkey Kong's movie player (1.0.1) keeps the outputs it holds in a ring of 32 entries per track (main+0xe93d4c:
/// 0x200 bytes) and pushes with no bounds check (main+0xe94140), so with 64 the 33rd AAC output it took wrote its index and time over the next heap
/// block, and the opening movie crashed in the heap's free a second in. The console's AAC decoder cannot offer more than 32, or the game would
/// overflow there too.
///
/// Video got 16 slots for Animal Crossing: New Horizons' in-flight movie (Movie/OpeningMovie.webm, VP9 1080p and Vorbis through movie::Extractor):
/// its player also holds every output it is offered (16 of 16 video, 59 of 64 audio), so how far its extractor gets ahead of the picture on screen is
/// the video slots plus the 4 queued packets. With 8 that was 0.4 s, and the audio behind the next video packet, whose clock the player follows, ran
/// dry: 86 pictures in 25 s, a black screen with a loading icon. With 16 (or 32) all 1,960 play at 30 fps. A video slot is allocated when first used,
/// so the 8 more cost a greedy player 24 MB of NV12 at 1080p (64 MB as RGBA).
const fn outputs(kind: Kind) -> usize {
    match kind {
        Kind::Vorbis => 64,
        Kind::Aac => 32,
        _ => 16,
    }
}

// The SDK's results.
const OK: c_int = 0;
/// No implementation object.
const NONE: c_int = 0x1000;
const BAD_ARGUMENT: c_int = 0x100b;
const NO_OUTPUT: c_int = 0x100e;
const NO_INPUT: c_int = 0x1011;
/// Start's and Stop's without an implementation object.
const START_NONE: c_int = 0x2002;
const STOP_NONE: c_int = 0x2003;

/// `DecoderType`. The SDK's Decoder accepts AAC and Vorbis in CPU mode, output format 1 only (interleaved PCM16).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Avc = 1,
    Vp8 = 2,
    Vp9 = 3,
    Aac = 4,
    Vorbis = 5,
}

impl Kind {
    fn is_audio(self) -> bool {
        matches!(self, Self::Aac | Self::Vorbis)
    }
}

// DecoderOutputFormat.
const PCM16: c_int = 1;
/// 4-byte RGBA (memory order R G B A), only with the native texture mode.
const ABGR: c_int = 3;
const NV12: c_int = 4;
/// `DecoderMode`: the decoder writes frames into the client's NVN texture.
const TEXTURE: c_int = 2;

/// MediaCodec's BUFFER_FLAG_END_OF_STREAM.
const END: u32 = 4;

/// The client's events, by their place in its DecoderEvents.
const INPUT: usize = 0;
const OUTPUT: usize = 1;
const FORMAT: usize = 2;

/// The movie library's functions, whose names the game's modules have.
struct Library {
    signal: unsafe extern "C" fn(*mut c_void),
    set_data: unsafe extern "C" fn(*mut c_void, *mut u8, usize),
    set_range: unsafe extern "C" fn(*mut c_void, c_int, c_int),
    data: unsafe extern "C" fn(*const c_void) -> *mut u8,
    capacity: unsafe extern "C" fn(*const c_void) -> usize,
    size: unsafe extern "C" fn(*const c_void) -> usize,
    set_int: unsafe extern "C" fn(*mut c_void, *const c_char, c_int),
    set_rect: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, c_int, c_int, c_int),
    find_int: unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> c_int,
    find_buffer: unsafe extern "C" fn(*const c_void, *const c_char, *mut *mut c_void) -> c_int,
}

fn symbol(name: &CStr) -> *mut c_void {
    // SAFETY: a C string.
    unsafe { guest_sym(name.as_ptr()) }
}

static LIBRARY: OnceLock<Library> = OnceLock::new();

fn library() -> &'static Library {
    LIBRARY.get_or_init(|| {
        let need = |name: &CStr| {
            let found = symbol(name);
            if found.is_null() {
                die(format_args!(
                    "movie: missing SDK symbol {}",
                    name.to_string_lossy()
                ));
            }
            found
        };
        // SDK 1.3.1's movie module (LEGO CITY UNDERCOVER, subsdk4 ad84f543...) declares movie::Buffer's getters without const: the same functions
        // and calling convention, another mangled name. The const name first, then the older one.
        let either = |name: &CStr, older: &CStr| {
            let found = Some(symbol(name)).filter(|found| !found.is_null());
            let found = found.unwrap_or_else(|| symbol(older));
            if found.is_null() {
                die(format_args!(
                    "movie: missing SDK symbol {} (nor {})",
                    name.to_string_lossy(),
                    older.to_string_lossy()
                ));
            }
            found
        };
        // SAFETY: the library's functions of these names, which have these types.
        unsafe {
            #[allow(clippy::missing_transmute_annotations)] // the fields have them
            Library {
                set_data: transmute(need(c"_ZN5movie6Buffer18SetDataAndCapacityEPvm")),
                set_range: transmute(need(c"_ZN5movie6Buffer8SetRangeEii")),
                data: transmute(either(
                    c"_ZNK5movie6Buffer4DataEv",
                    c"_ZN5movie6Buffer4DataEv",
                )),
                capacity: transmute(either(
                    c"_ZNK5movie6Buffer8CapacityEv",
                    c"_ZN5movie6Buffer8CapacityEv",
                )),
                set_int: transmute(need(c"_ZN5movie9MediaData8SetInt32EPKci")),
                set_rect: transmute(need(c"_ZN5movie9MediaData7SetRectEPKciiii")),
                find_int: transmute(need(c"_ZNK5movie9MediaData9FindInt32EPKcPi")),
                find_buffer: transmute(need(c"_ZNK5movie9MediaData10FindBufferEPKcPPNS_6BufferE")),
                size: transmute(either(
                    c"_ZNK5movie6Buffer4SizeEv",
                    c"_ZN5movie6Buffer4SizeEv",
                )),
                signal: transmute(need(c"_ZN2nn2os11SignalEventEPNS0_9EventTypeE")),
            }
        }
    })
}

/// A MediaData of the game's, or null.
#[derive(Clone, Copy)]
struct MediaData(*mut c_void);

impl MediaData {
    /// The number of a name, 0 for none.
    fn int(self, key: &CStr) -> c_int {
        let mut value = 0;
        if !self.0.is_null() {
            // SAFETY: the game's MediaData; the value stays as it is when it has none.
            unsafe { (library().find_int)(self.0, key.as_ptr(), &mut value) };
        }
        value
    }

    /// The bytes of a name; `None` for none or an empty buffer.
    fn bytes(self, key: &CStr) -> Option<Vec<u8>> {
        if self.0.is_null() {
            return None;
        }
        let its = library();
        let mut buffer = null_mut();
        // SAFETY: the game's MediaData, and a Buffer of its own with its data.
        unsafe {
            if (its.find_buffer)(self.0, key.as_ptr(), &mut buffer) == 0 || buffer.is_null() {
                return None;
            }
            let (data, size) = ((its.data)(buffer), (its.size)(buffer));
            (!data.is_null() && size != 0).then(|| std::slice::from_raw_parts(data, size).to_vec())
        }
    }

    fn set(self, key: &CStr, value: c_int) {
        // SAFETY: the game's MediaData.
        unsafe { (library().set_int)(self.0, key.as_ptr(), value) };
    }
}

// ---- The frame step's movie signal ----

/// A movie is playing while a video decoder hands out pictures. The frame step (rt-scheduler `frame_rate.rs`) then holds 30 fps, the rate the games it
/// steps run at on the Switch: their players take one picture per game frame rather than by its time. Breath of the Wild's movies (VP9 1080p, 30
/// fps) went at twice their speed at 60 and left their sound behind (GitHub issue #636: 3,507 pictures in about 3,300 presents); Tears of the
/// Kingdom's, from the same SDK build, had rewriter stubs at its movie start and end for this. Half a second without a picture ends it (a 30 fps
/// movie gives one every 33 ms), as does stopping or destroying the decoder.
const PLAYING_NS: u64 = 500_000_000;
/// When a video decoder last handed out a picture; 0: stopped since.
static LAST_PICTURE: AtomicU64 = AtomicU64::new(0);

#[unsafe(no_mangle)]
extern "C" fn dm_movie_playing() -> c_int {
    playing_at(now_ns()).into()
}
fn playing_at(now: u64) -> bool {
    let last = LAST_PICTURE.load(Relaxed);
    last != 0 && now.wrapping_sub(last) < PLAYING_NS
}

// ---- A decoder ----

#[derive(Clone, Copy)]
struct Packet {
    input: usize,
    offset: usize,
    size: usize,
    time: i64,
    flags: u32,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    used: bool,
    /// It has a decoded picture, or samples.
    picture: bool,
    /// Acquired by the client and not released.
    held: bool,
    /// Written into the client's texture, waiting for the client's release ([`Queues::return_rendered`]).
    rendered: bool,
    time: i64,
    flags: u32,
}

struct Queues {
    started: bool,
    /// An end-of-stream packet was sent; no input until Flush / Stop.
    ended: bool,
    /// The client was told the format: the size stays from there on.
    format_sent: bool,
    /// 0 while it is not known.
    width: i32,
    height: i32,
    free: VecDeque<usize>,
    /// Acquired by the client and not sent yet.
    held: [bool; INPUTS],
    /// When a Flush / Stop found it held (the client may still send it), 0 if not.
    withheld: [u64; INPUTS],
    packets: VecDeque<Packet>,
    slots: Vec<Slot>,
    ready: VecDeque<usize>,
    /// The client released a slot written into its texture itself: rendered slots wait for its release.
    releases_rendered: bool,
    /// H.264: the end-of-stream packet's output had a picture. The pictures still queued leave one per free slot, then an empty output with the
    /// end-of-stream flag and the packet's time.
    drain: Option<i64>,
}

impl Queues {
    fn size(&self) -> (usize, usize) {
        let or = |value: i32, other| if value > 0 { value as usize } else { other };
        (or(self.width, 1920), or(self.height, 1080))
    }

    /// Takes a free slot.
    fn take_slot(&mut self) -> Option<usize> {
        let i = self.slots.iter().position(|slot| !slot.used)?;
        self.slots[i].used = true;
        Some(i)
    }

    fn give(&mut self, i: usize, picture: bool, time: i64, flags: u32) {
        let slot = &mut self.slots[i];
        (slot.picture, slot.time, slot.flags) = (picture, time, flags);
        self.ready.push_back(i);
    }

    /// Slot `i` was written into the client's texture. How many earlier ones go back.
    ///
    /// The SDK returns a native-texture output to the decoder in GetOutputBuffer, and its hardware decoder fills it again later, so a client that also
    /// releases the index (Metroid Dread; TSUKIHIME, GitHub issue #700) always does so first. The host decodes inside a release: returned in
    /// GetOutputBuffer, the slot was decoded into again and announced at once, the client's decoder thread acquired it before its output thread's own
    /// release came, and that release freed the new picture. The slot was filled once more and the client showed a picture one slot cycle (16 frames)
    /// ahead, then went back: every 17 pictures in TSUKIHIME's prologue, the text burnt into it jumping. So a rendered slot waits for the client: for
    /// its release once it has released one rendered slot itself, else until its next GetOutputBuffer (Super Mario Party Jamboree and Metroid Prime
    /// 4: Beyond never release, and their decoders stopped with all 16 slots held when the slots waited for good).
    fn return_rendered(&mut self, i: usize) -> usize {
        let mut n = 0;
        if !self.releases_rendered {
            for (k, slot) in self.slots.iter_mut().enumerate() {
                if k != i && slot.rendered && slot.held {
                    slot.empty();
                    n += 1;
                }
            }
        }
        let slot = &mut self.slots[i];
        slot.rendered |= slot.held;
        n
    }
}

impl Slot {
    fn empty(&mut self) {
        (self.used, self.picture, self.held, self.rendered) = (false, false, false, false);
    }
}

/// What decodes, and what it needs from one packet to the next. Whoever has its lock is the one that takes and decodes packets, in order.
struct Codec {
    decoder: Coder,
    /// Where the next picture goes; its slot takes it and gives its last one.
    next: Vec<u8>,
}

enum Coder {
    /// Made by Configure (when the stream's parameter sets come with it) or by the first packet.
    Avc(Option<Box<movie_avc::Decoder>>),
    Vpx(Option<vpx::Decoder>),
    Vorbis(Vorbis),
    Aac(Aac),
}

/// AAC (Monster Hunter Rise's movies). The demuxer hands over raw AAC frames (1024 samples each) and the AudioSpecificConfig in csd-0.
#[derive(Default)]
struct Aac {
    config: Vec<u8>,
    decoder: Option<OpenAac>,
    red: bool,
}
/// Opened at the first packet.
struct OpenAac(*mut PnAac);
// SAFETY: its codec is bound to no thread; it is used by one at a time.
unsafe impl Send for OpenAac {}
impl Drop for OpenAac {
    fn drop(&mut self) {
        // SAFETY: ended once.
        unsafe { pn_hz_aac_free(self.0) };
    }
}

/// What the worker does.
#[derive(Clone, Copy)]
enum Job {
    /// H.264: take the next picture, without a packet.
    Take,
    Packet(Packet),
}

/// Runs a decoder's work on a thread with a stack of its own.
struct Worker {
    job: HostMutex<Option<Task>>,
    moved: HostCondition,
}
struct Task {
    run: *mut (dyn FnMut() + Send),
    last: bool,
}
// SAFETY: what it points to waits in `Worker::run` until the task is done.
unsafe impl Send for Task {}

impl Worker {
    /// Hands `task` to the thread and waits for it. A guest caller (Stop, a destructor) gives its core free meanwhile.
    fn run(&self, last: bool, task: &mut (dyn FnMut() + Send)) {
        let run = std::ptr::from_mut(task);
        // SAFETY: only the lifetime goes; the task is done before this returns.
        let run = unsafe {
            transmute::<*mut (dyn FnMut() + Send + '_), *mut (dyn FnMut() + Send + 'static)>(run)
        };
        let mut job = self.job.lock_work();
        *job = Some(Task { run, last });
        self.moved.broadcast();
        let _work = HostWork::enter();
        while job.is_some() {
            self.moved.wait(&mut job);
        }
    }
}

extern "C" fn worker(decoder: *mut c_void) -> *mut c_void {
    // SAFETY: the destructor joins this thread before it frees the decoder; the name is a C string.
    let its = unsafe {
        plat_thread_set_name(c"dm movie decoder".as_ptr());
        &(*decoder.cast::<Decoder>()).worker
    };
    helper_class(QOS_USER_INITIATED); // under DM_QOS_MAP: decodes ahead of playback, not on the frame's critical path
    let mut job = its.job.lock_work();
    loop {
        while job.is_none() {
            its.moved.wait(&mut job);
        }
        let Some((run, last)) = job.as_ref().map(|task| (task.run, task.last)) else {
            continue;
        };
        drop(job);
        // SAFETY: `Worker::run` waits until the task is taken out.
        unsafe { (*run)() };
        job = its.job.lock_work();
        *job = None;
        its.moved.broadcast();
        if last {
            return null_mut();
        }
    }
}

/// The calls of a decoder that are in the log, by number.
#[derive(Clone, Copy)]
enum Call {
    Configure,
    RegisterClientEvents,
    Start,
    Stop,
    Reset,
    Flush,
    AcquireInput,
    Send,
    AcquireOutput,
    OutputFormat,
    BufferFormat,
    BufferSize,
    GetOutput,
    Release,
}
const CALLS: usize = 14;

struct Decoder {
    kind: Kind,
    /// Pictures leave as RGBA.
    rgba: bool,
    /// The SDK's second output of GetOutputBufferSize: the mode, or an alignment (SDK 3).
    mode: c_int,
    alignment: c_int,
    /// The client's DecoderEvents, read each time one is signalled ([`Decoder::signal`]).
    client: AtomicPtr<*mut c_void>,
    /// The entries that were events at registration.
    registered: [AtomicPtr<c_void>; 4],
    inputs: [AtomicPtr<u8>; INPUTS],
    codec: HostMutex<Codec>,
    queues: HostMutex<Queues>,
    /// The slots' last pictures or samples: a decoder that fills a slot again takes the lock only to swap.
    pictures: Vec<HostMutex<Vec<u8>>>,
    /// A picture with red and blue swapped, for a client texture of that order.
    swapped: HostMutex<Vec<u8>>,
    worker: Worker,
    worker_thread: HostMutex<Option<HostThread>>,
    pump: Pump,
    /// Of the audio, 0 while not known; and its AudioSpecificConfig has 2048 samples a frame (SBR).
    channels: AtomicI32,
    rate: AtomicI32,
    long_frames: AtomicBool,
    /// The nv12-colorspace key the stream declares, 0 while none is read; and the key last logged.
    colour: AtomicI32,
    colour_said: AtomicI32,
    red_decode: AtomicBool,
    red_picture: AtomicBool,
    calls: [AtomicUsize; CALLS],
    decoded: AtomicU64,
    decode_ns: AtomicU64,
    decode_longest: AtomicU64,
    /// H.264 pictures handed out with no packet waiting.
    ahead: AtomicU64,
}

/// A video decoder's own thread. The SDK queues a video packet and returns: its codec thread decodes it and signals each result once the hardware
/// has finished it. The host decoded inside the call that started the decode, and Mario Strikers: Battle League's movie player crashed on it. Its
/// worker (MoviePlayerWorker) feeds its decoder while the owner thread stops the movie, destroys the player and clears its pointer
/// (main+0xab55a4); the worker, still in SendInputBufferForDecode / ReleaseOutputBufferIndex for the whole decode (3 to 8 ms a packet), then read the
/// cleared player (main+0xab4e18, address 0) at the opening movie's first skip or a menu change. Now the send and release calls queue the work and
/// return, and the teardown lands between the worker's iterations. The results are signalled from the deferred thread, due at once (this thread is
/// not a guest thread, and SignalEvent is guest code); Stop, Flush and the destructor drop one still pending there, and Stop takes the deferred
/// queue's lock, so none is delivered after Stop. Open: 2 runs in 12 still crashed on one Mac (none in 30 on another), both after GetOutputBuffer,
/// which in texture mode still writes the whole frame on the caller where the SDK starts a GPU copy and returns (peanuts-docs/reference/movies.md).
/// Audio decoders decode on the caller and signal at once: their players feed one packet per signal and a packet decodes quickly.
struct Pump {
    asked: HostMutex<Asked>,
    moved: HostCondition,
}
struct Asked {
    work: bool,
    quit: bool,
    thread: Option<HostThread>,
}

extern "C" fn pump_thread(decoder: *mut c_void) -> *mut c_void {
    // SAFETY: the destructor joins this thread before it frees the decoder; the name is a C string.
    let decoder = unsafe {
        libc::pthread_setname_np(libc::pthread_self(), c"dm movie pump".as_ptr());
        &*decoder.cast::<Decoder>()
    };
    let mut asked = decoder.pump.asked.lock();
    loop {
        while !asked.work && !asked.quit {
            decoder.pump.moved.wait(&mut asked);
        }
        if asked.quit {
            return null_mut();
        }
        asked.work = false;
        drop(asked);
        decoder.pump();
        asked = decoder.pump.asked.lock();
    }
}

fn once(said: &AtomicBool) -> bool {
    !said.swap(true, Relaxed)
}

/// Logs a decoder's first 12 calls of a kind one by one, then every 2^k-th. `DM_MOVIE_TRACE`: every call, with the calling thread and the decoder
/// (Unity drives a movie's audio and video decoders from one thread).
macro_rules! trace {
    ($decoder:expr, $call:ident, $($text:tt)*) => {
        $decoder.trace(Call::$call, format_args!($($text)*))
    };
}

impl Decoder {
    fn trace(&self, call: Call, text: std::fmt::Arguments) {
        let n = self.calls[call as usize].fetch_add(1, Relaxed) + 1;
        if env_store::movie_trace() {
            // SAFETY: no memory is involved.
            let thread = unsafe { libc::pthread_self() } as u64;
            log(format_args!("[movie] [{}] [{self:p}] {text}", Hex(thread)));
        } else if n <= 12 || n.is_power_of_two() {
            log(format_args!("[movie] {text}"));
        }
    }

    // ---- Events ----

    /// Signals one of the client's events.
    ///
    /// The SDK keeps only the pointer to the client's struct (DecoderImpl::RegisterClientEvents: str x1, [x0, #0xd0]) and reads the entry each time it
    /// signals, skipping a null one (SendOutputBufferEventAvailableToClient and the others, subsdk0+0x1feb0 in DRAGON QUEST XI S). That game's movie
    /// player registers its struct before it fills it (main+0x39edab0, right after the Decoder constructor: leftover values such as 0xe00000010,
    /// sometimes 0 or a stray pointer), so the entry is read at signal time; when it is not an event (any longer), the event it held at registration
    /// is used, if any: by Metroid Dread's second movie its struct had been overwritten and Start crashed signalling.
    fn signal(&self, event: usize) {
        let client = self.client.load(Relaxed);
        let mut live = null_mut::<c_void>();
        if !client.is_null() {
            let entry = client.wrapping_add(event).addr() as u64;
            // SAFETY: checked by the read itself, which fails instead of faulting.
            if unsafe { plat_mem_read(entry, (&raw mut live).cast(), size_of_val(&live)) } != 0 {
                live = null_mut();
            }
        }
        let event_at = if can_be_an_event(live) {
            live
        } else {
            self.registered[event].load(Relaxed)
        };
        if !event_at.is_null() {
            // SAFETY: an event of the client's.
            unsafe { (library().signal)(event_at) };
        } else if !live.is_null() {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                log(format_args!(
                    "[RED] movie: decoder {self:p} event {event} not delivered: the client's entry {live:p} is not an event"
                ));
            }
        }
    }

    fn defer(&self, event: usize, due: u64) {
        defer(std::ptr::from_ref(self).cast_mut().cast(), event, due);
    }

    /// The result of a packet: audio decoders decode on the caller and signal at once.
    fn signal_result(&self, event: usize) {
        if self.kind.is_audio() {
            self.signal(event);
        } else {
            self.defer(event, now_ns());
        }
    }

    // ---- Decoding, on the worker ----

    fn on_worker<T: Send>(&self, task: impl FnOnce() -> T + Send) -> T {
        self.run(false, task)
    }

    fn run<T: Send>(&self, last: bool, task: impl FnOnce() -> T + Send) -> T {
        let (mut task, mut result) = (Some(task), None);
        self.worker
            .run(last, &mut || result = task.take().map(|task| task()));
        // the worker ran it before `run` came back
        result.unwrap_or_else(|| die(format_args!("movie: the decoder thread did no work")))
    }

    /// Takes the next picture or decodes a packet into `next`: whether there is one, with its time. The codec's lock is held.
    fn decode(&self, codec: &mut HostGuard<Codec>, job: Job, flush: bool) -> Option<i64> {
        let size = {
            let queues = self.queues.lock_work();
            (queues.width, queues.height)
        };
        self.on_worker(|| {
            let start = now_ns();
            let Codec { decoder, next } = &mut **codec;
            let (packet, time) = match job {
                Job::Take => (None, 0),
                Job::Packet(packet) => {
                    let at = self.inputs[packet.input]
                        .load(Relaxed)
                        .wrapping_add(packet.offset);
                    // SAFETY: the packet's part of its input buffer, the host's until its index is returned.
                    let bytes = unsafe { std::slice::from_raw_parts(at, packet.size) };
                    (Some(bytes), packet.time)
                }
            };
            let bytes = packet.unwrap_or_default();
            let got = match decoder {
                Coder::Avc(avc) => self.avc(avc, next, packet, time, flush, size),
                Coder::Vpx(vpx) => self.vpx(vpx, next, bytes, size).then_some(time),
                Coder::Vorbis(vorbis) => self.vorbis(vorbis, next, bytes).then_some(time),
                Coder::Aac(aac) => self.aac(aac, next, bytes, time).then_some(time),
            };
            let ns = now_ns() - start;
            self.decoded.fetch_add(1, Relaxed);
            self.decode_ns.fetch_add(ns, Relaxed);
            self.decode_longest.fetch_max(ns, Relaxed);
            got
        })
    }

    /// Room for a picture in `next`.
    fn room<'a>(&self, next: &'a mut Vec<u8>, (w, h): (usize, usize)) -> &'a mut Vec<u8> {
        next.clear();
        next.reserve_exact(self.picture_size(w, h));
        next
    }

    fn picture_size(&self, w: usize, h: usize) -> usize {
        if self.rgba { w * h * 4 } else { w * h * 3 / 2 }
    }

    /// One packet: whether a picture came out (none for a hidden frame or an error).
    fn vpx(
        &self,
        decoder: &mut Option<vpx::Decoder>,
        next: &mut Vec<u8>,
        packet: &[u8],
        size: (i32, i32),
    ) -> bool {
        let (vp8, codec) = if self.kind == Kind::Vp8 {
            (true, "VP8")
        } else {
            (false, "VP9")
        };
        let (w, h) = (size.0.max(0) as usize, size.1.max(0) as usize);
        if decoder.is_none() {
            // SAFETY: no memory is involved.
            let cores = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
            let threads = if cores >= 8 { 4 } else { 2 };
            match vpx::Decoder::open(vp8, threads, w as u32, h as u32) {
                Ok(open) => {
                    let open = decoder.insert(open);
                    if !vp8 {
                        open.thread_rows();
                    }
                }
                Err(error) => {
                    log(format_args!(
                        "[RED] movie: libvpx failed to create the {codec} decoder: {error}"
                    ));
                    return false;
                }
            }
            log(format_args!(
                "[movie] libvpx {}: {codec} decoder, {threads} threads",
                vpx::version()
            ));
        }
        let Some(decoder) = decoder else {
            return false;
        };
        if let Err((error, detail)) = decoder.decode(packet) {
            if once(&self.red_decode) {
                log(format_args!(
                    "[RED] movie: {codec} decode error (first case, {} bytes): {error} {detail}",
                    packet.len()
                ));
            }
            return false;
        }
        let mut last = None;
        decoder.pictures(|picture, format| last = Some((picture, format)));
        let Some((picture, format)) = last else {
            return false;
        };
        if format != vpx::I420_FORMAT {
            if once(&self.red_picture) {
                log(format_args!(
                    "[RED] movie: {codec} picture format {format:#x} is not I420 (4:2:0 8-bit), outputting a black frame"
                ));
            }
            return false;
        }
        if (picture.width, picture.height) != (w, h) && once(&self.red_picture) {
            log(format_args!(
                "[RED] movie: {codec} picture {}\u{d7}{} does not match the output {w}\u{d7}{h} (first case), cropping / padding with black",
                picture.width, picture.height
            ));
        }
        let next = self.room(next, (w, h));
        // SAFETY: the last packet's picture; room for one of this size, all of which is written.
        unsafe {
            if self.rgba {
                picture.to_rgba(next.as_mut_ptr(), w, h);
            } else {
                picture.to_nv12(next.as_mut_ptr(), w, h);
            }
            next.set_len(self.picture_size(w, h));
        }
        if picture.space != Space::Unknown {
            let matrix = match picture.space {
                Space::Bt2020 => 2,
                Space::Bt709 => 1,
                _ => 0,
            };
            let key = pn_hz_movie_colorspace(matrix, picture.full_range.into());
            self.colour.store(key, Relaxed);
        }
        true
    }

    fn vorbis(&self, vorbis: &mut Vorbis, next: &mut Vec<u8>, packet: &[u8]) -> bool {
        let samples = vorbis.decode(packet, |channels, rate| {
            self.channels.store(channels, Relaxed);
            self.rate.store(rate, Relaxed);
        });
        let Some(samples) = samples else {
            return false;
        };
        next.clear();
        next.extend(samples.iter().flat_map(|sample| sample.to_ne_bytes()));
        true
    }

    /// One packet: at most one AAC frame of PCM16 (the size GetOutputBufferSize promised); samples the decoder gave beyond it wait in it for the
    /// next packet.
    fn aac(&self, aac: &mut Aac, next: &mut Vec<u8>, packet: &[u8], time: i64) -> bool {
        if aac.decoder.is_none() {
            if aac.red {
                return false;
            }
            let (mut rate, mut channels) = (self.rate.load(Relaxed), self.channels.load(Relaxed));
            let (config, n) = (aac.config.as_ptr(), aac.config.len() as i32);
            // SAFETY: the configuration's bytes; the others are written.
            let decoder =
                unsafe { pn_hz_aac_new(std::ptr::null(), &mut rate, &mut channels, config, n) };
            self.rate.store(rate, Relaxed);
            self.channels.store(channels, Relaxed);
            if decoder.is_null() {
                aac.red = true;
                return false;
            }
            aac.decoder = Some(OpenAac(decoder));
        }
        let Some(decoder) = aac.decoder.as_ref().filter(|_| !packet.is_empty()) else {
            return false;
        };
        let most = (self.aac_frame() / 2).min(PCM_SIZE / 2);
        let mut samples = Vec::<i16>::with_capacity(most);
        // SAFETY: an open decoder; room for `most` samples, of which the ones it says are written.
        unsafe {
            let (at, n) = (packet.as_ptr(), packet.len() as i32);
            let n = pn_hz_aac_decode(decoder.0, at, n, time, samples.as_mut_ptr(), most as i32);
            samples.set_len(n.max(0) as usize);
        }
        next.clear();
        next.extend(samples.iter().flat_map(|sample| sample.to_ne_bytes()));
        !samples.is_empty()
    }

    /// The bytes of one AAC frame of PCM16: 1024 samples per channel, 2048 with SBR (object type 5 or 29 in the AudioSpecificConfig).
    fn aac_frame(&self) -> usize {
        let samples = if self.long_frames.load(Relaxed) {
            2048
        } else {
            1024
        };
        samples * self.channels.load(Relaxed).max(0) as usize * 2
    }

    /// The H.264 decoder; RGBA pictures in the native texture mode, whoever makes it. Absolum's movies bring csd-0 / csd-1 to Configure, and a
    /// decoder made there used to stay NV12: the frames' bytes went into the RGBA texture as they were.
    fn open_avc<'a>(
        &self,
        avc: &'a mut Option<Box<movie_avc::Decoder>>,
    ) -> &'a mut movie_avc::Decoder {
        avc.get_or_insert_with(|| {
            let mut decoder = movie_avc::Decoder::new();
            if self.rgba {
                decoder.set_rgba();
            }
            decoder
        })
    }

    /// The key by the SPS the decoder has read last.
    fn avc_colour(&self, decoder: &movie_avc::Decoder) {
        let key = decoder
            .colour
            .map_or(0, |(matrix, full)| pn_hz_movie_colorspace(matrix, full));
        self.colour.store(key, Relaxed);
    }

    /// Decodes the packet (if any) and takes the next picture in presentation order (with `flush` every queued one in turn): its time.
    fn avc(
        &self,
        avc: &mut Option<Box<movie_avc::Decoder>>,
        next: &mut Vec<u8>,
        packet: Option<&[u8]>,
        time: i64,
        flush: bool,
        (w, h): (i32, i32),
    ) -> Option<i64> {
        let decoder = self.open_avc(avc);
        if let Some(packet) = packet.filter(|packet| !packet.is_empty()) {
            if self.colour.load(Relaxed) == 0 {
                // an SPS in the stream: known before its decoder opens, which takes many ms on a phone
                decoder.parameter_sets(packet);
                self.avc_colour(decoder);
            }
            decoder.decode(packet, time);
        }
        if w <= 0 || h <= 0 {
            return None;
        }
        let (w, h) = (w as usize, h as usize);
        let next = self.room(next, (w, h));
        // SAFETY: room for a picture of this size, all of which is written when there is one.
        let time = unsafe {
            let time = decoder.take(flush, next.as_mut_ptr(), w, h)?;
            next.set_len(self.picture_size(w, h));
            time
        };
        self.avc_colour(decoder);
        Some(time)
    }

    // ---- The pump ----

    /// Decodes what is queued, on the decoder's thread when it has one.
    fn ask(&self) {
        if self.kind.is_audio() {
            return self.pump();
        }
        self.pump.asked.lock().work = true;
        self.pump.moved.signal();
    }

    /// The slot's picture is the one just decoded.
    fn keep(&self, codec: &mut Codec, slot: usize) {
        std::mem::swap(&mut *self.pictures[slot].lock_work(), &mut codec.next);
    }

    /// While packets are queued and an output slot is free, decodes the head packet, until the queue is empty or every slot is taken; signals the
    /// input and output events by the result.
    fn pump(&self) {
        let mut codec = self.codec.lock_native();
        loop {
            let mut queues = self.queues.lock_work();
            if let Some(time_of_end) = queues.drain {
                // H.264 end of stream: the pictures still queued leave one per free slot, then an output without a picture carries the flag
                let Some(slot) = queues.take_slot() else {
                    return;
                };
                drop(queues);
                let got = self.decode(&mut codec, Job::Take, true);
                if got.is_some() {
                    self.keep(&mut codec, slot);
                }
                let mut queues = self.queues.lock_work();
                let flags = if got.is_some() { 0 } else { END };
                queues.give(slot, got.is_some(), got.unwrap_or(time_of_end), flags);
                if got.is_none() {
                    queues.drain = None;
                }
                drop(queues);
                self.signal_result(OUTPUT);
                continue;
            }
            // H.264 pictures ready without a packet of their own. A packet took at most one picture, so pictures MediaCodec gave late (none for a
            // stream's first packets, then several at once) stayed queued behind the packets for the rest of the stream: Metroid Prime Remastered's
            // menu movie (1600x900, 60 fps, B-frames, c2.qti.avc.decoder) reached its player 7 to 10 pictures behind the newest packet, in bursts of
            // 2 to 4 a player round, and the player showed one picture of each burst (24 new pictures a second). With no packet waiting, each free
            // slot takes a picture the decoder already has, as the protocol's output event allows: nothing in it ties a picture to a packet.
            let waits = matches!(&codec.decoder, Coder::Avc(Some(_)));
            if waits && queues.packets.is_empty() && queues.started && !queues.ended {
                let Some(slot) = queues.take_slot() else {
                    return;
                };
                drop(queues);
                let got = self.decode(&mut codec, Job::Take, false);
                if got.is_some() {
                    self.keep(&mut codec, slot);
                }
                let mut queues = self.queues.lock_work();
                let Some(time) = got else {
                    queues.slots[slot].used = false;
                    return;
                };
                queues.give(slot, true, time, 0);
                drop(queues);
                self.ahead.fetch_add(1, Relaxed);
                self.signal_result(OUTPUT);
                continue;
            }
            if queues.packets.is_empty() {
                return;
            }
            let Some(slot) = queues.take_slot() else {
                return;
            };
            let Some(mut packet) = queues.packets.pop_front() else {
                return;
            };
            drop(queues);
            let end = packet.flags & END != 0;
            // Monster Hunter Rise ends a stream with time -1 and the whole input buffer (4 MB) as its length: no data (decoding it gave VideoToolbox
            // -12909 and AudioToolbox -50); an end-of-stream packet as long as the whole buffer is the same, with a real time.
            if end && (packet.time < 0 || packet.size >= INPUT_SIZE) {
                packet.size = 0;
            }
            // H.264 end of stream: this packet's output takes the first queued picture (flush). Taking none put a black picture without the flag ahead
            // of the last pictures, a black flash before the movie's last frames. No picture carries the flag: CRI Sofdec2 (Catherine: Full Body) drops
            // a picture flagged end-of-stream and then waits for it for good, so every picture leaves as a frame of the movie and an output without one
            // ends it, as for VP9 and Baseline streams whose end-of-stream packet has no data.
            let flush = self.kind == Kind::Avc && end;
            let got = if packet.size > 0 || flush {
                self.decode(&mut codec, Job::Packet(packet), flush)
            } else {
                None
            };
            if got.is_some() {
                self.keep(&mut codec, slot);
            }
            // a picture in this output: the queued ones follow it, then the end-of-stream output
            let more = flush && got.is_some();
            let ready = got.is_some() || end; // an end-of-stream packet without a picture still yields an output to carry the flag back
            let mut queues = self.queues.lock_work();
            queues.free.push_back(packet.input);
            if ready {
                let flags = if more {
                    packet.flags & !END
                } else {
                    packet.flags
                };
                queues.give(slot, got.is_some(), got.unwrap_or(packet.time), flags);
            } else {
                queues.slots[slot].used = false;
            }
            if more {
                queues.drain = Some(packet.time);
            }
            let ended = queues.ended;
            drop(queues);
            if !ended {
                self.signal_result(INPUT); // no input is announced after an end-of-stream packet
            }
            if ready {
                self.signal_result(OUTPUT);
            }
        }
    }

    /// Clears the queues and slots. With `close` the decoder is closed too: the next packet makes it again.
    fn reset(&self, close: bool) {
        let mut codec = self.codec.lock_native(); // waits for the packet being decoded
        if close {
            self.on_worker(|| codec.decoder.close());
        }
        match &mut codec.decoder {
            Coder::Avc(Some(avc)) => avc.discard(), // pictures waiting for their turn belong to the old position
            Coder::Vorbis(vorbis) => vorbis.forget(),
            _ => {}
        }
        let mut queues = self.queues.lock_work();
        let its = &mut *queues;
        // Every input goes back to the free list, as with MediaCodec, but one the client holds may still be sent: Big Brain Academy: Brain vs. Brain's
        // event thread acquires inputs while its control thread flushes to loop an activity preview, and sends them after the flush
        // (SendInputBufferForDecode claims them back). Those are withheld for a while.
        let now = now_ns();
        its.free = (0..INPUTS).collect();
        for (held, withheld) in its.held.iter_mut().zip(&mut its.withheld) {
            *withheld = if std::mem::take(held) { now } else { 0 };
        }
        its.ready.clear();
        its.packets.clear();
        its.drain = None;
        its.ended = false;
        // a flush keeps each slot's last picture: the same game reads an output it acquired before the flush right after it (a black frame in the loop
        // otherwise)
        for slot in &mut its.slots {
            (slot.used, slot.held, slot.rendered) = (false, false, false);
            slot.picture &= !close;
        }
    }

    // ---- Formats ----

    /// `nv12-colorspace`, the YUV to RGB matrix of an NV12 output, as the SDK sets it (`movie_colour.rs`): 1 BT.601 limited range, 2 BT.601 full, 3
    /// BT.709 limited, 4 BT.709 full, 5 BT.2020 (the first four are the matrices of Kirby Star Allies' movie player, main+0x1529d8 on 4.0.0a, which
    /// indexes them by the key minus 1). Without the key FindInt32 leaves 0, and that player takes its default matrix, all zeros: every movie drew
    /// black, its sound playing. The stream's declared colour space and range (the SPS's VUI for H.264, the VP9 header); a stream that declares none
    /// is BT.601 limited, as with the SDK's decoder, whatever its size.
    fn format(&self, data: MediaData) {
        if self.kind.is_audio() {
            let or = |value: &AtomicI32, other| match value.load(Relaxed) {
                value @ 1.. => value,
                _ => other,
            };
            data.set(c"channel-count", or(&self.channels, 2));
            data.set(c"sample-rate", or(&self.rate, 48000));
            return;
        }
        let (w, h) = self.queues.lock_work().size();
        let (w, h) = (w as c_int, h as c_int);
        data.set(c"width", w);
        data.set(c"height", h);
        // SAFETY: the game's MediaData.
        unsafe { (library().set_rect)(data.0, c"crop".as_ptr(), 0, 0, w - 1, h - 1) };
        data.set(c"stride", w);
        data.set(c"slice-height", h);
        data.set(c"nv12-y-stride", w);
        data.set(c"nv12-y-offset", 0);
        data.set(c"nv12-uv-offset", w * h);
        // The interleaved UV plane has the luma plane's byte stride. CRI Sofdec2's player (Catherine: Full Body, main+0x34e6bc) reads it with the
        // other three and checks none of the results: without it the chroma stride was stack garbage and its NV12 to RGB conversion read far outside
        // guest memory on the first picture (main+0x344f74); in DRAGON QUEST VII Reimagined every chroma row was read from the first one (a grey
        // movie with vertical bands). The picture size again, as the SDK's DecoderImpl::GetOutputBufferFormatFromDecoder (SDK 19 subsdk0+0x121f50)
        // also sets it.
        data.set(c"nv12-uv-stride", w);
        data.set(c"nv12-width", w);
        data.set(c"nv12-height", h);
        let (profile, declared) = (NV12_COLORSPACE.load(Relaxed), self.colour.load(Relaxed));
        let (key, why) = match (profile, declared) {
            (0, 0) => (1, "the stream declares none: BT.601 limited"),
            (0, declared) => (declared, "as the stream declares"),
            (profile, _) => (profile, "from profile movie_nv12_colorspace"),
        };
        data.set(c"nv12-colorspace", key);
        if self.colour_said.swap(key, Relaxed) != key {
            log(format_args!("[movie] nv12-colorspace {key} ({why})"));
        }
    }

    fn second_size(&self) -> c_int {
        if self.alignment != 0 {
            self.alignment
        } else {
            self.mode
        }
    }
}

impl Coder {
    fn close(&mut self) {
        match self {
            Self::Avc(avc) => *avc = None,
            Self::Vpx(vpx) => *vpx = None,
            Self::Vorbis(vorbis) => vorbis.close(),
            Self::Aac(aac) => aac.decoder = None,
        }
    }
}

/// An EventType pointer that can be signalled: 8-byte aligned and readable (the read fails instead of faulting).
fn can_be_an_event(event: *mut c_void) -> bool {
    let (at, mut word) = (event.addr() as u64, 0u64);
    // SAFETY: as above.
    at >= 1 << 32 && at % 8 == 0 && unsafe { plat_mem_read(at, (&raw mut word).cast(), 8) } == 0
}

// ---- Deferred events ----

/// Events another thread signals: "input available" after Start / Flush, and a video decoder's results. The SDK's decoder signals the first
/// asynchronously from its own codec thread; Metroid Dread calls InitializeMultiWaitHolder before RegisterClientEvents and only later links the
/// holders into its MultiWait. Signalled synchronously inside Start, the holders were not linked yet and SignalEvent crashed in
/// MultiWaitImpl::NotifyAndWakeupThread on a null MultiWait (0x20) (it showed only when a decoder was built a second time in the same memory). A guest
/// thread now signals it about 2 ms later (SignalEvent is guest code and must be called on a guest thread); the destructor drops that decoder's
/// pending signals under the same lock. The movie player's dispatcher and worker must also finish their requests before the posting thread
/// continues; the shared SVC wake handoff supplies that ordering (`hle_thread.c`).
struct Deferred {
    events: PnMovieEvents,
    thread: bool,
}
// SAFETY: the decoders in it are only names, but for the one whose event is due: it drops its events under this lock before it is freed.
unsafe impl Send for Deferred {}

static DEFERRED: HostMutex<Deferred> = HostMutex::new(Deferred {
    events: PnMovieEvents {
        entries: [PnMovieEvent {
            decoder: null_mut(),
            event: 0,
            due: 0,
        }; 64],
        len: 0,
    },
    thread: false,
});
static DEFERRED_MOVED: HostCondition = HostCondition::new();

fn defer(decoder: *mut c_void, event: usize, due: u64) {
    let mut deferred = DEFERRED.lock_native();
    if !std::mem::replace(&mut deferred.thread, true) {
        // SAFETY: a guest thread that never ends.
        unsafe { dm_guest_thread_spawn(deferred_thread, null_mut(), 16, 64 << 10) };
    }
    let event = PnMovieEvent {
        decoder,
        event: event as i32,
        due,
    };
    match pn_hz_movie_enqueue(&mut deferred.events, event) {
        0 => return,
        ..0 => log(format_args!(
            "[RED] movie: deferred event queue full, dropping one"
        )),
        _ => {}
    }
    DEFERRED_MOVED.signal();
}

fn drop_deferred(decoder: &Decoder) {
    let decoder = std::ptr::from_ref(decoder).cast_mut().cast();
    pn_hz_movie_cancel(&mut DEFERRED.lock_native().events, decoder);
}

/// Signals under the lock: the destructor first drops pending entries under it, so a signal never interleaves with destruction.
unsafe extern "C" fn deferred_thread(_: *mut c_void) {
    let mut deferred = DEFERRED.lock_native();
    loop {
        let now = now_ns();
        let next = pn_hz_movie_next(&mut deferred.events, now);
        // SAFETY: a decoder with events pending is alive under this lock.
        if let Some(decoder) = unsafe { next.decoder.cast::<Decoder>().as_ref() } {
            // not after Stop: the game takes its events apart right after Stop (a Stop within 2 ms of a Flush let the deferred signal hit events being
            // torn down)
            let started = decoder.queues.lock_work().started;
            if started {
                decoder.signal(next.event as usize);
            }
        } else if next.due == 0 {
            DEFERRED_MOVED.wait(&mut deferred);
        } else {
            DEFERRED_MOVED.wait_ns(&mut deferred, next.due - now);
        }
    }
}

// ---- movie::Decoder ----

/// The game's movie::Decoder object: its vtable and the host's decoder, null for one every method of which fails.
#[repr(C)]
struct Object {
    table: *mut c_void,
    decoder: *mut Decoder,
}
type This<'a> = Option<&'a mut Object>;

fn decoder_of<'a>(this: &This<'a>) -> Option<&'a Decoder> {
    // SAFETY: null or what the constructor put there, until the destructor takes it out.
    unsafe { this.as_ref()?.decoder.as_ref() }
}

unsafe extern "C" fn construct(
    this: &mut Object,
    kind: c_int,
    format: c_int,
    mode: c_int,
    priority: c_int,
) {
    // SAFETY: the game's object.
    unsafe { make(this, kind, format, mode, priority, 0) };
}

unsafe fn make(
    this: &mut Object,
    kind: c_int,
    format: c_int,
    mode: c_int,
    priority: c_int,
    alignment: c_int,
) {
    let table = symbol(c"_ZTVN5movie7DecoderE");
    if table.is_null() {
        die(format_args!("movie: missing the vtable of movie::Decoder"));
    }
    library();
    this.table = table.wrapping_byte_add(0x10);
    this.decoder = null_mut();
    // Video: NV12 output (Engage's Unity, CPU buffers), or RGBA output into the client's NVN texture (mode 2: Metroid Dread's VP9, Monster Hunter
    // Rise's AVC). Audio to PCM16: Vorbis (Link's Awakening's movies carry a Vorbis track; without a decoder the SDK's player plays them silent),
    // AAC (Monster Hunter Rise). Anything else keeps a null decoder and every method returns the SDK's failure code.
    let picture = format == NV12 || format == ABGR && mode == TEXTURE;
    let its_kind = match kind {
        1 if picture => Kind::Avc,
        2 if picture => Kind::Vp8,
        3 if picture => Kind::Vp9,
        4 if format == PCM16 => Kind::Aac,
        5 if format == PCM16 => Kind::Vorbis,
        _ => {
            log(format_args!(
                "[RED] movie: decoder type {kind} output {format} mode {mode} not supported by the host, every method returns failure"
            ));
            return;
        }
    };
    let slots = outputs(its_kind);
    let inputs = std::array::from_fn(|_| {
        let buffer = vec![0u8; INPUT_SIZE].into_boxed_slice();
        AtomicPtr::new(Box::into_raw(buffer).cast())
    });
    let decoder = Box::new(Decoder {
        kind: its_kind,
        rgba: format == ABGR,
        mode,
        alignment,
        client: AtomicPtr::default(),
        registered: Default::default(),
        inputs,
        codec: HostMutex::new(Codec {
            decoder: match its_kind {
                Kind::Avc => Coder::Avc(None),
                Kind::Vp8 | Kind::Vp9 => Coder::Vpx(None),
                Kind::Vorbis => Coder::Vorbis(Vorbis::default()),
                Kind::Aac => Coder::Aac(Aac::default()),
            },
            next: vec![],
        }),
        queues: HostMutex::new(Queues {
            started: false,
            ended: false,
            format_sent: false,
            width: 0,
            height: 0,
            free: (0..INPUTS).collect(),
            held: [false; INPUTS],
            withheld: [0; INPUTS],
            packets: VecDeque::with_capacity(INPUTS),
            slots: vec![Slot::default(); slots],
            ready: VecDeque::with_capacity(slots),
            releases_rendered: false,
            drain: None,
        }),
        pictures: (0..slots).map(|_| HostMutex::default()).collect(),
        swapped: HostMutex::default(),
        worker: Worker {
            job: HostMutex::new(None),
            moved: HostCondition::new(),
        },
        worker_thread: HostMutex::default(),
        pump: Pump {
            asked: HostMutex::new(Asked {
                work: false,
                quit: false,
                thread: None,
            }),
            moved: HostCondition::new(),
        },
        channels: AtomicI32::new(0),
        rate: AtomicI32::new(0),
        long_frames: AtomicBool::new(false),
        colour: AtomicI32::new(0),
        colour_said: AtomicI32::new(0),
        red_decode: AtomicBool::new(false),
        red_picture: AtomicBool::new(false),
        calls: Default::default(),
        decoded: AtomicU64::new(0),
        decode_ns: AtomicU64::new(0),
        decode_longest: AtomicU64::new(0),
        ahead: AtomicU64::new(0),
    });
    let at = Box::into_raw(decoder);
    // SAFETY: made just now; its threads end before it is freed.
    let decoder = unsafe { &*at };
    if !its_kind.is_audio() {
        let thread = HostThread::start(pump_thread, at.cast(), 0);
        if thread.is_none() {
            die(format_args!("movie: failed to create the decoder's thread"));
        }
        decoder.pump.asked.lock().thread = thread;
    }
    let thread = HostThread::start(worker, at.cast(), 1 << 20);
    if thread.is_none() {
        die(format_args!("movie: failed to create the decoder thread"));
    }
    *decoder.worker_thread.lock() = thread;
    this.decoder = at;
    log(format_args!(
        "[movie] decoder {this:p}: type {kind} output {format} mode {mode} priority {priority}"
    ));
}

/// SDK 4's constructor has no priority argument (Dark Souls Remastered, NintendoSDK_movie 4.5.0). Without this take-over the SDK built its own
/// decoder and the host's Configure read it as a host one (a call through a null pointer).
unsafe extern "C" fn construct_4(this: &mut Object, kind: c_int, format: c_int, mode: c_int) {
    // SAFETY: the game's object, here and below.
    unsafe { make(this, kind, format, mode, 0, 0) };
}

/// SDK 3's constructor has neither a mode nor a priority (NintendoSDK_movie 3.5.1, Hyrule Warriors: Definitive Edition: Decoder(type, format) builds
/// DecoderImpl(type, format), subsdk1+0x2de630): its decoders are CPU-mode ones (mode 1), and its GetOutputBufferSize puts 0x20 in the second output
/// (subsdk1+0x2dcde8: mov w8,#0x20; str w8,[x2]), where SDK 4 and later put the mode. Its output formats are numbered one lower than later SDKs':
/// ConvertDecoderOutputFormat (subsdk1+0x2dd16c) converts format 2 to ARGB and copies format 3 out as NV12 with stride = width (the host's layout),
/// and GetOutputBufferSize gives 3 width x height x 1.5 bytes; 1 is PCM16 as later.
unsafe extern "C" fn construct_3(this: &mut Object, kind: c_int, format: c_int) {
    let format = match format {
        3 => NV12,
        2 => ABGR,
        other => other,
    };
    unsafe { make(this, kind, format, 1, 0, 0x20) };
}

unsafe extern "C" fn destroy(this: This) {
    let (Some(decoder), Some(this)) = (decoder_of(&this), this) else {
        return;
    };
    // The pump thread first, before its pending signals are dropped, the decoder thread is told to quit and any buffer is freed: a pump still
    // running queues signals for this decoder, and one queued after the drop would reach the deferred thread after the decoder is freed.
    let mut asked = decoder.pump.asked.lock();
    asked.quit = true;
    decoder.pump.moved.signal();
    let pump = asked.thread.take();
    drop(asked);
    if let Some(pump) = pump {
        pump.join_as_host_work();
    }
    drop_deferred(decoder);
    if !decoder.kind.is_audio() {
        LAST_PICTURE.store(0, Relaxed);
    }
    let at = std::mem::replace(&mut this.decoder, null_mut());
    let calls = |call: Call| decoder.calls[call as usize].load(Relaxed);
    let packets = decoder.decoded.load(Relaxed);
    log(format_args!(
        "[movie] decoder {this:p} destroyed: {} packets in, {} frames out; decoded {packets} packets, average {:.2} ms per packet, longest {:.2} ms",
        calls(Call::Send),
        calls(Call::AcquireOutput),
        decoder.decode_ns.load(Relaxed) as f64 / 1e6 / packets.max(1) as f64,
        decoder.decode_longest.load(Relaxed) as f64 / 1e6
    ));
    let ahead = decoder.ahead.load(Relaxed);
    if ahead != 0 {
        log(format_args!(
            "[movie] decoder {this:p}: {ahead} H.264 pictures handed out with no packet waiting"
        ));
    }
    let mut codec = decoder.codec.lock_native();
    decoder.run(true, || codec.decoder.close());
    drop(codec);
    if let Some(worker) = decoder.worker_thread.lock().take() {
        worker.join_as_host_work();
    }
    // SAFETY: made by the constructor; no thread and no queue names it any more.
    drop(unsafe { Box::from_raw(at) });
}

impl Drop for Decoder {
    fn drop(&mut self) {
        for input in &self.inputs {
            let buffer = std::ptr::slice_from_raw_parts_mut(input.load(Relaxed), INPUT_SIZE);
            // SAFETY: made by the constructor with this length.
            drop(unsafe { Box::from_raw(buffer) });
        }
    }
}

/// The deleting destructor. Unity allocates the object with its own allocator, calls D2 and frees it itself. Monster Hunter Rise deletes its decoders
/// (new / delete), so after the host object the object itself goes back through the game's operator delete (guest code, called on the calling guest
/// thread).
unsafe extern "C" fn destroy_and_delete(this: *mut Object) {
    // SAFETY: the game's object, which its own operator delete takes.
    unsafe {
        destroy(this.as_mut());
        let delete = symbol(c"_ZdlPv");
        if delete.is_null() {
            log(format_args!(
                "[RED] movie: no operator delete in the game; the decoder object is not freed"
            ));
        } else {
            transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(delete)(this.cast());
        }
    }
}

unsafe extern "C" fn configure(this: This, data: *mut c_void) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    let data = MediaData(data);
    let mut codec = decoder.codec.lock_native(); // the decoder's thread uses it
    if decoder.kind.is_audio() {
        // codec-specific data as Android's MediaCodec takes it: Vorbis csd-0 = identification header, csd-1 = setup header; AAC csd-0 =
        // AudioSpecificConfig
        let headers = [data.bytes(c"csd-0"), data.bytes(c"csd-1")];
        let mut sizes = [0; 2];
        let name = match &mut codec.decoder {
            Coder::Vorbis(vorbis) => {
                for (mine, new) in vorbis.headers.iter_mut().zip(headers) {
                    *mine = new.unwrap_or(std::mem::take(mine));
                }
                sizes = [vorbis.headers[0].len(), vorbis.headers[1].len()];
                "Vorbis"
            }
            Coder::Aac(aac) => {
                let [config, other] = headers;
                aac.config = config.unwrap_or(std::mem::take(&mut aac.config));
                let object = aac.config.first().map_or(0, |byte| byte >> 3);
                decoder.long_frames.store(matches!(object, 5 | 29), Relaxed);
                sizes = [aac.config.len(), other.map_or(0, |other| other.len())];
                "AAC"
            }
            _ => "",
        };
        let (channels, rate) = (data.int(c"channel-count"), data.int(c"sample-rate"));
        if channels > 0 {
            decoder.channels.store(channels, Relaxed);
        }
        if rate > 0 {
            decoder.rate.store(rate, Relaxed);
        }
        trace!(
            decoder,
            Configure,
            "Configure ({name}): {channels} channels {rate} Hz, headers {} + {} bytes",
            sizes[0],
            sizes[1]
        );
        return OK;
    }
    decoder.colour.store(0, Relaxed); // a new stream declares its own colour space
    if let Coder::Avc(avc) = &mut codec.decoder
        && !data.0.is_null()
    {
        // SPS / PPS: csd-0 / csd-1 (Annex B, as Android's MediaCodec takes them) or, from this SDK's MP4 demuxer (Super Mario Odyssey), "avcc" = the
        // avcC box
        let avc = decoder.open_avc(avc);
        for key in [c"csd-0", c"csd-1"] {
            if let Some(sets) = data.bytes(key) {
                avc.parameter_sets(&sets);
            }
        }
        if let Some(record) = data.bytes(c"avcc") {
            avc.avcc(&record);
        }
        decoder.avc_colour(avc); // before the first picture
    }
    drop(codec);
    let (w, h) = (data.int(c"width"), data.int(c"height"));
    let mut queues = decoder.queues.lock_work();
    if w > 0 && h > 0 && !queues.format_sent {
        (queues.width, queues.height) = (w, h);
    }
    drop(queues);
    trace!(
        decoder,
        Configure, "Configure: MediaData width {w} height {h}"
    );
    OK
}

unsafe extern "C" fn register_client_events(this: This, events: *mut *mut c_void) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    let mut seen = [null_mut::<c_void>(); 4];
    if !events.is_null() {
        // SAFETY: the game's four entries, whatever is in them.
        seen = unsafe { events.cast::<[*mut c_void; 4]>().read() };
    }
    let mut late = false;
    for (mine, event) in decoder.registered.iter().zip(seen) {
        let known = can_be_an_event(event);
        mine.store(if known { event } else { null_mut() }, Relaxed);
        late |= !known;
    }
    decoder.client.store(events, Relaxed);
    trace!(
        decoder,
        RegisterClientEvents,
        "RegisterClientEvents: {:p} {:p} {:p} {:p}{}",
        seen[0],
        seen[1],
        seen[2],
        seen[3],
        if late {
            " (not all events yet: each entry is read when it is signalled)"
        } else {
            ""
        }
    );
    OK
}

/// All inputs are empty: tells the client.
unsafe extern "C" fn start(this: This) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return START_NONE;
    };
    decoder.queues.lock_work().started = true;
    trace!(decoder, Start, "Start");
    decoder.defer(INPUT, now_ns() + 2_000_000);
    OK
}

unsafe extern "C" fn stop(this: This) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return STOP_NONE;
    };
    trace!(decoder, Stop, "Stop");
    // the deferred thread signals holding its lock: taking it guarantees no signal afterwards
    let deferred = DEFERRED.lock_native();
    decoder.queues.lock().started = false;
    drop(deferred);
    drop_deferred(decoder);
    if !decoder.kind.is_audio() {
        LAST_PICTURE.store(0, Relaxed); // the movie ended: the frame step's cap need not wait out PLAYING_NS
    }
    decoder.reset(true);
    OK
}

unsafe extern "C" fn reset(this: This) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    trace!(decoder, Reset, "Reset");
    decoder.reset(true);
    decoder.queues.lock_work().format_sent = false;
    OK
}

/// All inputs and outputs go back; libvpx is kept (the next packet after a seek is a key frame). No "input available": as with MediaCodec, nothing is
/// announced after a flush until the next Start. Metroid Dread ends a movie with Flush, Flush, Stop, destroy; a signal raised at the flush let its
/// "input available" handler post the wrapper object to the message queue, the object was destroyed right after, and the worker thread read the freed
/// object; when looping it calls Start after the Flush.
unsafe extern "C" fn flush(this: This) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    trace!(decoder, Flush, "Flush");
    drop_deferred(decoder);
    decoder.reset(false);
    if decoder.kind == Kind::Vorbis {
        // a seek: starts the overlap afresh (Vorbis::close)
        decoder.codec.lock_native().decoder.close();
    }
    OK
}

/// A free input index. None after Stop (as with MediaCodec): Metroid Dread's "input available" handler (main+0x222f14) posts the decoder wrapper object
/// to the player manager's message queue once it gets an index; after Stop returned every input index, a late input event could still get one, the
/// wrapper was destroyed afterwards, and the worker thread (main+0x223bd4) read the freed object and crashed.
unsafe extern "C" fn acquire_input(this: This, index: *mut c_int, left: *mut c_int) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    if index.is_null() || left.is_null() {
        return BAD_ARGUMENT;
    }
    let mut queues = decoder.queues.lock_work();
    let its = &mut *queues;
    // An input the client held across a flush is not handed out again for a while unless the client sends it first: handing it out while the client
    // still meant to send it gave the client one buffer twice (a packet dropped as sent twice, VideoToolbox -12909). A client that abandons it gets it
    // back after that time instead of losing a buffer.
    // No input after an end-of-stream packet until Flush / Stop either, as with MediaCodec, which movie::Decoder wraps (ACodec keeps the input buffers
    // once the input port saw EOS). DRAGON QUEST XI S's movie player sends an end-of-stream packet (length 0, time 0) for every input it gets once its
    // extractor is done, until the game stops the movie: when the prologue movie was skipped, each became an end-of-stream output, the player made each
    // one an audio sample, and 2.25 GB were mapped within seconds (the allocator then broke).
    let now = now_ns();
    let back = |i: &usize| its.withheld[*i] == 0 || now - its.withheld[*i] >= WITHHELD_NS;
    let (mut got, mut wake) = (None, None);
    if its.started && !its.ended {
        if let Some(k) = its.free.iter().position(back) {
            got = its.free.remove(k);
        } else {
            // only withheld inputs are free: announces input when the first of them comes back
            wake = its
                .free
                .iter()
                .map(|&i| its.withheld[i] + WITHHELD_NS)
                .min();
        }
    }
    if let Some(i) = got {
        (its.held[i], its.withheld[i]) = (true, 0);
    }
    let remaining = if got.is_some() {
        its.free.len() as c_int
    } else {
        0
    };
    drop(queues);
    if let Some(due) = wake {
        decoder.defer(INPUT, due); // after the queues: Stop takes the deferred queue's lock before them
    }
    let (result, i) = got.map_or((NO_INPUT, -1), |i| (OK, i as c_int));
    // SAFETY: the game's variables.
    unsafe { (*index, *left) = (i, remaining) };
    trace!(
        decoder,
        AcquireInput,
        "AcquireInputBufferIndex \u{2192} {} index {i} left {remaining}",
        Hex(result as u64)
    );
    result
}

fn input_index(i: c_int) -> Option<usize> {
    usize::try_from(i).ok().filter(|&i| i < INPUTS)
}

unsafe extern "C" fn get_input(this: This, i: c_int, buffer: *mut c_void) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    let Some(i) = input_index(i).filter(|_| !buffer.is_null()) else {
        return BAD_ARGUMENT;
    };
    let its = library();
    // SAFETY: the game's Buffer.
    unsafe {
        (its.set_data)(buffer, decoder.inputs[i].load(Relaxed), INPUT_SIZE);
        (its.set_range)(buffer, 0, INPUT_SIZE as c_int);
    }
    OK
}

/// Sends a packet for decoding.
unsafe extern "C" fn send(
    this: This,
    i: c_int,
    offset: c_int,
    size: c_int,
    time: i64,
    flags: u32,
) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    let ranges = (
        input_index(i),
        usize::try_from(offset),
        usize::try_from(size),
    );
    let (Some(input), Ok(at), Ok(n)) = ranges else {
        return BAD_ARGUMENT;
    };
    if at + n > INPUT_SIZE {
        return BAD_ARGUMENT;
    }
    let mut queues = decoder.queues.lock_work();
    let its = &mut *queues;
    if its.packets.iter().any(|packet| packet.input == input) {
        drop(queues);
        if once(&decoder.red_decode) {
            log(format_args!(
                "[RED] movie: input index {i} sent twice, the second packet is dropped (first case)"
            ));
        }
        return BAD_ARGUMENT;
    }
    // ACodec::BaseState::onInputBufferFilled takes ownership of a client buffer but keeps it once mPortEOS[input] is set; MediaCodec's queueInputBuffer
    // still succeeds. Inputs already acquired before EOS can arrive afterwards, with or without the flag. Tied Together's Unity player submits all four
    // held indices as EOS: decoding each one produced four completion callbacks, and the first freed the event list still being traversed. Returns only a
    // client's buffer, once, without another decode or signal.
    if its.ended {
        let (held, withheld) = (its.held[input], its.withheld[input] != 0);
        if !held && !withheld {
            return BAD_ARGUMENT;
        }
        if held {
            its.free.push_back(input); // a stale buffer was already returned by Flush / Stop
        }
        (its.held[input], its.withheld[input]) = (false, 0);
        drop(queues);
        trace!(
            decoder,
            Send,
            "SendInputBufferForDecode index {i} after end of stream: returned without decoding"
        );
        return OK;
    }
    if its.packets.len() == INPUTS {
        drop(queues);
        if once(&decoder.red_decode) {
            log(format_args!(
                "[RED] movie: more packets pending than input buffers, one dropped (first case)"
            ));
        }
        return BAD_ARGUMENT;
    }
    // An index the client acquired before a Flush and sends after it (Big Brain Academy: Brain vs. Brain loops its activity previews this way): the flush
    // put it back in the free list, so it is claimed from there now. Before, it could be handed out a second time, two packets shared one buffer
    // (VideoToolbox -12909 on the overwritten one) and the fifth pending packet wrote past the queue (the process died, 2 runs in 5).
    if let Some(k) = its.free.iter().position(|&free| free == input) {
        its.free.remove(k);
        static SAID: AtomicBool = AtomicBool::new(false);
        if once(&SAID) {
            log(format_args!(
                "[movie] input index {i} sent after a flush returned it: claimed from the free list (first case)"
            ));
        }
    }
    (its.held[input], its.withheld[input]) = (false, 0);
    if its.width == 0 && n > 0 {
        let packet = decoder.inputs[input].load(Relaxed).wrapping_add(at);
        let (w, h) = (&mut its.width, &mut its.height);
        // SAFETY: the packet in its input buffer.
        let (codec, known) = unsafe {
            match decoder.kind {
                Kind::Vp9 => ("VP9", pn_hz_movie_vp9_size(packet, n, w, h)),
                Kind::Vp8 => ("VP8", pn_hz_movie_vp8_size(packet, n, w, h)),
                _ => ("", false),
            }
        };
        if known {
            log(format_args!("[movie] {codec} key frame: {w}\u{d7}{h}"));
        }
    }
    let first = !std::mem::replace(&mut its.format_sent, true);
    if first && its.width == 0 && !decoder.kind.is_audio() {
        (its.width, its.height) = (1920, 1080); // the size is fixed from here on
    }
    its.packets.push_back(Packet {
        input,
        offset: at,
        size: n,
        time,
        flags,
    });
    its.ended |= flags & END != 0; // only an accepted end: no more input until Flush / Stop
    let queued = its.packets.len();
    drop(queues);
    trace!(
        decoder,
        Send,
        "SendInputBufferForDecode index {i} offset {offset} length {size} time {time} \u{b5}s flags {} ({queued} packets queued)",
        Hex(flags.into())
    );
    if first {
        decoder.signal(FORMAT);
    }
    decoder.ask();
    OK
}

unsafe extern "C" fn acquire_output(
    this: This,
    index: *mut c_int,
    time: *mut i64,
    flags: *mut u32,
    left: *mut c_int,
) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    if index.is_null() || time.is_null() || flags.is_null() || left.is_null() {
        return BAD_ARGUMENT;
    }
    let mut queues = decoder.queues.lock_work();
    let its = &mut *queues;
    let next = if its.started {
        its.ready.pop_front()
    } else {
        None
    };
    // SAFETY: the game's variables, here and below.
    let Some(i) = next else {
        unsafe { (*index, *left) = (-1, 0) };
        return NO_OUTPUT;
    };
    let remaining = its.ready.len();
    let slot = &mut its.slots[i];
    slot.held = true;
    let (its_time, its_flags) = (slot.time, slot.flags);
    drop(queues);
    unsafe {
        (*index, *left) = (i as c_int, remaining as c_int);
        (*time, *flags) = (its_time, its_flags);
    }
    if !decoder.kind.is_audio() {
        LAST_PICTURE.store(now_ns(), Relaxed);
    }
    trace!(
        decoder,
        AcquireOutput,
        "AcquireOutputBufferIndex \u{2192} index {i} time {its_time} flags {} left {remaining}",
        Hex(its_flags.into())
    );
    OK
}

unsafe extern "C" fn output_format(this: This, data: *mut c_void) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    if data.is_null() {
        return BAD_ARGUMENT;
    }
    decoder.format(MediaData(data));
    trace!(decoder, OutputFormat, "GetOutputFormat");
    OK
}

unsafe extern "C" fn buffer_format(this: This, i: c_int, data: *mut c_void) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    if data.is_null() {
        return BAD_ARGUMENT;
    }
    decoder.format(MediaData(data));
    trace!(decoder, BufferFormat, "GetOutputBufferFormat index {i}");
    OK
}

/// One NV12 frame. The SDK fills the second output with the decoder mode (SDK 3: an alignment).
///
/// AAC: one frame, which is what each output holds. Mario vs. Donkey Kong's player (1.0.1) makes its AudioOut buffers this size, decodes into them and
/// appends each whole, advancing its audio clock by size / 4 samples (main+0xe92a74): with the 128 KB of a Vorbis bound every 4 KB AAC frame was played
/// as 0.68 s, the clock crawled, the player stopped taking audio and the opening movie froze on its first second. Vorbis packets vary in length (a long
/// block gives far more than a short one), so its outputs stay at the bound.
unsafe extern "C" fn buffer_size(this: This, size: *mut c_int, second: *mut c_int) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    if size.is_null() || second.is_null() {
        return BAD_ARGUMENT;
    }
    let bytes = if decoder.kind.is_audio() {
        let known = decoder.kind == Kind::Aac && decoder.channels.load(Relaxed) > 0;
        let bytes = if known { decoder.aac_frame() } else { PCM_SIZE };
        trace!(
            decoder,
            BufferSize, "GetOutputBufferSize \u{2192} {bytes} (PCM)"
        );
        bytes
    } else {
        let (w, h) = decoder.queues.lock_work().size();
        let bytes = w * h * 3 / 2;
        trace!(
            decoder,
            BufferSize, "GetOutputBufferSize \u{2192} {bytes} ({w}\u{d7}{h})"
        );
        bytes
    };
    // SAFETY: the game's variables.
    unsafe { (*size, *second) = (bytes as c_int, decoder.second_size()) };
    OK
}

/// Native texture mode: the client Buffer's data pointer is the NVNtexture object itself (capacity given as 8; Metroid Dread main+0x226c98: the texture
/// object embedded at +0x18 of a texture pool entry), plus the NVN device and a sync object (SetNvnDev / SetNvnSync). In the SDK, NnCodecConsumer draws
/// the decoded frame into that texture on the GPU and signals the sync when done; the host writes the texture storage on the CPU (as WriteTexels; the
/// replay layer re-uploads dirty pages), and the sync counts as done once written.
unsafe fn into_texture(decoder: &Decoder, i: usize, buffer: *mut c_void) -> c_int {
    let its = library();
    // SDK 4's Buffer has no sync object (Dark Souls Remastered's subsdk0 exports no GetNvnSync): the game reads the texture once GetOutputBuffer returns,
    // which the CPU write already satisfies
    static SYNC: OnceLock<usize> = OnceLock::new();
    let sync_of =
        *SYNC.get_or_init(|| symbol(c"_ZNK5movie6Buffer10GetNvnSyncEv").expose_provenance());
    // SAFETY: the game's Buffer; a texture is asked about before it is written, and the picture has the rows it is written from.
    unsafe {
        let (texture, capacity) = ((its.data)(buffer).cast::<c_void>(), (its.capacity)(buffer));
        if texture.is_null() || capacity < 8 {
            log(format_args!(
                "[RED] movie: client buffer in native-texture mode is {capacity} bytes, needs 8 (a texture object)"
            ));
            return BAD_ARGUMENT;
        }
        let (mut tw, mut th) = (0, 0);
        let none = std::ptr::null();
        let format = nvn_host_write_texture(texture, none, 0, 0, 0, &mut tw, &mut th);
        if format < 0 {
            log(format_args!(
                "[RED] movie: buffer data {texture:p} in native-texture mode is not a texture object"
            ));
            return BAD_ARGUMENT;
        }
        // BGRX8, BGRA8 and their sRGB forms (TRIANGLE STRATEGY): the SDK's consumer draws into the texture on the GPU, so the bytes follow its format
        let blue_first = (0x99..=0x9c).contains(&format);
        // Metroid Dread: RGBX8_SRGB
        let known = blue_first || matches!(format, 0x25 | 0x37 | 0x38 | 0x6d);
        if !known && once(&decoder.red_picture) {
            log(format_args!(
                "[RED] movie: client texture format {format:#x} is not RGBA8 / RGBX8 / BGRA8 / BGRX8 (sRGB included), writing in RGBA byte order"
            ));
        }
        let queues = decoder.queues.lock_work();
        let ((width, height), picture) = (queues.size(), queues.slots[i].picture);
        drop(queues);
        // No picture (an end-of-stream output): nothing is drawn and the texture keeps the last frame, as the SDK's consumer has no frame to draw. A black
        // frame here flashed at the end of every loop of Big Brain Academy: Brain vs. Brain's activity previews, which read the end-of-stream output's
        // buffer
        let frame = decoder.pictures[i].lock_work();
        let (w, h) = (
            width.min(tw.max(0) as usize),
            height.min(th.max(0) as usize),
        );
        if picture && frame.len() >= width * h * 4 && !frame.is_empty() {
            let mut swapped = decoder.swapped.lock_work();
            let mut pixels = &frame[..];
            if blue_first {
                // into a copy: the slot's picture stays RGBA for another GetOutputBuffer of the same slot
                swapped.clear();
                let its = frame[..width * h * 4].chunks_exact(4);
                swapped.extend(its.flat_map(|p| [p[2], p[1], p[0], p[3]]));
                pixels = &swapped;
            }
            let (at, w, h) = (pixels.as_ptr().cast(), w as c_int, h as c_int);
            nvn_host_write_texture(texture, at, w, h, width * 4, null_mut(), null_mut());
        }
        drop(frame);
        if sync_of != 0 {
            type SyncOf = unsafe extern "C" fn(*const c_void) -> *mut c_void;
            let sync = transmute::<usize, SyncOf>(sync_of)(buffer);
            if !sync.is_null() && nvn_host_signal_sync(sync) != 0 && once(&decoder.red_decode) {
                log(format_args!(
                    "[RED] movie: the buffer's sync object {sync:p} is not an NVNsync"
                ));
            }
        }
        trace!(
            decoder,
            GetOutput,
            "GetOutputBuffer index {i} \u{2192} texture {texture:p} ({tw}\u{d7}{th} format {format:#x}){}",
            if picture {
                ""
            } else {
                " (no picture: the texture keeps its last frame)"
            }
        );
    }
    // The SDK's texture mode returns the output index here: DecoderImpl::GetOutputBuffer calls CopyOutputBufferToClientTextureAndRelease
    // (MediaCodec::renderOutputBufferAndRelease), so a client never has to release it. Super Mario Party Jamboree's player (SDK 17.5.9) never calls
    // ReleaseOutputBufferIndex: holding all 16 video slots, the decoder stopped and the opening movie froze on its 16th picture. Metroid Dread (SDK
    // 11.4.3, which does the same) still releases each index. The host returns the slot later.
    let mut queues = decoder.queues.lock_work();
    let n = queues.return_rendered(i);
    let (queued, draining) = (queues.packets.len(), queues.drain.is_some());
    drop(queues);
    if n != 0 {
        trace!(
            decoder,
            Release,
            "GetOutputBuffer index {i}: {n} earlier rendered output{} returned ({queued} packets queued{})",
            if n > 1 { "s" } else { "" },
            draining_text(draining)
        );
        if queued != 0 || draining {
            decoder.ask();
        }
    }
    OK
}

fn draining_text(draining: bool) -> &'static str {
    if draining {
        ", H.264 pictures draining"
    } else {
        ""
    }
}

/// Writes one frame into the client's buffer: the decoded picture, or a black frame (video range Y 16, UV 128) when there is none (an end-of-stream
/// packet); a client texture keeps its last frame then.
unsafe extern "C" fn get_output(this: This, i: c_int, buffer: *mut c_void) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    let index = usize::try_from(i)
        .ok()
        .filter(|&i| i < outputs(decoder.kind));
    let Some(index) = index.filter(|_| !buffer.is_null()) else {
        return BAD_ARGUMENT;
    };
    if decoder.mode == TEXTURE {
        // SAFETY: the game's Buffer, here and below.
        return unsafe { into_texture(decoder, index, buffer) };
    }
    let its = library();
    let queues = decoder.queues.lock_work();
    let ((w, h), picture) = (queues.size(), queues.slots[index].picture);
    drop(queues);
    let frame = decoder.pictures[index].lock_work();
    let audio = decoder.kind.is_audio();
    let need = match (audio, picture) {
        (true, true) => frame.len(),
        (true, false) => 0, // an output without samples (end of stream) is empty
        (false, _) => w * h * 3 / 2,
    };
    // SAFETY: as above: the frame goes into the buffer's memory, which has room for it.
    unsafe {
        // The decoder writes from the start of the client's buffer. movie::Buffer::Data() is Base() + Offset() and Capacity() the whole buffer
        // (STEINS;GATE RE:BOOT's subsdk0), so a buffer whose read offset the client advanced was written past its end, over the guest heap: the range is
        // reset first. Not in native-texture mode, where Data() is the texture object the client points it at and nothing is written through it.
        (its.set_range)(buffer, 0, 0);
        let (mut capacity, to) = ((its.capacity)(buffer), (its.data)(buffer));
        // The SDK's CPU mode does not check the capacity: DecoderImpl::GetOutputBuffer (SDK 12.3 subsdk0+0x11c320) converts the frame into Buffer::Base() +
        // the codec buffer's offset whenever its secure-output flag (DecoderImpl+0x44) is clear, and fails with 0x3f1 only when that flag is set (the host
        // does not model that flag). An engine can rely on it: Chrome Engine's video thread (Dying Light, main+0x91188) points the Buffer at its own frame
        // memory with a capacity of 8 and copies the planes out of that memory afterwards, never reading the Buffer back; refused, every movie drew one
        // flat colour. So a buffer whose memory the guest has mapped for the whole frame takes it whatever capacity it states, as the SDK writes it. A frame
        // reaching unmapped guest pages is refused.
        let mapped = || dm_guest_unmapped(to.expose_provenance(), need) == 0;
        if !audio && !to.is_null() && capacity < need && mapped() {
            static SAID: AtomicBool = AtomicBool::new(false);
            if once(&SAID) {
                log(format_args!(
                    "[movie] the client's output buffer says {capacity} bytes, a frame is {need}: written whole, as the SDK's CPU mode does (it does not check the capacity)"
                ));
            }
            capacity = need;
        }
        if to.is_null() || capacity < need {
            if audio {
                log(format_args!(
                    "[RED] movie: client audio output buffer is {capacity} bytes, this packet needs {need}"
                ));
            } else {
                log(format_args!(
                    "[RED] movie: client output buffer is {capacity} bytes, a frame needs {need}"
                ));
            }
            (its.set_range)(buffer, 0, 0);
            return BAD_ARGUMENT;
        }
        if picture && !frame.is_empty() {
            copy_nonoverlapping(frame.as_ptr(), to, need.min(frame.len()));
        } else if !audio {
            to.write_bytes(16, w * h);
            to.add(w * h).write_bytes(128, need - w * h);
        }
        (its.set_range)(buffer, 0, need as c_int);
    }
    drop(frame);
    if audio {
        trace!(
            decoder,
            GetOutput, "GetOutputBuffer index {i} \u{2192} PCM {need} bytes"
        );
    } else {
        trace!(
            decoder,
            GetOutput,
            "GetOutputBuffer index {i} \u{2192} {need} bytes{}",
            if picture { "" } else { " (black frame)" }
        );
    }
    OK
}

unsafe extern "C" fn get_output_and_format(
    this: This,
    i: c_int,
    buffer: *mut c_void,
    data: *mut c_void,
) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    if !data.is_null() {
        decoder.format(MediaData(data));
    }
    // SAFETY: the same call.
    unsafe { get_output(this, i, buffer) }
}

/// Returns an output slot to the decoder, if the client holds it; queued packets decode again. One it does not hold (released already, or returned by a
/// Flush) is left alone: MediaCodec refuses it (-EACCES), and the SDK's texture mode reports that as success (DecoderImpl::ReleaseOutputBufferIndex, SDK
/// 17.5.9 subsdk0+0x123a0c), where a release after GetOutputBuffer meets an index already returned. Releasing it anyway freed a slot the decoder may
/// have filled again since.
unsafe extern "C" fn release_output(this: This, i: c_int) -> c_int {
    let Some(decoder) = decoder_of(&this) else {
        return NONE;
    };
    let index = usize::try_from(i)
        .ok()
        .filter(|&i| i < outputs(decoder.kind));
    let Some(index) = index else {
        return BAD_ARGUMENT;
    };
    let mut queues = decoder.queues.lock_work();
    let Slot { held, rendered, .. } = queues.slots[index];
    if held {
        queues.releases_rendered |= rendered; // this client releases what it rendered: its slots are left to it
        queues.slots[index].empty();
    }
    let (queued, draining) = (queues.packets.len(), queues.drain.is_some());
    drop(queues);
    trace!(
        decoder,
        Release,
        "release output index {i}{} ({queued} packets queued{})",
        if held {
            ""
        } else {
            ": not held by the client, nothing to release"
        },
        draining_text(draining)
    );
    // An H.264 drain waits for a free slot too: AI: THE SOMNIUM FILES (Unity 2017.4) held all 16 video slots when its logo movie's end-of-stream packet came,
    // the drain stopped with no packet queued, the last pictures and the end-of-stream flag never came out, and the game waited for the movie's end for good.
    // A picture can also become ready after the last packet without an end-of-stream flag: the pump takes it without flushing.
    if held && (queued != 0 || draining || decoder.kind == Kind::Avc) {
        decoder.ask();
    }
    OK
}

/// None.
extern "C" fn last_error(_: *mut Object) -> c_int {
    OK
}

on_big_stack! {
    construct_stub "pn_movie_construct" construct;
    construct_4_stub "pn_movie_construct_4" construct_4;
    construct_3_stub "pn_movie_construct_3" construct_3;
    destroy_stub "pn_movie_destroy" destroy;
    destroy_and_delete_stub "pn_movie_destroy_and_delete" destroy_and_delete;
    configure_stub "pn_movie_configure" configure;
    register_client_events_stub "pn_movie_register_client_events" register_client_events;
    start_stub "pn_movie_start" start;
    stop_stub "pn_movie_stop" stop;
    reset_stub "pn_movie_reset" reset;
    flush_stub "pn_movie_flush" flush;
    acquire_input_stub "pn_movie_acquire_input" acquire_input;
    get_input_stub "pn_movie_get_input" get_input;
    send_stub "pn_movie_send" send;
    acquire_output_stub "pn_movie_acquire_output" acquire_output;
    output_format_stub "pn_movie_output_format" output_format;
    buffer_format_stub "pn_movie_buffer_format" buffer_format;
    buffer_size_stub "pn_movie_buffer_size" buffer_size;
    get_output_stub "pn_movie_get_output" get_output;
    get_output_and_format_stub "pn_movie_get_output_and_format" get_output_and_format;
    release_output_stub "pn_movie_release_output" release_output;
    last_error_stub "pn_movie_last_error" last_error;
}

takeovers! { pn_hle_movie_force:
    c"_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi" => construct_stub, c"movie decoder: host implementation (no NVIDIA hardware decoder; VP8 / VP9 with libvpx, AVC with VideoToolbox)";
    c"_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeE" => construct_4_stub, c"movie decoder (SDK 4, no priority): host implementation";
    c"_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeE" => construct_4_stub, c"movie decoder (SDK 4, no priority, base-object constructor): host implementation";
    c"_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi" => construct_stub, c"movie decoder (SDK 11, priority, base-object constructor): host implementation";
    c"_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatE" => construct_3_stub, c"movie decoder (SDK 3, no mode or priority): host implementation";
    c"_ZN5movie7DecoderD2Ev" => destroy_stub, c"movie decoder destructor: frees the host object";
    c"_ZN5movie7DecoderD1Ev" => destroy_stub, c"movie decoder destructor (complete object): frees the host object";
    c"_ZN5movie7DecoderD0Ev" => destroy_and_delete_stub, c"movie decoder deleting destructor: frees the host object, then the object with operator delete";
    c"_ZN5movie7Decoder9ConfigureEPNS_9MediaDataE" => configure_stub, c"movie decoder configure";
    c"_ZN5movie7Decoder20RegisterClientEventsEPNS_13DecoderEventsE" => register_client_events_stub, c"movie decoder: register client events";
    c"_ZN5movie7Decoder5StartEv" => start_stub, c"movie decoder start: all inputs empty, notify the client";
    c"_ZN5movie7Decoder4StopEv" => stop_stub, c"movie decoder stop";
    c"_ZN5movie7Decoder5ResetEv" => reset_stub, c"movie decoder reset";
    c"_ZN5movie7Decoder5FlushEv" => flush_stub, c"movie decoder flush: all inputs and outputs returned";
    c"_ZN5movie7Decoder23AcquireInputBufferIndexEPiS1_" => acquire_input_stub, c"movie decoder: acquire a free input index";
    c"_ZN5movie7Decoder14GetInputBufferEiPNS_6BufferE" => get_input_stub, c"movie decoder: hand out an input buffer";
    c"_ZN5movie7Decoder24SendInputBufferForDecodeEiiilj" => send_stub, c"movie decoder: send a packet for decoding (VP8 / VP9 with libvpx, AVC with VideoToolbox)";
    c"_ZN5movie7Decoder24AcquireOutputBufferIndexEPiPlPjS1_" => acquire_output_stub, c"movie decoder: acquire a ready output index";
    c"_ZN5movie7Decoder15GetOutputFormatEPNS_9MediaDataE" => output_format_stub, c"movie decoder: output format (NV12)";
    c"_ZN5movie7Decoder21GetOutputBufferFormatEiPNS_9MediaDataE" => buffer_format_stub, c"movie decoder: output frame format (NV12)";
    c"_ZN5movie7Decoder19GetOutputBufferSizeEPiS1_" => buffer_size_stub, c"movie decoder: output buffer size (one NV12 frame)";
    c"_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferE" => get_output_stub, c"movie decoder: get a frame";
    c"_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferEPNS_9MediaDataE" => get_output_and_format_stub, c"movie decoder: get a frame with its format";
    c"_ZN5movie7Decoder24ReleaseOutputBufferIndexEi" => release_output_stub, c"movie decoder: release an output index (decodes queued packets again)";
    c"_ZN5movie7Decoder12GetLastErrorEv" => last_error_stub, c"movie decoder: last error (none)";
}
