// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The node's I/O thread, from Initialize to Finalize.

use std::os::fd::{AsRawFd as _, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::link::*;
use super::plat::{self, Got, Io, PollSet, now_ms};
use super::station::CONNECT_TIMEOUT_MS;
use super::wire::{self, Next, RLY_MSG_LEN};
use super::{
    COOP_DR_SIGNAL_LOST, COOP_LDN_CONNECT_NOT_FOUND, COOP_ROLE_AUTO, COOP_ROLE_HOST,
    COOP_ROLE_JOIN, COOP_SCOPE_INTERNET, CoopNode, FoundHost, Held, State, locked,
};
use crate::local::mpnet::PnCoopBucket;

const IO_TICK_MS: i32 = 10;
const PING_MS: i64 = 1000;
const LINK_TIMEOUT_MS: i64 = 10_000;
const HELLO_TIMEOUT_MS: i64 = 3000;
/// With the room-code handshake: a relay adds a pairing and longer round trips.
const AUTH_HELLO_MS: i64 = 6000;
/// A station's link waits this long for the relay to pair it (the relay gives up after 10 s).
const RELAY_WAIT_MS: i64 = 12_000;
/// Finalize gives queued goodbyes (KICK, LEAVE) this long.
const FLUSH_ON_STOP_MS: i64 = 200;
/// A link's unread bytes: a whole frame and one read. A peer cannot make the buffer grow.
const RX_MAX: usize = wire::MP_FRAME_MAX + 5 + 0x2000;

/// What the I/O thread waits for.
#[derive(Clone, Copy)]
enum Watch {
    Listener,
    HostUdp,
    StationUdp,
    RelayUdp,
    Link(At),
    RelayControl,
}

impl State {
    /// Closes a link and tells the game's side what went with it.
    pub fn close(&mut self, at: At, why: &str) {
        match at {
            At::Host(j) => {
                if self.pr[j].c.is_ready() {
                    self.hooks.log(format_args!(
                        "mp: host link down: {} ({why})",
                        self.pr[j].tag()
                    ));
                }
                if self.joined_host() == Some(j) {
                    self.network_lost(COOP_DR_SIGNAL_LOST);
                    self.udp_ok = false;
                }
                self.pr[j].scan_done |= self.pr[j].scan_wait;
                if self.waits_for(j) {
                    self.join_result = Some(COOP_LDN_CONNECT_NOT_FOUND);
                }
            }
            At::Station(i) => {
                let c = &self.hc[i];
                if c.is_ready() {
                    self.hooks.log(format_args!(
                        "mp: station link {i} down: {} ({why})",
                        ip(c.peer_ip)
                    ));
                }
                if c.node > 0 {
                    self.station_gone(i);
                }
            }
        }
        *self.conn(at) = Conn::free();
    }

    fn read(&mut self, at: At) {
        for _ in 0..64 {
            let c = self.conn(at);
            // a link being closed after its goodbye reads nothing more
            if !matches!(c.closing, Closing::No | Closing::ByPeer) {
                return;
            }
            let mut more = false;
            let mut rx = std::mem::take(&mut c.rx);
            let have = rx.len();
            if have < RX_MAX && c.closing == Closing::No {
                rx.resize(RX_MAX, 0);
                let got =
                    c.s.as_ref()
                        .map_or(Io::Failed, |s| plat::recv(s, &mut rx[have..]));
                let n = if let Io::Done(n) = got { n } else { 0 };
                rx.truncate(have + n);
                match got {
                    Io::Done(1..) => {
                        c.last_rx = now_ms();
                        more = rx.len() == RX_MAX;
                    }
                    Io::Wait => {}
                    _ => c.closing = Closing::ByPeer, // what arrived before the end is still read
                }
            }
            let used = self.read_buffer(at, &rx);
            let c = self.conn(at);
            if c.is_free() {
                return;
            }
            rx.drain(..used);
            c.rx = rx;
            if !more {
                return;
            }
        }
    }

    /// Takes the whole messages at the start of `rx`; the bytes they had.
    fn read_buffer(&mut self, at: At, rx: &[u8]) -> usize {
        let mut off = self.read_token(at, rx);
        if let At::Host(j) = at
            && self.pr[j].c.stage == Stage::Relay
            && rx.len() - off >= RLY_MSG_LEN
        {
            let answer = wire::relay_get(&rx[off..]);
            off += RLY_MSG_LEN;
            self.paired(j, answer);
        }
        let who = match at {
            At::Host(_) => "host",
            At::Station(_) => "a link from",
        };
        loop {
            let c = self.conn(at);
            if matches!(c.stage, Stage::Relay | Stage::Free)
                || c.x_rpend
                || !matches!(c.closing, Closing::No | Closing::ByPeer)
            {
                return off;
            }
            match wire::frame_next(c.link.as_mut(), &rx[off..]) {
                Next::Wait => return off,
                Next::BadLength => self.malformed(at, who, "a bad frame length"),
                Next::BadTag => {
                    self.stats.bad_tag += 1;
                    self.malformed(at, who, "a frame whose tag does not verify (changed on the way, repeated or dropped)");
                }
                Next::Frame { kind, body, len } => {
                    let body = &rx[off..][body];
                    match at {
                        At::Host(j) => self.station_frame(j, kind, body),
                        At::Station(i) => self.host_frame(i, kind, body),
                    }
                    off += len;
                }
            }
        }
    }

    pub fn link_io(&mut self, at: At, fd: RawFd, got: Got) {
        let c = self.conn(at);
        if c.is_free() || c.fd() != Some(fd) {
            return; // closed or replaced since the poll set was made
        }
        if c.stage == Stage::Connecting {
            let up = c.s.as_ref().is_some_and(plat::connected);
            if !up {
                *c = Conn::free();
                if let At::Host(j) = at {
                    self.pr[j].failed(self.hooks);
                }
                return;
            }
            c.opened = now_ms();
            c.last_rx = c.opened;
            return match at {
                At::Station(i) => self.attach(i),
                At::Host(j) if self.pr[j].relay => self.ask_for_room(j),
                At::Host(j) => self.say_hello(j),
            };
        }
        if got.read || got.error {
            self.read(at);
        }
        let c = self.conn(at);
        if !c.is_free() && got.write {
            c.flush();
        }
    }

    fn link_timers(&mut self, at: At, now: i64) {
        self.x_tick(at, now);
        let internet = self.internet();
        let c = self.conn(at);
        let open = now - c.opened;
        let limit = match c.stage {
            Stage::Free => return,
            Stage::Ready => {
                if now - c.last_tx >= PING_MS {
                    c.send(M_PING, &[]);
                }
                if now - c.last_rx >= LINK_TIMEOUT_MS {
                    self.close(at, "silent for 10 s");
                }
                return;
            }
            Stage::Connecting => {
                // a host's link to the relay; station_timers has the others
                if matches!(at, At::Station(_)) && open > CONNECT_TIMEOUT_MS {
                    self.close(at, "connect timeout");
                }
                return;
            }
            Stage::Relay => RELAY_WAIT_MS,
            Stage::Hello | Stage::Auth if internet => AUTH_HELLO_MS,
            Stage::Hello | Stage::Auth => HELLO_TIMEOUT_MS,
        };
        if open < limit {
            return;
        }
        let why = if c.stage == Stage::Relay {
            "the relay did not pair this link in time"
        } else {
            "no HELLO / WELCOME in time"
        };
        if matches!(at, At::Station(_)) {
            self.stats.bad_input += 1;
        }
        self.close(at, why);
        if let At::Host(j) = at {
            self.pr[j].failed(self.hooks);
        }
    }

    /// Every link in use.
    fn links(&self) -> Vec<At> {
        let stations = (0..self.hc.len()).map(At::Station);
        let hosts = (0..self.pr.len()).filter(|&j| self.pr[j].used);
        stations.chain(hosts.map(At::Host)).collect()
    }

    fn timers(&mut self, found: &[FoundHost]) {
        let now = now_ms();
        if self.cfg.role != COOP_ROLE_HOST {
            self.station_timers(now, found);
        }
        if self.hosting {
            self.accepts_due();
        }
        self.rc_timers(now);
        for at in self.links() {
            self.link_timers(at, now);
        }
        if self.cfg.role == COOP_ROLE_AUTO
            && self.cfg.discovery != 0
            && (self.hosting || self.browse)
        {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                self.hooks.log(format_args!(
                    "disc: no DNS-SD on this platform: visitors join by address (DM_COOP=join:<IPv4>)"
                ));
            }
        }
    }

    /// The sockets to wait for; whether a link still has bytes to send.
    fn watch(&mut self, set: &mut PollSet<Watch>, stopping: bool) -> bool {
        set.clear();
        if !stopping {
            let fixed = [
                (Watch::Listener, self.lsock.as_ref().map(|s| s.as_raw_fd())),
                (Watch::HostUdp, self.husock.as_ref().map(|s| s.as_raw_fd())),
                (
                    Watch::StationUdp,
                    self.susock.as_ref().map(|s| s.as_raw_fd()),
                ),
                (
                    Watch::RelayUdp,
                    self.x_rsock.as_ref().map(|s| s.as_raw_fd()),
                ),
            ];
            for (what, fd) in fixed {
                if let Some(fd) = fd {
                    set.add(what, fd, true, false);
                }
            }
        }
        let mut pending = false;
        for at in self.links() {
            let c = self.conn(at);
            let unsent = !c.tx.is_empty();
            if let Some(fd) = c.fd()
                && !c.is_free()
                && (!stopping || unsent)
            {
                let write = unsent || c.stage == Stage::Connecting;
                set.add(Watch::Link(at), fd, !stopping, write);
                pending |= unsent;
            }
        }
        if let Some(fd) = self.rc.fd()
            && !stopping
        {
            let write = !self.rc.tx.is_empty() || self.rc.stage == Stage::Connecting;
            set.add(Watch::RelayControl, fd, true, write);
        }
        pending
    }

    fn serve(&mut self, what: Watch, fd: RawFd, got: Got) {
        // a socket that was let go meanwhile is not read
        let still = |s: Option<RawFd>| s == Some(fd);
        match what {
            Watch::Listener if still(self.lsock.as_ref().map(|s| s.as_raw_fd())) => self.accept(),
            Watch::HostUdp if still(self.husock.as_ref().map(|s| s.as_raw_fd())) => {
                self.udp_read(true);
            }
            Watch::StationUdp if still(self.susock.as_ref().map(|s| s.as_raw_fd())) => {
                self.udp_read(false);
            }
            Watch::RelayUdp if still(self.x_rsock.as_ref().map(|s| s.as_raw_fd())) => self.x_read(),
            Watch::Link(at @ At::Station(_)) => self.link_io(at, fd, got),
            Watch::Link(at @ At::Host(j)) if self.pr[j].used => self.link_io(at, fd, got),
            Watch::RelayControl => self.rc_io(fd, got),
            _ => {}
        }
    }

    /// Everything a session leaves behind, closed.
    fn reset(&mut self) {
        self.hc.iter_mut().for_each(|c| *c = Conn::free());
        self.pr.iter_mut().for_each(|p| *p = Peer::free());
        *self.rc = Conn::free();
        self.rc_open = false;
        self.zap.clear();
        self.lsock = None;
        self.husock = None;
        self.susock = None;
        self.x_rsock = None;
        self.hosting = false;
        self.bound_port = 0;
        self.udp_port = 0;
        self.udp_ok = false;
        self.token = 0;
        self.upi = None;
    }
}

fn run(n: &CoopNode) {
    let mut s = n.hold();
    let mut set = PollSet::new();
    loop {
        let stopping = s.io_stop;
        let now = now_ms();
        if stopping && s.stop_until == 0 {
            s.stop_until = now + FLUSH_ON_STOP_MS;
        }
        let pending = s.watch(&mut set, stopping);
        if stopping && (!pending || now >= s.stop_until) {
            break;
        }
        s.unlocked(|| set.wait(IO_TICK_MS));
        for (what, fd, got) in set.ready() {
            s.serve(what, fd, got);
        }
        s.zap.clear(); // sockets a game thread let go while the poll had them
        if stopping {
            continue;
        }
        let now = now_ms();
        for at in s.links() {
            if let Some(why) = s.conn(at).close_due(now) {
                let why = match why {
                    Closing::ByPeer => "closed",
                    Closing::Error => "error",
                    _ => "done",
                };
                s.close(at, why);
            }
        }
        let found = locked(&n.hosts).clone();
        s.timers(&found);
        if s.notify {
            s.unlocked(|| {}); // state callbacks owed by what the links did
        }
    }
    locked(&n.hosts).clear();
}

impl Held<'_> {
    /// Starts the I/O thread (Initialize). It waits for the lock this holds.
    pub fn start(&mut self, node: &Arc<CoopNode>) -> std::io::Result<std::thread::JoinHandle<()>> {
        let s = &mut **self;
        s.reset();
        s.io_stop = false;
        s.stop_until = 0;
        s.browse = false;
        s.scan_logged = None;
        s.scan_busy = false;
        s.join_wait = false;
        s.join_result = None;
        s.join_peer = None;
        s.accepts = PnCoopBucket::default();
        s.rc_next = 0;
        s.rc_fails = 0;
        s.rc_said = 0;
        let (cfg, log) = (s.cfg, s.hooks);
        let port = cfg.port;
        match cfg.role {
            COOP_ROLE_JOIN => {
                s.configured_host();
                let with = if cfg.auth != 0 {
                    " with the room code"
                } else {
                    ""
                };
                log.log(format_args!("mp: joining {}:{port}{with}", ip(cfg.addr)));
            }
            COOP_ROLE_HOST => log.log(format_args!(
                "mp: hosts on 127.0.0.1:{port} while the game hosts"
            )),
            _ if cfg.relay_ip != 0 => {
                s.configured_host();
                log.log(format_args!(
                    "mp: auto through the relay {}:{}: opens the room there while the game hosts, asks it for the room's host while the game scans",
                    ip(cfg.relay_ip),
                    cfg.relay_port
                ));
            }
            _ => {
                let on = if cfg.scope == COOP_SCOPE_INTERNET {
                    "every interface for internet play"
                } else {
                    "the LAN"
                };
                let finds = if cfg.discovery != 0 {
                    ", finds LAN hosts with DNS-SD while it scans"
                } else {
                    "; DNS-SD off (DM_COOP_DISCOVERY=0)"
                };
                log.log(format_args!(
                    "mp: auto: hosts on {on} (port {port}) while the game hosts{finds}"
                ));
            }
        }
        let node = Arc::clone(node);
        let thread = std::thread::Builder::new().spawn(move || run(&node))?;
        s.io_on = true;
        Ok(thread)
    }
}

impl CoopNode {
    /// Says goodbye, ends the I/O thread and closes everything (Finalize). Without the lock held.
    pub(super) fn stop(&self, thread: std::thread::JoinHandle<()>) {
        self.hold().io_stop = true;
        let _ = thread.join();
        let mut s = self.hold();
        s.reset();
        s.io_on = false;
    }
}
