// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Its relay UDP parts are Recompia's (GPL-3.0), credited in app/NOTICE.md.
//! Internet play through a relay (`tools/coop-relay`): the host's control link that keeps its room open, and the relay UDP extension.
//!
//! A link's first 32 bytes say what it is; the relay answers in 16-byte messages, and once it pairs a visitor's link with one its host
//! dialled, it copies bytes between them without reading them.
//!
//! The extension: a relay link of internet play asks for it (not with `tcp_only`). One that got a token from the relay offers it to the
//! other end (M_X_RUDP, tagged) and binds its endpoint at the relay; once the other end offered it too and the relay says both ends bound,
//! its datagrams go as the tagged packets they would be directly, behind the relay's header. With any build or relay without it in the
//! session nothing changes on the wire.

use std::os::fd::RawFd;

use super::datagrams::{U_DGRAM, UDP_READS};
use super::link::*;
use super::plat::{self, Got, Io, Packet, now_ms};
use super::station::CONNECT_TIMEOUT_MS;
use super::wire::{self, RLY_MSG_LEN, RelayMsg, Tag};
use super::{PACKET_MAX, State};

/// The host's control link pings this often; silent for `RELAY_TIMEOUT_MS`, it is dialled again.
const RELAY_PING_MS: i64 = 5000;
const RELAY_TIMEOUT_MS: i64 = 20_000;
/// A refused or lost control link is dialled again after this, and up to 15 s while it keeps failing.
const RELAY_RETRY_MS: i64 = 2000;
/// A link closed after its goodbye gets this long to send it.
pub(super) const CLOSE_FLUSH_MS: i64 = 300;

// what a link is to the relay
const RLY_HOST: u8 = 1;
const RLY_JOIN: u8 = 2;
const RLY_ATTACH: u8 = 3;
// the relay's messages
const RLY_OK: u8 = 1;
const RLY_VISITOR: u8 = 2;
const RLY_ERR: u8 = 4;
/// The token of the relay UDP extension.
const RLY_X_UDP: u8 = 0xC5;
const RLY_E_NOROOM: u8 = 1;
const RLY_E_TAKEN: u8 = 2;
const RLY_E_TIMEOUT: u8 = 5;
const RLY_E_BAD: u8 = 6;
// the relay's UDP packets
const RLY_XU_BOUND: u8 = 2;
const RLY_XU_DATA: u8 = 3;

impl State {
    fn x_enabled(&self) -> bool {
        self.cfg.relay_ip != 0 && self.internet() && self.cfg.tcp_only == 0
    }

    /// The host's link for one visitor is up.
    pub fn attach(&mut self, i: usize) {
        let udp = self.x_enabled();
        let c = &mut self.hc[i];
        c.stage = Stage::Hello;
        c.x_rflag = udp;
        c.x_rpend = udp;
        c.send_raw(&wire::relay_hello(
            RLY_ATTACH,
            &self.room_id,
            c.rly_id,
            c.rly_cookie,
            udp,
        ));
    }

    /// A station's link to the relay is up: HELLO once the relay pairs it.
    pub fn ask_for_room(&mut self, j: usize) {
        let udp = self.x_enabled();
        let c = &mut self.pr[j].c;
        c.stage = Stage::Relay;
        c.x_rflag = udp;
        c.send_raw(&wire::relay_hello(RLY_JOIN, &self.room_id, 0, 0, udp));
    }

    /// The relay's answer to a station: paired with the host, or why not.
    pub fn paired(&mut self, j: usize, answer: Option<RelayMsg>) {
        let now = now_ms();
        let code = match answer {
            Some(m) if m.kind == RLY_OK => {
                self.pr[j].c.opened = now;
                return self.say_hello(j);
            }
            Some(m) if m.kind == RLY_ERR => m.code,
            _ => RLY_E_BAD,
        };
        self.say_once(j, 100 + i32::from(code), |host| {
            format!("mp: {host}: the relay says {}", wire::relay_err(code))
        });
        let p = &mut self.pr[j];
        p.fails += 1;
        // within the relay's lookups a minute
        let soon = matches!(code, RLY_E_NOROOM | RLY_E_TIMEOUT);
        p.dead_until = now + if soon { 2000 } else { 5000 };
        p.c.closing = Closing::Error;
    }

    /// The token for this link, which comes before the visitor's OK or before the host's first frame. The bytes read.
    pub fn read_token(&mut self, at: At, rx: &[u8]) -> usize {
        let visitor = matches!(at, At::Host(_));
        let c = self.conn(at);
        let expected = if visitor {
            c.stage == Stage::Relay
        } else {
            c.x_rpend
        };
        if !c.x_rflag || !expected || rx.len() < 4 {
            return 0;
        }
        if &rx[..4] != b"PKR1" {
            c.x_rpend = false; // frames: no token (a relay without the extension, or a visitor that did not ask)
            return 0;
        }
        match wire::relay_get(rx) {
            Some(m) if m.kind == RLY_X_UDP => {
                c.x_rpend = false;
                self.got_token(at, u64::from(m.arg) | u64::from(m.cookie) << 32);
                RLY_MSG_LEN
            }
            _ => {
                if !visitor && rx.len() >= RLY_MSG_LEN {
                    c.x_rpend = false; // left to the frames (a bad frame length closes the link)
                }
                0
            }
        }
    }

    fn got_token(&mut self, at: At, token: u64) {
        if token == 0 {
            return;
        }
        if self.x_rsock.is_none() {
            self.x_rsock = plat::udp_open(0, 0).map(|(s, _)| s);
        }
        if self.x_rsock.is_none() {
            self.hooks.log(format_args!(
                "mp: no UDP socket for relay UDP: datagrams stay on the link"
            ));
            return;
        }
        let c = self.conn(at);
        c.x_rtok = token;
        c.x_next = 0;
        c.x_fast = now_ms() + 5000;
    }

    /// Sends the datagram of `len` bytes in `scratch` through the relay.
    pub fn x_send(&mut self, at: At, token: u64, len: usize) {
        let c = match at {
            At::Station(i) => &mut self.hc[i],
            At::Host(j) => &mut self.pr[j].c,
        };
        let (buf, out) = (&mut self.scratch, &mut self.x_buf);
        let len = wire::x_data(c.link.as_mut(), c.x_rtok, token, buf, len, out);
        if let (1.., Some(sock)) = (len, &self.x_rsock) {
            plat::send_to(sock, &out[..len], self.cfg.relay_ip, self.cfg.relay_port);
        }
    }

    /// Binds every 100 ms for 5 s, then every second until both ends are bound and the other end offered it; then every 5 s (the NAT's
    /// mapping).
    pub fn x_tick(&mut self, at: At, now: i64) {
        let log = self.hooks;
        let c = match at {
            At::Station(i) => &mut self.hc[i],
            At::Host(j) => &mut self.pr[j].c,
        };
        let Some(sock) = &self.x_rsock else { return };
        if c.x_rtok == 0 || !c.is_open() {
            return;
        }
        if !c.x_on && c.x_bound && c.x_peer && c.link.is_some() {
            c.x_on = true;
            if c.relay && c.rly_id != 0 {
                log.log(format_args!(
                    "mp: visitor {} datagrams over UDP through the relay",
                    c.rly_id
                ));
            } else {
                log.log(format_args!("mp: datagrams over UDP through the relay"));
            }
        }
        if now < c.x_next {
            return;
        }
        let bind = wire::x_bind(c.x_rtok);
        plat::send_to(sock, &bind, self.cfg.relay_ip, self.cfg.relay_port);
        c.x_next = now
            + match (c.x_on, now < c.x_fast) {
                (true, _) => 5000,
                (false, true) => 100,
                (false, false) => 1000,
            };
    }

    /// Packets from the relay: BOUND for a link's token, or DATA, a packet the other end tagged.
    pub fn x_read(&mut self) {
        let mut b = [0u8; wire::RLY_X_HDR + PACKET_MAX + 64];
        for _ in 0..UDP_READS {
            let Some(sock) = &self.x_rsock else { break };
            let good = match plat::recv_from(sock, &mut b) {
                Packet::End => break,
                Packet::Junk => false,
                Packet::From { len, ip, port } => {
                    (ip, port) == (self.cfg.relay_ip, self.cfg.relay_port)
                        && len < b.len()
                        && self.x_packet(&b[..len])
                }
            };
            if !good {
                self.udp_junk += 1;
            }
        }
    }

    /// False: not a packet of one of this node's links.
    fn x_packet(&mut self, b: &[u8]) -> bool {
        let Some(x) = wire::x_get(b).filter(|x| x.token != 0) else {
            return false;
        };
        let ours = |c: &Conn| c.is_ready() && c.x_rtok == x.token;
        let station = self.hc.iter().position(ours).map(At::Station);
        let host = || self.pr.iter().position(|p| p.used && ours(&p.c));
        let Some(at) = station.or_else(|| host().map(At::Host)) else {
            return false;
        };
        let own_token = self.token;
        let c = self.conn(at);
        if c.closing != Closing::No {
            return false;
        }
        if x.kind == RLY_XU_BOUND && x.inner.is_empty() {
            c.x_bound |= x.flags & 1 != 0;
            return true;
        }
        if x.kind != RLY_XU_DATA || c.link.is_none() {
            return false;
        }
        let Some(u) = wire::udp_get_tagged(x.inner).filter(|u| u.kind == U_DGRAM) else {
            return false;
        };
        let known = match at {
            At::Host(_) => own_token != 0 && u.token == own_token,
            At::Station(_) => c.node > 0 && u.token == c.token,
        };
        if !known {
            return false;
        }
        match wire::udp_check(c.link.as_mut(), x.inner, u.seq) {
            Tag::Good => {}
            Tag::Bad => {
                self.stats.bad_tag += 1;
                return false;
            }
            Tag::Replay => {
                self.stats.replays += 1;
                return true;
            }
        }
        match at {
            At::Host(j) => self.station_dgram(j, u.body, true),
            At::Station(i) => self.host_dgram(i, u.body, true),
        }
        true
    }

    // ---------- the host's control link ----------

    fn rc_close(&mut self, why: &str, quiet: bool) {
        let now = now_ms();
        if !quiet && self.hosting {
            if self.rc_open || now - self.rc_said_at >= LOG_GAP_MS {
                self.rc_said_at = now;
                self.hooks.log(format_args!(
                    "mp: the link to the relay closed ({why}): dialled again"
                ));
            }
            self.rc_fails += 1;
            let back = (RELAY_RETRY_MS * self.rc_fails).min(15_000);
            self.rc_next = self.rc_next.max(now + back);
        }
        *self.rc = Conn::free();
        self.rc_open = false;
    }

    fn rc_message(&mut self, b: &[u8]) {
        let now = now_ms();
        let Some(m) = wire::relay_get(b) else {
            self.stats.bad_input += 1;
            self.rc.closing = Closing::Error;
            return;
        };
        match m.kind {
            RLY_OK if !self.rc_open => {
                self.rc_open = true;
                self.rc_fails = 0;
                self.rc_said = 0;
                let [a, b, c, d, ..] = self.room_id;
                self.hooks.log(format_args!(
                    "mp: the relay opened the room (id {a:02x}{b:02x}{c:02x}{d:02x}...): visitors with the room code reach this host through it"
                ));
            }
            RLY_VISITOR => {
                // a visitor asks for this room: a link of its own to the relay, which pairs the two
                let Some(i) = self.hc.iter().position(Conn::is_free) else {
                    self.stats.rate_drops += 1;
                    self.hooks.log(format_args!(
                        "mp: visitor {} through the relay not answered: every link slot is taken",
                        m.arg
                    ));
                    return;
                };
                let (ip, port) = (self.cfg.relay_ip, self.cfg.relay_port);
                if let Some(s) = plat::tcp_connect(ip, port) {
                    self.hc[i] = Conn {
                        relay: true,
                        rly_id: m.arg,
                        rly_cookie: m.cookie,
                        ..Conn::dialling(s, ip, port)
                    };
                }
            }
            RLY_ERR => {
                if self.rc_said != m.code {
                    self.rc_said = m.code;
                    self.hooks.log(format_args!(
                        "mp: the relay refused the room: {}",
                        wire::relay_err(m.code)
                    ));
                }
                self.rc.closing = Closing::Error;
                self.rc_open = false;
                self.rc_said_at = now; // said: the close that follows adds no line
                if m.code == RLY_E_TAKEN {
                    self.rc_next = self.rc_next.max(now + 10_000);
                }
            }
            _ => {} // the relay closes a visitor's link itself, and PONG
        }
    }

    pub fn rc_io(&mut self, fd: RawFd, got: Got) {
        const RX: usize = 1024;
        if self.rc.is_free() || self.rc.fd() != Some(fd) {
            return;
        }
        if self.rc.stage == Stage::Connecting {
            if !self.rc.s.as_ref().is_some_and(plat::connected) {
                return self.rc_close("the relay cannot be reached", false);
            }
            self.rc.stage = Stage::Ready;
            self.rc.opened = now_ms();
            self.rc.last_rx = self.rc.opened;
            let hello = wire::relay_hello(RLY_HOST, &self.room_id, 0, 0, false);
            return self.rc.send_raw(&hello);
        }
        for _ in 0..16 {
            if !(got.read || got.error) || self.rc.closing != Closing::No {
                break;
            }
            let c = &mut *self.rc;
            let at = c.rx.len();
            c.rx.resize(RX, 0);
            let read =
                c.s.as_ref()
                    .map_or(Io::Failed, |s| plat::recv(s, &mut c.rx[at..]));
            c.rx.truncate(at + if let Io::Done(k) = read { k } else { 0 });
            match read {
                Io::Done(1..) => c.last_rx = now_ms(),
                Io::Wait => break,
                _ => {
                    c.closing = Closing::ByPeer;
                    break;
                }
            }
            let rx = std::mem::take(&mut c.rx);
            let mut off = 0;
            while rx.len() - off >= RLY_MSG_LEN && self.rc.closing == Closing::No {
                self.rc_message(&rx[off..off + RLY_MSG_LEN]);
                off += RLY_MSG_LEN;
            }
            self.rc.rx = rx[off..].to_vec();
        }
        if got.write {
            self.rc.flush();
        }
    }

    pub fn rc_timers(&mut self, now: i64) {
        if !self.hosting || self.cfg.relay_ip == 0 {
            if !self.rc.is_free() && self.rc.closing == Closing::No {
                self.rc.closing = Closing::Flush;
            }
        } else {
            match self.rc.stage {
                Stage::Free if now >= self.rc_next => {
                    self.rc_next = now + RELAY_RETRY_MS;
                    let (ip, port) = (self.cfg.relay_ip, self.cfg.relay_port);
                    if let Some(s) = plat::tcp_connect(ip, port) {
                        *self.rc = Conn::dialling(s, ip, port);
                    }
                }
                Stage::Connecting if now - self.rc.opened > CONNECT_TIMEOUT_MS => {
                    self.rc_close("the relay does not answer", false);
                }
                Stage::Ready if self.rc.closing == Closing::No => {
                    if now - self.rc.last_tx >= RELAY_PING_MS {
                        self.rc.send_raw(&wire::relay_ping());
                        self.rc.last_tx = now;
                    }
                    if now - self.rc.last_rx >= RELAY_TIMEOUT_MS {
                        self.rc_close("the relay went silent", false);
                    }
                }
                _ => {}
            }
        }
        if let Some(why) = self.rc.close_due(now) {
            let why = if why == Closing::ByPeer {
                "closed by the relay"
            } else {
                "an error"
            };
            self.rc_close(why, self.rc.closing == Closing::Flush);
        }
    }
}

impl Conn {
    /// How a link that is closing goes now: at once, or once its bytes are sent or had their time.
    pub fn close_due(&mut self, now: i64) -> Option<Closing> {
        if self.is_free() || self.closing == Closing::No {
            return None;
        }
        if self.closing == Closing::Flush && self.close_by == 0 {
            self.close_by = now + CLOSE_FLUSH_MS;
        }
        (self.closing != Closing::Flush || self.tx.is_empty() || now >= self.close_by)
            .then_some(self.closing)
    }
}
