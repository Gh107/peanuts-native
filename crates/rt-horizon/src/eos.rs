// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are igawa6's, from engine/host/hle_eos.c and engine/host/eos_standin.h.
//! An offline stand-in for the Epic Online Services SDK, the `EOS_*` C API a game takes from `rom:/nro/EOSSDK-Switch-Shipping.nro`.
//!
//! The host never loads the SDK (`host_os/ro.rs`, `nro_collect.py` `ONLINE_SDKS`). The stand-in answers its calls as the SDK does on a console with
//! no network, for every game whose modules include it. On such a console the SDK is all there: `EOS_Platform_Create` gives a platform, every
//! `EOS_Platform_Get*Interface` gives an interface, and the calls fail through the interface's own paths. So here:
//!
//! - `EOS_Initialize` succeeds once (then `EOS_AlreadyConfigured`); `EOS_Platform_Create` gives a platform handle after it;
//!   `EOS_Platform_Release` frees it and drops its queued completions; `EOS_Shutdown` drops them all.
//! - `Get*Interface` gives a handle of its own per interface and platform (null for a handle that is not a live platform).
//! - An async call (Handle, Options, ClientData, CompletionDelegate) queues its completion and returns. The next `EOS_Platform_Tick` of the
//!   platform the handle belongs to calls the delegate once, as the SDK only calls back from Tick, with an info whose ResultCode is
//!   `EOS_NoConnection` (`EOS_Success` for a `DeleteCache`, which is local; `EOS_InvalidParameters` for a null handle or options, as the SDK
//!   does) and whose ClientData is the caller's, every other field zero (no user, no data). A completion queued from inside a delegate runs on
//!   the Tick after.
//! - A sync getter gives what it gives with no one logged in: a count 0, a null handle or ID, `EOS_LS_NotLoggedIn`, `EOS_FALSE`. A `Copy*` or
//!   `Get*` that returns a result gives `EOS_NotFound` and clears its output; a send gives `EOS_NoConnection`; a local setter succeeds; a
//!   `Create*` of a local object (a search, a modification) succeeds with a handle that its Release frees. An `AddNotify*` gives a notification
//!   ID; nothing notifies offline. Network status is offline.
//!
//! Every export of the SDK's NRO has its row in [`exports`]; a name not there (another SDK version) is answered by its pattern ([`guess`]). The
//! enum values are the SDK's own (`eos_result.h`, `eos_types.h`).
//!
//! The calls arrive through the unimplemented-import stubs (`host_os/imports.rs` `unimpl_c`): an `EOS_*` import no module defines is a named stub, and with
//! the stand-in on that stub answers from here. `nn::ro`'s side (LoadModule of the SDK succeeding without loading it, LookupModuleSymbol giving
//! the same stubs) is in `host_os/ro.rs`. One log line names each stood-in call, with its answer, the first time it is called; the first completions a
//! Tick calls are logged too.

use std::ffi::{CStr, c_char, c_void};
use std::io::Write;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::rows::c_bytes;
use rt_config::env_store::eos_stand_in;

mod exports;
use exports::EXPORTS;

/// Platforms at once.
const PLATFORMS: usize = 4;
/// Live local objects (searches, modifications, file transfers) at once.
const OBJECTS: usize = 256;
/// Interface handles per platform: the places of the `EOS_Platform_*` rows, the last one for a name the table lacks.
const INTERFACES: usize = 64;
/// The bytes of a callback info: the largest of the SDK's has 13 fields.
const INFO_SIZE: usize = 256;
/// Completions named in the log.
const SHOWN: usize = 16;

/// `EOS_ENetworkStatus`, by value.
const NETWORK_STATUS: [&CStr; 3] = [c"EOS_NS_Disabled", c"EOS_NS_Offline", c"EOS_NS_Online"];
const NS_OFFLINE: u64 = 1;
/// `EOS_EApplicationStatus`, by value.
const APPLICATION_STATUS: [&CStr; 4] = [
    c"EOS_AS_BackgroundConstrained",
    c"EOS_AS_BackgroundUnconstrained",
    c"EOS_AS_BackgroundSuspended",
    c"EOS_AS_Foreground",
];
/// The default active state on all platforms.
const AS_FOREGROUND: u64 = 3;

/// `EOS_EResult`: every result the stand-in gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum EosResult {
    Success = 0,
    NoConnection = 1,
    InvalidUser = 3,
    InvalidParameters = 10,
    NotConfigured = 14,
    AlreadyConfigured = 15,
    NotFound = 18,
    OperationWillRetry = 19,
    NoChange = 20,
    LimitExceeded = 22,
}
use EosResult::*;

impl EosResult {
    const ALL: [(Self, &'static CStr); 10] = [
        (Success, c"EOS_Success"),
        (NoConnection, c"EOS_NoConnection"),
        (InvalidUser, c"EOS_InvalidUser"),
        (InvalidParameters, c"EOS_InvalidParameters"),
        (NotConfigured, c"EOS_NotConfigured"),
        (AlreadyConfigured, c"EOS_AlreadyConfigured"),
        (NotFound, c"EOS_NotFound"),
        (OperationWillRetry, c"EOS_OperationWillRetry"),
        (NoChange, c"EOS_NoChange"),
        (LimitExceeded, c"EOS_LimitExceeded"),
    ];

    /// The name of any value a game may ask for.
    fn name_of(value: u32) -> &'static CStr {
        Self::ALL
            .iter()
            .find(|(r, _)| *r as u32 == value)
            .map_or(c"EOS_UnexpectedError", |(_, name)| name)
    }

    fn name(self) -> &'static CStr {
        Self::name_of(self as u32)
    }
}

/// What an async call itself returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Returns {
    Nothing,
    /// A local object, null for a null handle or options.
    Object,
    /// The result its completion has.
    Result,
}

/// The calls with an answer of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    Initialize,
    Shutdown,
    PlatformCreate,
    PlatformRelease,
    PlatformTick,
    PlatformGetNetworkStatus,
    PlatformGetApplicationStatus,
    ResultToString,
    ResultIsOperationComplete,
    NetworkStatusToString,
    ApplicationStatusToString,
    GetVersion,
}

/// How a function answers offline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    /// No public declaration: 0.
    Stub,
    /// A count, a handle, an ID, a login status, an `EOS_Bool`, or nothing at all: 0.
    Zero,
    /// Frees a local object.
    Release,
    Result {
        result: EosResult,
        /// The argument with the output, and its bytes.
        clears: Option<(usize, usize)>,
    },
    /// Makes a local object and writes its handle through the argument `out`.
    Create {
        out: usize,
    },
    Async {
        result: EosResult,
        /// Where the info holds the ClientData.
        data_at: usize,
        returns: Returns,
    },
    Notify,
    Interface,
    Special(Call),
}

/// The place in the table of a function the SDK's NRO exports.
fn find(name: &[u8]) -> Option<usize> {
    EXPORTS
        .binary_search_by(|(n, _)| n.as_bytes().cmp(name))
        .ok()
}

/// The family of a name the table does not have (an SDK version with other exports), by the name's pattern: no output to clear, and never an async
/// call, since its delegate's place is unknown.
fn guess(name: &[u8]) -> Family {
    // EOS_<interface>_<call>
    let call = name.get(4..).and_then(|rest| {
        let at = rest.iter().position(|&b| b == b'_')?;
        rest.get(at + 1..)
    });
    let call_is = |prefix: &[u8]| call.is_some_and(|c| c.starts_with(prefix));
    let getter = name.starts_with(b"EOS_Platform_Get");
    let not_found = Family::Result {
        result: NotFound,
        clears: None,
    };
    if getter && name.ends_with(b"Interface") {
        Family::Interface
    } else if getter && name.ends_with(b"Code") {
        not_found
    } else if call_is(b"AddNotify") {
        Family::Notify
    } else if call_is(b"RemoveNotify") {
        Family::Zero
    } else if name.ends_with(b"_Release") {
        Family::Release
    } else if call_is(b"Copy") {
        not_found
    } else {
        Family::Stub
    }
}

/// What a handle points to: zeroed memory of its own that the game only passes back. Nothing here reads or writes it.
type Handle = [AtomicU64; 2];
const HANDLE_SIZE: u64 = size_of::<Handle>() as u64;

#[repr(C, align(16))]
struct Handles {
    platforms: [Handle; PLATFORMS],
    interfaces: [[Handle; INTERFACES]; PLATFORMS],
    objects: [Handle; OBJECTS],
}

static HANDLES: Handles = Handles {
    platforms: [const { [const { AtomicU64::new(0) }; 2] }; PLATFORMS],
    interfaces: [const { [const { [const { AtomicU64::new(0) }; 2] }; INTERFACES] }; PLATFORMS],
    objects: [const { [const { AtomicU64::new(0) }; 2] }; OBJECTS],
};

/// The address of something static, as the game gets it.
fn address<T: ?Sized>(of: &'static T) -> u64 {
    ptr::from_ref(of).cast::<u8>().expose_provenance() as u64
}

/// How far `handle` points into `list`, if it does.
fn offset_in<T>(list: &'static [T], handle: u64) -> Option<u64> {
    handle
        .checked_sub(address(list))
        .filter(|&at| at < size_of_val(list) as u64)
}

/// A queued completion.
#[derive(Clone, Copy)]
struct Completion {
    delegate: u64,
    client_data: u64,
    result: EosResult,
    data_at: usize,
    /// The platform whose Tick calls it; none: any.
    platform: Option<usize>,
    /// The call it completes.
    name: &'static str,
}

impl Completion {
    /// Calls the game's delegate with its info.
    ///
    /// # Safety
    /// `delegate` is a completion delegate of the game's. No lock is held: it may call the SDK again.
    unsafe fn deliver(&self) {
        #[repr(C, align(16))]
        struct Info([u8; INFO_SIZE]);
        let mut info = Info([0; INFO_SIZE]);
        info.0[..4].copy_from_slice(&(self.result as u32).to_ne_bytes());
        info.0[self.data_at..self.data_at + 8].copy_from_slice(&self.client_data.to_ne_bytes());
        // SAFETY: a function of this type, by the contract; the game gave its address as an integer.
        let delegate = unsafe {
            std::mem::transmute::<*const c_void, extern "C" fn(*const c_void)>(
                ptr::with_exposed_provenance(self.delegate as usize),
            )
        };
        delegate(info.0.as_ptr().cast());
    }
}

/// How many completions and refusals there were.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnEosCounts {
    /// Completions queued so far, and of those the ones a Tick took.
    pub queued: u64,
    pub delivered: u64,
    /// Completions dropped: their platform was released, or the SDK shut down.
    pub dropped: u64,
    /// Objects refused because every one is in use.
    pub exhausted: u64,
    /// Completions waiting for a Tick now.
    pub pending: u64,
}

struct Reply {
    value: u64,
    /// The answer in words, for the log.
    what: &'static CStr,
    /// The completions a Tick took, to be called outside the lock.
    run: Vec<Completion>,
}

fn reply(value: u64, what: &'static CStr) -> Reply {
    Reply {
        value,
        what,
        run: Vec::new(),
    }
}

struct StandIn {
    initialized: bool,
    shut_down: bool,
    /// The last notification ID given.
    notification: u64,
    platforms: [bool; PLATFORMS],
    objects: [bool; OBJECTS],
    /// The platform each object was made through, if it is known.
    owners: [Option<usize>; OBJECTS],
    queue: Vec<Completion>,
    /// `pending` is the queue's length, set when asked.
    counts: PnEosCounts,
}

impl StandIn {
    const fn new() -> Self {
        Self {
            initialized: false,
            shut_down: false,
            notification: 0,
            platforms: [false; PLATFORMS],
            objects: [false; OBJECTS],
            owners: [None; OBJECTS],
            queue: Vec::new(),
            counts: PnEosCounts {
                queued: 0,
                delivered: 0,
                dropped: 0,
                exhausted: 0,
                pending: 0,
            },
        }
    }

    fn running(&self) -> bool {
        self.initialized && !self.shut_down
    }

    /// The live platform `handle` is.
    fn platform(&self, handle: u64) -> Option<usize> {
        (0..PLATFORMS).find(|&p| self.platforms[p] && handle == address(&HANDLES.platforms[p]))
    }

    /// The platform a handle belongs to: a platform, one of its interfaces (live or not), or a local object made through one. None for any other
    /// handle (null, foreign).
    fn owner(&self, handle: u64) -> Option<usize> {
        if let Some(p) = self.platform(handle) {
            return Some(p);
        }
        if let Some(at) = offset_in(&HANDLES.interfaces, handle) {
            return Some((at / (HANDLE_SIZE * INTERFACES as u64)) as usize);
        }
        let object = (offset_in(&HANDLES.objects, handle)? / HANDLE_SIZE) as usize;
        self.owners[object].filter(|_| self.objects[object])
    }

    /// A new object made through `platform`; 0 when all are in use.
    fn new_object(&mut self, platform: Option<usize>) -> u64 {
        let Some(free) = self.objects.iter().position(|used| !used) else {
            self.counts.exhausted += 1;
            return 0;
        };
        self.objects[free] = true;
        self.owners[free] = platform;
        address(&HANDLES.objects[free])
    }

    /// False for a handle that is not a live object of the stand-in: null, freed already, or the SDK's own struct.
    fn free_object(&mut self, handle: u64) -> bool {
        match offset_in(&HANDLES.objects, handle) {
            Some(at) if at % HANDLE_SIZE == 0 => {
                std::mem::take(&mut self.objects[(at / HANDLE_SIZE) as usize])
            }
            _ => false,
        }
    }

    /// False when there is no memory for it.
    fn queue(&mut self, completion: Completion) -> bool {
        if completion.platform.is_some_and(|p| !self.platforms[p]) {
            // an interface of a released platform: the SDK calls nothing for it
            self.counts.dropped += 1;
            return true;
        }
        if self.queue.try_reserve(1).is_err() {
            return false;
        }
        self.queue.push(completion);
        self.counts.queued += 1;
        true
    }

    /// Drops the queued completions of `platform`, or all of them, none called.
    fn drop_queued(&mut self, platform: Option<usize>) {
        let before = self.queue.len();
        self.queue
            .retain(|c| platform.is_some() && c.platform != platform);
        self.counts.dropped += (before - self.queue.len()) as u64;
    }

    /// This platform's completions queued before this Tick, and those of no platform. Those their delegates queue wait for the next one.
    fn tick(&mut self, handle: u64) -> Reply {
        let nothing = reply(0, c"nothing to complete");
        let Some(platform) = self.platform(handle) else {
            return nothing;
        };
        let due = |c: &Completion| c.platform.is_none_or(|p| p == platform);
        let mut run = Vec::new();
        if run.try_reserve_exact(self.queue.len()).is_err() {
            return reply(
                0,
                c"the completions could not be taken (no memory): left for the next Tick",
            );
        }
        run.extend(self.queue.iter().copied().filter(due));
        if run.is_empty() {
            return nothing;
        }
        self.queue.retain(|c| !due(c));
        self.counts.delivered += run.len() as u64;
        Reply {
            value: 0,
            what: c"completions called",
            run,
        }
    }

    fn special(&mut self, call: Call, arg: u64) -> Reply {
        let name_in = |names: &[&'static CStr], what| {
            let name = names.get(arg as u32 as usize);
            reply(name.map_or(0, |n| address(n.to_bytes_with_nul())), what)
        };
        match call {
            Call::Initialize if self.initialized => reply(
                AlreadyConfigured as u64,
                c"EOS_AlreadyConfigured (initialized already)",
            ),
            Call::Initialize => {
                self.initialized = true;
                reply(Success as u64, c"EOS_Success (initialized offline)")
            }
            Call::Shutdown if !self.running() => {
                reply(NotConfigured as u64, c"EOS_NotConfigured (not initialized)")
            }
            Call::Shutdown => {
                self.shut_down = true;
                self.drop_queued(None); // nothing is called back after the SDK shut down
                reply(Success as u64, c"EOS_Success")
            }
            Call::PlatformCreate if !self.running() || arg == 0 => {
                reply(0, c"null (not initialized, or no options)")
            }
            Call::PlatformCreate => match self.platforms.iter().position(|live| !live) {
                Some(p) => {
                    self.platforms[p] = true;
                    reply(
                        address(&HANDLES.platforms[p]),
                        c"a platform handle, offline",
                    )
                }
                None => reply(0, c"null (no platform free)"),
            },
            Call::PlatformRelease => {
                let Some(p) = self.platform(arg) else {
                    return reply(0, c"nothing to release");
                };
                self.platforms[p] = false;
                // its queued completions go with it, and with the last platform those of none (a null handle's)
                let last = !self.platforms.contains(&true);
                self.drop_queued((!last).then_some(p));
                reply(0, c"the platform released")
            }
            Call::PlatformTick => self.tick(arg),
            Call::PlatformGetNetworkStatus => reply(NS_OFFLINE, c"EOS_NS_Offline"),
            Call::PlatformGetApplicationStatus => reply(AS_FOREGROUND, c"EOS_AS_Foreground"),
            Call::ResultToString => reply(
                address(EosResult::name_of(arg as u32).to_bytes_with_nul()),
                c"the result's name",
            ),
            Call::ResultIsOperationComplete => reply(
                u64::from(arg as u32 != OperationWillRetry as u32),
                c"true unless EOS_OperationWillRetry",
            ),
            Call::NetworkStatusToString => name_in(&NETWORK_STATUS, c"the status's name"),
            Call::ApplicationStatusToString => name_in(&APPLICATION_STATUS, c"the status's name"),
            Call::GetVersion => reply(address(c"1.17.0".to_bytes_with_nul()), c"the SDK version"),
        }
    }

    /// The answer to one call of `name` with the argument registers x0-x3. An output the caller gives is cleared, or holds a new handle.
    ///
    /// # Safety
    /// `args` are those of the `EOS_*` function `name`: its outputs can be written, or are null.
    unsafe fn answer(&mut self, name: &[u8], args: &[u64; 4]) -> Reply {
        let row = find(name);
        let family = row.map_or_else(|| guess(name), |at| EXPORTS[at].1);
        let output = |arg: usize| {
            let at = ptr::with_exposed_provenance_mut::<u8>(args[arg] as usize);
            (!at.is_null()).then_some(at)
        };
        match family {
            Family::Stub => reply(0, c"0, as the unimplemented stub (no public declaration)"),
            Family::Zero => reply(0, c"0 (none offline: no count, no handle, not logged in)"),
            Family::Release if self.free_object(args[0]) => reply(0, c"freed"),
            Family::Release => reply(0, c"nothing of the stand-in's to free"),
            Family::Result { result, clears } => {
                if let Some((at, bytes)) = clears.and_then(|(arg, n)| Some((output(arg)?, n))) {
                    // SAFETY: this call's output, which has that many bytes.
                    unsafe { at.write_bytes(0, bytes) };
                }
                reply(result as u64, result.name())
            }
            Family::Create { out } => {
                let Some(out) = output(out) else {
                    return reply(
                        InvalidParameters as u64,
                        c"EOS_InvalidParameters (no output)",
                    );
                };
                let object = self.new_object(self.owner(args[0]));
                // SAFETY: this call's output, a handle.
                unsafe { out.cast::<u64>().write_unaligned(object) };
                if object == 0 {
                    reply(LimitExceeded as u64, c"EOS_LimitExceeded (no object free)")
                } else {
                    reply(Success as u64, c"EOS_Success (a local object)")
                }
            }
            Family::Async {
                result,
                data_at,
                returns,
            } => {
                let [handle, options, client_data, delegate] = *args;
                let valid = handle != 0 && options != 0;
                let result = if valid { result } else { InvalidParameters };
                let platform = self.owner(handle);
                let value = match returns {
                    Returns::Object if valid => self.new_object(platform),
                    Returns::Result => result as u64,
                    Returns::Object | Returns::Nothing => 0,
                };
                if delegate == 0 {
                    return reply(value, c"no completion delegate: nothing queued");
                }
                let queued = self.queue(Completion {
                    delegate,
                    client_data,
                    result,
                    data_at,
                    platform,
                    name: row.map_or("", |at| EXPORTS[at].0), // guess() makes no async call
                });
                let what = match result {
                    _ if !queued => c"the queue could not grow",
                    NoConnection => c"queued: EOS_NoConnection on the next Tick",
                    Success => c"queued: EOS_Success on the next Tick",
                    _ => c"queued: EOS_InvalidParameters on the next Tick",
                };
                reply(value, what)
            }
            Family::Notify if args[0] == 0 || args[3] == 0 => {
                reply(0, c"EOS_INVALID_NOTIFICATIONID (no handle or no function)")
            }
            Family::Notify => {
                self.notification += 1;
                reply(
                    self.notification,
                    c"a notification ID (nothing notifies offline)",
                )
            }
            Family::Interface => {
                let Some(p) = self.platform(args[0]) else {
                    return reply(0, c"null (not a live platform)");
                };
                let first = EXPORTS.partition_point(|(n, _)| *n < "EOS_Platform_");
                let place = row.map_or(INTERFACES, |at| at - first);
                reply(
                    address(&HANDLES.interfaces[p][place.min(INTERFACES - 1)]),
                    c"an interface handle, offline",
                )
            }
            Family::Special(call) => self.special(call, args[0]),
        }
    }
}

static STAND_IN: Mutex<StandIn> = Mutex::new(StandIn::new());

fn stand_in() -> std::sync::MutexGuard<'static, StandIn> {
    STAND_IN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One line of the log in one write, so that C's lines do not land in the middle of it. Its parts are bytes: a name is the game's.
fn log(parts: &[&[u8]]) {
    let line = [b"[dm] ", &parts.concat()[..], b"\n"].concat();
    let _ = std::io::stderr().write_all(&line);
}

/// Whether the stand-in answers. `sdk`: the game's modules include the EOS SDK (`loader.c` `eos_sdk_in_modules`: a refused online-SDK row in
/// nro.tsv, or an NRO that exports `EOS_Platform_Create`). `DM_EOS_STANDIN=0` keeps such a game on the refused-load path (RegisterModuleInfo and
/// LoadModule fail, every `EOS_*` import is a stub that returns 0), `DM_EOS_STANDIN=1` turns it on whatever the modules. The switch is read once,
/// and the first answer is logged.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_eos_on(sdk: bool) -> bool {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let forced = eos_stand_in();
    let on = forced.unwrap_or(sdk);
    if !LOGGED.load(Ordering::Relaxed) && !LOGGED.swap(true, Ordering::Relaxed) {
        let line: &[u8] = match (forced, on) {
            (Some(true), _) => {
                b"EOS stand-in on (DM_EOS_STANDIN=1): EOS_* calls get offline answers"
            }
            (Some(false), _) => {
                b"EOS stand-in off (DM_EOS_STANDIN=0): an EOS SDK the game ships is refused, as before"
            }
            (None, true) => {
                b"EOS stand-in on: the game's modules include the Epic Online Services SDK, its EOS_* calls get offline answers (DM_EOS_STANDIN=0 refuses the SDK instead)"
            }
            (None, false) => return on,
        };
        log(&[line]);
    }
    on
}

/// Whether the SDK's NRO exports `name`. Any other `EOS_*` name is not defined, and a lookup of it fails as on Horizon; an import of one still binds
/// to a stub, which the stand-in answers by its name's pattern.
///
/// # Safety
/// `name` is NULL or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_eos_defined(name: *const c_char) -> bool {
    // SAFETY: by the contract.
    find(unsafe { c_bytes(name) }).is_some()
}

/// Answers one call of the `EOS_*` function `name` with the argument registers x0-x3; `first`: the first through its stub, which is logged. A Tick
/// calls the game's delegates before it returns, outside the lock, since they may call the SDK again.
///
/// # Safety
/// `name` is a C string, `args` has four elements, and they are what the game called the function with.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_eos_call(name: *const c_char, args: *const u64, first: bool) -> u64 {
    // SAFETY: by the contract.
    let (name, args) = unsafe { (c_bytes(name), &*args.cast::<[u64; 4]>()) };
    let (answer, full) = {
        let mut st = stand_in();
        let before = st.counts.exhausted;
        // SAFETY: by the contract.
        let answer = unsafe { st.answer(name, args) };
        (answer, before == 0 && st.counts.exhausted != 0)
    };
    if first {
        let value = match answer.value {
            0 => "0".to_owned(), // as printf's %#llx
            v => format!("{v:#x}"),
        };
        let what = answer.what.to_bytes();
        log(&[
            b"EOS stand-in: ",
            name,
            " → ".as_bytes(),
            value.as_bytes(),
            b", ",
            what,
        ]);
    }
    if full {
        let all = format!(
            ": all {OBJECTS} local objects (searches, modifications, file transfers) are in use, the game released none of them; refused (first case)"
        );
        log(&[b"[RED] EOS stand-in: ", name, all.as_bytes()]);
    }
    static LOGGED: AtomicUsize = AtomicUsize::new(0);
    for c in &answer.run {
        if LOGGED.load(Ordering::Relaxed) >= SHOWN {
            break;
        }
        LOGGED.fetch_add(1, Ordering::Relaxed);
        log(&[
            b"EOS stand-in: ",
            name,
            b" calls ",
            c.name.as_bytes(),
            b"'s completion with ",
            c.result.name().to_bytes(),
        ]);
    }
    for c in &answer.run {
        // SAFETY: the delegate the game queued with its call, and the lock is not held.
        unsafe { c.deliver() };
    }
    answer.value
}

/// What the stand-in counted so far, for the comparison with the C it was ported from (`tests/old_c/compare_eos.c`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_eos_counts() -> PnEosCounts {
    let st = stand_in();
    PnEosCounts {
        pending: st.queue.len() as u64,
        ..st.counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// What a delegate saw: how often it was called, the result, and what its info holds at +8 when its ClientData is at +16.
    #[derive(Default)]
    struct Seen {
        calls: Cell<u32>,
        result: Cell<u32>,
        user: Cell<u64>,
    }

    impl Seen {
        fn data(&self) -> u64 {
            ptr::from_ref(self).expose_provenance() as u64
        }

        fn told(&self) -> (u32, u32) {
            (self.calls.get(), self.result.get())
        }
    }

    fn note<const AT: usize>(info: *const c_void) {
        // SAFETY: an info of the stand-in's, whose ClientData is a `Seen` of the test that ticks.
        unsafe {
            let info = info.cast::<u64>();
            let seen = &*ptr::with_exposed_provenance::<Seen>(info.add(AT / 8).read() as usize);
            seen.calls.set(seen.calls.get() + 1);
            seen.result.set(info.cast::<u32>().read());
            seen.user.set(if AT == 16 { info.add(1).read() } else { 0 });
        }
    }
    extern "C" fn note_at_8(info: *const c_void) {
        note::<8>(info);
    }
    extern "C" fn note_at_16(info: *const c_void) {
        note::<16>(info);
    }

    fn delegate(f: extern "C" fn(*const c_void)) -> u64 {
        (f as *const c_void).expose_provenance() as u64
    }

    fn at<T>(out: &mut T) -> u64 {
        ptr::from_mut(out).expose_provenance() as u64
    }

    fn text(pointer: u64) -> &'static str {
        // SAFETY: a static name of the stand-in's.
        unsafe { CStr::from_ptr(ptr::with_exposed_provenance(pointer as usize)) }
            .to_str()
            .unwrap()
    }

    /// Options: only that they are not null counts.
    const OPTIONS: u64 = 0x1000;

    struct Game(RefCell<StandIn>);

    impl Game {
        /// Initialized, with a platform.
        fn start() -> (Self, u64) {
            let game = Self(RefCell::new(StandIn::new()));
            assert_eq!(game.call("EOS_Initialize", [OPTIONS]), Success as u64);
            let platform = game.call("EOS_Platform_Create", [OPTIONS]);
            assert_ne!(platform, 0);
            (game, platform)
        }

        /// One call, its completions delivered with the stand-in free, as `pn_hz_eos_call` does.
        fn call<const N: usize>(&self, name: &str, given: [u64; N]) -> u64 {
            let mut args = [0; 4];
            args[..N].copy_from_slice(&given);
            // SAFETY: the tests give outputs that can be written.
            let answer = unsafe { self.0.borrow_mut().answer(name.as_bytes(), &args) };
            for c in &answer.run {
                // SAFETY: one of the delegates here.
                unsafe { c.deliver() };
            }
            answer.value
        }

        fn login(&self, handle: u64, seen: &Seen) {
            let args = [handle, OPTIONS, seen.data(), delegate(note_at_8)];
            assert_eq!(self.call("EOS_Connect_Login", args), 0);
        }

        fn pending(&self) -> usize {
            self.0.borrow().queue.len()
        }

        fn dropped(&self) -> u64 {
            self.0.borrow().counts.dropped
        }

        fn objects(&self) -> usize {
            self.0.borrow().objects.iter().filter(|&&used| used).count()
        }
    }

    fn rows(of: impl Fn(Family) -> bool) -> impl Iterator<Item = &'static str> {
        EXPORTS.iter().filter(move |r| of(r.1)).map(|r| r.0)
    }

    const OFFLINE: (u32, u32) = (1, NoConnection as u32);
    const INVALID: (u32, u32) = (1, InvalidParameters as u32);

    #[test]
    fn the_table_is_sorted_and_complete() {
        assert!(EXPORTS.is_sorted_by(|a, b| a.0 < b.0));
        for (at, (name, _)) in EXPORTS.iter().enumerate() {
            assert!(name.starts_with("EOS_"));
            assert_eq!(find(name.as_bytes()), Some(at));
        }
        let count = |of: fn(Family) -> bool| rows(of).count();
        assert_eq!(count(|f| matches!(f, Family::Async { .. })), 123);
        assert_eq!(count(|f| f == Family::Notify), 63);
        assert_eq!(count(|f| f == Family::Interface), 27);
        assert_eq!(count(|f| matches!(f, Family::Result { .. })), 219);
        assert_eq!(count(|f| matches!(f, Family::Create { .. })), 5);
        assert_eq!(count(|f| f == Family::Zero), 134);
        assert_eq!(count(|f| f == Family::Release), 48);
        assert_eq!(count(|f| f == Family::Stub), 53);
        assert_eq!(count(|f| matches!(f, Family::Special(_))), 12);
    }

    #[test]
    fn only_the_sdks_exports_are_defined() {
        let defined = |name: &CStr| {
            // SAFETY: a C string.
            unsafe { pn_hz_eos_defined(name.as_ptr()) }
        };
        assert!(defined(c"EOS_Platform_Create") && defined(c"EOS_Auth_Login"));
        for name in [c"EOS_NotAnExport", c"EOS_", c"EOSX", c"nnMain", c""] {
            assert!(!defined(name));
        }
        // SAFETY: NULL is allowed.
        assert!(!unsafe { pn_hz_eos_defined(ptr::null()) });
    }

    #[test]
    fn another_sdk_versions_name_is_answered_by_its_pattern() {
        let not_found = Family::Result {
            result: NotFound,
            clears: None,
        };
        for (name, family) in [
            ("EOS_Platform_GetSomeFutureInterface", Family::Interface),
            ("EOS_Platform_GetSomeFutureCode", not_found),
            ("EOS_Some_AddNotifyThing", Family::Notify),
            ("EOS_Some_RemoveNotifyThing", Family::Zero),
            ("EOS_Some_Thing_Release", Family::Release),
            ("EOS_Release", Family::Release),
            ("EOS_Some_CopyThing", not_found),
            ("EOS_CopyThing", Family::Stub),
            ("EOS_Some_Start", Family::Stub),
            ("EOS_", Family::Stub),
        ] {
            assert_eq!(guess(name.as_bytes()), family, "{name}");
        }
    }

    #[test]
    fn a_platform_needs_initialize_and_options() {
        let game = Game(RefCell::new(StandIn::new()));
        assert_eq!(game.call("EOS_Platform_Create", [OPTIONS]), 0);
        assert_eq!(game.call("EOS_Shutdown", []), NotConfigured as u64);
        assert_eq!(game.call("EOS_Initialize", [OPTIONS]), Success as u64);
        assert_eq!(
            game.call("EOS_Initialize", [OPTIONS]),
            AlreadyConfigured as u64
        );
        assert_eq!(game.call("EOS_Platform_Create", [0]), 0);
        let mut all: Vec<u64> = (0..PLATFORMS)
            .map(|_| game.call("EOS_Platform_Create", [OPTIONS]))
            .collect();
        assert!(all.iter().all(|&p| p != 0 && p % 16 == 0));
        assert_eq!(game.call("EOS_Platform_Create", [OPTIONS]), 0, "all in use");
        game.call("EOS_Platform_Release", [all[1]]);
        assert_eq!(game.call("EOS_Platform_Create", [OPTIONS]), all[1]);
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), PLATFORMS);
    }

    #[test]
    fn every_interface_has_a_handle_of_its_own() {
        let (game, platform) = Game::start();
        let second = game.call("EOS_Platform_Create", [OPTIONS]);
        let mut handles = Vec::new();
        for name in rows(|f| f == Family::Interface) {
            let handle = game.call(name, [platform]);
            assert_eq!(handle, game.call(name, [platform]));
            assert_eq!(
                (game.call(name, [0]), game.call(name, [OPTIONS])),
                (0, 0),
                "not a platform"
            );
            handles.extend([handle, game.call(name, [second])]);
        }
        handles.push(game.call("EOS_Platform_GetSomeFutureInterface", [platform]));
        assert!(handles.iter().all(|&h| h != 0 && h % 16 == 0));
        handles.sort_unstable();
        handles.dedup();
        assert_eq!(handles.len(), 2 * 27 + 1);
    }

    #[test]
    fn the_answers_of_a_console_with_no_network() {
        let (game, platform) = Game::start();
        let is = |name, value: u64| assert_eq!(game.call(name, [platform]), value, "{name}");
        is("EOS_Platform_GetNetworkStatus", 1);
        is("EOS_Platform_SetNetworkStatus", Success as u64);
        is("EOS_Platform_GetApplicationStatus", 3);
        is("EOS_Platform_GetActiveCountryCode", NotFound as u64);
        is("EOS_Platform_GetOverrideLocaleCode", NotFound as u64);
        // never EOS_Success, which tells the game to exit for a restart
        is("EOS_Platform_CheckForLauncherAndRestart", NoChange as u64);
        is("EOS_Logging_SetLogLevel", Success as u64);
        is("EOS_Logging_SetCallback", Success as u64);
        is("EOS_P2P_SendPacket", NoConnection as u64);
        is("EOS_Audio_StartInputStream", 0);
        for name in [
            "EOS_Auth_GetLoggedInAccountsCount",
            "EOS_Auth_GetLoggedInAccountByIndex",
            "EOS_Auth_GetLoginStatus",
            "EOS_Connect_GetLoggedInUsersCount",
            "EOS_Connect_GetLoginStatus",
            "EOS_ProductUserId_IsValid",
            "EOS_EpicAccountId_FromString",
        ] {
            is(name, 0);
        }
        is("EOS_EpicAccountId_ToString", InvalidParameters as u64);
        is(
            "EOS_PlayerDataStorageFileTransferRequest_GetFileRequestState",
            NoConnection as u64,
        );
    }

    #[test]
    fn values_have_the_sdks_names() {
        let (game, _) = Game::start();
        let name = |of, value| text(game.call(of, [value]));
        for (result, expected) in EosResult::ALL {
            let expected = expected.to_str().unwrap();
            assert_eq!(name("EOS_EResult_ToString", result as u64), expected);
        }
        assert_eq!(name("EOS_EResult_ToString", 2), "EOS_UnexpectedError");
        assert_eq!(name("EOS_ENetworkStatus_ToString", 1), "EOS_NS_Offline");
        assert_eq!(
            name("EOS_EApplicationStatus_ToString", 3),
            "EOS_AS_Foreground"
        );
        assert_eq!(game.call("EOS_ENetworkStatus_ToString", [3]), 0);
        assert_eq!(game.call("EOS_EApplicationStatus_ToString", [4]), 0);
        assert_eq!(name("EOS_GetVersion", 0), "1.17.0");
        // an EOS_EResult is 32 bits: the rest of the register does not count
        let complete = |r| game.call("EOS_EResult_IsOperationComplete", [r]);
        assert_eq!(
            (complete(1), complete(19), complete(1 << 32 | 19)),
            (1, 0, 0)
        );
    }

    #[test]
    fn a_failed_copy_clears_its_output_only() {
        let (game, platform) = Game::start();
        let mut token = [0x1234u64; 2];
        let copy = "EOS_Auth_CopyUserAuthToken";
        let args = [platform, OPTIONS, 0, at(&mut token)];
        assert_eq!(game.call(copy, args), NotFound as u64);
        assert_eq!(token, [0, 0x1234]);
        assert_eq!(game.call(copy, [platform, OPTIONS]), NotFound as u64);
        let mut count = [7u32, 0xabcd];
        let args = [platform, OPTIONS, at(&mut count)];
        assert_eq!(
            game.call("EOS_PlayerDataStorage_GetFileMetadataCount", args),
            NotFound as u64
        );
        assert_eq!(count, [0, 0xabcd], "four bytes");
    }

    #[test]
    fn a_notification_gets_an_id_and_nothing_notifies() {
        let (game, platform) = Game::start();
        let mut last = 0;
        for name in rows(|f| f == Family::Notify) {
            let id = game.call(name, [platform, OPTIONS, 0, delegate(note_at_8)]);
            assert!(id > last);
            last = id;
            assert_eq!(game.call(name, [0, OPTIONS, 0, delegate(note_at_8)]), 0);
            assert_eq!(game.call(name, [platform, OPTIONS]), 0, "no function");
        }
        assert_eq!(last, 63);
        assert_eq!(
            game.call("EOS_Connect_RemoveNotifyAuthExpiration", [platform, last]),
            0
        );
        assert_eq!(game.pending(), 0);
    }

    #[test]
    fn every_async_call_completes_once_on_the_next_tick() {
        let (game, platform) = Game::start();
        let connect = game.call("EOS_Platform_GetConnectInterface", [platform]);
        let mut all = Vec::new();
        for (name, family) in &EXPORTS {
            let Family::Async {
                data_at, returns, ..
            } = *family
            else {
                continue;
            };
            let seen = Box::new(Seen::default());
            let f = if data_at == 16 { note_at_16 } else { note_at_8 };
            let value = game.call(name, [connect, OPTIONS, seen.data(), delegate(f)]);
            assert_eq!(value != 0, returns == Returns::Object, "{name}");
            all.push((name, seen));
        }
        assert_eq!((all.len(), game.pending()), (123, 123));
        game.call("EOS_Platform_Tick", [0]);
        game.call("EOS_Platform_Tick", [OPTIONS]);
        assert!(all.iter().all(|(_, s)| s.calls.get() == 0), "no platform");
        for _ in 0..2 {
            game.call("EOS_Platform_Tick", [platform]);
            for (name, seen) in &all {
                let result = if name.ends_with("_DeleteCache") {
                    Success
                } else {
                    NoConnection
                };
                assert_eq!(seen.told(), (1, result as u32), "{name}");
                assert_eq!(seen.user.get(), 0, "no user");
            }
        }
        let counts = game.0.borrow().counts;
        assert_eq!((counts.queued, counts.delivered), (123, 123));
    }

    #[test]
    fn a_null_handle_or_null_options_are_invalid() {
        let (game, platform) = Game::start();
        let (a, b) = (Seen::default(), Seen::default());
        let login = "EOS_Auth_Login";
        game.call(login, [0, OPTIONS, a.data(), delegate(note_at_8)]);
        game.call(login, [platform, 0, b.data(), delegate(note_at_8)]);
        game.call(login, [platform, OPTIONS]);
        assert_eq!(game.pending(), 2, "nothing without a delegate");
        let read = "EOS_PlayerDataStorage_ReadFile";
        assert_eq!(game.call(read, [platform, 0]), 0, "no transfer");
        let cache = "EOS_PlayerDataStorage_DeleteCache";
        assert_eq!(game.call(cache, [platform, OPTIONS]), Success as u64);
        assert_eq!(game.call(cache, [platform, 0]), InvalidParameters as u64);
        game.call("EOS_Platform_Tick", [platform]);
        assert_eq!((a.told(), b.told()), (INVALID, INVALID));
    }

    #[test]
    fn a_delegate_may_call_the_sdk() {
        struct Again<'a>(&'a Game, u64, Seen);
        extern "C" fn login_again(info: *const c_void) {
            // SAFETY: the test's own `Again`.
            let again = unsafe {
                let data = info.cast::<u64>().add(1).read();
                &*ptr::with_exposed_provenance::<Again>(data as usize)
            };
            again.0.login(again.1, &again.2);
            again.0.call("EOS_Platform_Tick", [0]);
        }
        let (game, platform) = Game::start();
        let again = Again(&game, platform, Seen::default());
        let data = ptr::from_ref(&again).expose_provenance() as u64;
        game.call(
            "EOS_Auth_Logout",
            [platform, OPTIONS, data, delegate(login_again)],
        );
        game.call("EOS_Platform_Tick", [platform]);
        assert_eq!((game.pending(), again.2.calls.get()), (1, 0));
        game.call("EOS_Platform_Tick", [platform]);
        assert_eq!((game.pending(), again.2.told()), (0, OFFLINE));
    }

    #[test]
    fn local_objects_live_until_their_release() {
        let (game, platform) = Game::start();
        let make = |name| {
            let mut handle = 7u64;
            let result = game.call(name, [platform, OPTIONS, at(&mut handle)]);
            (result, handle)
        };
        let (ok, search) = make("EOS_Sessions_CreateSessionSearch");
        let (_, change) = make("EOS_Sessions_CreateSessionModification");
        assert!(ok == Success as u64 && search != 0 && change != 0 && search != change);
        let no_output = game.call("EOS_Sessions_CreateSessionSearch", [platform, OPTIONS]);
        assert_eq!(no_output, InvalidParameters as u64);
        assert_eq!(game.call("EOS_SessionSearch_SetMaxResults", [search]), 0);
        let transfer = game.call("EOS_PlayerDataStorage_WriteFile", [platform, OPTIONS]);
        assert_eq!(game.objects(), 3);
        for other in [0, OPTIONS, search + 1, platform] {
            game.call("EOS_SessionSearch_Release", [other]);
        }
        assert_eq!(game.objects(), 3, "none of those is an object");
        for _ in 0..2 {
            game.call("EOS_SessionSearch_Release", [search]);
            game.call("EOS_SessionModification_Release", [change]);
        }
        assert_eq!(game.objects(), 1);
        let release = "EOS_PlayerDataStorageFileTransferRequest_Release";
        game.call(release, [transfer]);
        assert_eq!(game.objects(), 0);

        let create = "EOS_Lobby_CreateLobbySearch";
        let mut all: Vec<u64> = (0..OBJECTS).map(|_| make(create).1).collect();
        assert_eq!(game.0.borrow().counts.exhausted, 0);
        assert_eq!(make(create), (LimitExceeded as u64, 0));
        assert_eq!(game.0.borrow().counts.exhausted, 1);
        assert!(all.iter().all(|&h| h != 0 && h % 16 == 0));
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), OBJECTS);
    }

    #[test]
    fn a_tick_completes_its_own_platforms_calls() {
        let (game, one) = Game::start();
        let two = game.call("EOS_Platform_Create", [OPTIONS]);
        let connect = |platform| game.call("EOS_Platform_GetConnectInterface", [platform]);
        let mut search = 0u64;
        let sessions = game.call("EOS_Platform_GetSessionsInterface", [two]);
        game.call(
            "EOS_Sessions_CreateSessionSearch",
            [sessions, OPTIONS, at(&mut search)],
        );
        let seen: [Seen; 4] = Default::default();
        let told = || seen.each_ref().map(Seen::told);
        game.login(connect(one), &seen[0]);
        game.login(connect(two), &seen[1]);
        game.login(0, &seen[2]);
        game.call(
            "EOS_SessionSearch_Find",
            [search, OPTIONS, seen[3].data(), delegate(note_at_8)],
        );
        for _ in 0..2 {
            game.call("EOS_Platform_Tick", [one]);
            assert_eq!(told(), [OFFLINE, (0, 0), INVALID, (0, 0)]);
            assert_eq!(game.pending(), 2);
        }
        game.call("EOS_Platform_Tick", [two]);
        assert_eq!(told(), [OFFLINE, OFFLINE, INVALID, OFFLINE]);
        assert_eq!(game.pending(), 0);
    }

    #[test]
    fn a_released_platform_calls_nothing_back() {
        let (game, one) = Game::start();
        let two = game.call("EOS_Platform_Create", [OPTIONS]);
        let connect = game.call("EOS_Platform_GetConnectInterface", [two]);
        let seen: [Seen; 3] = Default::default();
        game.login(one, &seen[0]);
        game.login(connect, &seen[1]);
        game.login(0, &seen[2]);
        game.call("EOS_Platform_Release", [two]);
        assert_eq!((game.pending(), game.dropped()), (2, 1));
        game.login(connect, &seen[1]);
        assert_eq!((game.pending(), game.dropped()), (2, 2));
        assert_eq!(game.call("EOS_Platform_GetConnectInterface", [two]), 0);
        // the last platform takes those of no platform with it; a second Release and one of nothing are safe
        for handle in [one, one, 0] {
            game.call("EOS_Platform_Release", [handle]);
        }
        assert_eq!((game.pending(), game.dropped()), (0, 4));
        assert_eq!(game.call("EOS_Platform_Create", [OPTIONS]), one);
        game.call("EOS_Platform_Tick", [one]);
        assert!(seen.iter().all(|s| s.calls.get() == 0));
    }

    #[test]
    fn nothing_is_called_back_after_shutdown() {
        let (game, platform) = Game::start();
        let seen: [Seen; 2] = Default::default();
        game.login(platform, &seen[0]);
        game.login(0, &seen[1]);
        assert_eq!(game.call("EOS_Shutdown", []), Success as u64);
        assert_eq!((game.pending(), game.dropped()), (0, 2));
        game.call("EOS_Platform_Tick", [platform]);
        assert!(seen.iter().all(|s| s.calls.get() == 0));
        game.call("EOS_Platform_Release", [platform]);
        assert_eq!(game.call("EOS_Shutdown", []), NotConfigured as u64);
        assert_eq!(game.call("EOS_Platform_Create", [OPTIONS]), 0);
        assert_eq!(
            game.call("EOS_Initialize", [OPTIONS]),
            AlreadyConfigured as u64
        );
    }
}
