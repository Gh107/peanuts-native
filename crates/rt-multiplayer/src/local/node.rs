// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Ported from pokopia-native's co-op module (MIT, engine/peanuts/coop/LICENSE, credited in app/NOTICE.md); its relay UDP parts are Recompia's (GPL-3.0).
//! A game's local wireless (`nn::ldn`) over IP: one node, its state behind one lock, and the C interface that rt-horizon's `host_os/coop.rs` and `engine/host/hle_net.c` call.
//!
//! - [`calls`]: the `nn::ldn` calls and the state machine.
//! - [`sockets`]: the `nn::socket` calls on the virtual network.
//! - [`datagrams`]: the game's datagrams between the devices.
//! - [`io`]: the I/O thread, which owns accepting, dialling, reading and closing; game threads only append to a link's send buffer.
//! - [`host`], [`station`], [`relay`]: what the two ends of a link say, and the relay between them.
//! - [`env`](mod@env): the process's node, from the start's `DM_COOP`.
//!
//! Off unless `DM_COOP` is set. Peers are loopback and LAN addresses; internet play is opt-in, proves a room code and is not encrypted.
//! No target of this tree has DNS-SD: the app finds the hosts itself and names them with [`coop_disc_set`].

use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use super::mpnet::{PnCoopBucket, PnCoopFailIp};
use super::room::PnLocalRoomSnap;
use super::vnet::PnCoopVnet;

pub mod calls;
mod datagrams;
pub mod env;
mod host;
mod io;
mod link;
mod plat;
mod relay;
pub mod sockets;
mod station;
#[cfg(test)]
mod tests;
mod wire;

use link::{Conn, Peer};
use wire::Info;

pub const COOP_ROLE_HOST: c_int = 1;
pub const COOP_ROLE_JOIN: c_int = 2;
pub const COOP_ROLE_AUTO: c_int = 3;

pub const COOP_LS_NONE: c_int = 0;
pub const COOP_LS_INITIALIZED: c_int = 1;
pub const COOP_LS_AP: c_int = 2;
pub const COOP_LS_AP_CREATED: c_int = 3;
pub const COOP_LS_STATION: c_int = 4;
pub const COOP_LS_STATION_CONNECTED: c_int = 5;

const COOP_SCOPE_LOOPBACK: c_int = 0;
const COOP_SCOPE_LAN: c_int = 1;
const COOP_SCOPE_INTERNET: c_int = 2;

const COOP_DR_NONE: c_int = 0;
const COOP_DR_BY_USER: c_int = 1;
const COOP_DR_DESTROYED_BY_USER: c_int = 3;
const COOP_DR_REJECTED: c_int = 5;
const COOP_DR_SIGNAL_LOST: c_int = 6;

// nn::Result values of nn::ldn (module 203)
pub const COOP_LDN_INVALID_STATE: u32 = 0x40CB;
pub const COOP_LDN_DEVICE_DISABLED: u32 = 0x2CCB;
pub const COOP_LDN_INVALID_ARGUMENT: u32 = 0xC0CB;
pub const COOP_LDN_CONNECT_NOT_FOUND: u32 = 0x82CB;
pub const COOP_LDN_CONNECT_TIMEOUT: u32 = 0x84CB;
pub const COOP_LDN_CONNECT_REJECTED: u32 = 0x86CB;
const COOP_LDN_VERSION_TOO_LOW: u32 = 0xE2CB;
const COOP_LDN_VERSION_TOO_HIGH: u32 = 0xE4CB;
const COOP_LDN_TOO_MANY_PLAYERS: u32 = 0x120CB;

const LDN_NODES: usize = 8;
const HOST_CONNS: usize = 16;
const PEERS: usize = 8;
/// Hosts the app may name.
const HOSTS_MAX: usize = 16;
/// A game datagram's payload.
const DGRAM_MAX: usize = 4096;
/// Internet play's biggest UDP packet, which is also the biggest thing put together in [`State::scratch`].
const PACKET_MAX: usize = wire::MP_UDP_HDR3 + wire::MP_DG_HDR + DGRAM_MAX + super::auth::CAUTH_TAG;

const MP_PROTO: u16 = 2;
const MP_PROTO_INET: u16 = 3;
const MP_MAGIC: u32 = 0x3150_4350; // "PCP1"

/// What the host gives the node. Any of them may be null.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CoopHooks {
    pub user: *mut c_void,
    /// One line without a newline; null: silent.
    pub log: Option<unsafe extern "C" fn(user: *mut c_void, line: *const c_char)>,
    /// Waits inside game calls (Scan, Connect, Poll, a blocking RecvFrom); null: a plain sleep.
    pub sleep_ns: Option<unsafe extern "C" fn(user: *mut c_void, ns: i64)>,
    /// Every state change and NetworkInfo update (nn::ldn's state-change event); called without the node's lock.
    pub on_state: Option<unsafe extern "C" fn(user: *mut c_void, state: c_int)>,
    /// main's build ID in hex, whose first 16 digits peers compare before a join; null: unknown, not compared.
    pub build: Option<unsafe extern "C" fn(user: *mut c_void) -> *const c_char>,
    /// A fingerprint of the active gameplay mods or cheats, 0 for none, compared too; `what`: a short text for logs.
    pub mods: Option<unsafe extern "C" fn(user: *mut c_void, what: *mut c_char, n: usize) -> u64>,
}
// SAFETY: coop_create's contract: the callbacks and their user may be used from any thread while the node lives.
unsafe impl Send for CoopHooks {}
// SAFETY: as above.
unsafe impl Sync for CoopHooks {}

/// A node's configuration, from [`env::coop_cfg_parse_ex`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CoopCfg {
    /// `COOP_ROLE_*`. HOST listens on 127.0.0.1 while the game hosts (an SSH tunnel's end), JOIN dials one configured host, AUTO hosts on
    /// the LAN while the game hosts and dials the hosts the app found while it scans.
    pub role: c_int,
    /// Which addresses may connect or be dialled: loopback (0), LAN (1) or, with proven room codes, any (2).
    pub scope: c_int,
    /// Join: the host's IPv4, host order.
    pub addr: u32,
    /// Host and auto: the TCP and UDP port (host: 0 lets the system pick; auto falls back to one it picks); join: the host's.
    pub port: u16,
    /// Auto: dial found hosts while the game scans; 1 by default.
    pub discovery: c_int,
    /// Auto: listen on 127.0.0.1 only.
    pub bind_loopback: c_int,
    /// `nn::account::Uid` as it lies in memory.
    pub uid: [u8; 16],
    /// The LocalCommunicationId that replaces the SDK's -1 ("this application"); 0 keeps it.
    pub lcid: u64,
    /// `NodeInfo.Platform` (1: Switch 2).
    pub platform: u8,
    /// Game datagrams over the control link instead of UDP.
    pub tcp_only: c_int,
    /// 1: internet play (coop protocol 3).
    pub auth: c_int,
    /// The room code, normalized.
    pub room: [c_char; 17],
    /// The code was made here: the host shows it.
    pub room_new: c_int,
    /// The relay, host order; 0: none.
    pub relay_ip: u32,
    pub relay_port: u16,
    pub hooks: CoopHooks,
}

/// Counters since the node was made, and what is up now.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoopStats {
    /// Host: station links up; station: links to hosts up.
    pub links: c_int,
    /// Links whose game datagrams travel over UDP.
    pub udp_links: c_int,
    /// Game datagrams sent and received per path.
    pub udp_tx: u64,
    pub udp_rx: u64,
    pub tcp_tx: u64,
    pub tcp_rx: u64,
    /// Connections and UDP packets from addresses the scope refuses.
    pub refused_src: u64,
    pub refused_join: u64,
    /// Malformed frames, packets and records: each closes its link or is dropped.
    pub bad_input: u64,
    /// Frames, datagrams and connections the rate limits dropped.
    pub rate_drops: u64,
    /// Hosts the app found.
    pub discovered: c_int,
    /// Internet play: links that proved the room code, links that failed it, tags that did not verify, repeated datagrams.
    pub auth_ok: u64,
    pub auth_fail: u64,
    pub bad_tag: u64,
    pub replays: u64,
    /// The host's room is open at the relay.
    pub relay_up: c_int,
}

impl CoopHooks {
    fn log(&self, line: fmt::Arguments<'_>) {
        if let Some(log) = self.log {
            let line = format!("{line}\0");
            // SAFETY: a NUL-terminated line; the hook is the host's.
            unsafe { log(self.user, line.as_ptr().cast()) };
        }
    }

    fn sleep(&self, ns: i64) {
        match self.sleep_ns {
            // SAFETY: the hook is the host's.
            Some(sleep) => unsafe { sleep(self.user, ns) },
            None => plat::sleep_ns(ns),
        }
    }

    fn state_changed(&self, state: c_int) {
        if let Some(on_state) = self.on_state {
            // SAFETY: the hook is the host's.
            unsafe { on_state(self.user, state) };
        }
    }

    /// main's build: 16 hex digits in lower case, or empty.
    fn build(&self) -> String {
        // SAFETY: the hook is the host's; it answers null or a C string.
        let id = self.build.map(|build| unsafe { build(self.user) });
        let Some(id) = id.filter(|id| !id.is_null()) else {
            return String::new();
        };
        // SAFETY: as above.
        let id = unsafe { CStr::from_ptr(id) }.to_bytes();
        match id.get(..16) {
            Some(id) if id.iter().all(u8::is_ascii_hexdigit) => {
                id.iter().map(|c| c.to_ascii_lowercase() as char).collect()
            }
            _ => String::new(),
        }
    }

    fn mods(&self) -> (u64, String) {
        let Some(mods) = self.mods else {
            return (0, String::new());
        };
        let mut what = [0 as c_char; 64];
        // SAFETY: the hook is the host's; it writes at most the 64 bytes, a C string.
        let fingerprint = unsafe { mods(self.user, what.as_mut_ptr(), what.len()) };
        what[63] = 0;
        // SAFETY: ended above.
        let what = unsafe { CStr::from_ptr(what.as_ptr()) };
        (fingerprint, what.to_string_lossy().into_owned())
    }
}

/// A host the app found.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FoundHost {
    name: String,
    ip: u32,
    port: u16,
}

/// One co-op node. Thread-safe: one lock and one I/O thread.
pub struct CoopNode {
    hooks: CoopHooks,
    role: c_int,
    state: Mutex<State>,
    /// Initialize and Finalize against each other, and the I/O thread between them.
    life: Mutex<Option<JoinHandle<()>>>,
    hosts: Mutex<Vec<FoundHost>>,
}

/// All that the node's lock guards. Its big parts are on the heap: a node is made on a game's thread, whose stack can be small.
struct State {
    hooks: CoopHooks,
    cfg: CoopCfg,
    /// A state callback is owed, made after the lock is released.
    notify: bool,
    // what peers compare before a join
    build: String,
    mods: u64,
    mods_what: String,
    // ldn
    ls: c_int,
    reason: c_int,
    netcfg: [u8; 0x20],
    user: [u8; 0x30],
    sec_hash: u64,
    challenge: u64,
    sec_mode: u16,
    adv: Vec<u8>,
    policy: c_int,
    /// AddAcceptFilterEntry: devices by their MAC's first 4 bytes, for BlackList and WhiteList.
    filter: Vec<[u8; 4]>,
    /// Host: the network it builds; station: the host's, as last synced.
    info: Box<Info>,
    have_info: bool,
    /// Info changes, and the last change the game read.
    info_gen: u64,
    info_seen: u64,
    /// The NodeCount the game last read.
    seen_count: u8,
    session: [u8; 16],
    server_random: [u8; 16],
    /// 169.254.S.0, host order; 0 without a network.
    subnet: u32,
    self_id: c_int,
    self_lcv: u16,
    // transport
    io_on: bool,
    io_stop: bool,
    stop_until: i64,
    /// Packets are put together here, under the lock: a game thread's stack can be small.
    scratch: Vec<u8>,
    // internet play
    proto: u16,
    k_auth: [u8; 32],
    room_id: [u8; 16],
    /// Failed proofs: a budget a minute for every link, and one per address (links through the relay all come from it: only the first).
    fail_all: PnCoopBucket,
    fail_ip: Vec<PnCoopFailIp>,
    log_auth_at: i64,
    log_roam_at: i64,
    // host through a relay: the control link that keeps its room open
    rc: Box<Conn>,
    rc_open: bool,
    rc_next: i64,
    rc_said_at: i64,
    rc_fails: i64,
    rc_said: u8,
    // host: listening only while the game hosts
    hosting: bool,
    lsock: Option<TcpListener>,
    husock: Option<UdpSocket>,
    bound_port: u16,
    udp_port: u16,
    hc: Vec<Conn>,
    accepts: PnCoopBucket,
    // station
    pr: Vec<Peer>,
    /// The peer joined.
    upi: Option<usize>,
    susock: Option<UdpSocket>,
    /// Its token from ACCEPT.
    token: u64,
    udp_ok: bool,
    next_uhello: i64,
    uhello_until: i64,
    scan_busy: bool,
    join_wait: bool,
    join_peer: Option<usize>,
    join_result: Option<u32>,
    /// Auto: looking for hosts, from the first OpenStation or Scan to OpenAccessPoint or Finalize.
    browse: bool,
    browse_t0: i64,
    /// What the last Scan reported: a line when it changes.
    scan_logged: Option<(usize, usize, usize)>,
    /// Sockets the I/O thread may be polling: it closes them after its poll.
    zap: Vec<Socket>,
    stats: CoopStats,
    udp_junk: u64,
    log_src_at: i64,
    log_junk_at: i64,
    vnet: Option<Box<PnCoopVnet>>,
    // relay UDP extension: one socket for every link with a relay token, and room for the relay's header
    x_rsock: Option<UdpSocket>,
    x_buf: Vec<u8>,
}

/// A socket on its way out: dropped is closed.
#[expect(dead_code, reason = "held only to be closed later")]
enum Socket {
    Listener(TcpListener),
    Link(TcpStream),
    Udp(UdpSocket),
}

/// Sockets [`State::zap`] holds until the poll ends.
const ZAP_MAX: usize = 8;

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The node's lock, held. Letting go makes the state callback that is owed.
struct Held<'a> {
    node: &'a CoopNode,
    state: Option<MutexGuard<'a, State>>,
}

impl Held<'_> {
    /// Lets go for one sleep of the game's thread; what is owed stays owed.
    fn wait(&mut self, ns: i64) {
        self.state = None;
        self.node.hooks.sleep(ns);
        self.state = Some(locked(&self.node.state));
    }

    /// Lets go while `f` runs.
    fn unlocked(&mut self, f: impl FnOnce()) {
        self.let_go();
        f();
        self.state = Some(locked(&self.node.state));
    }

    fn let_go(&mut self) {
        let Some(mut s) = self.state.take() else {
            return;
        };
        let (owed, state) = (std::mem::take(&mut s.notify), s.ls);
        drop(s);
        if owed {
            self.node.hooks.state_changed(state);
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.let_go();
    }
}

impl Deref for Held<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.state.as_ref().expect("held")
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.state.as_mut().expect("held")
    }
}

impl CoopNode {
    fn new(cfg: &CoopCfg) -> Arc<Self> {
        let auth = cfg.auth != 0;
        let (k_auth, room_id) = if auth {
            // SAFETY: coop_cfg_parse_ex ends the code; the array's last byte is never more than its NUL.
            wire::room_keys(unsafe { CStr::from_ptr(cfg.room.as_ptr()) })
        } else {
            ([0; 32], [0; 16])
        };
        let state = State {
            hooks: cfg.hooks,
            cfg: *cfg,
            notify: false,
            build: String::new(),
            mods: 0,
            mods_what: String::new(),
            ls: COOP_LS_NONE,
            reason: COOP_DR_NONE,
            netcfg: [0; 0x20],
            user: [0; 0x30],
            sec_hash: 0,
            challenge: 0,
            sec_mode: 0,
            adv: Vec::new(),
            policy: 0,
            filter: Vec::new(),
            info: Box::new([0; wire::LDN_NETINFO]),
            have_info: false,
            info_gen: 0,
            info_seen: 0,
            seen_count: 0,
            session: [0; 16],
            server_random: [0; 16],
            subnet: 0,
            self_id: 0,
            self_lcv: 0,
            io_on: false,
            io_stop: false,
            stop_until: 0,
            scratch: vec![0; PACKET_MAX],
            proto: if auth { MP_PROTO_INET } else { MP_PROTO },
            k_auth,
            room_id,
            fail_all: PnCoopBucket::default(),
            fail_ip: vec![PnCoopFailIp::default(); 16],
            log_auth_at: 0,
            log_roam_at: 0,
            rc: Box::new(Conn::free()),
            rc_open: false,
            rc_next: 0,
            rc_said_at: 0,
            rc_fails: 0,
            rc_said: 0,
            hosting: false,
            lsock: None,
            husock: None,
            bound_port: 0,
            udp_port: 0,
            hc: (0..HOST_CONNS).map(|_| Conn::free()).collect(),
            accepts: PnCoopBucket::default(),
            pr: (0..PEERS).map(|_| Peer::free()).collect(),
            upi: None,
            susock: None,
            token: 0,
            udp_ok: false,
            next_uhello: 0,
            uhello_until: 0,
            scan_busy: false,
            join_wait: false,
            join_peer: None,
            join_result: None,
            browse: false,
            browse_t0: 0,
            scan_logged: None,
            zap: Vec::new(),
            stats: CoopStats::default(),
            udp_junk: 0,
            log_src_at: 0,
            log_junk_at: 0,
            vnet: None,
            x_rsock: None,
            x_buf: vec![0; wire::RLY_X_HDR + PACKET_MAX],
        };
        Arc::new(Self {
            hooks: cfg.hooks,
            role: cfg.role,
            state: Mutex::new(state),
            life: Mutex::new(None),
            hosts: Mutex::new(Vec::new()),
        })
    }

    fn hold(&self) -> Held<'_> {
        Held {
            node: self,
            state: Some(locked(&self.state)),
        }
    }

    fn port(&self) -> u16 {
        let s = self.hold();
        if s.hosting { s.bound_port } else { 0 }
    }

    /// The hosts the app found, in place of the last ones. How many are kept.
    fn set_hosts(&self, found: impl Iterator<Item = FoundHost>) -> usize {
        let hosts: Vec<_> = found
            .filter(|h| {
                (1..64).contains(&h.name.len())
                    && !h.name.bytes().any(|c| c < 0x20 || c == 0x7F)
                    && h.port != 0
                    && wire::allowed(COOP_SCOPE_LAN, h.ip)
            })
            .take(HOSTS_MAX)
            .collect();
        let k = hosts.len();
        let mut now = locked(&self.hosts);
        let (same, were) = (*now == hosts, now.len());
        *now = hosts;
        drop(now);
        if !same {
            self.hooks
                .log(format_args!("disc: {k} host(s) from the app (were {were})"));
        }
        k
    }

    fn stats(&self) -> CoopStats {
        let s = self.hold();
        let up = |c: &&Conn| c.is_ready();
        let hosts = || {
            s.pr.iter()
                .enumerate()
                .filter(|(_, p)| p.used && p.c.is_ready())
        };
        CoopStats {
            links: (s.hc.iter().filter(up).count() + hosts().count()) as c_int,
            udp_links: (s
                .hc
                .iter()
                .filter(up)
                .filter(|c| c.node > 0 && c.udp_port != 0)
                .count()
                + hosts()
                    .filter(|&(i, _)| Some(i) == s.upi && s.udp_ok)
                    .count()) as c_int,
            bad_input: s.stats.bad_input + s.udp_junk,
            discovered: locked(&self.hosts).len() as c_int,
            relay_up: c_int::from(s.rc_open),
            ..s.stats
        }
    }

    /// Reads the room without marking the NetworkInfo as read by the game, which would release a held ACCEPT.
    fn snap(&self, out: &mut PnLocalRoomSnap) {
        let s = self.hold();
        out.ls = s.ls;
        out.reason = s.reason;
        out.self_node = s.self_id;
        out.browse = c_int::from(s.browse);
        out.have = c_int::from(s.on_network() && s.have_info);
        if out.have != 0 {
            out.info = *s.info;
        }
        out.port = if s.hosting { s.bound_port } else { 0 };
        out.role = self.role;
    }
}

impl State {
    /// The game hosts a network or has joined one.
    fn on_network(&self) -> bool {
        matches!(self.ls, COOP_LS_AP_CREATED | COOP_LS_STATION_CONNECTED)
    }

    fn internet(&self) -> bool {
        self.cfg.auth != 0
    }

    fn set_state(&mut self, to: c_int) {
        // a game that looks for rooms opens and closes the station several times a second: not logged
        let scan = matches!(
            (self.ls, to),
            (COOP_LS_INITIALIZED, COOP_LS_STATION) | (COOP_LS_STATION, COOP_LS_INITIALIZED)
        );
        if self.ls != to && !scan {
            self.hooks
                .log(format_args!("ldn: state {} -> {to}", self.ls));
        }
        self.ls = to;
        self.notify = true;
    }

    /// The virtual address of a node.
    fn vip(&self, node: c_int) -> u32 {
        self.subnet | (node + 1) as u32
    }

    fn is_broadcast(&self, ip: u32) -> bool {
        ip == u32::MAX || (self.subnet != 0 && ip == self.subnet | 0xFF)
    }

    /// Reads again what peers compare: the build, and the mods, which cheats turned on or off change.
    fn ident(&mut self) {
        self.build = self.hooks.build();
        let (mods, what) = self.hooks.mods();
        if mods != self.mods || what != self.mods_what {
            if mods != 0 {
                let what = if what.is_empty() { "?" } else { &what };
                self.hooks.log(format_args!(
                    "compat: gameplay mods active ({what}): fingerprint {mods:016x}; only players with the same mods can join"
                ));
            } else if self.mods != 0 {
                self.hooks
                    .log(format_args!("compat: no gameplay mods active now"));
            }
        }
        self.mods = mods;
        self.mods_what = what;
    }

    /// The build for a log line.
    fn build_shown(&self) -> &str {
        shown(&self.build)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // the room code and its keys
        // SAFETY: the array's own bytes
        unsafe { super::auth::cwipe(self.cfg.room.as_mut_ptr().cast(), self.cfg.room.len()) };
        wire::wipe(&mut self.k_auth);
        wire::wipe(&mut self.room_id);
    }
}

fn shown(build: &str) -> &str {
    if build.is_empty() { "unknown" } else { build }
}

// ---------- the C interface ----------

/// Makes a node; it does nothing until the game initializes nn::ldn.
///
/// # Safety
/// `c` is a configuration of [`env::coop_cfg_parse_ex`]; its hooks may be called from any thread until [`coop_destroy`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_create(c: *const CoopCfg) -> *mut CoopNode {
    // SAFETY: the caller's
    Arc::into_raw(CoopNode::new(unsafe { &*c })).cast_mut()
}

/// Finalizes and frees a node; null is no node.
///
/// # Safety
/// `n` is from [`coop_create`], and nobody uses it any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_destroy(n: *mut CoopNode) {
    if !n.is_null() {
        // SAFETY: the caller's, and the reference coop_create gave out
        let n = unsafe { Arc::from_raw(n) };
        n.finalize();
    }
}

/// Host and auto: the port bound while the game hosts, else 0.
///
/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_port(n: *const CoopNode) -> u16 {
    // SAFETY: the caller's
    unsafe { &*n }.port()
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_role(n: *const CoopNode) -> c_int {
    // SAFETY: the caller's
    unsafe { &*n }.role
}

/// The room for the app, without [`calls::coop_ldn_network_info`]'s side effect. Null does nothing.
///
/// # Safety
/// `n` and `s` are null or a live node and a snapshot to fill.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_room_snap(n: *const CoopNode, s: *mut PnLocalRoomSnap) {
    // SAFETY: the caller's
    if let (Some(n), Some(s)) = unsafe { (n.as_ref(), s.as_mut()) } {
        n.snap(s);
    }
}

/// # Safety
/// `n` is a live node, `s` has room for the answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_get_stats(n: *const CoopNode, s: *mut CoopStats) {
    // SAFETY: the caller's
    let stats = unsafe { &*n }.stats();
    // SAFETY: the caller's
    unsafe { s.write(stats) }
}

/// The hosts the app found (Android's NsdManager and its beacon, `dev.peanuts.local.LocalGame`), which an auto node dials while the game
/// scans. The set replaces the last one, `count` 0 forgets them. Hosts outside the LAN and bad names are left out. How many are kept (at
/// most 16), -1 without a node.
///
/// # Safety
/// `n` is null or a live node; the three lists have `count` entries, the names null or C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_disc_set(
    n: *const CoopNode,
    names: *const *const c_char,
    ips: *const u32,
    ports: *const u16,
    count: c_int,
) -> c_int {
    // SAFETY: the caller's
    let Some(n) = (unsafe { n.as_ref() }) else {
        return -1;
    };
    let host = |i: usize| {
        // SAFETY: the caller's, below count
        let (name, ip, port) = unsafe { (*names.add(i), *ips.add(i), *ports.add(i)) };
        (!name.is_null()).then(|| FoundHost {
            // SAFETY: the caller's
            name: unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned(),
            ip,
            port,
        })
    };
    n.set_hosts((0..count.max(0) as usize).filter_map(host)) as c_int
}
