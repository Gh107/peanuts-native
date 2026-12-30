// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The host's side of a link: the LDN access point, which listens only while the game hosts.
//!
//! It answers a station's HELLO with WELCOME (in internet play once the station has proven the room code), its SCAN_REQ with the
//! NetworkInfo, checks a JOIN as nn::ldn's Connect results say, and sends SYNC after every join, leave, advertise or policy change.

use std::ffi::c_int;
use std::ptr::null;

use super::link::*;
use super::plat::{self, now_ms};
use super::wire::{self, get16, get32, get64};
use super::{
    COOP_LDN_CONNECT_NOT_FOUND, COOP_LDN_CONNECT_REJECTED, COOP_LDN_INVALID_STATE,
    COOP_LDN_TOO_MANY_PLAYERS, COOP_LDN_VERSION_TOO_HIGH, COOP_LDN_VERSION_TOO_LOW,
    COOP_LS_AP_CREATED, COOP_ROLE_AUTO, COOP_ROLE_HOST, COOP_SCOPE_INTERNET, COOP_SCOPE_LOOPBACK,
    HOST_CONNS, Held, LDN_NODES, MP_MAGIC, MP_PROTO_INET, Socket, State, ZAP_MAX, shown,
};
use crate::local::ldn::{PnCoopLdnHostInput, PnCoopLdnNode, pn_coop_ldn_host_rebuild};
use crate::local::mpnet::pn_coop_mp_accept_slot;

/// Longest a station's ACCEPT waits for the host's game to read the NetworkInfo (it polls every frame).
const ACCEPT_WAIT_MS: i64 = 300;
/// New links per second.
const RATE_ACCEPTS: i64 = 20;
/// Links from one address that have not joined (waiting for their HELLO, or scanning).
pub(super) const PENDING_PER_IP: c_int = 4;
/// Per second per link, burst as much; the game scans about once a second. A faster JOIN is refused unread.
const RATE_SCANS: i64 = 20;
const RATE_JOINS: i64 = 5;

/// What a station asks to join with.
struct Join<'a> {
    network: &'a [u8],
    user: &'a [u8],
    lcv: u16,
    sec_hash: u64,
    build: &'a str,
    mods: u64,
}

impl State {
    /// Builds the NetworkInfo from the host's own state and the joined stations.
    pub fn rebuild(&mut self) {
        let own = PnCoopLdnNode {
            node: 0,
            platform: self.cfg.platform,
            lcv: self.self_lcv,
            uid: self.cfg.uid,
            user: self.user,
        };
        let stations = self.hc.iter().filter(|c| c.has_joined());
        let nodes: Vec<_> = std::iter::once(own)
            .chain(stations.map(|c| PnCoopLdnNode {
                node: c.node,
                platform: c.platform,
                lcv: c.lcv,
                uid: c.uid,
                user: c.user,
            }))
            .take(LDN_NODES)
            .collect();
        let input = PnCoopLdnHostInput {
            netcfg: self.netcfg.as_ptr(),
            session: self.session.as_ptr(),
            server_random: self.server_random.as_ptr(),
            adv: if self.adv.is_empty() {
                null()
            } else {
                self.adv.as_ptr()
            },
            advn: self.adv.len() as u16,
            sec_mode: self.sec_mode,
            policy: self.policy,
            subnet: self.subnet,
            challenge: self.challenge,
            nodes: nodes.as_ptr(),
            node_count: nodes.len(),
        };
        // SAFETY: arrays of the sizes the input's fields name, with their lengths, and a whole NetworkInfo to fill.
        unsafe { pn_coop_ldn_host_rebuild(&input, self.info.as_mut_ptr()) };
        self.have_info = true;
        self.info_gen += 1;
    }

    /// The network changed: built again, and told to the stations and the game.
    pub fn network_changed(&mut self) {
        self.rebuild();
        self.sync(None);
        self.notify = true;
    }

    /// SYNC to every joined station whose ACCEPT is out, but `except`.
    fn sync(&mut self, except: Option<usize>) {
        for (i, c) in self.hc.iter_mut().enumerate() {
            if Some(i) != except && c.has_joined() && !c.accept_pending {
                c.send(M_SYNC, &self.info[..]);
            }
        }
    }

    /// The ACCEPTs that waited for the game to read a NetworkInfo with the station in it.
    pub fn accepts_due(&mut self) {
        let now = now_ms();
        for c in &mut self.hc {
            if !c.has_joined() || !c.accept_pending {
                continue;
            }
            let read = self.info_seen >= c.accept_gen;
            if !read && now < c.accept_due {
                continue;
            }
            let mut accept = Vec::with_capacity(9 + wire::LDN_NETINFO);
            accept.push(c.node as u8);
            accept.extend(c.token.to_le_bytes());
            accept.extend(&self.info[..]);
            c.send(M_ACCEPT, &accept);
            c.accept_pending = false;
            let how = if read {
                "after the game read the NetworkInfo"
            } else {
                "without the game reading the NetworkInfo"
            };
            self.hooks.log(format_args!(
                "mp: node {} joined (ACCEPT sent {how})",
                c.node
            ));
        }
    }

    pub fn kick(&mut self, i: usize, reason: c_int) {
        let c = &mut self.hc[i];
        self.hooks.log(format_args!(
            "mp: node {} removed (disconnect reason {reason})",
            c.node
        ));
        c.send(M_KICK, &[reason as u8]);
        c.unjoin();
    }

    /// A station left.
    pub fn station_gone(&mut self, i: usize) {
        let c = &mut self.hc[i];
        if c.node > 0 {
            self.hooks.log(format_args!("mp: node {} left", c.node));
        }
        c.unjoin();
        if self.ls == COOP_LS_AP_CREATED {
            self.network_changed();
        }
    }

    /// The joined station with this virtual address.
    pub fn station_at(&self, ip: u32) -> Option<usize> {
        self.hc
            .iter()
            .position(|c| c.has_joined() && self.vip(c.node) == ip)
    }

    /// `full: false`: only the protocol, for a link that is closed next (internet play tells it nothing more).
    fn send_welcome(&mut self, i: usize, full: bool) {
        let c = &mut self.hc[i];
        let port = if c.relay { 0 } else { self.udp_port };
        let ident = full.then_some((self.build.as_str(), self.mods));
        c.send(M_WELCOME, &wire::welcome(self.proto, port, ident));
    }

    fn link_up(&mut self, i: usize) {
        self.hc[i].stage = Stage::Ready;
        self.send_welcome(i, true);
        let c = &mut self.hc[i];
        if c.x_rtok != 0 {
            c.send(M_X_RUDP, &[]); // after WELCOME: the station waits for that first
        }
        let proven = if c.link.is_some() {
            ", room code proven"
        } else {
            ""
        };
        if c.relay {
            self.hooks.log(format_args!(
                "mp: station link {i} up through the relay (visitor {}){proven}",
                c.rly_id
            ));
        } else {
            self.hooks.log(format_args!(
                "mp: station link {i} up from {}:{}{proven}",
                ip(c.peer_ip),
                c.peer_port
            ));
        }
    }

    /// A frame of the station on link `i`.
    pub fn host_frame(&mut self, i: usize, kind: u8, b: &[u8]) {
        match self.hc[i].stage {
            Stage::Hello => return self.on_hello(i, kind, b),
            Stage::Auth => return self.on_proof(i, kind, b),
            _ => {}
        }
        let at = At::Station(i);
        let now = now_ms();
        let c = &mut self.hc[i];
        if !take(&mut c.frames, now, RATE_FRAMES, 2 * RATE_FRAMES, 1) {
            return self.over_rate(at, "frames");
        }
        match kind {
            M_SCAN_REQ => {
                if !take(&mut c.scans, now, RATE_SCANS, RATE_SCANS, 1) {
                    return self.over_rate(at, "scan requests");
                }
                let open = self.ls == COOP_LS_AP_CREATED && self.have_info;
                let mut r = vec![u8::from(open)];
                r.extend(wire::ident_put(&self.build, self.mods));
                if open {
                    r.extend(&self.info[..]);
                }
                c.send(M_SCAN_RESP, &r);
            }
            M_JOIN => self.on_join(i, b),
            M_LEAVE if c.node > 0 => self.station_gone(i),
            M_DGRAM => self.host_dgram(i, b, false),
            M_PING => c.send(M_PONG, &[]),
            M_X_RUDP => c.x_peer |= c.x_rtok != 0,
            _ => {} // PONG, and types of later protocols
        }
    }

    fn on_hello(&mut self, i: usize, kind: u8, b: &[u8]) {
        let at = At::Station(i);
        if kind != M_HELLO || b.len() < 6 || get32(b) != MP_MAGIC {
            return self.malformed(at, "a link from", "no coop HELLO");
        }
        let theirs = get16(&b[4..]);
        if theirs != self.proto {
            // told this host's protocol, so the other end can say what to update
            self.send_welcome(i, !self.internet());
            let c = &mut self.hc[i];
            c.closing = Closing::Flush;
            let (from, own) = (ip(c.peer_ip), self.proto);
            if theirs == MP_PROTO_INET || own == MP_PROTO_INET {
                self.hooks.log(format_args!(
                    "mp: {from} speaks coop protocol {theirs}, this host {own}: closed (internet play must be on for both players, or off for both)"
                ));
            } else {
                self.hooks.log(format_args!(
                    "mp: {from} speaks coop protocol {theirs}, this build {own}: closed (both players need the same build of this app)"
                ));
            }
            return;
        }
        let whole = if self.internet() {
            wire::MP_HELLO3_LEN
        } else {
            wire::MP_HELLO_LEN
        };
        if b.len() < whole {
            return self.malformed(at, "a link from", "a short HELLO");
        }
        let c = &mut self.hc[i];
        c.platform = b[6];
        c.uid.copy_from_slice(&b[7..23]);
        if !self.internet() {
            return self.link_up(i);
        }
        // internet play: the station proves the room code before anything else is said
        if !self.auth_allowed(i) {
            self.hc[i].closing = Closing::Error;
            return;
        }
        let c = &mut self.hc[i];
        c.hello.copy_from_slice(&b[6..23]);
        c.ns.copy_from_slice(&b[wire::MP_HELLO_LEN..wire::MP_HELLO3_LEN]);
        c.nh = plat::random();
        c.send(M_AUTH_CHAL, &wire::challenge(&c.nh));
        c.stage = Stage::Auth;
    }

    fn on_proof(&mut self, i: usize, kind: u8, b: &[u8]) {
        if kind != M_AUTH_PROOF || b.len() < 32 {
            return self.malformed(At::Station(i), "a link from", "no room-code proof");
        }
        let c = &mut self.hc[i];
        let mut want = wire::proof(&self.k_auth, &c.ns, &c.nh, Some(&c.hello));
        let ok = wire::proof_is(&want, b);
        wire::wipe(&mut want);
        if !ok {
            self.auth_failed(i);
            let c = &mut self.hc[i];
            c.send(M_AUTH_FAIL, &[]);
            c.closing = Closing::Flush;
            return;
        }
        // the last frame without a tag
        c.send(M_AUTH_OK, &wire::proof(&self.k_auth, &c.ns, &c.nh, None));
        c.link = Some(wire::Link::new(&self.k_auth, &c.ns, &c.nh, true));
        self.stats.auth_ok += 1;
        self.link_up(i);
    }

    fn on_join(&mut self, i: usize, b: &[u8]) {
        let at = At::Station(i);
        if b.len() < wire::MP_JOIN_LEN {
            return self.malformed(at, "station", "a short JOIN");
        }
        let now = now_ms();
        let c = &mut self.hc[i];
        if !take(&mut c.joins, now, RATE_JOINS, RATE_JOINS, 1) {
            c.send(M_REFUSE, &COOP_LDN_CONNECT_REJECTED.to_le_bytes());
            return self.over_rate(at, "joins");
        }
        let Some((build, mods)) = wire::ident_get(&b[0x5A..]) else {
            return self.malformed(at, "station", "a JOIN with a bad build ID");
        };
        let join = Join {
            network: &b[..0x20],
            user: &b[0x20..0x50],
            lcv: get16(&b[0x50..]),
            sec_hash: get64(&b[0x52..]),
            build: &build,
            mods,
        };
        let name = wire::name(&b[0x20..0x40]);
        self.ident();
        let joined = if self.hc[i].node > 0 {
            Err(COOP_LDN_INVALID_STATE)
        } else {
            self.join(i, &join)
        };
        let lcv = join.lcv;
        if let Err(why) = joined {
            self.hc[i].send(M_REFUSE, &why.to_le_bytes());
            self.stats.refused_join += 1;
            self.hooks.log(format_args!(
                "mp: join from link {i} (\"{name}\", LocalCommunicationVersion {lcv}) refused: {why:#x}"
            ));
            return;
        }
        // ACCEPT waits until the host's game has read a NetworkInfo that lists the station: KTGL knows senders only from its member
        // table, and the station sends its first datagram as soon as Connect returns
        let c = &mut self.hc[i];
        c.accept_pending = true;
        c.accept_gen = self.info_gen;
        c.accept_due = now + ACCEPT_WAIT_MS;
        let node = c.node;
        self.sync(Some(i));
        let vip = self.vip(node);
        self.hooks.log(format_args!(
            "mp: node {node} joins (\"{name}\", LocalCommunicationVersion {lcv}) as 169.254.{}.{}; {} of {} nodes",
            vip >> 8 & 0xFF,
            vip & 0xFF,
            self.info[0x67],
            self.info[0x66]
        ));
    }

    /// Takes a station into the network, or says why not as nn::ldn's Connect would.
    fn join(&mut self, i: usize, join: &Join<'_>) -> Result<(), u32> {
        if self.ls != COOP_LS_AP_CREATED || join.network != &self.info[..0x20] {
            return Err(COOP_LDN_CONNECT_NOT_FOUND);
        }
        if join.sec_hash != self.sec_hash || self.policy == 1 {
            return Err(COOP_LDN_CONNECT_REJECTED);
        }
        if let policy @ (2 | 3) = self.policy {
            let listed = self.filter.contains(&wire::device(&self.hc[i].uid));
            if listed == (policy == 2) {
                let which = if policy == 2 {
                    "BlackList"
                } else {
                    "WhiteList"
                };
                self.hooks.log(format_args!(
                    "ldn: a station refused by the accept filter ({which})"
                ));
                return Err(COOP_LDN_CONNECT_REJECTED);
            }
        }
        if join.lcv < self.self_lcv {
            return Err(COOP_LDN_VERSION_TOO_LOW);
        }
        if join.lcv > self.self_lcv {
            return Err(COOP_LDN_VERSION_TOO_HIGH);
        }
        if !self.build.is_empty() && !join.build.is_empty() && self.build != join.build {
            self.hooks.log(format_args!(
                "compat: a station runs another game build ({}; this host {})",
                join.build, self.build
            ));
            return Err(COOP_LDN_CONNECT_REJECTED);
        }
        if join.mods != self.mods {
            let sep = if self.mods_what.is_empty() { "" } else { ": " };
            self.hooks.log(format_args!(
                "compat: a station's mods or cheats differ (fingerprint {:016x}; this host {:016x}{sep}{})",
                join.mods, self.mods, self.mods_what
            ));
            return Err(COOP_LDN_CONNECT_REJECTED);
        }
        let taken = |id| self.hc.iter().any(|c| c.has_joined() && c.node == id);
        let used = 1 + self.hc.iter().filter(|c| c.has_joined()).count();
        let free = (1..LDN_NODES as c_int).find(|&id| !taken(id));
        let Some(node) = free.filter(|_| used < usize::from(self.netcfg[0x12])) else {
            return Err(COOP_LDN_TOO_MANY_PLAYERS);
        };
        let c = &mut self.hc[i];
        c.node = node;
        c.lcv = join.lcv;
        c.user.copy_from_slice(join.user);
        c.user[0x20] = 0;
        c.token = u64::from_le_bytes(plat::random());
        self.rebuild();
        self.notify = true;
        Ok(())
    }

    /// Takes the links that wait at the listener.
    pub fn accept(&mut self) {
        while let Some((s, from, port)) = self.lsock.as_ref().and_then(plat::tcp_accept) {
            let now = now_ms();
            if !self.source_ok(from) {
                continue;
            }
            // A link that has not joined (node <= 0) counts toward its address's PENDING_PER_IP, whatever its state: one device cannot hold
            // every slot by answering PINGs. With every slot taken, an unjoined link makes room: one from the address with the most
            // unjoined links, the oldest of those, so a station scanning with its one link goes last. A joined station's link is never
            // taken. An evicted socket waits in zap for the end of this poll; with zap full, no more are evicted this time
            let (slot, evicted, pending) = self.slot_for(from);
            let place = slot.or(evicted);
            let place = place.filter(|_| {
                pending < PENDING_PER_IP
                    && take(&mut self.accepts, now, RATE_ACCEPTS, RATE_ACCEPTS, 1)
            });
            let Some(i) = place else {
                self.stats.rate_drops += 1;
                if now - self.log_junk_at >= LOG_GAP_MS {
                    self.log_junk_at = now;
                    let why = if pending >= PENDING_PER_IP {
                        &format!("it has {PENDING_PER_IP} links that have not joined")
                    } else if slot.or(evicted).is_none() {
                        "every slot is taken"
                    } else {
                        "too many new links a second"
                    };
                    self.hooks.log(format_args!(
                        "mp: a link from {} closed at once: {why}",
                        ip(from)
                    ));
                }
                continue;
            };
            if slot.is_none() {
                self.stats.rate_drops += 1;
                if now - self.log_junk_at >= LOG_GAP_MS {
                    self.log_junk_at = now;
                    self.hooks.log(format_args!(
                        "mp: every slot is taken: link {i} from {} (the address with the most links that have not joined), closed for a new one",
                        ip(self.hc[i].peer_ip)
                    ));
                }
                // its socket closes after this poll, so its number is not reused while the poll's results are read
                let old = self.hc[i].s.take().map(Socket::Link);
                self.let_go(old);
            }
            self.hc[i] = Conn {
                peer_ip: from,
                peer_port: port,
                ..Conn::new(Some(s), Stage::Hello)
            };
        }
    }

    /// A free slot, the link that would make room, and how many of this address have not joined.
    fn slot_for(&self, from: u32) -> (Option<usize>, Option<usize>, c_int) {
        let list = |of: fn(&Conn) -> c_int| self.hc.iter().map(of).collect::<Vec<_>>();
        let stages = list(|c| c.stage as c_int);
        let nodes = list(|c| c.node);
        let relays = list(|c| c_int::from(c.relay));
        let ips: Vec<_> = self.hc.iter().map(|c| c.peer_ip).collect();
        let opened: Vec<_> = self.hc.iter().map(|c| c.opened).collect();
        let (mut pending, mut evict) = (0, -1);
        // SAFETY: lists of one entry per link, and places for the answers.
        let slot = unsafe {
            pn_coop_mp_accept_slot(
                stages.as_ptr(),
                nodes.as_ptr(),
                ips.as_ptr(),
                relays.as_ptr(),
                opened.as_ptr(),
                HOST_CONNS,
                from,
                c_int::from(self.zap.len() < ZAP_MAX),
                &mut pending,
                &mut evict,
            )
        };
        (
            usize::try_from(slot).ok(),
            usize::try_from(evict).ok(),
            pending,
        )
    }

    /// Stops listening; the links go after their goodbyes.
    pub fn host_close(&mut self) {
        if !self.hosting {
            return;
        }
        self.hosting = false;
        if !self.rc.is_free() && self.rc.closing == Closing::No {
            self.rc.closing = Closing::Flush;
            self.hooks.log(format_args!("mp: the relay room closes")); // the relay forgets the room
        }
        self.rc_open = false;
        let (l, u) = (self.lsock.take(), self.husock.take());
        self.let_go(l.map(Socket::Listener));
        self.let_go(u.map(Socket::Udp));
        self.bound_port = 0;
        self.udp_port = 0;
        let mut k = 0;
        for c in self.hc.iter_mut().filter(|c| !c.is_free()) {
            if c.closing == Closing::No {
                c.closing = Closing::Flush;
            }
            k += 1;
        }
        self.hooks
            .log(format_args!("mp: stopped listening; {k} link(s) closed"));
    }
}

impl Held<'_> {
    /// Listens while the game hosts. False: the port cannot be had.
    pub fn host_open(&mut self) -> bool {
        if self.hosting {
            return true;
        }
        for _ in 0..25 {
            if self.zap.is_empty() || !self.io_on {
                break;
            }
            self.wait(2_000_000); // the last network's sockets close after the I/O thread's poll
        }
        let s = &mut **self;
        let log = s.hooks;
        let mods = s.mods;
        if s.cfg.relay_ip != 0 {
            // nothing listens here: the I/O thread opens the room and dials a link per visitor
            s.hosting = true;
            s.rc_open = false;
            s.rc_next = 0;
            s.rc_fails = 0;
            s.rc_said = 0;
            s.udp_port = 0;
            s.bound_port = 0;
            log.log(format_args!(
                "mp: hosting through the relay {}:{} (nothing listens on this device); game build {}, mods {mods:016x}",
                ip(s.cfg.relay_ip),
                s.cfg.relay_port,
                s.build_shown()
            ));
            return true;
        }
        let only_here = s.cfg.role == COOP_ROLE_HOST || s.cfg.bind_loopback != 0;
        let addr = if only_here { 0x7F00_0001 } else { 0 };
        let port = s.cfg.port;
        let mut listener = plat::tcp_listen(addr, port);
        if listener.is_none() && s.cfg.role == COOP_ROLE_AUTO && port != 0 {
            log.log(format_args!(
                "mp: port {port} is taken (another instance?): the system picks one; DNS-SD tells visitors, join by address needs the port from this log"
            ));
            listener = plat::tcp_listen(addr, 0);
        }
        let Some((listener, bound)) = listener else {
            log.log(format_args!("mp: cannot listen on port {port}"));
            return false;
        };
        s.lsock = Some(listener);
        s.bound_port = bound;
        if s.cfg.role == COOP_ROLE_HOST && port == 0 {
            s.cfg.port = bound; // a port the system picked stays this host's: stations were given it
        }
        // without UDP, stations stay on their control links
        let udp = plat::udp_open(addr, bound).or_else(|| plat::udp_open(addr, 0));
        let (sock, udp_port) = udp.map_or((None, 0), |(sock, port)| (Some(sock), port));
        s.husock = sock;
        s.udp_port = udp_port;
        s.hosting = true;
        let on = if only_here {
            "127.0.0.1"
        } else {
            "every interface"
        };
        let build = shown(&s.build);
        if s.cfg.scope == COOP_SCOPE_INTERNET {
            log.log(format_args!(
                "mp: hosting on {on}:{bound} (TCP control), UDP datagrams on {udp_port}; links from any address, kept only when they prove the room code; game build {build}, mods {mods:016x}"
            ));
        } else {
            let from = if s.cfg.scope == COOP_SCOPE_LOOPBACK {
                "loopback"
            } else {
                "loopback, private (RFC 1918) and link-local"
            };
            let proof = if s.internet() {
                " that prove the room code"
            } else {
                ""
            };
            log.log(format_args!(
                "mp: hosting on {on}:{bound} (TCP control), UDP datagrams on {udp_port}; links from {from} addresses only{proof}; game build {build}, mods {mods:016x}"
            ));
        }
        true
    }
}
