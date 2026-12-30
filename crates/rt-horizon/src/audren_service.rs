// SPDX-License-Identifier: GPL-3.0-only
// The service is based on igawa6's C implementation in engine/host/hle_audren_svc.c.
//! The audio renderer service (`audren:u`) for an SDK with no renderer of its own: its requests, the render threads and the
//! log. SDK 1.3.1 links only the renderer's IPC client, so the host cannot run the SDK's renderer on the CPU as it does for
//! every later SDK (`host_os/audio_renderer.rs`). The client connects through sm, which the host answers (`host_os/sf.rs`), builds each
//! update's input itself and checks every byte count of the output. What an update changes and how a frame is mixed is
//! [`audren_svc`](crate::audren_svc)'s.
//!
//! - `IAudioRendererManager`: 0 OpenAudioRenderer (the parameter, the work buffer as transfer memory) gives an
//!   `IAudioRenderer` (a domain object or a session), 1 GetWorkBufferSize a u64, 2 GetAudioDeviceService an object whose
//!   requests all succeed with nothing (the SDK's device calls are taken over at their API, `host_os/audio_renderer.rs`).
//! - `IAudioRenderer`: 0 GetSampleRate, 1 GetSampleCount, 2 GetMixBufferCount, 3 GetState (0 started, 1 stopped),
//!   4 RequestUpdate, 5 Start, 6 Stop, 7 QuerySystemEvent (a copy of the renderer event's read end), 8 and 9 Set and
//!   GetRenderingTimeLimit.
//!
//! While a renderer is started its thread renders one frame every 5 ms (240 samples at 48000 Hz), queues it on the host's
//! PCM output and signals the event.

use crate::audren_svc::{PN_AUDREN_SVC_FRAME, PN_AUDREN_SVC_VOICES, PnAudrenSvc};
use crate::sf::{PN_SF_CLOSE, PnSfRequest, PnSfServe};
use std::alloc::{Layout, alloc_zeroed, handle_alloc_error};
use std::ffi::{CStr, c_char, c_void};
use std::io::Write;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const RENDERERS: usize = 4;
/// Renderers and audio device objects.
const OBJECTS: usize = RENDERERS * 2;
const FRAME_NS: u64 = 5_000_000;
const BLOCKS: usize = 8;
const OUT_RATE: i32 = 48000;

const OK: u32 = 0;
/// `RES_FAIL` of `hle.h`.
const FAIL: u32 = 0x2a2;

/// What the service uses of the host. Every function may be called from any thread.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnAudrenSvcHost {
    /// A symbol of the game's modules, null when none has it.
    pub guest_sym: unsafe extern "C" fn(name: *const c_char) -> *mut c_void,
    /// The next object ID of a domain session, a new session answered by `serve`, and the slot of a session.
    pub new_object: unsafe extern "C" fn(slot: i32) -> u32,
    pub new_session: unsafe extern "C" fn(name: *const c_char, serve: PnSfServe) -> u32,
    pub session_slot: unsafe extern "C" fn(session: u32) -> i32,
    /// Kernel events: a new one's read end, a second read end (0: `read_end` is none), a signal.
    pub new_event: unsafe extern "C" fn(write_end: *mut u32) -> u32,
    pub dup_readable: unsafe extern "C" fn(read_end: u32) -> u32,
    pub signal: unsafe extern "C" fn(write_end: u32) -> i32,
    /// The host's PCM output (`dm_pcmout_*`). It keeps the pointer to an appended block until it hands the block back.
    pub out_open: unsafe extern "C" fn(channels: i32) -> *mut c_void,
    pub out_start: unsafe extern "C" fn(out: *mut c_void),
    pub out_append: unsafe extern "C" fn(out: *mut c_void, block: *mut c_void) -> i32,
    pub out_released: unsafe extern "C" fn(out: *mut c_void) -> *mut c_void,
    pub out_wait: unsafe extern "C" fn(out: *mut c_void, ms: i32),
    pub out_close: unsafe extern "C" fn(out: *mut c_void),
}

/// The host, and whether the SDK has no renderer of its own. Set by the first [`pn_hz_audren_svc_served`].
static SERVICE: OnceLock<(PnAudrenSvcHost, bool)> = OnceLock::new();
static OBJECT: Mutex<[Option<Object>; OBJECTS]> = Mutex::new([const { None }; OBJECTS]);

struct Object {
    slot: i32,
    obj: u32,
    kind: Kind,
}

enum Kind {
    Renderer(Arc<Renderer>, Option<JoinHandle<()>>),
    Device,
}

struct Renderer {
    rate: i32,
    samples: i32,
    mix_buffers: i32,
    /// The event's read and write end.
    event_r: u32,
    event_w: u32,
    limit: AtomicU32,
    open: AtomicBool,
    started: AtomicBool,
    frames: AtomicU64,
    logged: AtomicBool,
    /// RequestUpdate writes it, the render thread reads it; never held across the output's wait.
    mixer: Mutex<Box<PnAudrenSvc>>,
}

/// `gbuf` of `hle_audio.c`.
#[repr(C)]
struct Block {
    ptr: *mut c_void,
    cap: u64,
    size: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One line in one write, as the C side's `LOG`.
macro_rules! log {
    ($($arg:tt)*) => {{
        let line = format!("[dm] {}\n", format_args!($($arg)*));
        let _ = std::io::stderr().write_all(line.as_bytes());
    }};
}

/// C's `%#x`: no prefix for 0.
fn hex(n: u64) -> String {
    if n == 0 {
        "0".into()
    } else {
        format!("{n:#x}")
    }
}

/// Whether the host serves `audren:u`: neither renderer entry point is in the game's modules (else `host_os/audio_renderer.rs` runs the
/// SDK's renderer on the CPU). Looked up once.
///
/// # Safety
/// `host` is readable and its functions are the ones described.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_svc_served(host: *const PnAudrenSvcHost) -> i32 {
    let (_, served) = SERVICE.get_or_init(|| {
        // SAFETY: the caller's contract.
        let host = unsafe { *host };
        let own = [
            c"_ZN2nn5audio6server24AudioRendererManagerImpl17AudioRendererImpl29ExecuteAudioRendererRenderingEv",
            c"_ZN2nn5audio6server17AudioRenderSystem29ExecuteAudioRendererRenderingEv",
        ]
        .iter()
        // SAFETY: the host's function, a C string.
        .any(|name| !unsafe { (host.guest_sym)(name.as_ptr()) }.is_null());
        (host, !own)
    });
    (*served).into()
}

/// One block per 5 ms by the clock, 0.5 % fast, so that the output's queue fills in the end and the output paces the thread
/// (as `host_os/audio_renderer.rs`'s `render_thread`).
fn render_thread(host: &PnAudrenSvcHost, r: &Renderer) {
    let frame = Duration::from_nanos(FRAME_NS);
    let mut pcm = vec![[[0i16; 2]; PN_AUDREN_SVC_FRAME]; BLOCKS];
    let mut blocks: Vec<Block> = pcm
        .iter_mut()
        .map(|p| Block {
            ptr: ptr::from_mut(p).cast(),
            cap: size_of_val(p) as u64,
            size: 0,
        })
        .collect();
    let first = blocks.as_mut_ptr();
    // SAFETY: inside `blocks`.
    let mut free: [*mut Block; BLOCKS] = std::array::from_fn(|i| unsafe { first.add(i) });
    let mut nfree = BLOCKS;
    let epoch = Instant::now();
    let now = || epoch.elapsed().as_nanos() as u64;
    // SAFETY: the host's functions on the output opened here. The blocks outlive it, are only used through the raw pointers,
    // and one that is not in `free` is the output's until it hands it back.
    unsafe {
        let out = (host.out_open)(2);
        (host.out_start)(out);
        let mut next = 0;
        let mut was = false;
        let mut rate_logged = false;
        while r.open.load(SeqCst) {
            if !r.started.load(SeqCst) {
                was = false;
                thread::sleep(frame);
                continue;
            }
            if !was {
                next = now();
                was = true;
            }
            let mut held = false;
            while nfree == 0 {
                // wait for the output to hand a block back
                let b = (host.out_released)(out);
                if !b.is_null() {
                    free[0] = b.cast();
                    nfree = 1;
                    break;
                }
                held = true;
                (host.out_wait)(out, 10);
                if !r.open.load(SeqCst) {
                    break;
                }
            }
            if nfree == 0 {
                break;
            }
            let t = now();
            if t > next + FRAME_NS * BLOCKS as u64 || (held && t > next) {
                next = t;
            } else if next > t {
                thread::sleep(Duration::from_nanos(next - t));
            }
            next += FRAME_NS - FRAME_NS / 200;
            nfree -= 1;
            let b = free[nfree];
            let n = lock(&r.mixer).render(&mut *(*b).ptr.cast());
            (*b).size = n as u64 * 4;
            if (host.out_append)(out, b.cast()) == 0 {
                free[nfree] = b;
                nfree += 1;
            }
            if r.rate != OUT_RATE && !rate_logged {
                rate_logged = true;
                log!(
                    "[RED] audren: the renderer runs at {} Hz; its blocks are resampled linearly per block to {OUT_RATE} Hz",
                    r.rate
                );
            }
            r.frames.fetch_add(1, SeqCst);
            if r.event_w != 0 {
                (host.signal)(r.event_w);
            }
        }
        (host.out_close)(out);
    }
}

/// Ends the objects of a session, or only `obj` of them. An entry stays taken until its thread has ended.
fn close(slot: i32, obj: u32) {
    for i in 0..OBJECTS {
        let mut objects = lock(&OBJECT);
        let Some(o) = objects[i]
            .as_mut()
            .filter(|o| o.slot == slot && (obj == 0 || o.obj == obj))
        else {
            continue;
        };
        if let Kind::Renderer(r, tick) = &mut o.kind {
            if !r.open.swap(false, SeqCst) {
                continue; // another close waits for its thread
            }
            let (r, tick) = (r.clone(), tick.take());
            drop(objects);
            if let Some(tick) = tick {
                let _ = tick.join();
            }
            log!("audren: renderer closed ({} frames)", r.frames.load(SeqCst));
            objects = lock(&OBJECT);
        }
        objects[i] = None;
    }
}

/// A new object of the manager's: its domain object ID and its session, one of them 0, and the slot its requests come with.
///
/// # Safety
/// The host's functions are the ones described.
unsafe fn new_object(host: &PnAudrenSvcHost, q: &mut PnSfRequest, name: &CStr) -> (i32, u32, u32) {
    // SAFETY: the host's functions, a C string, and the service itself.
    unsafe {
        if q.domain != 0 {
            (q.slot, (host.new_object)(q.slot), 0)
        } else {
            let session = (host.new_session)(name.as_ptr(), pn_hz_audren_svc_serve);
            ((host.session_slot)(session), 0, session)
        }
    }
}

/// # Safety
/// As [`pn_hz_audren_svc_serve`].
unsafe fn open_renderer(host: &'static PnAudrenSvcHost, q: &mut PnSfRequest) -> u32 {
    if q.nin < 0x20 {
        log!(
            "[RED] audren: OpenAudioRenderer with {} bytes of arguments",
            q.nin
        );
        return FAIL;
    }
    // SAFETY: at least 0x20 bytes of arguments.
    let p = unsafe { q.r#in.cast::<[i32; 8]>().read_unaligned() };
    let mut objects = lock(&OBJECT);
    // SAFETY: the caller's contract.
    let (slot, obj, session) = unsafe { new_object(host, q, c"audren:r") };
    let Some(place) = objects.iter_mut().find(|o| o.is_none()) else {
        drop(objects);
        log!("[RED] audren: more than {RENDERERS} renderers open");
        return FAIL;
    };
    let rate = if p[0] > 0 { p[0] } else { 48000 };
    let samples = if p[1] > 0 { p[1] } else { 240 };
    let (mix_buffers, voices) = (p[2], p[4]);
    let layout = Layout::new::<PnAudrenSvc>();
    // SAFETY: zero is a value of every field, and the allocation has the layout of the Box.
    let mut mixer = unsafe {
        let m = alloc_zeroed(layout).cast::<PnAudrenSvc>();
        if m.is_null() {
            handle_alloc_error(layout);
        }
        Box::from_raw(m)
    };
    mixer.rate = rate;
    mixer.samples = samples;
    mixer.voices = match voices {
        1.. if voices as usize <= PN_AUDREN_SVC_VOICES => voices as u32,
        _ => PN_AUDREN_SVC_VOICES as u32,
    };
    let mut event_w = 0;
    // SAFETY: the host's function, a writable handle.
    let event_r = unsafe { (host.new_event)(&mut event_w) };
    let r = Arc::new(Renderer {
        rate,
        samples,
        mix_buffers,
        event_r,
        event_w,
        limit: AtomicU32::new(100),
        open: AtomicBool::new(true),
        started: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        logged: AtomicBool::new(false),
        mixer: Mutex::new(mixer),
    });
    let own = r.clone();
    let tick = thread::Builder::new()
        .spawn(move || render_thread(host, &own))
        .ok();
    *place = Some(Object {
        slot,
        obj,
        kind: Kind::Renderer(r, tick),
    });
    drop(objects);
    if q.domain != 0 {
        q.child = obj;
    } else {
        q.r#move = session;
    }
    // SAFETY: `nin` bytes of arguments.
    let arguments: String = unsafe { std::slice::from_raw_parts(q.r#in, q.nin.min(0x40)) }
        .iter()
        .map(|b| format!("{b:02x} "))
        .collect();
    log!(
        "audren: OpenAudioRenderer served by the host (the SDK has no renderer of its own): rate {rate}, {samples} samples a frame, {mix_buffers} mix buffers, {voices} voices, mixed on the CPU. Arguments: {arguments}"
    );
    OK
}

/// # Safety
/// As [`pn_hz_audren_svc_serve`].
unsafe fn request_update(r: &Renderer, q: &PnSfRequest) -> u32 {
    let input = if q.na != 0 { q.a[0] } else { q.x[0] };
    let output = if q.nb != 0 { q.b[0] } else { q.c[0] };
    if input.addr == 0 || input.size < 0x40 || output.addr == 0 || output.size < 0x40 {
        log!(
            "[RED] audren: RequestUpdate without its buffers (in {}+{}, out {}+{}; A {} B {} X {} C {})",
            hex(input.addr),
            hex(input.size),
            hex(output.addr),
            hex(output.size),
            q.na,
            q.nb,
            q.nx,
            q.nc
        );
        return FAIL;
    }
    let from = ptr::with_exposed_provenance::<u8>(input.addr as usize);
    let to = ptr::with_exposed_provenance_mut::<u8>(output.addr as usize);
    let mut mixer = lock(&r.mixer);
    // SAFETY: the game's buffers with their sizes, both at least 0x40.
    let u = unsafe {
        mixer.update(
            from,
            input.size as usize,
            to,
            output.size as usize,
            r.started.load(SeqCst),
        )
    };
    let (inputs, si) = (mixer.sink_inputs, mixer.sink_input);
    drop(mixer);
    if u.input as u64 > input.size {
        log!(
            "[RED] audren: RequestUpdate input of {} bytes says {}",
            hex(input.size),
            hex(u.input as u64)
        );
        return FAIL;
    }
    if u.output as u64 > output.size {
        log!(
            "[RED] audren: RequestUpdate output needs {} bytes, the client gave {}",
            hex(u.output as u64),
            hex(output.size)
        );
        return FAIL;
    }
    if u.unmixed >= 0 {
        log!(
            "[RED] audren: voice {} has sample format {}, which is not mixed (2 PCM16 and 6 ADPCM are)",
            u.unmixed,
            u.format
        );
    }
    if !r.logged.swap(true, Relaxed) {
        // SAFETY: the input's header.
        let revision = unsafe { from.cast::<[u8; 4]>().read() };
        let revision = revision.split(|&b| b == 0).next().unwrap_or_default();
        log!(
            "audren: first RequestUpdate: revision {}, {} memory pools, {} voices, {} channel resources, {} effects, {} mixes, {} sinks ({inputs} inputs: {} {} {} {} {} {}); output {} of {} bytes; {} frames since the start",
            String::from_utf8_lossy(revision),
            u.pools,
            u.voices,
            u.resources,
            u.effects,
            u.mixes,
            u.sinks,
            si[0],
            si[1],
            si[2],
            si[3],
            si[4],
            si[5],
            hex(u.output as u64),
            hex(output.size),
            r.frames.load(SeqCst)
        );
    }
    OK
}

fn put(q: &mut PnSfRequest, bytes: &[u8]) -> u32 {
    q.out[..bytes.len()].copy_from_slice(bytes);
    q.nout = bytes.len();
    OK
}

/// # Safety
/// As [`pn_hz_audren_svc_serve`].
unsafe fn manager(host: &'static PnAudrenSvcHost, q: &mut PnSfRequest) -> u32 {
    match q.cmd {
        // SAFETY: the caller's contract.
        0 => unsafe { open_renderer(host, q) },
        1 => put(q, &0x10_0000u64.to_ne_bytes()), // the work buffer: the service uses none of it
        2 => {
            let mut objects = lock(&OBJECT);
            // SAFETY: the caller's contract.
            let (slot, obj, session) = unsafe { new_object(host, q, c"audren:d") };
            if let Some(place) = objects.iter_mut().find(|o| o.is_none()) {
                *place = Some(Object {
                    slot,
                    obj,
                    kind: Kind::Device,
                });
            }
            drop(objects);
            if q.domain != 0 {
                q.child = obj;
            } else {
                q.r#move = session;
            }
            OK
        }
        cmd => {
            log!("[RED] audren: manager command {cmd} not served");
            OK
        }
    }
}

/// # Safety
/// As [`pn_hz_audren_svc_serve`].
unsafe fn renderer(host: &PnAudrenSvcHost, r: &Renderer, q: &mut PnSfRequest) -> u32 {
    match q.cmd {
        0 => put(q, &r.rate.to_ne_bytes()),
        1 => put(q, &r.samples.to_ne_bytes()),
        2 => put(q, &r.mix_buffers.to_ne_bytes()),
        3 => put(q, &u32::from(!r.started.load(SeqCst)).to_ne_bytes()),
        // SAFETY: the caller's contract.
        4 => unsafe { request_update(r, q) },
        5 => {
            r.started.store(true, SeqCst);
            OK
        }
        6 => {
            r.started.store(false, SeqCst);
            OK
        }
        7 => {
            // SAFETY: the host's function.
            q.copy = unsafe { (host.dup_readable)(r.event_r) };
            if q.copy != 0 { OK } else { FAIL }
        }
        8 => {
            if q.nin >= 4 {
                // SAFETY: at least 4 bytes of arguments.
                let limit = unsafe { q.r#in.cast::<u32>().read_unaligned() };
                r.limit.store(limit, Relaxed);
            }
            OK
        }
        9 => put(q, &r.limit.load(Relaxed).to_ne_bytes()),
        cmd => {
            log!("[RED] audren: renderer command {cmd} not served");
            OK
        }
    }
}

/// Answers a request to the manager, a renderer or an audio device object of `audren:u`.
///
/// # Safety
/// [`pn_hz_audren_svc_served`] has been called. `q` is a request only this call uses, its arguments and buffers are there,
/// and what a renderer's updates name stays readable while it is open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_svc_serve(q: *mut PnSfRequest) -> u32 {
    // SAFETY: the caller's contract.
    let q = unsafe { &mut *q };
    if q.cmd == PN_SF_CLOSE {
        close(q.slot, q.obj);
        return OK;
    }
    let (host, _) = SERVICE.get().expect("the service is served");
    let r = match lock(&OBJECT)
        .iter()
        .flatten()
        .find(|o| o.slot == q.slot && o.obj == q.obj)
    {
        Some(Object {
            kind: Kind::Device, ..
        }) => return OK, // every request succeeds with nothing
        Some(Object {
            kind: Kind::Renderer(r, _),
            ..
        }) => Some(r.clone()),
        None => None,
    };
    // SAFETY: the caller's contract.
    unsafe {
        match r {
            Some(r) => renderer(host, &r, q),
            None => manager(host, q),
        }
    }
}
