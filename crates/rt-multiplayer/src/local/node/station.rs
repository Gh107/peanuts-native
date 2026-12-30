// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The station's side of a link. It keeps one link per host it knows (the configured one, or the ones the app found), scans over all of
//! them and joins over one. Every NetworkInfo, ACCEPT and REFUSE is checked before the game sees it.

use std::ffi::c_int;

use super::link::*;
use super::plat::{self, now_ms};
use super::wire::{self, get16, get32, get64};
use super::{
    COOP_DR_NONE, COOP_LDN_CONNECT_REJECTED, COOP_LS_INITIALIZED, COOP_LS_STATION,
    COOP_LS_STATION_CONNECTED, COOP_ROLE_AUTO, COOP_ROLE_HOST, FoundHost, MP_MAGIC, MP_PROTO_INET,
    State, shown,
};
use crate::local::mpnet::pn_coop_mp_refuse_code;

pub(super) const CONNECT_TIMEOUT_MS: i64 = 3000;
const DIAL_RETRY_MS: i64 = 500;
const UHELLO_MS: i64 = 100;
const UHELLO_FOR_MS: i64 = 3000;
/// A station whose code a host refused, or a host that did not prove it, is not dialled again for this long.
const AUTH_RETRY_MS: i64 = 30_000;

impl State {
    /// The host whose network this station is in.
    pub fn joined_host(&self) -> Option<usize> {
        self.upi.filter(|&j| self.pr[j].used)
    }

    /// Forgets the session.
    fn forget(&mut self) {
        self.token = 0;
        self.udp_ok = false;
        self.self_id = 0;
        self.upi = None;
    }

    /// The game leaves the network.
    pub fn leave(&mut self) {
        if let Some(j) = self.joined_host() {
            let c = &mut self.pr[j].c;
            if c.is_ready() {
                c.send(M_LEAVE, &[]);
            }
        }
        self.forget();
    }

    /// The network is gone for this station.
    pub fn network_lost(&mut self, reason: c_int) {
        if self.ls != COOP_LS_STATION_CONNECTED {
            return;
        }
        self.hooks.log(format_args!(
            "ldn: left the network (disconnect reason {reason})"
        ));
        self.reason = reason;
        self.have_info = false;
        self.subnet = 0;
        self.forget();
        self.set_state(COOP_LS_STATION);
    }

    /// The configured host as peer 0: the one to join, or the relay.
    pub fn configured_host(&mut self) {
        let mut p = Peer {
            used: true,
            ip: self.cfg.addr,
            port: self.cfg.port,
            ..Peer::free()
        };
        if self.cfg.relay_ip != 0 {
            p.ip = self.cfg.relay_ip;
            p.port = self.cfg.relay_port;
            p.relay = true;
            p.name = "the relay's room".to_owned();
        }
        self.pr[0] = p;
    }

    /// A relay or room-code problem: a line when it changes.
    pub fn say_once(&mut self, j: usize, what: c_int, line: impl FnOnce(&str) -> String) {
        let p = &mut self.pr[j];
        if p.said != what {
            p.said = what;
            self.hooks.log(format_args!("{}", line(&p.tag())));
        }
    }

    /// Compares a host's build and mods with this node's.
    fn compare(&mut self, j: usize) {
        let p = &mut self.pr[j];
        let was = p.compat;
        let why = wire::differs((&self.build, self.mods), (&p.build, p.mods));
        p.compat = if why.is_some() {
            Compat::Differs
        } else {
            Compat::Yes
        };
        match why {
            Some(why) if was != Compat::Differs => self.hooks.log(format_args!(
                "mp: host {} hidden from scans: its {why} differs (host {}, mods {:016x}; this one {}, mods {:016x})",
                p.tag(),
                shown(&p.build),
                p.mods,
                shown(&self.build),
                self.mods
            )),
            None if was == Compat::Differs => self
                .hooks
                .log(format_args!("mp: host {} matches this build again", p.tag())),
            _ => {}
        }
    }

    /// Sends the HELLO of a link that is up.
    pub fn say_hello(&mut self, j: usize) {
        let auth = self.internet();
        let c = &mut self.pr[j].c;
        if auth {
            c.ns = plat::random();
        }
        let nonce = auth.then_some(&c.ns);
        let hello = wire::hello(self.proto, self.cfg.platform, &self.cfg.uid, nonce);
        if auth {
            c.hello.copy_from_slice(&hello[6..23]);
        }
        c.stage = Stage::Hello;
        c.send(M_HELLO, &hello);
    }

    /// A frame of the host at the other end of peer `j`'s link.
    pub fn station_frame(&mut self, j: usize, kind: u8, b: &[u8]) {
        let at = At::Host(j);
        let auth = self.internet();
        let now = now_ms();
        let c = &mut self.pr[j].c;
        match c.stage {
            Stage::Hello if auth && c.link.is_none() && kind == M_AUTH_CHAL => {
                return self.on_challenge(j, b);
            }
            Stage::Auth => return self.on_verdict(j, kind, b),
            Stage::Hello => return self.on_welcome(j, kind, b),
            _ => {}
        }
        if !take(&mut c.frames, now, RATE_FRAMES, 2 * RATE_FRAMES, 1) {
            return self.over_rate(at, "frames");
        }
        match kind {
            M_SCAN_RESP => self.on_scan(j, b),
            M_ACCEPT => self.on_accept(j, b),
            M_REFUSE => {
                if b.len() < 4 {
                    return self.malformed(at, "host", "a short REFUSE");
                }
                if self.waits_for(j) {
                    self.join_result = Some(pn_coop_mp_refuse_code(get32(b)));
                }
            }
            M_SYNC => self.on_sync(j, b),
            M_KICK if self.upi == Some(j) => self.network_lost(wire::kick_reason(b)),
            M_DGRAM => self.station_dgram(j, b, false),
            M_PING => c.send(M_PONG, &[]),
            M_X_RUDP => c.x_peer |= c.x_rtok != 0,
            _ => {}
        }
    }

    /// Connect waits for this host's answer.
    pub fn waits_for(&self, j: usize) -> bool {
        self.join_wait && self.join_peer == Some(j) && self.join_result.is_none()
    }

    /// Internet play: proves the room code.
    fn on_challenge(&mut self, j: usize, b: &[u8]) {
        if b.len() < wire::MP_CHAL_LEN || get32(b) != MP_MAGIC || get16(&b[4..]) != MP_PROTO_INET {
            return self.malformed(At::Host(j), "host", "a bad room-code challenge");
        }
        let c = &mut self.pr[j].c;
        c.nh.copy_from_slice(&b[6..wire::MP_CHAL_LEN]);
        let mut proof = wire::proof(&self.k_auth, &c.ns, &c.nh, Some(&c.hello));
        c.send(M_AUTH_PROOF, &proof);
        wire::wipe(&mut proof);
        c.stage = Stage::Auth;
    }

    /// The host's answer: its own proof, or a refusal of this one.
    fn on_verdict(&mut self, j: usize, kind: u8, b: &[u8]) {
        let retry = now_ms() + AUTH_RETRY_MS;
        if kind == M_AUTH_FAIL {
            self.stats.auth_fail += 1;
            let p = &mut self.pr[j];
            p.fails += 1;
            p.dead_until = retry;
            p.c.closing = Closing::Flush;
            return self.say_once(j, 10, |host| {
                format!("mp: host {host} refused the room code: check DM_COOP_ROOM against the code the host shows (dialled again in 30 s)")
            });
        }
        if kind != M_AUTH_OK || b.len() < 32 {
            return self.malformed(At::Host(j), "host", "no answer to the room-code proof");
        }
        let p = &mut self.pr[j];
        let c = &mut p.c;
        let mut want = wire::proof(&self.k_auth, &c.ns, &c.nh, None);
        let ok = wire::proof_is(&want, b);
        wire::wipe(&mut want);
        if !ok {
            self.stats.auth_fail += 1;
            c.closing = Closing::Error;
            p.fails += 1;
            p.dead_until = retry;
            return self.say_once(j, 11, |host| {
                format!("mp: host {host} did not prove the room code: not the host this code belongs to (dialled again in 30 s)")
            });
        }
        c.link = Some(wire::Link::new(&self.k_auth, &c.ns, &c.nh, false));
        c.stage = Stage::Hello; // the WELCOME comes next, tagged
        self.stats.auth_ok += 1;
    }

    fn on_welcome(&mut self, j: usize, kind: u8, b: &[u8]) {
        let at = At::Host(j);
        if kind != M_WELCOME || b.len() < 6 || get32(b) != MP_MAGIC {
            return self.malformed(at, "host", "no coop WELCOME");
        }
        let (theirs, own) = (get16(&b[4..]), self.proto);
        if theirs != own {
            // not dialled again while this peer lasts (a found host that comes back is a new one)
            let p = &mut self.pr[j];
            let why = if theirs == MP_PROTO_INET || own == MP_PROTO_INET {
                "internet play must be on for both players, or off for both"
            } else {
                "both players need the same build of this app"
            };
            self.hooks.log(format_args!(
                "mp: host {} speaks coop protocol {theirs}, this build {own}: hidden from scans ({why})",
                p.tag()
            ));
            p.compat = Compat::Protocol;
            p.c.closing = Closing::Flush;
            return;
        }
        if self.internet() && self.pr[j].c.link.is_none() {
            return self.malformed(at, "host", "a WELCOME without the room-code handshake");
        }
        let ident = b.get(8..wire::MP_WELCOME_LEN).and_then(wire::ident_get);
        let Some((build, mods)) = ident else {
            return self.malformed(at, "host", "a short or bad WELCOME");
        };
        let p = &mut self.pr[j];
        p.build = build;
        p.mods = mods;
        // through a relay, game datagrams stay on the link
        p.udp_port = if p.relay { 0 } else { get16(&b[6..]) };
        p.c.stage = Stage::Ready;
        p.fails = 0;
        p.dead_until = 0;
        p.said = 0;
        self.compare(j);
        let p = &mut self.pr[j];
        let proven = if p.c.link.is_some() {
            ", room code proven"
        } else {
            ""
        };
        self.hooks
            .log(format_args!("mp: host link up: {}{proven}", p.tag()));
        if p.c.x_rtok != 0 {
            p.c.send(M_X_RUDP, &[]);
        }
    }

    fn on_scan(&mut self, j: usize, b: &[u8]) {
        let at = At::Host(j);
        let ident = 1 + wire::MP_IDENT_LEN;
        let open = b.first().is_some_and(|&open| open != 0);
        if b.len() < ident || (open && b.len() < ident + wire::LDN_NETINFO) {
            return self.malformed(at, "host", "a short SCAN_RESP");
        }
        let Some((build, mods)) = wire::ident_get(&b[1..]) else {
            return self.malformed(at, "host", "a SCAN_RESP with a bad build ID");
        };
        let p = &mut self.pr[j];
        p.build = build;
        p.mods = mods;
        if !p.scan_wait {
            return;
        }
        self.compare(j);
        let p = &mut self.pr[j];
        p.scan_has = false;
        if open {
            let mut info = [0; wire::LDN_NETINFO];
            info.copy_from_slice(&b[ident..ident + wire::LDN_NETINFO]);
            match wire::info_check(&mut info) {
                Ok(()) => {
                    *p.scan_info = info;
                    p.scan_has = true;
                }
                Err(why) => {
                    self.stats.bad_input += 1;
                    self.hooks.log(format_args!(
                        "mp: host {} sent a NetworkInfo the game must not read ({why}): not listed",
                        p.tag()
                    ));
                }
            }
        }
        p.scan_done = true;
    }

    fn on_accept(&mut self, j: usize, b: &[u8]) {
        if b.len() < 9 + wire::LDN_NETINFO {
            return self.malformed(At::Host(j), "host", "a short ACCEPT");
        }
        if !self.waits_for(j) || self.ls != COOP_LS_STATION {
            return self.pr[j].c.send(M_LEAVE, &[]); // Connect gave up already
        }
        let node = c_int::from(b[0]);
        let mut info = [0; wire::LDN_NETINFO];
        info.copy_from_slice(&b[9..9 + wire::LDN_NETINFO]);
        let mut sane = wire::info_check(&mut info);
        if sane.is_ok() && !wire::info_lists(&info, node) {
            sane = Err(format!("node {node} is not this station"));
        }
        if sane.is_ok() && info[..0x20] != self.pr[j].scan_info[..0x20] {
            sane = Err("another network than the one scanned".to_owned());
        }
        if let Err(why) = sane {
            self.stats.bad_input += 1;
            self.hooks.log(format_args!(
                "mp: host {} sent an ACCEPT the game must not read ({why}): not joined",
                self.pr[j].tag()
            ));
            self.pr[j].c.send(M_LEAVE, &[]);
            self.join_result = Some(COOP_LDN_CONNECT_REJECTED);
            return;
        }
        let now = now_ms();
        self.self_id = node;
        self.token = get64(&b[1..]);
        *self.info = info;
        self.have_info = true;
        self.info_gen += 1;
        self.subnet = get32(&info[0x68..]) & 0xFFFF_FF00; // node 0's address
        self.upi = Some(j);
        self.udp_ok = false;
        self.next_uhello = now;
        self.uhello_until = now + UHELLO_FOR_MS;
        let p = &self.pr[j];
        if self.cfg.tcp_only == 0 && p.udp_port != 0 && self.susock.is_none() {
            let from = if wire::is_loopback(p.ip) {
                0x7F00_0001
            } else {
                0
            };
            self.susock = plat::udp_open(from, 0).map(|(s, _)| s);
        }
        self.reason = COOP_DR_NONE;
        self.set_state(COOP_LS_STATION_CONNECTED);
        self.join_result = Some(0);
    }

    fn on_sync(&mut self, j: usize, b: &[u8]) {
        if b.len() < wire::LDN_NETINFO {
            return self.malformed(At::Host(j), "host", "a short SYNC");
        }
        if self.ls != COOP_LS_STATION_CONNECTED || self.upi != Some(j) {
            return;
        }
        let mut info = [0; wire::LDN_NETINFO];
        info.copy_from_slice(&b[..wire::LDN_NETINFO]);
        if wire::info_check(&mut info).is_err()
            || !wire::info_lists(&info, self.self_id)
            || get32(&info[0x68..]) & 0xFFFF_FF00 != self.subnet
            || info[..0x20] != self.info[..0x20]
        {
            self.stats.bad_input += 1;
            if self.stats.bad_input <= 8 {
                self.hooks.log(format_args!(
                    "mp: host {} sent a NetworkInfo update the game must not read: ignored",
                    self.pr[j].tag()
                ));
            }
            return;
        }
        *self.info = info;
        self.info_gen += 1;
        self.notify = true;
    }

    /// The station's hosts follow what the app found while it looks for some.
    fn follow_found(&mut self, found: &[FoundHost]) {
        let mut present = vec![false; self.pr.len()];
        for h in found {
            // the same host: its address, or its name while it moves
            let known = self.pr.iter().position(|p| {
                p.used
                    && p.port == h.port
                    && (p.ip == h.ip || (p.src == Source::Found && p.name == h.name))
            });
            if let Some(j) = known {
                present[j] = true;
                let p = &mut self.pr[j];
                if p.src == Source::Found && p.found_ip != h.ip {
                    p.found_ip = h.ip;
                    if p.c.is_free() {
                        p.ip = h.ip;
                    }
                }
            } else if let Some(j) = self.pr.iter().position(|p| !p.used) {
                present[j] = true;
                self.pr[j] = Peer {
                    used: true,
                    src: Source::Found,
                    ip: h.ip,
                    found_ip: h.ip,
                    port: h.port,
                    name: h.name.clone(),
                    ..Peer::free()
                };
            }
        }
        for (j, here) in present.into_iter().enumerate() {
            let p = &self.pr[j];
            let busy =
                Some(j) == self.upi || p.scan_wait || (self.join_wait && self.join_peer == Some(j));
            if p.used && p.src == Source::Found && !here && !busy {
                self.pr[j] = Peer::free();
            }
        }
    }

    pub fn station_timers(&mut self, now: i64, found: &[FoundHost]) {
        let active = self.cfg.role != COOP_ROLE_HOST
            && matches!(
                self.ls,
                COOP_LS_INITIALIZED | COOP_LS_STATION | COOP_LS_STATION_CONNECTED
            );
        if self.cfg.role == COOP_ROLE_AUTO {
            if self.browse && active {
                self.follow_found(found);
            } else {
                for j in 0..self.pr.len() {
                    let p = &self.pr[j];
                    if p.used && p.src == Source::Found && Some(j) != self.upi {
                        self.pr[j] = Peer::free();
                    }
                }
            }
        }
        for j in 0..self.pr.len() {
            let p = &mut self.pr[j];
            if !p.used {
                continue;
            }
            // the relay's room only while the game looks for one (OpenStation or Scan on): a host-to-be stays out
            let want = active && (!p.relay || self.browse);
            match p.c.stage {
                Stage::Free => {
                    // a link to every host while the game may scan or join
                    if want
                        && p.compat != Compat::Protocol
                        && now >= p.next_dial
                        && now >= p.dead_until
                    {
                        p.next_dial = now + DIAL_RETRY_MS;
                        match plat::tcp_connect(p.ip, p.port) {
                            Some(s) => p.c = Conn::dialling(s, p.ip, p.port),
                            None => p.failed(self.hooks),
                        }
                    }
                }
                _ if !want && Some(j) != self.upi && p.c.closing == Closing::No => {
                    p.c.closing = Closing::Flush;
                }
                Stage::Connecting if now - p.c.opened > CONNECT_TIMEOUT_MS => {
                    self.close(At::Host(j), "connect timeout");
                    self.pr[j].failed(self.hooks);
                }
                _ => {}
            }
        }
        let Some(j) = self.joined_host() else {
            return;
        };
        let to = (self.pr[j].ip, self.pr[j].udp_port);
        if self.ls == COOP_LS_STATION_CONNECTED
            && self.cfg.tcp_only == 0
            && !self.udp_ok
            && self.token != 0
            && to.1 != 0
            && self.susock.is_some()
            && now < self.uhello_until
            && now >= self.next_uhello
        {
            self.next_uhello = now + UHELLO_MS;
            self.send_udp(At::Host(j), super::datagrams::U_HELLO, self.token, to, 0);
        }
    }
}
