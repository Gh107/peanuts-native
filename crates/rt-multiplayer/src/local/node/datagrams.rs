// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's datagrams between the devices: a star around the host, which relays station to station and rewrites source addresses.
//!
//! UDP, unreliable and unordered as the game expects (it has its own resends; TCP would add head-of-line stalls). A station proves its
//! UDP endpoint with the token from ACCEPT (UHELLO, UACK), from the address of its control link. The control link carries them until
//! then, for a datagram that would need IP fragments, or always with `tcp_only`.

use std::ffi::c_int;

use super::link::{At, LOG_GAP_MS, M_DGRAM, ip};
use super::plat::{self, Packet, now_ms};
use super::wire::{self, Route, Tag, Udp};
use super::{COOP_LS_AP_CREATED, COOP_LS_STATION_CONNECTED, PACKET_MAX, State};
use crate::local::vnet::pn_hz_vnet_deliver;

/// UDP packets: u32 magic, u8 type, 3 reserved, u64 token, body; internet play adds a sequence number and a tag.
pub(super) const U_HELLO: u8 = 1;
const U_ACK: u8 = 2;
pub(super) const U_DGRAM: u8 = 3;
/// Packets read per wakeup.
pub(super) const UDP_READS: usize = 512;

impl State {
    /// Where a datagram's payload starts in `scratch`: the UDP header goes in front.
    fn dg_at(&self) -> usize {
        if self.internet() {
            wire::MP_UDP_HDR3
        } else {
            wire::MP_UDP_HDR
        }
    }

    fn deliver(&mut self, r: Route, payload: &[u8]) {
        if let Some(v) = &mut self.vnet {
            // SAFETY: the node's table, under its lock; the payload and its length.
            unsafe {
                pn_hz_vnet_deliver(
                    &raw mut **v,
                    r.src_ip,
                    r.src_port,
                    r.dst_ip,
                    r.dst_port,
                    payload.as_ptr(),
                    payload.len(),
                );
            }
        }
    }

    /// Sends the `body` bytes that lie in `scratch` over UDP.
    pub fn send_udp(&mut self, at: At, kind: u8, token: u64, to: (u32, u16), body: usize) {
        let auth = self.internet();
        let (c, sock) = match at {
            At::Station(i) => (&mut self.hc[i], &self.husock),
            At::Host(j) => (&mut self.pr[j].c, &self.susock),
        };
        let len = wire::udp_put(auth, c.link.as_mut(), kind, token, &mut self.scratch, body);
        if let (1.., Some(sock)) = (len, sock) {
            plat::send_to(sock, &self.scratch[..len], to.0, to.1);
        }
    }

    /// Sends the datagram of `len` bytes in `scratch` the best way this link has. `to`: the proven UDP endpoint.
    fn send_dgram(&mut self, at: At, token: u64, to: Option<(u32, u16)>, len: usize) {
        let auth = self.internet();
        if let Some(to) = to.filter(|_| wire::udp_fits(auth, len, false)) {
            self.send_udp(at, U_DGRAM, token, to, len);
            self.stats.udp_tx += 1;
        } else if self.conn(at).x_on && wire::udp_fits(auth, len, true) {
            self.x_send(at, token, len);
            self.stats.udp_tx += 1;
        } else if self.dgram_room(at) {
            let from = self.dg_at();
            let c = match at {
                At::Station(i) => &mut self.hc[i],
                At::Host(j) => &mut self.pr[j].c,
            };
            c.send(M_DGRAM, &self.scratch[from..from + len]);
            self.stats.tcp_tx += 1;
        }
    }

    /// A datagram of `from_node` on its way: into this node's sockets, and to every other it is for, never back to the sender.
    pub fn route(&mut self, from_node: c_int, r: Route, payload: &[u8]) {
        let broadcast = self.is_broadcast(r.dst_ip);
        let own = self.vip(self.self_id);
        let at = self.dg_at();
        match self.ls {
            COOP_LS_AP_CREATED => {
                if r.dst_ip == own || (broadcast && from_node != self.self_id) {
                    self.deliver(r, payload);
                }
                let mut len = 0;
                for i in 0..self.hc.len() {
                    let c = &self.hc[i];
                    if !c.has_joined()
                        || !c.is_open()
                        || c.accept_pending
                        || c.node == from_node
                        || !(broadcast || r.dst_ip == self.vip(c.node))
                    {
                        continue;
                    }
                    let direct = self.cfg.tcp_only == 0 && c.udp_port != 0 && self.husock.is_some();
                    let (token, to) = (c.token, direct.then_some((c.udp_ip, c.udp_port)));
                    if len == 0 {
                        len = wire::dg_put(r, payload, &mut self.scratch[at..]);
                    }
                    self.send_dgram(At::Station(i), token, to, len);
                }
            }
            COOP_LS_STATION_CONNECTED => {
                if r.dst_ip == own {
                    self.deliver(r, payload);
                    return;
                }
                let Some(j) = self.joined_host() else {
                    return;
                };
                let len = wire::dg_put(r, payload, &mut self.scratch[at..]);
                let direct = self.cfg.tcp_only == 0 && self.udp_ok && self.susock.is_some();
                let to = direct.then_some((self.pr[j].ip, self.pr[j].udp_port));
                self.send_dgram(At::Host(j), self.token, to, len);
            }
            _ => {}
        }
    }

    fn count_rx(&mut self, udp: bool) {
        if udp {
            self.stats.udp_rx += 1;
        } else {
            self.stats.tcp_rx += 1;
        }
    }

    /// A station's datagram: its source address is the station's own, whatever it says.
    pub fn host_dgram(&mut self, i: usize, b: &[u8], udp: bool) {
        let node = self.hc[i].node;
        if node <= 0 || self.hc[i].accept_pending || self.ls != COOP_LS_AP_CREATED {
            return;
        }
        let Some((r, payload)) = wire::dg_get(b) else {
            return;
        };
        if !self.dgram_ok(At::Station(i), b.len()) {
            return;
        }
        self.count_rx(udp);
        let src_ip = self.vip(node);
        self.route(node, Route { src_ip, ..r }, payload);
    }

    pub fn station_dgram(&mut self, j: usize, b: &[u8], udp: bool) {
        if self.ls != COOP_LS_STATION_CONNECTED || self.joined_host() != Some(j) {
            return;
        }
        let Some((r, payload)) = wire::dg_get(b) else {
            return;
        };
        if !self.dgram_ok(At::Host(j), b.len()) {
            return;
        }
        self.count_rx(udp);
        // the hub names senders inside the network only
        if r.src_ip & 0xFFFF_FF00 == self.subnet
            && (self.is_broadcast(r.dst_ip) || r.dst_ip == self.vip(self.self_id))
        {
            self.deliver(r, payload);
        }
    }

    /// The host's link of a joined station by its token.
    fn station_of(&self, token: u64) -> Option<usize> {
        self.hc
            .iter()
            .position(|c| c.has_joined() && c.is_open() && c.token == token)
    }

    /// A station's UHELLO: its endpoint is known, and told so.
    fn endpoint_proven(&mut self, i: usize, token: u64, from: (u32, u16)) {
        let c = &mut self.hc[i];
        if c.udp_port == 0 {
            self.hooks
                .log(format_args!("mp: node {} datagrams over UDP", c.node));
        }
        (c.udp_ip, c.udp_port) = from;
        self.send_udp(At::Station(i), U_ACK, token, from, 0);
    }

    fn acknowledged(&mut self) {
        self.udp_ok = true;
        self.hooks.log(format_args!("mp: datagrams over UDP"));
    }

    /// Reads the host's (`host`) or the station's UDP socket.
    pub fn udp_read(&mut self, host: bool) {
        // one byte range more than any packet: a read that fills it was cut
        let mut b = [0u8; PACKET_MAX + 64];
        for _ in 0..UDP_READS {
            let sock = if host { &self.husock } else { &self.susock };
            let Some(sock) = sock else { break };
            let (len, from) = match plat::recv_from(sock, &mut b) {
                Packet::End => break,
                Packet::Junk => {
                    self.udp_junk += 1;
                    continue;
                }
                Packet::From { len, ip, port } => (len, (ip, port)),
            };
            if host && !self.source_ok(from.0) {
                continue;
            }
            let whole = (len < b.len()).then(|| &b[..len]);
            let good = match (self.internet(), host) {
                (true, _) => self.packet_tagged(host, whole, from),
                (false, true) => self.packet_of_station(whole, from),
                (false, false) => self.packet_of_host(whole, from),
            };
            if !good {
                self.udp_junk += 1;
            }
        }
        let now = now_ms();
        if self.udp_junk != 0 && now - self.log_junk_at >= LOG_GAP_MS {
            self.log_junk_at = now;
            self.hooks.log(format_args!(
                "mp: {} UDP packets ignored so far (not ours, an unknown token or not the proven endpoint)",
                self.udp_junk
            ));
        }
    }

    /// False: not one of a joined station's.
    fn packet_of_station(&mut self, b: Option<&[u8]>, from: (u32, u16)) -> bool {
        let Some(u) = b.and_then(wire::udp_get) else {
            return false;
        };
        let Some(i) = self.station_of(u.token) else {
            return false;
        };
        let c = &self.hc[i];
        match u.kind {
            // the endpoint must be the control link's own device
            U_HELLO if from.0 == c.peer_ip => self.endpoint_proven(i, u.token, from),
            U_DGRAM if (c.udp_ip, c.udp_port) == from => self.host_dgram(i, u.body, true),
            _ => return false,
        }
        true
    }

    /// False: not one of the joined host's.
    fn packet_of_host(&mut self, b: Option<&[u8]>, from: (u32, u16)) -> bool {
        let (Some(u), Some(j)) = (b.and_then(wire::udp_get), self.joined_host()) else {
            return false;
        };
        if from != (self.pr[j].ip, self.pr[j].udp_port) || self.token == 0 || u.token != self.token
        {
            return false;
        }
        self.host_said(j, &u);
        true
    }

    fn host_said(&mut self, j: usize, u: &Udp<'_>) {
        match u.kind {
            U_ACK if !self.udp_ok => self.acknowledged(),
            U_DGRAM => self.station_dgram(j, u.body, true),
            _ => {}
        }
    }

    /// Internet play: the token finds the link, its key checks the tag over header and body, the window refuses repeats. A tagged datagram
    /// from a new endpoint moves the link there (a NAT that changed its mapping), since nobody without the key can make one.
    fn packet_tagged(&mut self, host: bool, b: Option<&[u8]>, from: (u32, u16)) -> bool {
        let Some((b, u)) = b.and_then(|b| Some((b, wire::udp_get_tagged(b)?))) else {
            return false;
        };
        let at = if host {
            self.station_of(u.token).map(At::Station)
        } else {
            self.joined_host()
                .filter(|_| self.token != 0 && u.token == self.token)
                .map(At::Host)
        };
        let Some(at) = at.filter(|&at| self.conn(at).link.is_some()) else {
            return false;
        };
        match wire::udp_check(self.conn(at).link.as_mut(), b, u.seq) {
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
            At::Station(i) => match u.kind {
                U_HELLO => self.endpoint_proven(i, u.token, from),
                U_DGRAM => {
                    self.follow(i, from);
                    if self.hc[i].udp_port != 0 {
                        self.host_dgram(i, u.body, true);
                    }
                }
                _ => return false,
            },
            At::Host(j) => {
                // the host's own endpoint (it does not move)
                if from != (self.pr[j].ip, self.pr[j].udp_port) {
                    return false;
                }
                self.host_said(j, &u);
            }
        }
        true
    }

    /// A joined station's datagrams come from another endpoint now.
    fn follow(&mut self, i: usize, from: (u32, u16)) {
        let c = &mut self.hc[i];
        if c.udp_port == 0 || (c.udp_ip, c.udp_port) == from {
            return;
        }
        let now = now_ms();
        if now - self.log_roam_at >= LOG_GAP_MS {
            self.log_roam_at = now;
            self.hooks.log(format_args!(
                "mp: node {}'s datagrams now come from {}:{}",
                c.node,
                ip(from.0),
                from.1
            ));
        }
        (c.udp_ip, c.udp_port) = from;
    }
}
