// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's C implementation in engine/host/hle_codec.c.
//! SDK 21's hardware Opus decoder manager (Xenoblade Chronicles 2's Switch 2 Edition, SDK 21.4.4).
//!
//! A manager owns decoders and lends I/O buffers. The game enqueues one packet a call, calls Execute once per audio frame, waits
//! for the manager's event and dequeues as many frames as are completed. Here Execute decodes every waiting packet with the SDK's
//! software decoder on the caller's thread and then signals the event, so a request is never "executing"; it holds its I/O buffer
//! from Enqueue to Dequeue. Without this the SDK opened hwopus itself and aborted with 0xe15.

use super::*;
use std::collections::VecDeque;
use std::sync::Weak;

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_system_event_binding(event: *mut c_void) -> u64;
    safe fn hle_signal_system_event_binding(binding: u64) -> c_int;
}

/// The answer to every request that cannot be taken.
const REFUSED: c_int = 0x3a6f;
/// The largest packet with its header: a 20 ms frame of at most 6 streams is far below it.
const MAX_PACKET: usize = 0x1800;
/// The values of the largest frame: 60 ms of stereo at 48 kHz.
const MAX_FRAME: usize = 960 * 2 * 3;
/// The samples of a channel in a frame that could not be decoded: 20 ms at 48 kHz.
const SILENT: usize = 960;

struct Manager {
    /// The game's `SystemEventType`.
    event: *mut c_void,
    buffers: c_int,
    requests: Mutex<Requests>,
}
// SAFETY: the event is only handed to the host's own functions, which any thread may call.
unsafe impl Send for Manager {}
// SAFETY: as above.
unsafe impl Sync for Manager {}

struct Requests {
    /// In the order Execute takes them.
    decoders: Vec<Queue>,
    /// The I/O buffers lent, one a request.
    used: c_int,
}

/// The requests of one decoder.
struct Queue {
    decoder: Arc<ManagedDecoder>,
    waiting: VecDeque<Vec<u8>>,
    completed: VecDeque<Frame>,
}

struct Frame {
    samples: c_int,
    pcm: Vec<i16>,
}

struct ManagedDecoder {
    state: Memory,
    _work: Memory,
    channels: usize,
    /// Gone when the game finalized the manager first.
    manager: Weak<Manager>,
}

/// By the address of the game's object, apart from [`DECODERS`]: Finalize and Reset serve both interfaces and look here first.
/// When both were in one untyped table, Reset took a decoder of the older interface for one of these and wiped the game's libopus
/// state: Ocarina of Time's sound streams decoded to silence (0.3.12).
static MANAGED: Mutex<BTreeMap<usize, Arc<ManagedDecoder>>> = Mutex::new(BTreeMap::new());

fn managed(object: *const c_void) -> Arc<ManagedDecoder> {
    let found = lock(&MANAGED).get(&object.addr()).cloned();
    found.unwrap_or_else(|| not_initialized(object))
}

impl Requests {
    fn queue(&mut self, decoder: &Arc<ManagedDecoder>) -> Option<&mut Queue> {
        let mut queues = self.decoders.iter_mut();
        queues.find(|q| Arc::ptr_eq(&q.decoder, decoder))
    }

    /// Drops every request of a decoder; their I/O buffers are free again.
    fn clear(&mut self, decoder: &Arc<ManagedDecoder>) {
        if let Some(queue) = self.queue(decoder) {
            let held = queue.waiting.len() + queue.completed.len();
            queue.waiting.clear();
            queue.completed.clear();
            self.used -= held as c_int;
        }
    }
}

/// The manager in the game's object. The game tells an initialized one by the first word, so that holds it.
///
/// # Safety
/// `object` is a `HardwareOpusDecoderManagerType` that [`initialize`] was given.
unsafe fn manager(object: *const c_void) -> Arc<Manager> {
    // SAFETY: the word is null or what `initialize` stored, whose count this raises.
    unsafe {
        let manager = object.cast::<*const Manager>().read_unaligned();
        if manager.is_null() {
            die(format_args!(
                "Opus decoder manager {object:p} was not initialized by the host"
            ));
        }
        Arc::increment_strong_count(manager);
        Arc::from_raw(manager)
    }
}

/// The host keeps the manager's state: the work buffer is not used.
pub extern "C" fn work_size(_: c_int, _: c_int, _: i64, _: c_int, _: c_int) -> usize {
    0x1000
}

pub unsafe extern "C" fn initialize(
    object: *mut c_void,
    event: *mut c_void,
    _rate: c_int,
    _channels: c_int,
    _frame: i64,
    _decoders: c_int,
    buffers: c_int,
    _work: *mut c_void,
    _size: usize,
) -> c_int {
    if object.is_null() || event.is_null() {
        return REFUSED;
    }
    let manager = Arc::new(Manager {
        event,
        buffers,
        requests: Mutex::new(Requests {
            decoders: Vec::new(),
            used: 0,
        }),
    });
    // SAFETY: the game's objects. The SDK creates the event here, and the game destroys it after the manager.
    unsafe {
        hle_bind_system_event(event, 1);
        object
            .cast::<*const Manager>()
            .write_unaligned(Arc::into_raw(manager));
    }
    0
}

pub unsafe extern "C" fn finalize(object: *mut c_void) {
    if object.is_null() {
        return;
    }
    // SAFETY: the word is null or what `initialize` stored, which this takes back.
    unsafe {
        // The guest supplies byte storage, with no host pointer alignment guarantee.
        let slot = object.cast::<*const Manager>();
        let manager = slot.read_unaligned();
        slot.write_unaligned(std::ptr::null());
        if !manager.is_null() {
            drop(Arc::from_raw(manager));
        }
    }
}

pub unsafe extern "C" fn free_buffers(object: *const c_void) -> c_int {
    if object.is_null() {
        return 0;
    }
    // SAFETY: the game's manager.
    let manager = unsafe { manager(object) };
    let used = lock(&manager.requests).used;
    manager.buffers.wrapping_sub(used)
}

pub unsafe extern "C" fn initialize_decoder(
    object: *mut c_void,
    rate: c_int,
    channels: c_int,
    _frame: i64,
    of: *const c_void,
) -> c_int {
    if object.is_null() || of.is_null() {
        return REFUSED;
    }
    // SAFETY: the game's manager; the SDK's functions, with memory of the sizes they ask for.
    let (manager, state, work, result) = unsafe {
        let manager = manager(of);
        let size = sdk_work_size()(rate, channels);
        let (state, work) = (Memory::new(STATE), Memory::new(size));
        let result = sdk_init()(state.at(), rate, channels, work.at(), size);
        (manager, state, work, result)
    };
    if result != 0 {
        return result;
    }
    let decoder = Arc::new(ManagedDecoder {
        state,
        _work: work,
        channels: channels.max(0) as usize,
        manager: Arc::downgrade(&manager),
    });
    let before = lock(&MANAGED).insert(object.addr(), decoder.clone());
    if before.is_some() {
        die(format_args!(
            "Opus decoder {object:p} initialized twice without Finalize"
        ));
    }
    lock(&manager.requests).decoders.push(Queue {
        decoder,
        waiting: VecDeque::new(),
        completed: VecDeque::new(),
    });
    0
}

/// False when `object` is no manager's decoder.
pub fn finalize_decoder(object: *const c_void) -> bool {
    let Some(decoder) = lock(&MANAGED).remove(&object.addr()) else {
        return false;
    };
    if let Some(manager) = decoder.manager.upgrade() {
        let mut requests = lock(&manager.requests);
        requests.clear(&decoder);
        let mut queues = requests.decoders.iter();
        if let Some(at) = queues.position(|q| Arc::ptr_eq(&q.decoder, &decoder)) {
            requests.decoders.swap_remove(at);
        }
    }
    // SAFETY: a state the SDK initialized, which nothing decodes in any more.
    unsafe { sdk_finalize()(decoder.state.at()) };
    true
}

/// False when `object` is no manager's decoder.
pub fn reset_decoder(object: *const c_void) -> bool {
    let Some(decoder) = lock(&MANAGED).get(&object.addr()).cloned() else {
        return false;
    };
    let manager = decoder.manager.upgrade();
    // held for the reset too, so that Execute does not decode meanwhile
    let mut requests = manager.as_ref().map(|m| lock(&m.requests));
    if let Some(requests) = &mut requests {
        requests.clear(&decoder);
    }
    // SAFETY: a state the SDK initialized.
    unsafe { sdk_reset()(decoder.state.at()) };
    true
}

pub unsafe extern "C" fn enqueue(
    object: *mut c_void,
    consumed: *mut usize,
    input: *const c_void,
    size: usize,
) -> c_int {
    if object.is_null() {
        return REFUSED;
    }
    let decoder = managed(object);
    // SAFETY: null or the game's variable.
    let consumed = unsafe { consumed.as_mut() };
    let taken = match decoder.manager.upgrade() {
        // SAFETY: the game's packet of `size` bytes.
        Some(manager) => unsafe { take(&manager, &decoder, input.cast(), size) },
        None => false,
    };
    if let Some(consumed) = consumed {
        *consumed = if taken { size } else { 0 };
    }
    if taken { 0 } else { REFUSED }
}

/// Queues a copy of a packet, if its size is right and an I/O buffer is free (the game asks for their number first).
///
/// # Safety
/// `input` has `size` bytes.
unsafe fn take(
    manager: &Manager,
    decoder: &Arc<ManagedDecoder>,
    input: *const u8,
    size: usize,
) -> bool {
    if input.is_null() {
        return false;
    }
    if !(HEADER..=MAX_PACKET).contains(&size) {
        log(format_args!(
            "[RED] codec: Opus packet of {size} bytes enqueued"
        ));
        return false;
    }
    // SAFETY: by the contract.
    let packet = unsafe { std::slice::from_raw_parts(input, size) }.to_vec();
    let mut requests = lock(&manager.requests);
    if requests.used >= manager.buffers {
        return false;
    }
    let Some(queue) = requests.queue(decoder) else {
        return false;
    };
    queue.waiting.push_back(packet);
    requests.used += 1;
    true
}

pub unsafe extern "C" fn execute(object: *mut c_void) -> c_int {
    if object.is_null() {
        return REFUSED;
    }
    // SAFETY: the game's manager.
    let manager = unsafe { manager(object) };
    let mut any = false;
    for queue in &mut lock(&manager.requests).decoders {
        while let Some(packet) = queue.waiting.pop_front() {
            let frame = decode_packet(&queue.decoder, &packet);
            queue.completed.push_back(frame);
            any = true;
        }
    }
    if any {
        // SAFETY: the event the game gave the manager.
        hle_signal_system_event_binding(unsafe { hle_system_event_binding(manager.event) });
    }
    0
}

/// A packet the decoder refuses completes too, as silence, so that the game's stream stays in step.
fn decode_packet(decoder: &ManagedDecoder, packet: &[u8]) -> Frame {
    static SAID: AtomicU32 = AtomicU32::new(0);
    let mut room = [0i16; MAX_FRAME]; // on the big host stack
    let (mut used, mut samples) = (0, 0);
    // SAFETY: a state the SDK initialized, the packet, and the room for the frame.
    let result = unsafe {
        sdk_decode()(
            decoder.state.at(),
            &mut used,
            &mut samples,
            room.as_mut_ptr(),
            size_of_val(&room),
            packet.as_ptr().cast(),
            packet.len(),
        )
    };
    if result != 0 || samples <= 0 {
        if SAID.fetch_add(1, Relaxed) < 4 {
            log(format_args!(
                "[RED] codec: software Opus decode of a {}-byte packet failed ({}), silence instead",
                packet.len(),
                Hex(result as u32 as u64),
            ));
        }
        return Frame {
            samples: SILENT as c_int,
            pcm: vec![0; SILENT * decoder.channels],
        };
    }
    let values = (samples as usize * decoder.channels).min(MAX_FRAME);
    Frame {
        samples,
        pcm: room[..values].to_vec(),
    }
}

pub unsafe extern "C" fn dequeue(
    object: *mut c_void,
    samples: *mut c_int,
    out: *mut i16,
    out_size: usize,
) -> c_int {
    if object.is_null() {
        return REFUSED;
    }
    let decoder = managed(object);
    // SAFETY: null or the game's variable.
    let samples = unsafe { samples.as_mut() };
    let frame = decoder
        .manager
        .upgrade()
        .filter(|_| !out.is_null())
        .and_then(|manager| next_frame(&manager, &decoder, out_size));
    if let Some(frame) = &frame {
        // SAFETY: the frame fits the game's buffer, which may lie at any address.
        unsafe {
            out.cast::<u8>()
                .copy_from_nonoverlapping(frame.pcm.as_ptr().cast(), size_of_val(&*frame.pcm))
        };
    }
    if let Some(samples) = samples {
        *samples = frame.as_ref().map_or(0, |frame| frame.samples);
    }
    if frame.is_some() { 0 } else { REFUSED }
}

/// Takes the oldest completed frame and frees its I/O buffer; one that does not fit `room` bytes stays.
fn next_frame(manager: &Manager, decoder: &Arc<ManagedDecoder>, room: usize) -> Option<Frame> {
    let mut requests = lock(&manager.requests);
    let completed = &mut requests.queue(decoder)?.completed;
    let size = size_of_val(&*completed.front()?.pcm);
    if size > room {
        drop(requests);
        log(format_args!(
            "[RED] codec: a {size}-byte Opus frame for a {room}-byte buffer"
        ));
        return None;
    }
    let frame = completed.pop_front();
    requests.used -= 1;
    frame
}

/// How many requests of a decoder are in one of its queues.
fn requests(object: *const c_void, which: fn(&Queue) -> usize) -> c_int {
    let decoder = managed(object);
    let Some(manager) = decoder.manager.upgrade() else {
        return 0;
    };
    let mut requests = lock(&manager.requests);
    requests.queue(&decoder).map_or(0, |q| which(q)) as c_int
}

pub extern "C" fn waiting(object: *const c_void) -> c_int {
    requests(object, |q| q.waiting.len())
}

/// Execute returns when all are decoded.
pub extern "C" fn executing(object: *const c_void) -> c_int {
    requests(object, |_| 0)
}

pub extern "C" fn completed(object: *const c_void) -> c_int {
    requests(object, |q| q.completed.len())
}
