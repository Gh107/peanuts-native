// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The `nn::ldn` calls: states 0 to 5, the 0x480-byte NetworkInfo, scan and connect (switchbrew's layouts).
//!
//! The host is node 0 (169.254.S.1), station k is 169.254.S.(k+1). Results are `nn::Result` values (module 203), 0 on success. Structs are
//! the SDK's: NetworkConfig 0x20, SecurityConfig 0x44, UserConfig 0x30, NetworkInfo 0x480, ScanFilter 0x60, SecurityParameter 0x20.
//! IPv4 addresses are host-order u32, as nn::ldn keeps them.

use std::ffi::{c_int, c_void};
use std::mem::ManuallyDrop;
use std::sync::Arc;

use super::link::{At, Compat, M_JOIN, M_SCAN_REQ};
use super::plat::{self, now_ms};
use super::wire::{self, Info, get16, get64};
use super::*;
use crate::local::ldn::pn_coop_ldn_sec_config_hash;
use rt_config::log::Hex;

/// A Scan waits this long for its links to the hosts, then this long again for their answers.
const SCAN_LINK_MS: i64 = 500;
/// Internet play: round trips are longer and each link proves the room code (a relay pairs it first).
const SCAN_LINK_INET_MS: i64 = 1500;
/// The first scans after looking starts wait up to this long from its start for hosts to be found.
const BROWSE_GRACE_MS: i64 = 1500;
/// nn::ldn's connect timeout is about this.
const CONNECT_MS: i64 = 4000;
const FILTER_MAX: usize = 32;
const LDN_ADV_MAX: usize = 0x180;
const VIP_PREFIX: u32 = 0xA9FE_0000; // 169.254.0.0

type Result<T = ()> = std::result::Result<T, u32>;

/// What CreateNetwork and Connect are told of the game's network and player.
struct Security {
    mode: u16,
    /// The passphrase is compared as a hash and never leaves the node.
    hash: u64,
}

impl Held<'_> {
    /// From one of `from` to `to`.
    fn step(&mut self, from: &[c_int], to: c_int) -> Result {
        if !from.contains(&self.ls) {
            return Err(COOP_LDN_INVALID_STATE);
        }
        self.set_state(to);
        Ok(())
    }

    /// The host's network ends for everyone in it.
    fn end_network(&mut self) {
        for i in 0..self.hc.len() {
            if self.hc[i].has_joined() {
                self.kick(i, COOP_DR_DESTROYED_BY_USER);
            }
        }
        self.host_close();
        self.have_info = false;
        self.subnet = 0;
    }

    fn leave_network(&mut self) {
        self.leave();
        self.have_info = false;
        self.subnet = 0;
    }

    /// Auto: looks for hosts from the first OpenStation or Scan to OpenAccessPoint or Finalize.
    fn look(&mut self, on: bool) {
        if self.cfg.role != COOP_ROLE_AUTO || self.browse == on {
            return;
        }
        self.browse = on;
        if on {
            self.browse_t0 = now_ms();
        }
    }

    fn scan_wait_ms(&self) -> i64 {
        if self.internet() {
            SCAN_LINK_INET_MS
        } else {
            SCAN_LINK_MS
        }
    }

    /// Waits until every host is linked that is not known to be down or incompatible, or the deadline.
    fn wait_for_hosts(&mut self) {
        let finds = self.cfg.role == COOP_ROLE_AUTO && self.cfg.discovery != 0;
        let mut until = now_ms() + self.scan_wait_ms();
        if finds {
            until = until.max(self.browse_t0 + BROWSE_GRACE_MS);
        }
        loop {
            let now = now_ms();
            let (mut ready, mut waiting) = (false, false);
            for p in self
                .pr
                .iter()
                .filter(|p| p.used && p.compat != Compat::Protocol)
            {
                if p.c.is_open() {
                    ready = true;
                } else if now >= p.dead_until {
                    waiting = true;
                }
            }
            let grace = finds && now < self.browse_t0 + BROWSE_GRACE_MS; // the app may still find one
            if (!waiting && (ready || !grace)) || now >= until || !self.io_on {
                return;
            }
            self.wait(2_000_000);
        }
    }
}

impl CoopNode {
    fn initialize(self: &Arc<Self>) -> Result {
        let mut life = locked(&self.life);
        let mut s = self.hold();
        if s.ls != COOP_LS_NONE {
            return Ok(());
        }
        s.ident();
        match s.start(self) {
            Ok(thread) => {
                *life = Some(thread);
                s.reason = COOP_DR_NONE;
                s.set_state(COOP_LS_INITIALIZED);
                Ok(())
            }
            Err(_) => {
                self.hooks
                    .log(format_args!("ldn: Initialize: the transport did not start"));
                Err(COOP_LDN_DEVICE_DISABLED)
            }
        }
    }

    pub(super) fn finalize(&self) {
        let mut life = locked(&self.life);
        let mut s = self.hold();
        let was = s.ls;
        match was {
            COOP_LS_AP_CREATED => s.end_network(),
            COOP_LS_STATION_CONNECTED => s.leave(),
            _ => {}
        }
        s.look(false);
        if was != COOP_LS_NONE {
            s.have_info = false;
            s.subnet = 0;
            s.set_state(COOP_LS_NONE);
        }
        drop(s);
        if let Some(thread) = life.take() {
            self.stop(thread);
        }
    }

    fn state(&self) -> c_int {
        self.hold().ls
    }

    fn open_ap(&self) -> Result {
        let mut s = self.hold();
        if s.ls == COOP_LS_INITIALIZED {
            s.adv.clear();
            s.policy = 0;
            s.filter.clear();
            s.look(false);
        }
        s.step(&[COOP_LS_INITIALIZED], COOP_LS_AP)
    }

    fn close_ap(&self) -> Result {
        let mut s = self.hold();
        if s.ls == COOP_LS_AP_CREATED {
            s.end_network();
        }
        s.step(&[COOP_LS_AP, COOP_LS_AP_CREATED], COOP_LS_INITIALIZED)
    }

    /// `private`: the data and the session of a SecurityParameter, which the stations know in advance.
    fn create_network(
        &self,
        netcfg: &[u8; 0x20],
        sec: &Security,
        user: &[u8; 0x30],
        private: Option<&[u8; 0x20]>,
    ) -> Result {
        let mut s = self.hold();
        if s.ls != COOP_LS_AP {
            return Err(COOP_LDN_INVALID_STATE);
        }
        if !(1..=LDN_NODES).contains(&usize::from(netcfg[0x12])) {
            return Err(COOP_LDN_INVALID_ARGUMENT);
        }
        s.ident();
        if self.role != COOP_ROLE_JOIN && !s.host_open() {
            return Err(COOP_LDN_DEVICE_DISABLED); // nothing can reach a network nobody listens for
        }
        s.netcfg = *netcfg;
        s.user = *user;
        if s.cfg.lcid != 0 && get64(netcfg) == u64::MAX {
            let lcid = s.cfg.lcid;
            s.netcfg[..8].copy_from_slice(&lcid.to_le_bytes());
        }
        s.sec_mode = sec.mode;
        s.sec_hash = sec.hash;
        if let Some(param) = private {
            s.server_random.copy_from_slice(&param[..16]);
            s.session.copy_from_slice(&param[16..]);
        } else {
            s.session = plat::random();
            s.server_random = plat::random();
        }
        s.challenge = u64::from_le_bytes(plat::random());
        s.subnet = VIP_PREFIX | (1 + u32::from(s.session[0]) % 254) << 8;
        s.self_id = 0;
        s.self_lcv = get16(&netcfg[0x14..]);
        s.rebuild();
        self.hooks.log(format_args!(
            "ldn: CreateNetwork{}: NodeCountMax {}, LocalCommunicationVersion {}, network 169.254.{}.0/24{}",
            if private.is_some() { "Private" } else { "" },
            netcfg[0x12],
            s.self_lcv,
            s.subnet >> 8 & 0xFF,
            if self.role == COOP_ROLE_JOIN {
                " (DM_COOP is join: nobody can reach this network)"
            } else {
                ""
            }
        ));
        s.step(&[COOP_LS_AP], COOP_LS_AP_CREATED)
    }

    fn destroy_network(&self) -> Result {
        let mut s = self.hold();
        if s.ls == COOP_LS_AP_CREATED {
            s.end_network();
        }
        s.step(&[COOP_LS_AP_CREATED], COOP_LS_AP)
    }

    fn set_advertise(&self, data: &[u8]) -> Result {
        if data.len() > LDN_ADV_MAX {
            return Err(COOP_LDN_INVALID_ARGUMENT);
        }
        self.change_network(|s| s.adv = data.to_vec())
    }

    fn set_accept_policy(&self, policy: c_int) -> Result {
        if !(0..=3).contains(&policy) {
            return Err(COOP_LDN_INVALID_ARGUMENT);
        }
        self.change_network(|s| s.policy = policy)
    }

    /// Changes what an access point tells of its network.
    fn change_network(&self, change: impl FnOnce(&mut State)) -> Result {
        let mut s = self.hold();
        if !matches!(s.ls, COOP_LS_AP | COOP_LS_AP_CREATED) {
            return Err(COOP_LDN_INVALID_STATE);
        }
        change(&mut s);
        if s.ls == COOP_LS_AP_CREATED {
            s.network_changed();
        }
        Ok(())
    }

    fn open_station(&self) -> Result {
        let mut s = self.hold();
        if s.ls == COOP_LS_INITIALIZED {
            s.reason = COOP_DR_NONE;
            s.look(true);
        }
        s.step(&[COOP_LS_INITIALIZED], COOP_LS_STATION)
    }

    fn close_station(&self) -> Result {
        let mut s = self.hold();
        if s.ls == COOP_LS_STATION_CONNECTED {
            s.leave_network();
        }
        s.step(
            &[COOP_LS_STATION, COOP_LS_STATION_CONNECTED],
            COOP_LS_INITIALIZED,
        )
    }

    /// Asks every host the station knows for its NetworkInfo; at most `max` of them, one after the other. A host whose build or mods
    /// differ, or that speaks another coop protocol, is not listed (its link logs why once).
    fn scan(&self, max: usize, filter: Option<&[u8; 0x60]>) -> Result<Vec<Info>> {
        let mut s = self.hold();
        match s.ls {
            COOP_LS_AP | COOP_LS_AP_CREATED => return Ok(Vec::new()),
            COOP_LS_STATION | COOP_LS_STATION_CONNECTED => {}
            _ => return Err(COOP_LDN_INVALID_STATE),
        }
        if self.role == COOP_ROLE_HOST || max == 0 {
            return Ok(Vec::new());
        }
        s.look(true);
        s.ident(); // cheats turned on or off since the last scan change which hosts match
        while s.scan_busy && s.io_on {
            s.wait(1_000_000);
        }
        if !s.io_on {
            return Ok(Vec::new());
        }
        s.scan_busy = true;
        s.wait_for_hosts();
        let mut asked = 0;
        for p in &mut s.pr {
            p.scan_wait = p.used && p.compat != Compat::Protocol && p.c.is_open();
            if p.scan_wait {
                p.scan_done = false;
                p.scan_has = false;
                p.c.send(M_SCAN_REQ, &[]);
                asked += 1;
            }
        }
        let until = now_ms() + s.scan_wait_ms();
        while asked != 0 && now_ms() < until && s.io_on {
            if !s.pr.iter().any(|p| p.used && p.scan_wait && !p.scan_done) {
                break;
            }
            s.wait(1_000_000);
        }
        let (mut found, mut hidden, mut filtered) = (Vec::new(), 0, 0);
        let lcid = s.cfg.lcid;
        for p in s.pr.iter_mut().filter(|p| p.used && p.scan_wait) {
            p.scan_wait = false;
            if !p.scan_done || !p.scan_has {
                continue;
            }
            if p.compat.is_bad() {
                hidden += 1;
            } else if filter.is_some_and(|f| !wire::filter_match(&p.scan_info, f, lcid)) {
                filtered += 1;
            } else if found.len() < max {
                found.push(*p.scan_info);
            }
        }
        let what = Some((found.len(), hidden, filtered));
        if s.scan_logged != what {
            s.scan_logged = what;
            self.hooks.log(format_args!(
                "ldn: Scan: {} network(s) found, {asked} host(s) asked{}{}",
                found.len(),
                if hidden != 0 {
                    ", some hidden (another build or other mods)"
                } else {
                    ""
                },
                if filtered != 0 {
                    ", some not matching the game's filter"
                } else {
                    ""
                }
            ));
        }
        s.scan_busy = false;
        Ok(found)
    }

    /// `network`: the NetworkId of a scanned NetworkInfo.
    fn connect(
        &self,
        network: &[u8; 0x20],
        sec: &Security,
        user: &[u8; 0x30],
        version: c_int,
    ) -> Result {
        let mut s = self.hold();
        if s.ls != COOP_LS_STATION {
            return Err(COOP_LDN_INVALID_STATE);
        }
        while s.join_wait && s.io_on {
            s.wait(1_000_000);
        }
        let known =
            s.pr.iter()
                .position(|p| p.used && p.scan_has && p.scan_info[..0x20] == *network);
        let Some(j) = known.filter(|_| self.role != COOP_ROLE_HOST && s.io_on) else {
            self.hooks
                .log(format_args!("ldn: Connect: no known host has that network"));
            return Err(COOP_LDN_CONNECT_NOT_FOUND);
        };
        if s.pr[j].compat.is_bad() {
            self.hooks.log(format_args!(
                "ldn: Connect: that host runs another build or other mods"
            ));
            return Err(COOP_LDN_CONNECT_REJECTED);
        }
        let until = now_ms() + s.scan_wait_ms();
        while !s.pr[j].c.is_open() && s.io_on && now_ms() < until {
            s.wait(2_000_000);
        }
        if !s.pr[j].c.is_open() {
            return Err(COOP_LDN_CONNECT_NOT_FOUND);
        }
        s.ident(); // cheats may have changed since the scan
        let mut join = Vec::with_capacity(wire::MP_JOIN_LEN);
        join.extend(network);
        if s.cfg.lcid != 0 && get64(network) == u64::MAX {
            join[..8].copy_from_slice(&s.cfg.lcid.to_le_bytes());
        }
        join.extend(user);
        join.extend((version as u16).to_le_bytes());
        join.extend(sec.hash.to_le_bytes());
        join.extend(wire::ident_put(&s.build, s.mods));
        s.join_wait = true;
        s.join_result = None;
        s.join_peer = Some(j);
        s.conn(At::Host(j)).send(M_JOIN, &join);
        let until = now_ms() + CONNECT_MS;
        while s.join_result.is_none() && s.pr[j].c.is_ready() && now_ms() < until {
            s.wait(1_000_000);
        }
        let r = s.join_result.unwrap_or(if s.pr[j].c.is_ready() {
            COOP_LDN_CONNECT_TIMEOUT
        } else {
            COOP_LDN_CONNECT_NOT_FOUND
        });
        s.join_wait = false;
        s.join_peer = None;
        self.hooks.log(format_args!(
            "ldn: Connect (LocalCommunicationVersion {version}) -> {}{}",
            Hex(u64::from(r)),
            if r == 0 { ", joined" } else { "" }
        ));
        if r == 0 { Ok(()) } else { Err(r) }
    }

    /// Scans, then connects to the network of the SecurityParameter's session and the NetworkConfig's local communication id.
    fn connect_private(
        &self,
        netcfg: &[u8; 0x20],
        sec: &Security,
        param: &[u8; 0x20],
        user: &[u8; 0x30],
        version: c_int,
    ) -> Result {
        // ~0: the game's own (the configuration's, when set), else any
        let lcid = match get64(netcfg) {
            u64::MAX => self.hold().cfg.lcid,
            lcid => lcid,
        };
        // a host that just opened its network again (its links were closed) is dialled meanwhile: the game asks once
        let until = now_ms() + CONNECT_MS;
        let found = loop {
            let found = self.scan(LDN_NODES, None)?;
            if !found.is_empty() || now_ms() >= until {
                break found;
            }
            self.hold().wait(100_000_000);
        };
        // NetworkId: IntentId (local communication id first), SessionId
        let wanted = |info: &&Info| {
            info[0x10..0x20] == param[16..] && (lcid == 0 || get64(&info[..]) == lcid)
        };
        let Some(info) = found.iter().find(wanted) else {
            self.hooks.log(format_args!(
                "ldn: ConnectPrivate: no host has a network of that session"
            ));
            return Err(COOP_LDN_CONNECT_NOT_FOUND);
        };
        let mut network = [0; 0x20];
        network.copy_from_slice(&info[..0x20]);
        self.connect(&network, sec, user, version)
    }

    fn disconnect(&self) -> Result {
        let mut s = self.hold();
        if s.ls == COOP_LS_STATION_CONNECTED {
            s.leave_network();
            s.reason = COOP_DR_BY_USER;
        }
        s.step(&[COOP_LS_STATION_CONNECTED], COOP_LS_STATION)
    }

    /// The game reads the network, which it does every frame (it may bind no state event).
    fn network_info(&self, out: &mut dyn FnMut(&Info)) -> Result {
        let mut s = self.hold();
        if !s.on_network() || !s.have_info {
            return Err(COOP_LDN_INVALID_STATE);
        }
        out(&s.info);
        if s.info_seen != s.info_gen {
            let (max, count) = (s.info[0x66], s.info[0x67]);
            if count != s.seen_count {
                self.hooks.log(format_args!(
                    "ldn: the game read the NetworkInfo: {count} of {max} nodes"
                ));
            }
            s.seen_count = count;
            s.info_seen = s.info_gen;
            if s.ls == COOP_LS_AP_CREATED {
                s.accepts_due();
            }
        }
        Ok(())
    }

    fn ipv4(&self) -> Option<u32> {
        let s = self.hold();
        (s.on_network() && s.subnet != 0).then(|| s.vip(s.self_id))
    }

    fn network_config(&self) -> Result<[u8; 0x20]> {
        let s = self.hold();
        match s.ls {
            COOP_LS_AP_CREATED => Ok(s.netcfg),
            COOP_LS_STATION_CONNECTED if s.have_info => {
                let mut o = [0; 0x20];
                o[..0x10].copy_from_slice(&s.info[..0x10]);
                o[0x10..0x12].copy_from_slice(&s.info[0x48..0x4A]);
                o[0x12] = s.info[0x66];
                o[0x14..0x16].copy_from_slice(&s.info[0x96..0x98]);
                Ok(o)
            }
            _ => Err(COOP_LDN_INVALID_STATE),
        }
    }

    fn security_parameter(&self) -> Result<[u8; 0x20]> {
        let s = self.hold();
        if !s.on_network() || !s.have_info {
            return Err(COOP_LDN_INVALID_STATE);
        }
        let mut o = [0; 0x20];
        o[..16].copy_from_slice(&s.info[0x50..0x60]);
        o[16..].copy_from_slice(&s.info[0x10..0x20]);
        Ok(o)
    }

    fn add_accept_filter(&self, device: [u8; 4]) -> Result {
        let mut s = self.hold();
        if !matches!(s.ls, COOP_LS_AP | COOP_LS_AP_CREATED) {
            return Err(COOP_LDN_INVALID_STATE);
        }
        if s.filter.len() >= FILTER_MAX {
            return Err(COOP_LDN_INVALID_ARGUMENT);
        }
        s.filter.push(device);
        Ok(())
    }

    fn reject(&self, ip: u32) -> Result {
        let mut s = self.hold();
        if s.ls != COOP_LS_AP_CREATED {
            return Err(COOP_LDN_INVALID_STATE);
        }
        if let Some(i) = s.station_at(ip) {
            self.hooks.log(format_args!(
                "ldn: Reject {} (node {})",
                link::ip(ip),
                s.hc[i].node
            ));
            s.kick(i, COOP_DR_REJECTED);
            s.station_gone(i);
        }
        Ok(())
    }
}

// ---------- the C interface ----------

fn code(r: Result) -> u32 {
    r.err().unwrap_or(0)
}

/// # Safety
/// `p` is readable for `N` bytes.
unsafe fn bytes<const N: usize>(p: *const c_void) -> [u8; N] {
    // SAFETY: the caller's
    unsafe { p.cast::<[u8; N]>().read_unaligned() }
}

/// # Safety
/// `out` is writable for the bytes.
unsafe fn give<const N: usize>(r: Result<[u8; N]>, out: *mut c_void) -> u32 {
    match r {
        Ok(b) => {
            // SAFETY: the caller's
            unsafe { out.cast::<[u8; N]>().write_unaligned(b) };
            0
        }
        Err(e) => e,
    }
}

impl Security {
    /// # Safety
    /// `sec` is a SecurityConfig.
    unsafe fn read(sec: *const c_void) -> Self {
        // SAFETY: the caller's
        unsafe {
            Self {
                mode: u16::from_le_bytes(bytes(sec)),
                hash: pn_coop_ldn_sec_config_hash(sec.cast()),
            }
        }
    }
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_initialize(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's; coop_create's own reference stays with the caller
    let n = ManuallyDrop::new(unsafe { Arc::from_raw(n) });
    code(n.initialize())
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_finalize(n: *const CoopNode) {
    // SAFETY: the caller's
    unsafe { &*n }.finalize();
}

/// The nn::ldn state, `COOP_LS_*`.
///
/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_state(n: *const CoopNode) -> c_int {
    // SAFETY: the caller's
    unsafe { &*n }.state()
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_open_ap(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.open_ap())
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_close_ap(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.close_ap())
}

/// # Safety
/// `n` is a live node; a NetworkConfig, a SecurityConfig and a UserConfig.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_create_network(
    n: *const CoopNode,
    netcfg: *const c_void,
    sec: *const c_void,
    user: *const c_void,
) -> u32 {
    // SAFETY: the caller's
    let n = unsafe { &*n };
    if n.state() != COOP_LS_AP {
        return COOP_LDN_INVALID_STATE; // before the structs are read
    }
    // SAFETY: the caller's
    unsafe { code(n.create_network(&bytes(netcfg), &Security::read(sec), &bytes(user), None)) }
}

/// CreateNetworkPrivate: as CreateNetwork with the session and the server random of a SecurityParameter (16 bytes data, 16 bytes session
/// id) that the stations know in advance; the address entries are not used (the node gives the addresses).
///
/// # Safety
/// As [`coop_ldn_create_network`]; `secparam` is null or a SecurityParameter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_create_network_private(
    n: *const CoopNode,
    netcfg: *const c_void,
    sec: *const c_void,
    secparam: *const c_void,
    user: *const c_void,
    _count: c_int,
    _addrs: *const c_void,
) -> u32 {
    if secparam.is_null() {
        return COOP_LDN_INVALID_ARGUMENT;
    }
    // SAFETY: the caller's
    let n = unsafe { &*n };
    if n.state() != COOP_LS_AP {
        return COOP_LDN_INVALID_STATE; // before the structs are read
    }
    // SAFETY: the caller's
    unsafe {
        let param = bytes(secparam);
        let sec = Security::read(sec);
        code(n.create_network(&bytes(netcfg), &sec, &bytes(user), Some(&param)))
    }
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_destroy_network(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.destroy_network())
}

/// # Safety
/// `n` is a live node; `data` is readable for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_set_advertise(
    n: *const CoopNode,
    data: *const c_void,
    size: u64,
) -> u32 {
    if size > LDN_ADV_MAX as u64 {
        return COOP_LDN_INVALID_ARGUMENT;
    }
    let data: &[u8] = if size == 0 {
        &[]
    } else {
        // SAFETY: the caller's
        unsafe { std::slice::from_raw_parts(data.cast(), size as usize) }
    };
    // SAFETY: the caller's
    code(unsafe { &*n }.set_advertise(data))
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_open_station(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.open_station())
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_close_station(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.close_station())
}

/// # Safety
/// `n` is a live node; `out` is null or has room for `max` NetworkInfos, `count` is null or a number to fill, `filter` is null or a
/// ScanFilter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_scan(
    n: *const CoopNode,
    out: *mut c_void,
    count: *mut c_int,
    max: c_int,
    filter: *const c_void,
    _channel: c_int,
) -> u32 {
    let max = if out.is_null() { 0 } else { max.max(0) };
    // SAFETY: the caller's
    let filter = (!filter.is_null()).then(|| unsafe { bytes(filter) });
    // SAFETY: the caller's
    let found = unsafe { &*n }.scan(max as usize, filter.as_ref());
    let k = found.as_ref().map_or(0, Vec::len);
    // SAFETY: the caller's; k is at most max
    unsafe {
        if let Ok(found) = &found
            && k != 0
        {
            out.cast::<Info>()
                .copy_from_nonoverlapping(found.as_ptr(), k);
        }
        if !count.is_null() {
            count.write(k as c_int);
        }
    }
    found.err().unwrap_or(0)
}

/// # Safety
/// `n` is a live node; `info` starts with the NetworkId of a scanned network; a SecurityConfig and a UserConfig.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_connect(
    n: *const CoopNode,
    info: *const c_void,
    sec: *const c_void,
    user: *const c_void,
    version: c_int,
    _option: c_int,
) -> u32 {
    // SAFETY: the caller's
    let n = unsafe { &*n };
    if n.state() != COOP_LS_STATION {
        return COOP_LDN_INVALID_STATE; // before the structs are read
    }
    // SAFETY: the caller's
    unsafe { code(n.connect(&bytes(info), &Security::read(sec), &bytes(user), version)) }
}

/// ConnectPrivate: scans, then connects to the network of the SecurityParameter's session.
///
/// # Safety
/// `n` is a live node; `netcfg` and `secparam` are null or a NetworkConfig and a SecurityParameter; a SecurityConfig and a UserConfig.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_connect_private(
    n: *const CoopNode,
    netcfg: *const c_void,
    sec: *const c_void,
    secparam: *const c_void,
    user: *const c_void,
    version: c_int,
    _option: c_int,
) -> u32 {
    if netcfg.is_null() || secparam.is_null() {
        return COOP_LDN_INVALID_ARGUMENT;
    }
    // SAFETY: the caller's
    unsafe {
        let sec = Security::read(sec);
        code((*n).connect_private(
            &bytes(netcfg),
            &sec,
            &bytes(secparam),
            &bytes(user),
            version,
        ))
    }
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_disconnect(n: *const CoopNode) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.disconnect())
}

/// # Safety
/// `n` is a live node; `out` has room for a NetworkInfo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_network_info(n: *const CoopNode, out: *mut c_void) -> u32 {
    // SAFETY: the caller's
    let mut copy = |info: &Info| unsafe {
        out.cast::<u8>()
            .copy_from_nonoverlapping(info.as_ptr(), info.len());
    };
    // SAFETY: the caller's
    code(unsafe { &*n }.network_info(&mut copy))
}

/// This node's virtual address and its mask; 0 without a network.
///
/// # Safety
/// `n` is a live node; `ip` and `mask` are null or numbers to fill.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_ipv4(n: *const CoopNode, ip: *mut u32, mask: *mut u32) -> u32 {
    // SAFETY: the caller's
    let own = unsafe { &*n }.ipv4();
    // SAFETY: the caller's
    unsafe {
        if !ip.is_null() {
            ip.write(own.unwrap_or(0));
        }
        if !mask.is_null() {
            mask.write(own.map_or(0, |_| 0xFFFF_FF00));
        }
    }
    own.map_or(COOP_LDN_INVALID_STATE, |_| 0)
}

/// # Safety
/// `n` is a live node; `out` has room for a NetworkConfig.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_network_config(n: *const CoopNode, out: *mut c_void) -> u32 {
    // SAFETY: the caller's
    unsafe { give((*n).network_config(), out) }
}

/// # Safety
/// `n` is a live node; `out` has room for a SecurityParameter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_security_parameter(n: *const CoopNode, out: *mut c_void) -> u32 {
    // SAFETY: the caller's
    unsafe { give((*n).security_parameter(), out) }
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_disconnect_reason(n: *const CoopNode) -> c_int {
    // SAFETY: the caller's
    unsafe { &*n }.hold().reason
}

/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_set_accept_policy(n: *const CoopNode, policy: c_int) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.set_accept_policy(policy))
}

/// Removes the station with this virtual address from the network.
///
/// # Safety
/// `n` is a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_reject(n: *const CoopNode, ip: u32) -> u32 {
    // SAFETY: the caller's
    code(unsafe { &*n }.reject(ip))
}

/// AddAcceptFilterEntry: a station's MAC for the BlackList (2) and WhiteList (3) policies. A device is matched by the MAC's first 4 bytes,
/// which name it in every network. Up to 32 entries; cleared at OpenAccessPoint.
///
/// # Safety
/// `n` is a live node; `mac` is readable for 6 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_ldn_add_accept_filter(n: *const CoopNode, mac: *const u8) -> u32 {
    // SAFETY: the caller's
    unsafe { code((*n).add_accept_filter(bytes(mac.cast()))) }
}
