// SPDX-License-Identifier: GPL-3.0-only
//! The host's side of local wireless over IP (Peanuts Co-op, `engine/peanuts/coop`): the one node of the process, made from
//! `DM_COOP`, and what the hooks of nn::ldn and nn::socket share. `hle_coop.h` declares it for the hooks that are still C.

use super::Text;
use rt_config::env_store;
use rt_config::log::{Hex, log};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Write;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};

/// `coop_node` of `pn_multiplayer.h` (rt-multiplayer `local/node.rs`), null for none.
pub type Node = *mut c_void;

/// `coop_hooks` of it.
#[repr(C)]
struct Hooks {
    user: *mut c_void,
    log: unsafe extern "C" fn(*mut c_void, *const c_char),
    sleep_ns: extern "C" fn(*mut c_void, i64),
    on_state: extern "C" fn(*mut c_void, c_int),
    build: extern "C" fn(*mut c_void) -> *const c_char,
    mods: unsafe extern "C" fn(*mut c_void, *mut c_char, usize) -> u64,
}

// pn_multiplayer.h
const FD_BASE: c_int = 0x100;
const DEVICE_DISABLED: u32 = 0x2ccb;
const ROLE_HOST: c_int = 1;
const ROLE_JOIN: c_int = 2;
const AP_CREATED: c_int = 3;
const STATION_CONNECTED: c_int = 5;

unsafe extern "C" {
    fn coop_env_node(hooks: *const Hooks) -> Node;
    fn coop_role(node: Node) -> c_int;
    fn coop_ldn_state(node: Node) -> c_int;
    fn coop_ldn_reject(node: Node, ip: u32) -> u32;
    fn coop_room_snap(node: Node, snap: *mut c_void);
    fn coop_disc_set(
        node: Node,
        names: *const *const c_char,
        ips: *const u32,
        ports: *const u16,
        count: c_int,
    ) -> c_int;
    fn coop_vnet_is(node: Node, fd: c_int) -> c_int;
    /// `hle.c`: main's build ID, "" for none.
    fn dm_main_build_id() -> *const c_char;
    // hle_thread.c
    safe fn dm_guest_sleep_ns(ns: i64);
    fn hle_system_event_binding(event: *mut c_void) -> u64;
    safe fn hle_signal_system_event_binding(binding: u64) -> c_int;
    /// `hle_net.c`: the calling thread's socket error code.
    safe fn dm_sk_seterr(error: c_int);
}

/// The guest's state-change event, by the lifetime of its binding; 0 for none.
static EVENT: AtomicU64 = AtomicU64::new(0);

/// # Safety
/// `event` is a bound SystemEvent or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_coop_set_event(event: *mut c_void) {
    let binding = if event.is_null() {
        0
    } else {
        // SAFETY: the caller's contract.
        unsafe { hle_system_event_binding(event) }
    };
    EVENT.store(binding, SeqCst);
}

/// The length of an address to leave out of a log line at `at`, else 0: run logs are shared on issues, and the module logs the
/// devices' own ("mp: joining a.b.c.d:47600"). An IPv4 of four parts to 255, not after a letter, digit or dot and not followed by a digit
/// or a fifth part, but loopback, the room's virtual network (169.254/16) and 0.0.0.0; a port after it stays.
fn address_at(line: &[u8], at: usize) -> usize {
    if at > 0 && (line[at - 1].is_ascii_alphanumeric() || line[at - 1] == b'.') {
        return 0;
    }
    let mut rest = &line[at..];
    let mut parts = [0; 4];
    for (i, part) in parts.iter_mut().enumerate() {
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=3).contains(&digits) {
            return 0;
        }
        *part = rest[..digits]
            .iter()
            .fold(0, |v, c| v * 10 + u32::from(c - b'0'));
        rest = &rest[digits..];
        if *part > 255 {
            return 0;
        }
        if i < 3 {
            let [b'.', after @ ..] = rest else { return 0 };
            rest = after;
        }
    }
    let longer = matches!(rest, [b'.', c, ..] if c.is_ascii_digit()); // a version a.b.c.d.e
    if longer || matches!(parts, [127, ..] | [169, 254, ..] | [0, 0, 0, 0]) {
        return 0;
    }
    line.len() - at - rest.len()
}

fn hidden(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len());
    let mut at = 0;
    while at < line.len() {
        let n = address_at(line, at);
        if n > 0 {
            out.extend(b"<lan>");
        } else {
            out.push(line[at]);
        }
        at += n.max(1);
    }
    out
}

unsafe extern "C" fn on_log(_: *mut c_void, line: *const c_char) {
    // SAFETY: a line of the module's.
    let line = unsafe { CStr::from_ptr(line) }.to_bytes();
    // a red line stays one: [RED] first, as every red line
    let (red, line) = match line.strip_prefix(b"[RED] ") {
        Some(rest) => ("[RED] ", rest),
        None => ("", line),
    };
    let mut out = format!("[dm] {red}coop: ").into_bytes();
    out.extend(hidden(line));
    out.push(b'\n');
    let _ = std::io::stderr().write_all(&out);
}

extern "C" fn on_sleep(_: *mut c_void, ns: i64) {
    dm_guest_sleep_ns(ns);
}

extern "C" fn on_state(_: *mut c_void, _state: c_int) {
    let binding = EVENT.load(SeqCst);
    if binding != 0 {
        hle_signal_system_event_binding(binding);
    }
}

extern "C" fn build(_: *mut c_void) -> *const c_char {
    // SAFETY: gives a C string that stays.
    unsafe { dm_main_build_id() }
}

/// The fingerprint of the active mods and cheats (`DM_COOP_MODS`): a peer with another one is refused.
unsafe extern "C" fn mods(_: *mut c_void, what: *mut c_char, n: usize) -> u64 {
    let mods = env_store::coop_mods();
    if !what.is_null() && n > 0 {
        let name = if mods != 0 { "DM_COOP_MODS" } else { "" };
        let len = name.len().min(n - 1);
        // SAFETY: n bytes of the module's.
        unsafe {
            what.copy_from_nonoverlapping(name.as_ptr().cast(), len);
            what.add(len).write(0);
        }
    }
    mods
}

/// The node once it was made, for readers that must not make it.
static MADE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// Without `DM_COOP` no node and no line; its value is never shown.
fn make() -> Node {
    if env_store::coop().is_none() {
        return null_mut();
    }
    let hooks = Hooks {
        user: null_mut(),
        log: on_log,
        sleep_ns: on_sleep,
        on_state,
        build,
        mods,
    };
    // SAFETY: the module copies the hooks.
    let node = unsafe { coop_env_node(&hooks) };
    MADE.store(node, SeqCst);
    if node.is_null() {
        log(format_args!(
            "[RED] coop: DM_COOP is set but not valid (auto[:port] | join:<IPv4>[:port] | host:<port>): no co-op node, local wireless stays off"
        ));
    } else {
        log(format_args!(
            "coop: co-op node up (DM_COOP set), main build {:.16}",
            Text(build(null_mut()))
        ));
    }
    node
}

/// The node, made at the first call; null while `DM_COOP` is off.
#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_node() -> Node {
    static NODE: OnceLock<usize> = OnceLock::new();
    std::ptr::with_exposed_provenance_mut(*NODE.get_or_init(|| make().expose_provenance()))
}

/// The node if it was made already, else null.
#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_node_made() -> Node {
    MADE.load(SeqCst)
}

/// # Safety
/// `snap` is a `PnLocalRoomSnap` to fill, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_coop_room_snap(snap: *mut c_void) -> c_int {
    let node = dm_coop_node_made();
    if node.is_null() {
        return 0;
    }
    if !snap.is_null() {
        // SAFETY: a live node, and the caller's contract.
        unsafe { coop_room_snap(node, snap) };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_room_reject(ip: u32) -> u32 {
    let node = dm_coop_node_made();
    if node.is_null() {
        return DEVICE_DISABLED;
    }
    // SAFETY: a live node.
    unsafe { coop_ldn_reject(node, ip) }
}

/// # Safety
/// The three lists have `count` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_coop_room_disc_set(
    names: *const *const c_char,
    ips: *const u32,
    ports: *const u16,
    count: c_int,
) -> c_int {
    let node = dm_coop_node_made();
    if node.is_null() {
        return -1;
    }
    // SAFETY: a live node, and the caller's contract.
    unsafe { coop_disc_set(node, names, ips, ports, count) }
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_has_node() -> c_int {
    c_int::from(!dm_coop_node().is_null())
}

/// Whether a room or its peers are there or the player hosts or joins by hand, not while `DM_COOP=auto` waits idle.
#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_active_play() -> c_int {
    let node = dm_coop_node_made();
    if node.is_null() {
        return 0;
    }
    // SAFETY: a live node.
    let by_hand = matches!(unsafe { coop_role(node) }, ROLE_HOST | ROLE_JOIN);
    // SAFETY: as above.
    let in_a_room = || {
        matches!(
            unsafe { coop_ldn_state(node) },
            AP_CREATED | STATION_CONNECTED
        )
    };
    c_int::from(by_hand || in_a_room())
}

/// Whether `fd` is one of the module's virtual sockets.
#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_vfd(fd: c_int) -> c_int {
    let node = dm_coop_node();
    // SAFETY: a live node.
    c_int::from(!node.is_null() && fd >= FD_BASE && unsafe { coop_vnet_is(node, fd) } != 0)
}

/// Linux's number (Horizon's) of a socket error the module names as FreeBSD does.
fn linux_error(error: c_int) -> c_int {
    const FROM_35: [u8; 31] = [
        11, 115, 114, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105,
        106, 107, 108, 109, 110, 111, 40, 36, 112, 113,
    ];
    let known = error.checked_sub(35).and_then(|i| usize::try_from(i).ok());
    known
        .and_then(|i| FROM_35.get(i))
        .map_or(error, |e| c_int::from(*e))
}

/// An answer of the module's: below 0 its error, which the game reads as the thread's socket error, and -1.
#[unsafe(no_mangle)]
pub extern "C" fn dm_coop_ret(answer: i64) -> c_int {
    if answer < 0 {
        dm_sk_seterr(linux_error(answer.wrapping_neg() as c_int));
        return -1;
    }
    answer as c_int
}

/// A call whose answer was logged: the name's address, the last answer and the lines so far.
struct Traced {
    name: *const c_char,
    answer: i64,
    lines: u32,
}
// SAFETY: the address of a literal.
unsafe impl Send for Traced {}

/// Logs a call when its answer changes, at most 16 times, while there is a node. A call is told by the address of its name.
///
/// # Safety
/// `name` is a literal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_coop_trace(name: *const c_char, answer: i64) {
    const NONE: Traced = Traced {
        name: null(),
        answer: 0,
        lines: 0,
    };
    static CALLS: Mutex<[Traced; 64]> = Mutex::new([NONE; 64]);
    if dm_coop_node().is_null() {
        return;
    }
    let mut calls = super::lock(&CALLS);
    let Some(call) = calls
        .iter_mut()
        .find(|c| c.name.is_null() || c.name == name)
    else {
        return;
    };
    let told = call.name == name && call.answer == answer || call.lines >= 16;
    call.name = name;
    call.answer = answer;
    call.lines += u32::from(!told);
    drop(calls);
    if !told {
        log(format_args!(
            "coop: {} -> {}",
            Text(name),
            Hex(answer as u64)
        ));
    }
}

#[test]
fn addresses_of_devices_are_hidden() {
    for (line, shown) in [
        (
            concat!("mp: joining 192", ".168.1.20:47600"),
            "mp: joining <lan>:47600",
        ),
        (concat!("10", ".0.0.7 and 8.8.8.8"), "<lan> and <lan>"),
        (
            "127.0.0.1 169.254.3.4 0.0.0.0",
            "127.0.0.1 169.254.3.4 0.0.0.0",
        ),
        (
            "v1.2.3.4 1.2.3.4.5 1.2.3.256 1.2.3",
            "v1.2.3.4 1.2.3.4.5 1.2.3.256 1.2.3",
        ),
        ("a 1.2.3.4. b 0001.2.3.4", "a <lan>. b 0001.2.3.4"),
    ] {
        assert_eq!(hidden(line.as_bytes()), shown.as_bytes(), "{line}");
    }
}

#[test]
fn errors_get_linux_numbers() {
    let table = [
        (35, 11),
        (39, 89),
        (48, 98),
        (50, 100),
        (65, 113),
        (9, 9),
        (22, 22),
        (66, 66),
    ];
    for (freebsd, linux) in table {
        assert_eq!(linux_error(freebsd), linux);
    }
}
