// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's C implementation in engine/host/hle_codec.c.
//! `nn::codec`'s hardware Opus decoders. A console decodes them in the hwopus service (a game's sound and the audio of its
//! movies); the host has no such service and decodes with the software decoders the SDK brings.
//!
//! - The classes: `HardwareOpusDecoder` and `HardwareOpusMultiStreamDecoder` share their interfaces with the software classes, whose
//!   vtable slots match theirs one by one, so the constructor builds the software one in the game's object (0x30 of its 0x40 bytes,
//!   and 0x38 of 0x48). Their destructors are a bare `ret`.
//! - The C interfaces (Tears of the Kingdom, SDK 20.5.22; Unicorn Overlord, SDK 16.2.4, multi-stream): each call goes to the SDK's
//!   software interface, or, single-stream, to the game's own libopus ([`GameOpus`]). The decoder's state is the host's, kept by the address of the game's object ([`DECODERS`]), so the size of
//!   the game's type does not matter; the work buffer is the game's, sized for the software decoder.
//! - SDK 21's decoder manager: [`manager`].
//!
//! `peanuts-docs/reference/audio.md` tells what each game did without them.

mod manager;

use super::{ForceEntry, guest_sym, lock};
use rt_config::env_store::{opus_dump, opus_from_sdk};
use rt_config::log::{Hex, log};
use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::mem::transmute;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

unsafe extern "C" {
    /// `loader.c`. A `module_t` stays C's, but for its first field, the name.
    fn module_of(address: *const c_void) -> *const c_char;
}

/// The bytes for a software decoder's type, single or multi-stream: more than any SDK's (the multi-stream one is 0x28 in SDK 16.2.4).
const STATE: usize = 0x200;
/// Nintendo's header before a packet: the payload's size and the final range, 32 bits each, big-endian.
const HEADER: usize = 8;
// The SDK's results
const DECODE_ERROR: c_int = 4;
const SHORT_PACKET: c_int = 6;
const BAD_FORMAT: c_int = 8;

fn die(why: fmt::Arguments) -> ! {
    log(format_args!("FATAL {why}"));
    std::process::abort();
}

/// The SDK's function of a mangled name, looked up once.
macro_rules! sdk {
    ($name:literal, $type:ty) => {{
        static FOUND: OnceLock<$type> = OnceLock::new();
        *FOUND.get_or_init(|| {
            // SAFETY: a C string.
            let function = unsafe { guest_sym($name.as_ptr()) };
            if function.is_null() {
                die(format_args!("sdk lacks {}", $name.to_string_lossy()));
            }
            // SAFETY: the function of that name, whose type is `$type`.
            unsafe { transmute::<*mut c_void, $type>(function) }
        })
    }};
}

type Construct = unsafe extern "C" fn(*mut c_void);
type WorkSize = unsafe extern "C" fn(c_int, c_int) -> usize;
type MultiWorkSize = unsafe extern "C" fn(c_int, c_int, c_int, c_int) -> usize;
type Init = unsafe extern "C" fn(*mut c_void, c_int, c_int, *mut c_void, usize) -> c_int;
type MultiInit = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    c_int,
    c_int,
    c_int,
    *const u8,
    *mut c_void,
    usize,
) -> c_int;
type Act = unsafe extern "C" fn(*mut c_void);
type Get = unsafe extern "C" fn(*const c_void) -> c_int;
type Decode = unsafe extern "C" fn(
    *mut c_void,
    *mut usize,
    *mut c_int,
    *mut i16,
    usize,
    *const c_void,
    usize,
) -> c_int;

fn sdk_work_size() -> WorkSize {
    sdk!(c"_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii", WorkSize)
}
fn sdk_init() -> Init {
    sdk!(
        c"_ZN2nn5codec21InitializeOpusDecoderEPNS0_15OpusDecoderTypeEiiPvm",
        Init
    )
}
fn sdk_finalize() -> Act {
    sdk!(
        c"_ZN2nn5codec19FinalizeOpusDecoderEPNS0_15OpusDecoderTypeE",
        Act
    )
}
fn sdk_reset() -> Act {
    sdk!(
        c"_ZN2nn5codec16ResetOpusDecoderEPNS0_15OpusDecoderTypeE",
        Act
    )
}
fn sdk_decode() -> Decode {
    sdk!(
        c"_ZN2nn5codec21DecodeOpusInterleavedEPNS0_15OpusDecoderTypeEPmPiPsmPKvm",
        Decode
    )
}

/// Zeroed memory that game code works in, 16-byte aligned as `malloc`'s is.
struct Memory(Box<[UnsafeCell<u128>]>);
// SAFETY: this side only gives its address away.
unsafe impl Send for Memory {}
// SAFETY: as above.
unsafe impl Sync for Memory {}

impl Memory {
    fn new(bytes: usize) -> Self {
        let blocks = bytes.div_ceil(size_of::<u128>());
        Self((0..blocks).map(|_| UnsafeCell::new(0)).collect())
    }

    fn at(&self) -> *mut c_void {
        UnsafeCell::raw_get(self.0.as_ptr()).cast()
    }
}

/// libopus's own decoder, as a module of the game exports it.
///
/// The SDK's libopus (fixed point, its functions named `nncodecLibopus_*`) keeps its tables under libopus's plain names (`eMeans`,
/// `tf_select_table`, `silk_*`) with default visibility, and a name binds to the first module that defines it. In Hogwarts Legacy
/// that was main's own libopus 1.1-beta (floating point): the SDK's decoder read float tables as bytes, and every stream came out
/// 15-20 dB low with three of four CELT bands nearly gone. (`loader.c` binds those tables to the SDK's own since.) On a console
/// that code never runs. So where a game module exports the plain decoder, the C interface decodes with it; `DM_OPUS_SDK=1` keeps
/// the SDK's. Only a module other than the SDK counts: older ones (3.5.1, 5.5.0) export their own libopus under the plain names,
/// and their C interface decodes with it as it is.
struct GameOpus {
    size: GameSize,
    init: GameInit,
    decode: GameDecode,
    control: GameControl,
}
type GameSize = unsafe extern "C" fn(c_int) -> c_int;
type GameInit = unsafe extern "C" fn(*mut c_void, i32, c_int) -> c_int;
type GameDecode =
    unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int;
type GameControl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
const OPUS_RESET_STATE: c_int = 4028;

/// The game's libopus, when its C interface is to decode with that.
fn game_opus() -> Option<&'static GameOpus> {
    static FOUND: OnceLock<Option<GameOpus>> = OnceLock::new();
    FOUND.get_or_init(find_game_opus).as_ref()
}

fn find_game_opus() -> Option<GameOpus> {
    let names = [
        c"opus_decoder_get_size",
        c"opus_decoder_init",
        c"opus_decode",
        c"opus_decoder_ctl",
    ];
    // SAFETY: C strings.
    let functions = names.map(|name| unsafe { guest_sym(name.as_ptr()) });
    let module = |function: *mut c_void| {
        if function.is_null() {
            return None;
        }
        // SAFETY: a module's name is an array in it, and modules stay.
        unsafe {
            let name = module_of(function);
            (!name.is_null()).then(|| CStr::from_ptr(name))
        }
    };
    let theirs = functions.map(module);
    let game = theirs.iter().all(|m| m.is_some_and(|name| name != c"sdk"));
    let [size, init, decode, control] = functions;
    if !game || opus_from_sdk() {
        let own = if !decode.is_null() && !game {
            " (the plain opus_* names are the sdk's own)"
        } else {
            ""
        };
        log(format_args!(
            "codec: hardware Opus decoder through the sdk's software OpusDecoder{own}"
        ));
        return None;
    }
    log(format_args!(
        "codec: hardware Opus decoder through the game's own libopus (opus_decode exported by {})",
        theirs[2].unwrap_or_default().to_string_lossy()
    ));
    // SAFETY: libopus's functions of these names, none null.
    unsafe {
        Some(GameOpus {
            size: transmute::<*mut c_void, GameSize>(size),
            init: transmute::<*mut c_void, GameInit>(init),
            decode: transmute::<*mut c_void, GameDecode>(decode),
            control: transmute::<*mut c_void, GameControl>(control),
        })
    }
}

/// What the host keeps for a decoder of the C interfaces.
enum Decoder {
    /// The state of the SDK's software decoder, single or multi-stream.
    Sdk(Memory),
    /// The state of the game's libopus.
    Game {
        state: Memory,
        rate: c_int,
        channels: c_int,
    },
}

/// By the address of the game's object. The decoders of a manager are apart ([`manager`]).
static DECODERS: Mutex<BTreeMap<usize, Arc<Decoder>>> = Mutex::new(BTreeMap::new());

fn decoder(object: *const c_void) -> Option<Arc<Decoder>> {
    lock(&DECODERS).get(&object.addr()).cloned()
}

/// Makes the state the SDK is to start in; a game that initializes its object again keeps the one there is.
fn add_sdk_decoder(object: *const c_void) {
    let new = || Arc::new(Decoder::Sdk(Memory::new(STATE)));
    lock(&DECODERS).entry(object.addr()).or_insert_with(new);
}

fn not_initialized(object: *const c_void) -> ! {
    die(format_args!(
        "Opus decoder {object:p} was not initialized by the host"
    ))
}

/// Calls the SDK's software decoder with the state of the game's `object`.
fn with_sdk<T>(object: *const c_void, call: impl FnOnce(*mut c_void) -> T) -> T {
    match decoder(object).as_deref() {
        Some(Decoder::Sdk(state)) => call(state.at()),
        _ => not_initialized(object),
    }
}

/// Ends the software decoder of `object`, if it has one, with the SDK's `finalize`.
fn end(object: *const c_void, finalize: impl FnOnce() -> Act) {
    let old = lock(&DECODERS).remove(&object.addr());
    if let Some(Decoder::Sdk(state)) = old.as_deref() {
        // SAFETY: a state the SDK initialized.
        unsafe { finalize()(state.at()) };
    }
}

// ---------- The classes ----------

unsafe extern "C" fn construct(object: *mut c_void, _option: c_int) {
    if object.is_null() {
        return;
    }
    let construct = sdk!(c"_ZN2nn5codec11OpusDecoderC1Ev", Construct);
    // SAFETY: the game's object, larger than the software one.
    unsafe { construct(object) }
}

/// Without it Hyrule Warriors: Age of Calamity (SDK 9.6.0, multi-stream sound) never finished its first sound stream, and its main
/// thread waited for that forever.
unsafe extern "C" fn multi_construct(object: *mut c_void, _option: c_int) {
    if object.is_null() {
        return;
    }
    let construct = sdk!(c"_ZN2nn5codec22OpusMultiStreamDecoderC1Ev", Construct);
    // SAFETY: as in `construct`.
    unsafe { construct(object) }
}

/// The class's `Finalize` called by name, not through the vtable (Portal Knights, SDK 9.3.1). The SDK's `Initialize` hands the
/// C object at +8 of the class's to [`initialize`], so the decoder's state is the host's, and the SDK's own `Finalize` would go
/// through the hwopus session a console has there.
unsafe extern "C" fn class_finalize(object: *mut c_void) {
    if object.is_null() {
        return;
    }
    finalize(object.wrapping_byte_add(8));
}

// ---------- The C interface ----------

unsafe extern "C" fn work_size(rate: c_int, channels: c_int, _option: c_int) -> usize {
    // SAFETY: the SDK's function.
    unsafe { sdk_work_size()(rate, channels) }
}

/// SDK 11's form, without the option.
unsafe extern "C" fn work_size_sdk11(rate: c_int, channels: c_int) -> usize {
    // SAFETY: as above.
    unsafe { sdk_work_size()(rate, channels) }
}

unsafe extern "C" fn initialize(
    object: *mut c_void,
    rate: c_int,
    channels: c_int,
    work: *mut c_void,
    size: usize,
    _option: c_int,
) -> c_int {
    if object.is_null() {
        return DECODE_ERROR;
    }
    static SAID: AtomicU32 = AtomicU32::new(0);
    let game = game_opus();
    let result = match game {
        Some(opus) => initialize_game(opus, object, rate, channels),
        None => {
            if work.is_null() {
                return DECODE_ERROR;
            }
            add_sdk_decoder(object);
            // SAFETY: the host's state, and the game's work buffer of `size` bytes.
            with_sdk(object, |state| unsafe {
                sdk_init()(state, rate, channels, work, size)
            })
        }
    };
    if SAID.fetch_add(1, Relaxed) < 16 {
        let by = match game {
            Some(_) => "the game's libopus",
            None => "software OpusDecoder",
        };
        log(format_args!(
            "codec: hardware Opus decoder {object:p}: {rate} Hz, {channels} channels, work buffer {}: result {} ({by})",
            Hex(size as u64),
            Hex(result as u32 as u64),
        ));
    }
    result
}

fn initialize_game(opus: &GameOpus, object: *mut c_void, rate: c_int, channels: c_int) -> c_int {
    if let Some(Decoder::Sdk(_)) = decoder(object).as_deref() {
        die(format_args!("Opus decoder {object:p} initialized twice"));
    }
    // SAFETY: libopus's functions, and the memory it asks for.
    let state = unsafe {
        let size = usize::try_from((opus.size)(channels)).unwrap_or(0);
        let state = (size > 0).then(|| Memory::new(size));
        state.filter(|state| (opus.init)(state.at(), rate, channels) == 0)
    };
    let Some(state) = state else {
        // none is left behind: its calls answer as for one never initialized
        lock(&DECODERS).remove(&object.addr());
        return BAD_FORMAT;
    };
    let new = Decoder::Game {
        state,
        rate,
        channels,
    };
    lock(&DECODERS).insert(object.addr(), Arc::new(new));
    0
}

/// Serves the older interface and the manager's.
extern "C" fn finalize(object: *mut c_void) {
    if !manager::finalize_decoder(object) {
        end(object, sdk_finalize);
    }
}

/// Serves the older interface and the manager's.
extern "C" fn reset(object: *mut c_void) {
    if manager::reset_decoder(object) {
        return;
    }
    match (decoder(object).as_deref(), game_opus()) {
        (Some(Decoder::Game { state, .. }), Some(opus)) => {
            // SAFETY: a state of the game's libopus.
            unsafe { (opus.control)(state.at(), OPUS_RESET_STATE) };
        }
        // its initialization failed
        (_, Some(_)) => {}
        // SAFETY: a state the SDK initialized.
        (_, None) => with_sdk(object, |state| unsafe { sdk_reset()(state) }),
    }
}

/// The rate and channel count of a decoder on the game's libopus, 0 when its initialization failed; `None` on the SDK's.
fn game_format(object: *const c_void) -> Option<(c_int, c_int)> {
    game_opus()?;
    Some(match decoder(object).as_deref() {
        Some(&Decoder::Game { rate, channels, .. }) => (rate, channels),
        _ => (0, 0),
    })
}

extern "C" fn sample_rate(object: *const c_void) -> c_int {
    if let Some((rate, _)) = game_format(object) {
        return rate;
    }
    let get = sdk!(
        c"_ZN2nn5codec24GetOpusDecoderSampleRateEPKNS0_15OpusDecoderTypeE",
        Get
    );
    // SAFETY: a state the SDK initialized.
    with_sdk(object, |state| unsafe { get(state) })
}

extern "C" fn channel_count(object: *const c_void) -> c_int {
    if let Some((_, channels)) = game_format(object) {
        return channels;
    }
    let get = sdk!(
        c"_ZN2nn5codec26GetOpusDecoderChannelCountEPKNS0_15OpusDecoderTypeE",
        Get
    );
    // SAFETY: a state the SDK initialized.
    with_sdk(object, |state| unsafe { get(state) })
}

unsafe extern "C" fn decode(
    object: *mut c_void,
    consumed: *mut usize,
    samples: *mut c_int,
    out: *mut i16,
    out_size: usize,
    input: *const c_void,
    in_size: usize,
) -> c_int {
    if object.is_null() || out.is_null() {
        return DECODE_ERROR;
    }
    // SAFETY: the game's buffers of these sizes; `consumed` and `samples` are null or its variables.
    unsafe {
        let result = match game_opus() {
            Some(opus) => {
                let packet: &[u8] = if input.is_null() {
                    &[]
                } else {
                    std::slice::from_raw_parts(input.cast(), in_size)
                };
                match decode_game(opus, object, packet, out, out_size) {
                    Ok((used, got)) => {
                        if let Some(consumed) = consumed.as_mut() {
                            *consumed = used;
                        }
                        if let Some(samples) = samples.as_mut() {
                            *samples = got;
                        }
                        0
                    }
                    Err(error) => error,
                }
            }
            None => with_sdk(object, |state| {
                sdk_decode()(state, consumed, samples, out, out_size, input, in_size)
            }),
        };
        let frame = (result == 0).then(|| samples.as_ref().copied()).flatten();
        if let Some(frame) = frame {
            dump(object, input.cast(), in_size, out, frame);
        }
        count(input.cast(), in_size, result != 0, frame);
        result
    }
}

/// Takes a packet with its header, as the SDK's `DecodeOpusInterleaved` does: the bytes used and the samples of a channel.
///
/// # Safety
/// `out` has `out_size` bytes.
unsafe fn decode_game(
    opus: &GameOpus,
    object: *const c_void,
    packet: &[u8],
    out: *mut i16,
    out_size: usize,
) -> Result<(usize, c_int), c_int> {
    let decoder = decoder(object);
    let Some(Decoder::Game {
        state, channels, ..
    }) = decoder.as_deref()
    else {
        return Err(DECODE_ERROR); // its initialization failed
    };
    let payload = payload(packet).ok_or(SHORT_PACKET)?;
    let room = out_size / size_of::<i16>() / *channels as usize;
    // SAFETY: a state of this libopus, the payload, and the room for so many samples of each channel.
    let samples = unsafe {
        (opus.decode)(
            state.at(),
            payload.as_ptr(),
            payload.len() as i32,
            out,
            room as c_int,
            0,
        )
    };
    match samples {
        0.. => Ok((HEADER + payload.len(), samples)),
        _ => Err(DECODE_ERROR),
    }
}

/// The payload behind Nintendo's header, when all of it is there.
fn payload(packet: &[u8]) -> Option<&[u8]> {
    let (size, _) = packet.split_first_chunk()?;
    packet
        .get(HEADER..)?
        .get(..u32::from_be_bytes(*size) as usize)
}

/// The bandwidth a packet is coded in, by the configuration in its first byte (RFC 6716, 3.1): an index into [`BANDS`].
fn band(first: u8) -> usize {
    match first >> 3 {
        0..=3 | 16..=19 => 0,
        4..=7 => 1,
        8..=11 | 20..=23 => 2,
        12..=13 | 24..=27 => 3,
        _ => 4,
    }
}
const BANDS: [&str; 5] = [
    "narrowband",
    "mediumband",
    "wideband",
    "superwideband",
    "fullband",
];

/// Every 2000 packets, a line with their bandwidths, failures and output: it tells a band-limited encode from a decode that
/// loses the top.
///
/// # Safety
/// `input` is null or has `size` bytes.
unsafe fn count(input: *const u8, size: usize, failed: bool, samples: Option<c_int>) {
    static COUNT: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
    static PACKETS: AtomicU64 = AtomicU64::new(0);
    static FAILED: AtomicU64 = AtomicU64::new(0);
    static SAMPLES: AtomicU64 = AtomicU64::new(0);
    if !input.is_null() && size > HEADER {
        // SAFETY: a byte behind the header.
        let first = unsafe { input.add(HEADER).read() };
        COUNT[band(first)].fetch_add(1, Relaxed);
    }
    if failed {
        FAILED.fetch_add(1, Relaxed);
    }
    SAMPLES.fetch_add(samples.unwrap_or(0) as u64, Relaxed);
    let packets = PACKETS.fetch_add(1, Relaxed) + 1;
    if packets % 2000 == 0 {
        let bands: Vec<String> = BANDS
            .iter()
            .zip(&COUNT)
            .map(|(name, n)| format!("{name} {}", n.load(Relaxed)))
            .collect();
        log(format_args!(
            "codec: Opus packets {packets}: {}; failed {}; {} samples a channel out",
            bands.join(", "),
            FAILED.load(Relaxed),
            SAMPLES.load(Relaxed),
        ));
    }
}

/// `DM_OPUS_DUMP=<file>`: each decode as "OPKT", the decoder's address (64-bit), rate, channels, packet bytes, samples and 0
/// (32-bit each), the packet, the PCM.
///
/// # Safety
/// `input` has `size` bytes, and `out` `samples` samples of each channel.
unsafe fn dump(
    object: *const c_void,
    input: *const u8,
    size: usize,
    out: *const i16,
    samples: c_int,
) {
    if input.is_null() || out.is_null() {
        return;
    }
    static FILE: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    let Some(file) = FILE.get_or_init(|| Some(Mutex::new(File::create(opus_dump()?).ok()?))) else {
        return;
    };
    let (rate, channels) = (sample_rate(object), channel_count(object));
    let mut record = b"OPKT".to_vec();
    record.extend((object.addr() as u64).to_ne_bytes());
    for value in [rate, channels, size as i32, samples, 0] {
        record.extend(value.to_ne_bytes());
    }
    let pcm = samples.max(0) as usize * channels.max(0) as usize * size_of::<i16>();
    // SAFETY: by the contract.
    unsafe {
        record.extend(std::slice::from_raw_parts(input, size));
        record.extend(std::slice::from_raw_parts(out.cast::<u8>(), pcm));
    }
    let _ = lock(file).write_all(&record);
}

// ---------- The C interface, multi-stream ----------

unsafe extern "C" fn multi_work_size(
    rate: c_int,
    channels: c_int,
    streams: c_int,
    stereo: c_int,
) -> usize {
    let size = sdk!(
        c"_ZN2nn5codec39GetOpusMultiStreamDecoderWorkBufferSizeEiiii",
        MultiWorkSize
    );
    // SAFETY: the SDK's function.
    unsafe { size(rate, channels, streams, stereo) }
}

/// SDK 12's form, with an option.
unsafe extern "C" fn multi_work_size_sdk12(
    rate: c_int,
    channels: c_int,
    streams: c_int,
    stereo: c_int,
    _option: c_int,
) -> usize {
    // SAFETY: as above.
    unsafe { multi_work_size(rate, channels, streams, stereo) }
}

unsafe extern "C" fn multi_initialize(
    object: *mut c_void,
    rate: c_int,
    channels: c_int,
    streams: c_int,
    stereo: c_int,
    mapping: *const u8,
    work: *mut c_void,
    size: usize,
    _option: c_int,
) -> c_int {
    if object.is_null() || mapping.is_null() || work.is_null() {
        return DECODE_ERROR;
    }
    let init = sdk!(
        c"_ZN2nn5codec32InitializeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeEiiiiPKhPvm",
        MultiInit
    );
    add_sdk_decoder(object);
    // SAFETY: the host's state, and the game's buffers.
    with_sdk(object, |state| unsafe {
        init(state, rate, channels, streams, stereo, mapping, work, size)
    })
}

extern "C" fn multi_finalize(object: *mut c_void) {
    end(object, || {
        sdk!(
            c"_ZN2nn5codec30FinalizeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE",
            Act
        )
    });
}

extern "C" fn multi_sample_rate(object: *const c_void) -> c_int {
    let get = sdk!(
        c"_ZN2nn5codec35GetOpusMultiStreamDecoderSampleRateEPKNS0_26OpusMultiStreamDecoderTypeE",
        Get
    );
    // SAFETY: a state the SDK initialized, here and in the three below.
    with_sdk(object, |state| unsafe { get(state) })
}

extern "C" fn multi_channel_count(object: *const c_void) -> c_int {
    let get = sdk!(
        c"_ZN2nn5codec37GetOpusMultiStreamDecoderChannelCountEPKNS0_26OpusMultiStreamDecoderTypeE",
        Get
    );
    // SAFETY: as above.
    with_sdk(object, |state| unsafe { get(state) })
}

extern "C" fn multi_stream_count(object: *const c_void) -> c_int {
    let get = sdk!(
        c"_ZN2nn5codec41GetOpusMultiStreamDecoderTotalStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE",
        Get
    );
    // SAFETY: as above.
    with_sdk(object, |state| unsafe { get(state) })
}

extern "C" fn multi_stereo_count(object: *const c_void) -> c_int {
    let get = sdk!(
        c"_ZN2nn5codec42GetOpusMultiStreamDecoderStereoStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE",
        Get
    );
    // SAFETY: as above.
    with_sdk(object, |state| unsafe { get(state) })
}

extern "C" fn multi_reset(object: *mut c_void) {
    let reset = sdk!(
        c"_ZN2nn5codec27ResetOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE",
        Act
    );
    // SAFETY: a state the SDK initialized.
    with_sdk(object, |state| unsafe { reset(state) })
}

unsafe extern "C" fn multi_decode(
    object: *mut c_void,
    consumed: *mut usize,
    samples: *mut c_int,
    out: *mut i16,
    out_size: usize,
    input: *const c_void,
    in_size: usize,
) -> c_int {
    if object.is_null() || out.is_null() {
        return DECODE_ERROR;
    }
    let decode = sdk!(
        c"_ZN2nn5codec32DecodeOpusMultiStreamInterleavedEPNS0_26OpusMultiStreamDecoderTypeEPmPiPsmPKvm",
        Decode
    );
    // SAFETY: a state the SDK initialized, and the game's buffers.
    with_sdk(object, |state| unsafe {
        decode(state, consumed, samples, out, out_size, input, in_size)
    })
}

/// The hardware's decode time of the last frame (`nn::TimeSpan`): the software decoder runs on the caller's thread.
extern "C" fn multi_processing_time(_object: *const c_void) -> i64 {
    0
}

// ---------- The takeovers ----------

/// What `HLE_FORCE_BIG` of `hle.h` registers: a stub that runs the hook on this thread's big host stack (`rt-scheduler`
/// `big_stack.rs`). The Witcher 3 calls these from a thread with a 4 KB stack, and they log. Off Android it is the hook itself.
macro_rules! on_big_stack {
    ($($stub:ident $symbol:literal $hook:path;)*) => {$(
        #[cfg(target_os = "android")]
        std::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".hidden ", $symbol),
            concat!(".globl ", $symbol),
            concat!($symbol, ":"),
            "adrp x16, {hook}",
            "add x16, x16, :lo12:{hook}",
            "b dm_bigstack_enter",
            hook = sym $hook,
        );
        #[cfg(target_os = "android")]
        unsafe extern "C" {
            #[link_name = $symbol]
            fn $stub();
        }
        #[cfg(not(target_os = "android"))]
        use $hook as $stub;
    )*};
}

on_big_stack! {
    initialize_big "pn_opus_initialize_bs" initialize;
    sample_rate_big "pn_opus_sample_rate_bs" sample_rate;
    channel_count_big "pn_opus_channel_count_bs" channel_count;
    reset_big "pn_opus_reset_bs" reset;
    decode_big "pn_opus_decode_bs" decode;
    enqueue_big "pn_opus_enqueue_bs" manager::enqueue;
    execute_big "pn_opus_execute_bs" manager::execute;
    dequeue_big "pn_opus_dequeue_bs" manager::dequeue;
}

const fn takeover(name: &'static CStr, why: &'static CStr, function: *const c_void) -> ForceEntry {
    ForceEntry {
        name: name.as_ptr(),
        function,
        why: why.as_ptr(),
    }
}

/// The loader reads the section as an array (`plat.h` `plat_table`). The host links with `-u pn_opus_force`, which takes this file
/// out of the archive.
#[unsafe(no_mangle)]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swforce"))]
static pn_opus_force: [ForceEntry; 33] = [
    takeover(
        c"_ZN2nn5codec19HardwareOpusDecoderC1Ei",
        c"hwopus service; replaced by the SDK software OpusDecoder (same IOpusDecoder virtual interface)",
        construct as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec36GetHardwareOpusDecoderWorkBufferSizeEiii",
        c"hwopus service; work buffer computed for the software decoder",
        work_size as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec36GetHardwareOpusDecoderWorkBufferSizeEii",
        c"hwopus service; work buffer computed for the software decoder (SDK 11 two-argument version)",
        work_size_sdk11 as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec29InitializeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEiiPvmi",
        c"hwopus service; replaced by the software OpusDecoder",
        initialize_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec27FinalizeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; software OpusDecoder",
        finalize as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec19HardwareOpusDecoder8FinalizeEv",
        c"hwopus service; software OpusDecoder",
        class_finalize as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec32GetHardwareOpusDecoderSampleRateEPKNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; software OpusDecoder",
        sample_rate_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec34GetHardwareOpusDecoderChannelCountEPKNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; software OpusDecoder",
        channel_count_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec24ResetHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; software OpusDecoder",
        reset_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec33DecodeOpusInterleavedWithHardwareEPNS0_23HardwareOpusDecoderTypeEPmPiPsmPKvm",
        c"hwopus service; software OpusDecoder",
        decode_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec30HardwareOpusMultiStreamDecoderC1Ei",
        c"hwopus service; replaced by the SDK software OpusMultiStreamDecoder (same virtual interface)",
        multi_construct as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiii",
        c"hwopus service; work buffer computed for the software decoder",
        multi_work_size as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiiii",
        c"hwopus service; work buffer computed for the software decoder",
        multi_work_size_sdk12 as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec40InitializeHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeEiiiiPKhPvmi",
        c"hwopus service; replaced by the software OpusMultiStreamDecoder",
        multi_initialize as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec38FinalizeHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_finalize as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec43GetHardwareOpusMultiStreamDecoderSampleRateEPKNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_sample_rate as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec45GetHardwareOpusMultiStreamDecoderChannelCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_channel_count as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec49GetHardwareOpusMultiStreamDecoderTotalStreamCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_stream_count as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec50GetHardwareOpusMultiStreamDecoderStereoStreamCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_stereo_count as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec35ResetHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_reset as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec44DecodeOpusMultiStreamInterleavedWithHardwareEPNS0_34HardwareOpusMultiStreamDecoderTypeEPmPiPsmPKvm",
        c"hwopus service; software OpusMultiStreamDecoder",
        multi_decode as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderProcessingTimeEPKNS0_34HardwareOpusMultiStreamDecoderTypeE",
        c"hwopus service; no hardware decode time",
        multi_processing_time as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec43GetHardwareOpusDecoderManagerWorkBufferSizeEiiNS_8TimeSpanEii",
        c"hwopus service; the host keeps the manager's state, the work buffer is not used",
        manager::work_size as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec36InitializeHardwareOpusDecoderManagerEPNS0_30HardwareOpusDecoderManagerTypeEPNS_2os15SystemEventTypeEiiNS_8TimeSpanEiiPvm",
        c"hwopus service; decoded by the software OpusDecoder in ExecuteHardwareOpusDecoderDecoding",
        manager::initialize as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec34FinalizeHardwareOpusDecoderManagerEPNS0_30HardwareOpusDecoderManagerTypeE",
        c"hwopus service; host manager state",
        manager::finalize as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec46GetHardwareOpusDecoderManagerFreeIoBufferCountEPKNS0_30HardwareOpusDecoderManagerTypeE",
        c"hwopus service; host manager state",
        manager::free_buffers as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec29InitializeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEiiNS_8TimeSpanEPNS0_30HardwareOpusDecoderManagerTypeE",
        c"hwopus service; replaced by the software OpusDecoder (manager form)",
        manager::initialize_decoder as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec36EnqueueOpusDataToHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEPmPKvm",
        c"hwopus service; queued for ExecuteHardwareOpusDecoderDecoding",
        enqueue_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec34ExecuteHardwareOpusDecoderDecodingEPNS0_30HardwareOpusDecoderManagerTypeE",
        c"hwopus service; the software OpusDecoder decodes the waiting packets here",
        execute_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec48DequeuePcmInterleavedDataFromHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEPiPsm",
        c"hwopus service; frames the software OpusDecoder decoded",
        dequeue_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec47GetHardwareOpusDecoderWaitingDecodeRequestCountEPKNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; packets not yet decoded",
        manager::waiting as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec49GetHardwareOpusDecoderExecutingDecodeRequestCountEPKNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; Execute decodes synchronously, none run in the background",
        manager::executing as *const c_void,
    ),
    takeover(
        c"_ZN2nn5codec49GetHardwareOpusDecoderCompletedDecodeRequestCountEPKNS0_23HardwareOpusDecoderTypeE",
        c"hwopus service; decoded frames not yet dequeued",
        manager::completed as *const c_void,
    ),
];
