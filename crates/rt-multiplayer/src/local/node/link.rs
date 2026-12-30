// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! One TCP control link, the host a station knows, and what both sides refuse: malformed input, too much of it, foreign addresses.
//!
//! Every frame is `u32 length, u8 type, body`, length-checked before it is read; a malformed one closes its link.

use std::ffi::c_int;
use std::net::{Ipv4Addr, TcpStream};
use std::os::fd::{AsRawFd as _, RawFd};

use super::plat::{self, Io, now_ms};
use super::wire::{self, Info, Link, Nonce};
use super::{Socket, State, ZAP_MAX};
use crate::local::mpnet::{
    self, PnCoopBucket, pn_coop_mp_bucket_take, pn_coop_mp_fail_ip_slot, pn_coop_mp_fail_left,
};

/// A link's bytes to send: a peer that stopped reading is lost beyond.
const TX_MAX: usize = 4 << 20;
/// A link with this many bytes still to send takes no more game datagrams: they are dropped, as UDP would drop them on a stalled network,
/// and the game resends what it needs. Control frames still queue up to `TX_MAX`. 64 KiB is about 45 of Mario Kart 8 Deluxe's 1,460-byte
/// datagrams: 0.1 s of a full room's traffic to one station; more would only arrive late.
pub(super) const DGRAM_TX_MAX: usize = 64 << 10;
// What the other end may send. The game sends about 50 datagrams a second per player, so the limits leave 20x room.
/// Game datagrams per second per link, TCP and UDP together (burst twice that), and their bytes.
const RATE_DGRAMS: i64 = 1000;
const RATE_BYTES: i64 = 4 << 20;
/// Frames per second per link (burst twice that); beyond, they are ignored.
pub(super) const RATE_FRAMES: i64 = 2000;
/// Repeated refusals and drops: one line per this.
pub(super) const LOG_GAP_MS: i64 = 5000;
/// Failed room-code proofs a minute for all links; beyond, new handshakes are refused until the budget refills.
const AUTH_FAILS_MIN: i64 = 30;
/// And from one address.
const AUTH_FAILS_IP_MIN: i64 = 6;

// TCP frame types
pub(super) const M_HELLO: u8 = 1;
pub(super) const M_WELCOME: u8 = 2;
pub(super) const M_SCAN_REQ: u8 = 3;
pub(super) const M_SCAN_RESP: u8 = 4;
pub(super) const M_JOIN: u8 = 5;
pub(super) const M_ACCEPT: u8 = 6;
pub(super) const M_REFUSE: u8 = 7;
pub(super) const M_SYNC: u8 = 8;
pub(super) const M_LEAVE: u8 = 9;
pub(super) const M_KICK: u8 = 10;
pub(super) const M_DGRAM: u8 = 11;
pub(super) const M_PING: u8 = 12;
pub(super) const M_PONG: u8 = 13;
// Internet play: HELLO adds the station's nonce; the host answers AUTH_CHAL (its nonce), the station AUTH_PROOF, the host AUTH_OK (its own
// proof) or AUTH_FAIL. From AUTH_OK on, every frame ends in a tag and every datagram has a sequence number and a tag.
pub(super) const M_AUTH_CHAL: u8 = 0x20;
pub(super) const M_AUTH_PROOF: u8 = 0x21;
pub(super) const M_AUTH_OK: u8 = 0x22;
pub(super) const M_AUTH_FAIL: u8 = 0x23;
/// Relay UDP extension: "I have a relay token for this link", sent only on links that got one.
pub(super) const M_X_RUDP: u8 = 0xC5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Free,
    Connecting,
    /// A station's link to a relay, waiting for it to pair the visitor with the host.
    Relay,
    Hello,
    /// The room-code handshake (host: waiting for the proof; station: for the answer).
    Auth,
    Ready,
}

/// The I/O thread closes a link; the others only say so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    No,
    /// Once its bytes are sent.
    Flush,
    Error,
    ByPeer,
}

/// On the host a station's link (a scanner until it joins), on a station its link to one host.
pub struct Conn {
    pub stage: Stage,
    pub s: Option<TcpStream>,
    /// The other end; on the host checked against the station's UDP endpoint.
    pub peer_ip: u32,
    pub peer_port: u16,
    pub rx: Vec<u8>,
    pub tx: Vec<u8>,
    pub last_rx: i64,
    pub last_tx: i64,
    pub opened: i64,
    pub closing: Closing,
    /// Closing after its bytes: closed by then even with some unsent.
    pub close_by: i64,
    pub frames: PnCoopBucket,
    pub dgrams: PnCoopBucket,
    pub bytes: PnCoopBucket,
    /// SCAN_REQ and JOIN have their own, tighter limits.
    pub scans: PnCoopBucket,
    pub joins: PnCoopBucket,
    pub drops: u64,
    pub drop_log: i64,
    // host side, once joined
    /// Node id 1 to 7, -1 before JOIN.
    pub node: c_int,
    pub uid: [u8; 16],
    pub platform: u8,
    pub user: [u8; 0x30],
    pub lcv: u16,
    pub token: u64,
    /// The station's UDP endpoint, learned from its UHELLO; port 0 until then.
    pub udp_ip: u32,
    pub udp_port: u16,
    /// Joined, ACCEPT held until the host's game has read a NetworkInfo that lists it, or `accept_due`.
    pub accept_pending: bool,
    pub accept_gen: u64,
    pub accept_due: i64,
    // internet play
    /// The station's and the host's nonce.
    pub ns: Nonce,
    pub nh: Nonce,
    /// The station's HELLO platform and Uid, which its proof binds.
    pub hello: [u8; 17],
    /// Once the room code is proven.
    pub link: Option<Link>,
    // the relay
    /// Host side: dialled for one visitor (`rly_id` and `rly_cookie` from the relay).
    pub relay: bool,
    pub rly_id: u32,
    pub rly_cookie: u32,
    // relay UDP extension
    /// The relay hello asked for it.
    pub x_rflag: bool,
    /// A host's attach link may still get the relay's token before the first frame.
    pub x_rpend: bool,
    /// The other end offered it.
    pub x_peer: bool,
    /// The relay said both ends bound.
    pub x_bound: bool,
    /// Datagrams go this way.
    pub x_on: bool,
    /// The token; 0: none, the relay or the other end does not do it.
    pub x_rtok: u64,
    /// The next bind; the first ones come fast until `x_fast`.
    pub x_next: i64,
    pub x_fast: i64,
}

pub fn ip(ip: u32) -> Ipv4Addr {
    Ipv4Addr::from(ip)
}

pub fn take(b: &mut PnCoopBucket, now: i64, rate: i64, burst: i64, n: i64) -> bool {
    // SAFETY: the bucket's own fields.
    unsafe { pn_coop_mp_bucket_take(&mut b.milli, &mut b.last, now, rate, burst, n) != 0 }
}

/// Whether a budget of failures a minute still has one.
fn fail_left(b: &mut PnCoopBucket, now: i64, a_minute: i64) -> bool {
    // SAFETY: the bucket's own fields.
    unsafe { pn_coop_mp_fail_left(&mut b.milli, &mut b.last, now, a_minute) != 0 }
}

impl Conn {
    pub fn new(s: Option<TcpStream>, stage: Stage) -> Self {
        let now = now_ms();
        Self {
            stage,
            s,
            peer_ip: 0,
            peer_port: 0,
            rx: Vec::new(),
            tx: Vec::new(),
            last_rx: now,
            last_tx: now,
            opened: now,
            closing: Closing::No,
            close_by: 0,
            frames: PnCoopBucket::default(),
            dgrams: PnCoopBucket::default(),
            bytes: PnCoopBucket::default(),
            scans: PnCoopBucket::default(),
            joins: PnCoopBucket::default(),
            drops: 0,
            drop_log: 0,
            node: -1,
            uid: [0; 16],
            platform: 0,
            user: [0; 0x30],
            lcv: 0,
            token: 0,
            udp_ip: 0,
            udp_port: 0,
            accept_pending: false,
            accept_gen: 0,
            accept_due: 0,
            ns: [0; 16],
            nh: [0; 16],
            hello: [0; 17],
            link: None,
            relay: false,
            rly_id: 0,
            rly_cookie: 0,
            x_rflag: false,
            x_rpend: false,
            x_peer: false,
            x_bound: false,
            x_on: false,
            x_rtok: 0,
            x_next: 0,
            x_fast: 0,
        }
    }

    pub fn free() -> Self {
        Self::new(None, Stage::Free)
    }

    /// A link that dials `ip`.
    pub fn dialling(s: TcpStream, ip: u32, port: u16) -> Self {
        Self {
            peer_ip: ip,
            peer_port: port,
            ..Self::new(Some(s), Stage::Connecting)
        }
    }

    pub fn is_ready(&self) -> bool {
        self.stage == Stage::Ready
    }

    pub fn is_free(&self) -> bool {
        self.stage == Stage::Free
    }

    /// Ready and not on its way out.
    pub fn is_open(&self) -> bool {
        self.is_ready() && self.closing == Closing::No
    }

    /// Host side: a station that has joined.
    pub fn has_joined(&self) -> bool {
        self.is_ready() && self.node > 0
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.s.as_ref().map(|s| s.as_raw_fd())
    }

    pub fn flush(&mut self) {
        while !self.tx.is_empty() && matches!(self.closing, Closing::No | Closing::Flush) {
            match self
                .s
                .as_ref()
                .map_or(Io::Failed, |s| plat::send(s, &self.tx))
            {
                Io::Done(k) => {
                    self.tx.drain(..k);
                    self.last_tx = now_ms();
                }
                Io::Wait => break,
                Io::Failed => self.closing = Closing::Error,
            }
        }
    }

    pub fn send(&mut self, kind: u8, body: &[u8]) {
        let tag = if self.link.is_some() { 16 } else { 0 };
        if self.stage < Stage::Hello
            || self.closing != Closing::No
            || body.len() + 1 + tag > wire::MP_FRAME_MAX
        {
            return;
        }
        if self.tx.len() + body.len() + 5 + tag > TX_MAX
            || !wire::frame_put(self.link.as_mut(), kind, body, &mut self.tx)
        {
            self.closing = Closing::Error; // a peer that stopped reading is lost
            return;
        }
        self.flush();
    }

    /// The relay's own messages: unframed, before the pairing and on its control link.
    pub fn send_raw(&mut self, b: &[u8]) {
        if self.closing != Closing::No || self.tx.len() + b.len() > TX_MAX {
            self.closing = Closing::Error;
            return;
        }
        self.tx.extend_from_slice(b);
        self.flush();
    }

    /// Host side: the station is no node any more.
    pub fn unjoin(&mut self) {
        self.node = -1;
        self.token = 0;
        self.udp_ip = 0;
        self.udp_port = 0;
        self.accept_pending = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The configured host, or the relay.
    Config,
    /// One the app found.
    Found,
}

/// From WELCOME and SCAN_RESP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compat {
    Unknown,
    Yes,
    /// The build or the mods differ: asked again at each scan, not listed.
    Differs,
    /// Another coop protocol: not dialled again.
    Protocol,
}

impl Compat {
    pub fn is_bad(self) -> bool {
        matches!(self, Compat::Differs | Compat::Protocol)
    }
}

/// A host a station knows. Its link carries scans, the join and, once joined, the session.
pub struct Peer {
    pub used: bool,
    pub src: Source,
    pub ip: u32,
    pub port: u16,
    pub c: Conn,
    pub next_dial: i64,
    pub dead_until: i64,
    pub fails: c_int,
    pub compat: Compat,
    /// The host's.
    pub build: String,
    pub mods: u64,
    /// The host's UDP port (WELCOME); 0: none.
    pub udp_port: u16,
    pub scan_wait: bool,
    pub scan_done: bool,
    pub scan_has: bool,
    /// The host's NetworkInfo from its last SCAN_RESP, checked.
    pub scan_info: Box<Info>,
    /// For logs.
    pub name: String,
    /// The relay (`DM_COOP_RELAY`): every dial asks it for the room's host.
    pub relay: bool,
    /// A found host's address as the app last named it; `ip` follows it when no link is up.
    pub found_ip: u32,
    /// The last relay or room-code problem logged: a line when it changes.
    pub said: c_int,
}

impl Peer {
    pub fn free() -> Self {
        Self {
            used: false,
            src: Source::Config,
            ip: 0,
            port: 0,
            c: Conn::free(),
            next_dial: 0,
            dead_until: 0,
            fails: 0,
            compat: Compat::Unknown,
            build: String::new(),
            mods: 0,
            udp_port: 0,
            scan_wait: false,
            scan_done: false,
            scan_has: false,
            scan_info: Box::new([0; wire::LDN_NETINFO]),
            name: String::new(),
            relay: false,
            found_ip: 0,
            said: 0,
        }
    }

    /// `<address>:47600 (<name>)` for logs.
    pub fn tag(&self) -> String {
        let mut tag = format!("{}:{}", ip(self.ip), self.port);
        if !self.name.is_empty() {
            tag += &format!(" ({})", self.name);
        }
        tag
    }

    /// A dial or a link failed: the next one waits longer each time. The configured host comes back quickly.
    pub fn failed(&mut self, log: super::CoopHooks) {
        let config = c_int::from(self.src == Source::Config);
        self.fails += 1;
        self.dead_until = now_ms() + mpnet::pn_coop_mp_dial_backoff_ms(self.fails, config);
        if self.src == Source::Found && self.fails == 6 {
            log.log(format_args!("mp: host {} does not answer", self.tag()));
        }
    }
}

/// A link by its place in the node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// A station's, on the host.
    Station(usize),
    /// To a host, on a station.
    Host(usize),
}

impl State {
    pub fn conn(&mut self, at: At) -> &mut Conn {
        match at {
            At::Station(i) => &mut self.hc[i],
            At::Host(j) => &mut self.pr[j].c,
        }
    }

    /// Lets a socket go that the I/O thread may be polling right now: it closes it after the poll.
    pub fn let_go(&mut self, s: Option<Socket>) {
        if s.is_some() && self.io_on && self.zap.len() < ZAP_MAX {
            self.zap.extend(s);
        }
    }

    /// A malformed frame: the link is closed.
    pub fn malformed(&mut self, at: At, who: &str, why: &str) {
        self.stats.bad_input += 1;
        let k = self.stats.bad_input;
        let log = self.hooks;
        let c = self.conn(at);
        if k <= 8 || k % 100 == 0 {
            log.log(format_args!(
                "mp: {who} {}:{} sent {why}: link closed ({k} malformed inputs so far)",
                ip(c.peer_ip),
                c.peer_port
            ));
        }
        c.closing = Closing::Error;
    }

    pub fn over_rate(&mut self, at: At, what: &str) {
        self.stats.rate_drops += 1;
        let log = self.hooks;
        let c = self.conn(at);
        c.drops += 1;
        let now = now_ms();
        if now - c.drop_log >= LOG_GAP_MS {
            c.drop_log = now;
            log.log(format_args!(
                "mp: {}:{} over its rate: {what} dropped ({} from this link so far)",
                ip(c.peer_ip),
                c.peer_port,
                c.drops
            ));
        }
    }

    /// Whether a game datagram may queue on this link: not while the other end does not take what it has.
    pub fn dgram_room(&mut self, at: At) -> bool {
        let log = self.hooks;
        let c = self.conn(at);
        if c.tx.len() < DGRAM_TX_MAX {
            return true;
        }
        c.drops += 1;
        let now = now_ms();
        if now - c.drop_log >= LOG_GAP_MS {
            c.drop_log = now;
            log.log(format_args!(
                "mp: {}:{} is not taking what was sent ({} bytes waiting): game datagrams dropped ({} from this link so far)",
                ip(c.peer_ip),
                c.peer_port,
                c.tx.len(),
                c.drops
            ));
        }
        self.stats.rate_drops += 1;
        false
    }

    /// Whether the other end may send this datagram now.
    pub fn dgram_ok(&mut self, at: At, len: usize) -> bool {
        let now = now_ms();
        let c = self.conn(at);
        let ok = take(&mut c.dgrams, now, RATE_DGRAMS, 2 * RATE_DGRAMS, 1)
            && take(&mut c.bytes, now, RATE_BYTES, 2 * RATE_BYTES, len as i64);
        if !ok {
            self.over_rate(at, "game datagrams");
        }
        ok
    }

    /// Whether the scope takes this peer address; counts and logs a refusal.
    pub fn source_ok(&mut self, from: u32) -> bool {
        let scope = self.cfg.scope;
        if wire::allowed(scope, from) {
            return true;
        }
        let now = now_ms();
        self.stats.refused_src += 1;
        let k = self.stats.refused_src;
        if k <= 4 || now - self.log_src_at >= LOG_GAP_MS {
            let vpn = if scope == super::COOP_SCOPE_LAN {
                wire::vpn_hint(from)
            } else {
                ""
            };
            let wanted = match scope {
                super::COOP_SCOPE_LOOPBACK => "loopback",
                super::COOP_SCOPE_INTERNET => "valid unicast",
                _ => "loopback, private or link-local",
            };
            let advice = if vpn.is_empty() {
                ""
            } else {
                "; through a VPN, every player turns on internet play"
            };
            self.hooks.log(format_args!(
                "mp: refused {}{vpn}: not a {wanted} address ({k} refused so far){advice}",
                ip(from)
            ));
            self.log_src_at = now;
        }
        false
    }

    /// The failure budget of an address: the one unseen the longest makes room for a new one.
    fn fail_budget(&mut self, ip: u32) -> &mut PnCoopBucket {
        // SAFETY: the list and its length.
        let i =
            unsafe { pn_coop_mp_fail_ip_slot(self.fail_ip.as_mut_ptr(), self.fail_ip.len(), ip) };
        &mut self.fail_ip[i].b
    }

    /// Internet play: may the station of link `i` try the room code now?
    pub fn auth_allowed(&mut self, i: usize) -> bool {
        let now = now_ms();
        let (from, relay) = (self.hc[i].peer_ip, self.hc[i].relay);
        let mut ok = fail_left(&mut self.fail_all, now, AUTH_FAILS_MIN);
        if ok && !relay {
            ok = fail_left(self.fail_budget(from), now, AUTH_FAILS_IP_MIN);
        }
        if !ok {
            self.stats.auth_fail += 1;
            if now - self.log_auth_at >= LOG_GAP_MS {
                self.log_auth_at = now;
                self.hooks.log(format_args!(
                    "mp: a link from {} closed before its handshake: too many wrong room codes in the last minute{} ({} failures so far)",
                    ip(from),
                    if relay { "" } else { " (from it, or from everyone)" },
                    self.stats.auth_fail
                ));
            }
        }
        ok
    }

    pub fn auth_failed(&mut self, i: usize) {
        let now = now_ms();
        let (from, port, relay) = (self.hc[i].peer_ip, self.hc[i].peer_port, self.hc[i].relay);
        fail_left(&mut self.fail_all, now, AUTH_FAILS_MIN);
        self.fail_all.milli -= 1000;
        if !relay {
            let budget = self.fail_budget(from);
            fail_left(budget, now, AUTH_FAILS_IP_MIN);
            budget.milli -= 1000;
        }
        self.stats.auth_fail += 1;
        let k = self.stats.auth_fail;
        if k <= 4 || now - self.log_auth_at >= LOG_GAP_MS {
            self.log_auth_at = now;
            self.hooks.log(format_args!(
                "mp: a link from {}:{port}{} did not prove the room code (a wrong code, or not a player): closed ({k} failures so far)",
                ip(from),
                if relay { " (through the relay)" } else { "" }
            ));
        }
    }
}
