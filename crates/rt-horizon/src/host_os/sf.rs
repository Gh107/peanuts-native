// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_sf.c.
//! Services whose client a game links into its own main (nn::sf::hipc), and sessions the SDK gets from another service (the
//! Switch 2's camera). Animal Crossing: New Horizons 3.0.3 carries the clients of olsc:u (the settings of the cloud save backup,
//! main+0x404bc6c) and npns (push notifications). The SDK's client code connects through sm (an abort in sm::Initialize under
//! InitializeHipcServiceResolution, from main+0x5b8198) and talks HIPC through svcSendSyncRequest; the host has neither. It hands out
//! sessions of its own and answers each request in the message buffer, for the services of [`SERVED`]: success, the output zeroed, no
//! objects or handles. For olsc that reads as "backup off for every user", so the game leaves the settings alone (main+0x2809c8c asks per
//! user and switches backup off where it is on). Any other name is refused with a red line, as sm refuses a service that is not
//! registered.
//!
//! The SDK's own client functions are taken over where they reach the kernel (their calls inside sdk go through its PLT): the
//! session manager's CreateNewSession runs natively on DuplicateSession, and ConvertToDomainImpl on QueryPointerBufferSize and
//! ConvertSessionToDomain. `DM_SF_TRACE=1` dumps every request. How a request is read and its answer written is [`crate::hipc`]'s.

use super::{die, guest_sym, lock, on_big_stack, takeovers};
use crate::audren_service::{PnAudrenSvcHost, pn_hz_audren_svc_serve, pn_hz_audren_svc_served};
use crate::hipc::{
    PnHipcAnswer, PnHipcBuffer, PnHipcMessage, PnHipcRequest, pn_hz_hipc_answer, pn_hz_hipc_read,
    pn_hz_hipc_seen_bit,
};
use crate::sf::{
    PN_SF_CLOSE, PnBluetoothReply, PnSfBuffer, PnSfRequest, PnSfServe, pn_hz_sf_bluetooth,
};
use rt_config::env_store::sf_trace;
use rt_config::log::{Hex, log};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::Write;
use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const OK: u32 = 0;
const FAIL: u32 = 0x2a2;
const NO_CAMERA: u32 = 0x7c4;
/// sm ResultNotRegistered.
const NOT_REGISTERED: u32 = 0xe15;
/// The kernel's results for a handle that is none, and for a session the other side closed.
const INVALID_HANDLE: u32 = 0xe401;
const SESSION_CLOSED: u32 = 0xf601;

/// Session handles: outside the kernel handle table (0x1000 + slot, 4096 slots, `hle_thread.c`).
const HANDLES: u32 = 0xd0000;
const SESSIONS: usize = 64;
/// The shortest message.
const SHORTEST: u64 = 0x40;

unsafe extern "C" {
    // hle_thread.c: kernel events
    fn hle_new_event(write_end: *mut u32) -> u32;
    safe fn hle_dup_readable_handle(read_end: u32) -> u32;
    fn hle_signal_event_handle(write_end: u32) -> c_int;
    // audio_out.rs: the host's PCM output, for the audio renderer; a test of this file brings its own
    fn dm_pcmout_open(channels: c_int) -> *mut c_void;
    fn dm_pcmout_start(out: *mut c_void);
    fn dm_pcmout_append(out: *mut c_void, block: *mut c_void) -> c_int;
    fn dm_pcmout_released(out: *mut c_void) -> *mut c_void;
    fn dm_pcmout_wait(out: *mut c_void, ms: c_int);
    fn dm_pcmout_close(out: *mut c_void);
}

/// A service's own answer to a command: its result, and a kernel handle to copy to the client (0: none).
type Answer = fn(command: u32, copy: &mut u32) -> u32;

#[derive(Clone, Copy)]
struct Session {
    name: [u8; 16],
    used: bool,
    domain: bool,
    /// The objects and commands that were logged, as a set of 64.
    seen: u64,
    /// Without one the command succeeds with zeroed output.
    answer: Option<Answer>,
    /// A service that reads its requests ([`PnSfRequest`]), and the next object ID of its domain (1 is the session's own).
    serve: Option<PnSfServe>,
    next_object: u32,
}

impl Session {
    const FREE: Self = Self {
        name: [0; 16],
        used: false,
        domain: false,
        seen: 0,
        answer: None,
        serve: None,
        next_object: 2,
    };

    fn name(&self) -> &str {
        let name = CStr::from_bytes_until_nul(&self.name).unwrap_or_default();
        name.to_str().unwrap_or_default()
    }
}

static ALL: Mutex<[Session; SESSIONS]> = Mutex::new([Session::FREE; SESSIONS]);

/// Offline Bluetooth has replies of its own ([`crate::sf`]).
const SERVED: [&CStr; 9] = [
    c"olsc:u", c"caps:su", c"caps:u", c"caps:a", c"caps:c", c"caps:sc", c"caps:ss", c"bt", c"btm:u",
];
const AUDREN: &CStr = c"audren:u";

static AUDREN_HOST: PnAudrenSvcHost = PnAudrenSvcHost {
    guest_sym,
    new_object: sf_new_object,
    new_session: sf_new_session,
    session_slot: sf_session_slot,
    new_event: hle_new_event,
    dup_readable: hle_dup_readable_handle,
    signal: hle_signal_event_handle,
    out_open: dm_pcmout_open,
    out_start: dm_pcmout_start,
    out_append: dm_pcmout_append,
    out_released: dm_pcmout_released,
    out_wait: dm_pcmout_wait,
    out_close: dm_pcmout_close,
};

/// Whether the host serves `audren:u`: for an SDK with no renderer of its own. `audio_renderer.rs` asks too.
#[unsafe(no_mangle)]
pub extern "C" fn dm_audren_served() -> c_int {
    // SAFETY: the host's functions, for the whole run.
    c_int::from(unsafe { pn_hz_audren_svc_served(&AUDREN_HOST) })
}

/// The slot of a session's handle and what it is now.
fn session(handle: u32) -> Option<(usize, Session)> {
    let slot = handle.wrapping_sub(HANDLES) as usize;
    let session = *lock(&ALL).get(slot)?;
    session.used.then_some((slot, session))
}

fn open(name: &CStr, domain: bool, answer: Option<Answer>, serve: Option<PnSfServe>) -> u32 {
    let mut all = lock(&ALL);
    let Some(slot) = all.iter().position(|s| !s.used) else {
        die(format_args!(
            "sf: more than {SESSIONS} host service sessions"
        ));
    };
    let mut session = Session {
        used: true,
        domain,
        answer,
        serve,
        ..Session::FREE
    };
    for (to, c) in session.name[..15].iter_mut().zip(name.to_bytes()) {
        *to = *c;
    }
    all[slot] = session;
    HANDLES + slot as u32
}

/// A session that `serve` answers (a moved interface of a plain session, or a service).
///
/// # Safety
/// `name` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sf_new_session(name: *const c_char, serve: PnSfServe) -> u32 {
    // SAFETY: the caller's contract.
    open(unsafe { CStr::from_ptr(name) }, false, None, Some(serve))
}

/// The next object ID of the domain session in `slot`: 2, 3, ...
extern "C" fn sf_new_object(slot: c_int) -> u32 {
    let mut all = lock(&ALL);
    let next = &mut all[slot as usize].next_object;
    *next += 1;
    *next - 1
}

/// The slot of a session's handle ([`PnSfRequest::slot`]), -1 for none.
#[unsafe(no_mangle)]
pub extern "C" fn sf_session_slot(handle: u32) -> c_int {
    session(handle).map_or(-1, |(slot, _)| slot as c_int)
}

/// The Switch 2's camera (a USB camera, for GameChat's video). nn::camera::sdk::CreateCameraContext asks the graphics system's user
/// session (gsv) for a session to the camera service and gives it to the caller as a UniqueNativeHandle (a 32-bit handle; SDK 22.2.0
/// sdk+0x2c42c0 writes it), with 0x3af3 when the SDK has no gsv session, which the host never opens. The game then talks to the camera
/// through that session with the SDK's HIPC client. The host has no camera, so the session answers as a console with none.
///
/// By Mario Kart World 1.8.0 (nxnative pull request #1116; that build was not run with these answers) the game opens the camera with
/// command 3 and takes 0xdc4 as "no camera" (any other error aborts), then asks for the camera's event with command 21 (a copied handle it
/// attaches to a SystemEvent; an error aborts).
///
/// Star Fox (SDK 21.4.4, its own camera module subsdk3): nn::camera::Initialize sends command 3 with the device name "Default" and
/// takes success or 0xdc4 (any other result aborts, subsdk3+0x1ef4). With 0xdc4 it returns that to the game, which reads it as "This platform
/// does not support the camera function." (vwebcam.switch2.cpp:997) and then dereferences a null on a path a console never takes
/// (main+0xba54e4c): a Switch 2 supports the camera whether or not one is plugged in. So command 3 succeeds here, and so does 4 from
/// Finalize (the module aborts on any failure there, subsdk3+0x200c); QueryDeviceConnection's 29 and any other command answer 0x7c4, which
/// the module and the game read as "No camera device detected.", and the first unknown command logs its number.
fn camera(command: u32, copy: &mut u32) -> u32 {
    static TOLD: AtomicBool = AtomicBool::new(false);
    match command {
        3 | 4 => return OK,
        21 => {
            // SAFETY: an event that is never signalled needs no write end.
            *copy = unsafe { hle_new_event(null_mut()) };
            return OK;
        }
        29 => {}
        _ if TOLD.swap(true, Relaxed) => {}
        _ => log(format_args!(
            "sf: camera command {command} answered 0x7c4 (no camera device)"
        )),
    }
    NO_CAMERA
}

unsafe extern "C" fn camera_context(out: *mut u32) -> u32 {
    let handle = open(c"camera", false, Some(camera), None);
    // SAFETY: the game's UniqueNativeHandle.
    unsafe { *out = handle };
    log(format_args!(
        "sf: camera context → host session {handle:#x} (no camera)"
    ));
    OK
}

extern "C" fn succeed() -> u32 {
    OK
}

extern "C" fn nothing() {}

unsafe extern "C" fn connect(out: *mut u32, name: *const c_char) -> u32 {
    // SAFETY: the handle and the name the SDK's client passes; sm's names have eight bytes.
    let (name, out) = unsafe { (super::cut(name, 8), &mut *out) };
    if name == AUDREN.to_bytes() && dm_audren_served() != 0 {
        *out = open(AUDREN, false, None, Some(pn_hz_audren_svc_serve));
        log(format_args!(
            "sf: audren:u → host session {:#x} (served by the host)",
            *out
        ));
        return OK;
    }
    if let Some(service) = SERVED.iter().find(|s| s.to_bytes() == name) {
        *out = open(service, false, None, None);
        log(format_args!(
            "sf: {} → host session {:#x}",
            service.to_string_lossy(),
            *out
        ));
        return OK;
    }
    log(format_args!(
        "[RED] sf: the game connects to service {} itself, which the host does not serve",
        String::from_utf8_lossy(&name)
    ));
    NOT_REGISTERED
}

/// Tells a service that reads its requests that an object, or with 0 a session, ended.
fn end(serve: PnSfServe, session: &Session, slot: usize, domain: bool, object: u32) {
    let mut request = request(session, slot, domain, object, PN_SF_CLOSE);
    // SAFETY: a request without arguments.
    unsafe { serve(&mut request) };
}

fn request(session: &Session, slot: usize, domain: bool, obj: u32, cmd: u32) -> PnSfRequest {
    PnSfRequest {
        name: session.name.as_ptr().cast(),
        slot: slot as i32,
        domain: domain.into(),
        obj,
        cmd,
        // SAFETY: null pointers and zeros.
        ..unsafe { zeroed() }
    }
}

extern "C" fn close(handle: u32) {
    let Some((slot, session)) = session(handle) else {
        log(format_args!(
            "[RED] sf: CloseClientSessionHandle on {}, not a host session",
            Hex(handle.into())
        ));
        return;
    };
    if let Some(serve) = session.serve {
        end(serve, &session, slot, session.domain, 0);
    }
    lock(&ALL)[slot].used = false;
}

/// The control requests. The pointer buffer is the server's receive buffer for X descriptors: none, the host reads them in place.
unsafe extern "C" fn pointer_buffer_size(out: *mut u16, handle: u32) -> u32 {
    if session(handle).is_none() {
        log(format_args!(
            "[RED] sf: QueryPointerBufferSize on {}, not a host session",
            Hex(handle.into())
        ));
        return FAIL;
    }
    // SAFETY: the SDK's size.
    unsafe { *out = 0 };
    OK
}

/// The session's object becomes the domain's object 1.
unsafe extern "C" fn to_domain(out: *mut u32, handle: u32) -> u32 {
    let Some((slot, _)) = session(handle) else {
        log(format_args!(
            "[RED] sf: ConvertSessionToDomain on {}, not a host session",
            Hex(handle.into())
        ));
        return FAIL;
    };
    lock(&ALL)[slot].domain = true;
    // SAFETY: the SDK's object ID.
    unsafe { *out = 1 };
    OK
}

/// A new session to the same object. The form with a tag has it as a third argument.
unsafe extern "C" fn duplicate(out: *mut u32, handle: u32) -> u32 {
    let Some((_, s)) = session(handle) else {
        log(format_args!(
            "[RED] sf: DuplicateSession on {}, not a host session",
            Hex(handle.into())
        ));
        return FAIL;
    };
    let name = CStr::from_bytes_until_nul(&s.name).unwrap_or_default();
    let handle = open(name, s.domain, s.answer, s.serve);
    // SAFETY: the SDK's handle.
    unsafe { *out = handle };
    OK
}

unsafe extern "C" fn send(handle: u32, message: *mut u8, size: u64) -> u32 {
    let (slot, s) = match session(handle) {
        Some(found) if size >= SHORTEST => found,
        _ => {
            log(format_args!(
                "[RED] sf: SendSyncRequest on {} ({size} bytes), not a host session",
                Hex(handle.into())
            ));
            return INVALID_HANDLE;
        }
    };
    let name = s.name();
    let mut q = PnHipcRequest::default();
    // SAFETY: the client's message buffer of `size` bytes.
    let what = unsafe { pn_hz_hipc_read(message, size as usize, s.domain, &mut q) };
    if what == PnHipcMessage::TooLong {
        log(format_args!(
            "[RED] sf: {name}: request of {} data words does not fit {size} bytes",
            q.words
        ));
        return INVALID_HANDLE;
    }
    let trace = sf_trace();
    if trace {
        let mut hex = String::new();
        for i in 0..size.min(0x80) as usize {
            // SAFETY: as above.
            let _ = write!(hex, "{:02x} ", unsafe { message.add(i).read() });
        }
        log(format_args!("sf: {name} request: {hex}"));
    }
    match what {
        // SDK 21's client closes a session it is done with so: Star Fox's camera session
        PnHipcMessage::Close => return SESSION_CLOSED,
        PnHipcMessage::OtherType => {
            log(format_args!(
                "[RED] sf: {name}: HIPC message type {} not served",
                q.kind
            ));
            return INVALID_HANDLE;
        }
        PnHipcMessage::CloseObject => {
            if let Some(serve) = s.serve {
                end(serve, &s, slot, true, q.object);
            }
            // SAFETY: as above.
            unsafe { message.write_bytes(0, 16) };
            return OK;
        }
        PnHipcMessage::NoCommand => {
            log(format_args!(
                "[RED] sf: {name}: request without SFCI ({})",
                Hex(q.magic.into())
            ));
            return INVALID_HANDLE;
        }
        PnHipcMessage::Command | PnHipcMessage::TooLong => {}
    }
    let (object, command) = (q.object, q.command);
    let bit = pn_hz_hipc_seen_bit(object, command);
    let first = {
        let seen = &mut lock(&ALL)[slot].seen;
        let first = *seen & bit == 0;
        *seen |= bit;
        first
    };

    let mut a = PnHipcAnswer {
        result: OK,
        copied: 0,
        moved: 0,
        object: 0,
        value: 0,
        output: std::ptr::null(),
        output_size: 0,
    };
    // What the service reads and writes; its output goes into the answer.
    let mut rq = request(&s, slot, q.domain, object, command & 0xffff);
    if let Some(serve) = s.serve {
        // SAFETY: inside the message.
        rq.r#in = unsafe { message.add(q.input) };
        let buffers = |from: [PnHipcBuffer; 4]| {
            from.map(|b| PnSfBuffer {
                addr: b.addr,
                size: b.size,
            })
        };
        (rq.a, rq.b) = (buffers(q.a), buffers(q.b));
        (rq.x, rq.c) = (buffers(q.x), buffers(q.c));
        rq.nin = q.input_size;
        (rq.na, rq.nb) = (q.na as i32, q.nb as i32);
        (rq.nx, rq.nc) = (q.nx as i32, q.nc as i32);
        (rq.copy_in, rq.ncopy_in) = (q.handles, q.nhandles as i32);
        // SAFETY: a request as the service takes it.
        a.result = unsafe { serve(&mut rq) };
        (a.copied, a.moved, a.object) = (rq.copy, rq.r#move, rq.child);
        a.output = rq.out.as_ptr();
        a.output_size = rq.nout.min(rq.out.len());
    } else if let Some(answer) = s.answer {
        a.result = answer(command & 0xffff, &mut a.copied);
    } else {
        // SAFETY: the session's name.
        let reply =
            unsafe { pn_hz_sf_bluetooth(s.name.as_ptr().cast(), q.domain.into(), object, command) };
        // SAFETY: an event that is never signalled needs no write end.
        let event = || unsafe { hle_new_event(null_mut()) };
        match reply {
            PnBluetoothReply::Event => a.copied = event(),
            PnBluetoothReply::CoreEvent => (a.copied, a.value) = (event(), 1),
            PnBluetoothReply::CoreSession => a.moved = open(c"btm:core", false, None, None),
            PnBluetoothReply::CoreObject => a.object = 2,
            PnBluetoothReply::Refused => a.result = FAIL,
            PnBluetoothReply::Empty => {}
        }
    }
    if first || trace {
        log(format_args!(
            "sf: {name} object {object} command {command} ({} data words in): result {}",
            q.words,
            Hex(a.result.into())
        ));
    }
    // SAFETY: the message again; the output is this function's.
    let wrote = unsafe { pn_hz_hipc_answer(message, size as usize, &q, &a) };
    if wrote < a.output_size {
        log(format_args!(
            "[RED] sf: {name} command {}: {} bytes of output do not fit the {size}-byte message; cut to {wrote}",
            command & 0xffff,
            a.output_size
        ));
    }
    OK
}

on_big_stack! {
    connect_big "pn_sf_connect_bs" connect;
    send_big "pn_sf_send_bs" send;
}

// The camera module takes the applet's camera resource before it opens a device (nn::applet::BeginUsingCameraResource read a null
// service object at sdk+0x1dfeb4): the host runs the only application, so the resource is always this game's. The context's end: the SDK's
// DestroyCameraContext asks the gsv session the host never opened and fails, which aborts Finalize (subsdk3+0x2010); the module closes the
// context's handle itself, so there is nothing left to do here.
takeovers! { pn_hle_sf_force:
    c"_ZN2nn6camera3sdk20DestroyCameraContextEv" => succeed, c"camera context destroyed: nothing to release on the host";
    c"_ZN2nn6applet24BeginUsingCameraResourceEv" => succeed, c"applet camera resource: always available to this game";
    c"_ZN2nn6applet22EndUsingCameraResourceEv" => succeed, c"applet camera resource released";
    c"_ZN2nn6camera3sdk19CreateCameraContextEPNS_5gsdrv18UniqueNativeHandleE" => camera_context, c"camera context (a camera service session through gsv) → a host session with no camera";
    c"_ZN2nn2sf4hipc31InitializeHipcServiceResolutionEv" => succeed, c"service name resolution (connects to sm); the host resolves the names it serves itself";
    c"_ZN2nn2sf4hipc29FinalizeHipcServiceResolutionEv" => nothing, c"service name resolution (sm)";
    c"_ZN2nn2sf4hipc20ConnectToHipcServiceEPNS_3svc6HandleEPKc" => connect_big, c"connect to a service through sm → a host session for the services the host serves";
    c"_ZN2nn2sf4hipc24CloseClientSessionHandleENS_3svc6HandleE" => close, c"close a session (kernel handle) → the host session";
    c"_ZN2nn2sf4hipc6client22QueryPointerBufferSizeEPtNS_3svc6HandleE" => pointer_buffer_size, c"control request: pointer buffer size of a session → 0 for a host session";
    c"_ZN2nn2sf4hipc6client22ConvertSessionToDomainEPNS0_4cmif18CmifDomainObjectIdENS_3svc6HandleE" => to_domain, c"control request: convert a session to a domain → the host session's object 1";
    c"_ZN2nn2sf4hipc6client16DuplicateSessionEPNS_3svc6HandleES4_" => duplicate, c"control request: clone a session → a new host session to the same service";
    c"_ZN2nn2sf4hipc6client18DuplicateSessionExEPNS_3svc6HandleES4_j" => duplicate, c"control request: clone a session (with a tag) → a new host session to the same service";
    c"_ZN2nn2sf4hipc15SendSyncRequestENS_3svc6HandleEPvm" => send_big, c"send a request on a session (svcSendSyncRequest) → answered by the host for its sessions";
}
