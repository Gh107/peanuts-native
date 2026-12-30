// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The rules of [`auth`], [`ldn`] and [`mpnet`] as the node calls them, over slices whose lengths are checked here.

use std::ffi::{CStr, CString, c_char, c_int};
use std::ops::Range;
use std::ptr::{null, null_mut};

use crate::local::auth::{self, CAUTH_NONCE, CAUTH_TAG, PnCoopLink};
use crate::local::{ldn, mpnet};

/// An `nn::ldn::NetworkInfo`.
pub type Info = [u8; LDN_NETINFO];
pub type Nonce = [u8; CAUTH_NONCE];

pub(super) const LDN_NETINFO: usize = 0x480;
pub(super) const MP_FRAME_MAX: usize = 0x4000;
pub(super) const MP_UDP_HDR: usize = 16;
/// Internet play: a sequence number more; the tag follows the body.
pub(super) const MP_UDP_HDR3: usize = 24;
pub(super) const MP_DG_HDR: usize = 12;
pub(super) const MP_HELLO_LEN: usize = 23;
pub(super) const MP_HELLO3_LEN: usize = MP_HELLO_LEN + CAUTH_NONCE;
pub(super) const MP_WELCOME_LEN: usize = 32;
pub(super) const MP_CHAL_LEN: usize = 6 + CAUTH_NONCE;
pub(super) const MP_IDENT_LEN: usize = 24;
/// NetworkId 0x20, UserConfig 0x30, version, passphrase hash, identity.
pub(super) const MP_JOIN_LEN: usize = 0x5A + MP_IDENT_LEN;
pub(super) const RLY_MSG_LEN: usize = 16;
pub(super) const RLY_X_HDR: usize = 16;

pub fn get16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

pub fn get32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub fn get64(b: &[u8]) -> u64 {
    u64::from(get32(b)) | u64::from(get32(&b[4..])) << 32
}

fn cstring(text: &str) -> CString {
    // the node's own texts: 16 hex digits, a room code
    CString::new(text).unwrap_or_default()
}

/// The first field of `b` as text, up to its NUL.
fn text(b: &[c_char]) -> String {
    let bytes = b.iter().map(|c| c.to_ne_bytes()[0]).take_while(|&c| c != 0);
    String::from_utf8_lossy(&bytes.collect::<Vec<_>>()).into_owned()
}

// ---------- internet play ----------

/// A link's keys and sequence numbers, wiped when it goes.
pub struct Link(Box<PnCoopLink>);

impl Link {
    pub fn new(k_auth: &[u8; 32], ns: &Nonce, nh: &Nonce, host: bool) -> Self {
        // SAFETY: plain integers, for which zero is a value.
        let mut link = Box::new(unsafe { std::mem::zeroed::<PnCoopLink>() });
        // SAFETY: a link to fill, and arrays of the sizes asked for.
        unsafe {
            auth::cauth_link_keys(
                &mut *link,
                k_auth.as_ptr(),
                ns.as_ptr(),
                nh.as_ptr(),
                c_int::from(host),
            );
        }
        Self(link)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: the box's own bytes, plain integers.
        unsafe { auth::cwipe((&raw mut *self.0).cast(), size_of::<PnCoopLink>()) }
    }
}

fn raw(link: Option<&mut Link>) -> *mut PnCoopLink {
    link.map_or(null_mut(), |link| &raw mut *link.0)
}

pub fn wipe(b: &mut [u8]) {
    // SAFETY: the slice's own bytes
    unsafe { auth::cwipe(b.as_mut_ptr().cast(), b.len()) }
}

/// The key that proves a room code, and the room's id at a relay.
pub fn room_keys(room: &CStr) -> ([u8; 32], [u8; 16]) {
    let (mut k_auth, mut id) = ([0; 32], [0; 16]);
    // SAFETY: a C string and arrays of the sizes asked for.
    unsafe { auth::croom_keys(room.as_ptr(), k_auth.as_mut_ptr(), id.as_mut_ptr()) };
    (k_auth, id)
}

/// `hello`: the platform and Uid of the station's HELLO, which its proof binds; the host's binds none.
pub fn proof(k_auth: &[u8; 32], ns: &Nonce, nh: &Nonce, hello: Option<&[u8; 17]>) -> [u8; 32] {
    let mut out = [0; 32];
    // SAFETY: arrays of the sizes asked for.
    unsafe {
        auth::cauth_proof(
            k_auth.as_ptr(),
            c_int::from(hello.is_none()),
            ns.as_ptr(),
            nh.as_ptr(),
            hello.map_or(null(), |h| h.as_ptr()),
            hello.map_or(0, |h| h.len()),
            out.as_mut_ptr(),
        );
    }
    out
}

/// Whether `b` starts with the proof, in constant time.
pub fn proof_is(want: &[u8; 32], b: &[u8]) -> bool {
    // SAFETY: both have the 32 bytes.
    b.len() >= 32 && unsafe { auth::cct_eq(want.as_ptr().cast(), b.as_ptr().cast(), 32) } != 0
}

/// A normalized room code as it is shown.
pub fn room_shown(room: &CStr) -> String {
    let mut out = [0; 20];
    // SAFETY: a C string, and room for the 19 characters and their NUL.
    unsafe { auth::coop_room_format(room.as_ptr(), out.as_mut_ptr()) };
    text(&out)
}

// ---------- frames ----------

/// Appends a frame to `tx`, with its tag when the link has keys. False: it does not fit a frame.
pub fn frame_put(link: Option<&mut Link>, kind: u8, body: &[u8], tx: &mut Vec<u8>) -> bool {
    let at = tx.len();
    tx.resize(at + 5 + body.len() + CAUTH_TAG, 0);
    let out = &mut tx[at..];
    // SAFETY: the body, and an output of its own with its length.
    let n = unsafe {
        mpnet::pn_coop_mp_frame_encode(
            raw(link),
            kind,
            body.as_ptr(),
            body.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    tx.truncate(at + n);
    n != 0
}

/// What the next bytes of a link hold.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// No whole frame yet.
    Wait,
    BadLength,
    BadTag,
    Frame {
        kind: u8,
        body: Range<usize>,
        len: usize,
    },
}

pub fn frame_next(link: Option<&mut Link>, rx: &[u8]) -> Next {
    let (mut kind, mut at, mut n, mut len) = (0, 0, 0, 0);
    // SAFETY: the slice, and places for the answers.
    let r = unsafe {
        mpnet::pn_coop_mp_frame_decode(
            raw(link),
            rx.as_ptr(),
            rx.len(),
            &mut kind,
            &mut at,
            &mut n,
            &mut len,
        )
    };
    match r {
        0 => Next::Wait,
        1 => Next::Frame {
            kind,
            body: at..at + n,
            len,
        },
        -2 => Next::BadTag,
        _ => Next::BadLength,
    }
}

// ---------- datagrams ----------

/// A virtual datagram's header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub src_ip: u32,
    pub src_port: u16,
    pub dst_ip: u32,
    pub dst_port: u16,
}

/// Header and payload into `out`; the bytes written, 0 when they do not fit.
pub fn dg_put(r: Route, payload: &[u8], out: &mut [u8]) -> usize {
    // SAFETY: the payload, and an output of its own with its length.
    unsafe {
        mpnet::pn_coop_mp_dg_build(
            r.src_ip,
            r.src_port,
            r.dst_ip,
            r.dst_port,
            payload.as_ptr(),
            payload.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    }
}

/// A virtual datagram's header and payload; `None` when it is cut short or too long.
pub fn dg_get(b: &[u8]) -> Option<(Route, &[u8])> {
    let (mut src_ip, mut dst_ip, mut src_port, mut dst_port) = (0, 0, 0, 0);
    // SAFETY: the slice, and places for the answers.
    let ok = unsafe {
        mpnet::pn_coop_mp_dg_parse(
            b.as_ptr(),
            b.len(),
            &mut src_ip,
            &mut dst_ip,
            &mut src_port,
            &mut dst_port,
        )
    };
    let route = Route {
        src_ip,
        src_port,
        dst_ip,
        dst_port,
    };
    (ok != 0).then(|| (route, &b[MP_DG_HDR..]))
}

/// Whether a datagram stays small enough for one unfragmented UDP packet, directly or (`relay`) through the relay.
pub fn udp_fits(auth: bool, len: usize, relay: bool) -> bool {
    mpnet::pn_coop_mp_udp_fits(c_int::from(auth), len, c_int::from(relay)) != 0
}

/// Puts the UDP header in front of the `body_len` bytes that lie behind its place in `buf`, and in internet play the tag after them.
/// The packet's length, 0 when it cannot be made.
pub fn udp_put(
    auth: bool,
    link: Option<&mut Link>,
    kind: u8,
    token: u64,
    buf: &mut [u8],
    body_len: usize,
) -> usize {
    // SAFETY: the buffer and its length, which the call keeps to.
    unsafe {
        mpnet::pn_coop_mp_udp_encode(
            c_int::from(auth),
            raw(link),
            kind,
            token,
            buf.as_mut_ptr(),
            body_len,
            buf.len(),
        )
    }
}

/// A UDP packet's type, token, sequence number (internet play) and body.
pub struct Udp<'a> {
    pub kind: u8,
    pub token: u64,
    pub seq: u64,
    pub body: &'a [u8],
}

pub fn udp_get(b: &[u8]) -> Option<Udp<'_>> {
    let (mut kind, mut token, mut at, mut n) = (0, 0, 0, 0);
    // SAFETY: the slice, and places for the answers.
    let ok = unsafe {
        mpnet::pn_coop_mp_udp_parse_v2(b.as_ptr(), b.len(), &mut kind, &mut token, &mut at, &mut n)
    };
    (ok != 0).then(|| Udp {
        kind,
        token,
        seq: 0,
        body: &b[at..at + n],
    })
}

/// Internet play's packet, its tag not checked yet ([`udp_check`]).
pub fn udp_get_tagged(b: &[u8]) -> Option<Udp<'_>> {
    let (mut kind, mut token, mut seq, mut at, mut n) = (0, 0, 0, 0, 0);
    // SAFETY: the slice, and places for the answers.
    let ok = unsafe {
        mpnet::pn_coop_mp_udp_parse_v3_hdr(
            b.as_ptr(),
            b.len(),
            &mut kind,
            &mut token,
            &mut seq,
            &mut at,
            &mut n,
        )
    };
    (ok != 0).then(|| Udp {
        kind,
        token,
        seq,
        body: &b[at..at + n],
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Tag {
    Good,
    Bad,
    /// A repeat, or older than the window.
    Replay,
}

pub fn udp_check(link: Option<&mut Link>, b: &[u8], seq: u64) -> Tag {
    // SAFETY: the slice and its length.
    match unsafe { mpnet::pn_coop_mp_udp_verify_v3(raw(link), b.as_ptr(), b.len(), seq) } {
        1 => Tag::Good,
        -2 => Tag::Replay,
        _ => Tag::Bad,
    }
}

// ---------- the relay ----------

pub fn relay_hello(kind: u8, room: &[u8; 16], id: u32, cookie: u32, udp: bool) -> [u8; 32] {
    let mut out = [0; 32];
    // SAFETY: arrays of the sizes asked for.
    unsafe {
        mpnet::pn_coop_mp_relay_hello(
            kind,
            room.as_ptr(),
            id,
            cookie,
            c_int::from(udp),
            out.as_mut_ptr(),
        );
    }
    out
}

pub fn relay_ping() -> [u8; RLY_MSG_LEN] {
    let mut out = [0; RLY_MSG_LEN];
    // SAFETY: the 16 bytes asked for.
    unsafe { mpnet::pn_coop_mp_relay_ping(out.as_mut_ptr()) };
    out
}

pub struct RelayMsg {
    pub kind: u8,
    pub code: u8,
    pub arg: u32,
    pub cookie: u32,
}

pub fn relay_get(b: &[u8]) -> Option<RelayMsg> {
    let (mut kind, mut code, mut arg, mut cookie) = (0, 0, 0, 0);
    // SAFETY: the slice, and places for the answers.
    let ok = unsafe {
        mpnet::pn_coop_mp_relay_parse_msg(
            b.as_ptr(),
            b.len(),
            &mut kind,
            &mut code,
            &mut arg,
            &mut cookie,
        )
    };
    (ok != 0).then_some(RelayMsg {
        kind,
        code,
        arg,
        cookie,
    })
}

pub fn relay_err(code: u8) -> &'static str {
    // SAFETY: a literal of mpnet's.
    let why = unsafe { CStr::from_ptr(mpnet::pn_coop_mp_relay_err(c_int::from(code))) };
    why.to_str().unwrap_or_default()
}

pub fn x_bind(token: u64) -> [u8; RLY_X_HDR] {
    let mut out = [0; RLY_X_HDR];
    // SAFETY: the 16 bytes asked for.
    unsafe { mpnet::pn_coop_mp_x_bind_encode(token, out.as_mut_ptr()) };
    out
}

/// A game datagram for the relay's UDP: the tagged packet is made in `buf`, as [`udp_put`]'s, and goes behind the relay's header in `out`.
pub fn x_data(
    link: Option<&mut Link>,
    relay_token: u64,
    token: u64,
    buf: &mut [u8],
    body_len: usize,
    out: &mut [u8],
) -> usize {
    if MP_UDP_HDR3 + body_len + CAUTH_TAG > buf.len() {
        return 0;
    }
    // SAFETY: buf has the packet's room (above), out its length; they are two buffers.
    unsafe {
        mpnet::pn_coop_mp_x_data_encode(
            raw(link),
            relay_token,
            token,
            buf.as_mut_ptr(),
            body_len,
            out.as_mut_ptr(),
            out.len(),
        )
    }
}

pub struct XPacket<'a> {
    pub kind: u8,
    pub flags: u8,
    pub token: u64,
    pub inner: &'a [u8],
}

pub fn x_get(b: &[u8]) -> Option<XPacket<'_>> {
    let (mut kind, mut flags, mut token, mut at, mut n) = (0, 0, 0, 0, 0);
    // SAFETY: the slice, and places for the answers.
    let ok = unsafe {
        mpnet::pn_coop_mp_x_parse(
            b.as_ptr(),
            b.len(),
            &mut kind,
            &mut flags,
            &mut token,
            &mut at,
            &mut n,
        )
    };
    (ok != 0).then(|| XPacket {
        kind,
        flags,
        token,
        inner: &b[at..at + n],
    })
}

// ---------- bodies ----------

/// The build ID (16 hex digits, or empty) and the mods fingerprint.
pub fn ident_put(build: &str, mods: u64) -> [u8; MP_IDENT_LEN] {
    let mut out = [0; MP_IDENT_LEN];
    // SAFETY: a C string and the 24 bytes asked for.
    unsafe { mpnet::pn_coop_mp_ident_put(cstring(build).as_ptr(), mods, out.as_mut_ptr()) };
    out
}

/// `None` when `b` is short or its build ID is not one.
pub fn ident_get(b: &[u8]) -> Option<(String, u64)> {
    let b = b.get(..MP_IDENT_LEN)?;
    let (mut build, mut mods) = ([0; 17], 0);
    // SAFETY: 24 bytes, and places for the answers.
    let ok = unsafe { mpnet::pn_coop_mp_ident_get(b.as_ptr(), build.as_mut_ptr(), &mut mods) };
    (ok != 0).then(|| (text(&build), mods))
}

/// `nonce`: internet play's.
pub fn hello(proto: u16, platform: u8, uid: &[u8; 16], nonce: Option<&Nonce>) -> Vec<u8> {
    let mut out = vec![0; MP_HELLO3_LEN];
    // SAFETY: arrays of the sizes asked for.
    let n = unsafe {
        mpnet::pn_coop_mp_hello_encode(
            proto,
            platform,
            uid.as_ptr(),
            c_int::from(nonce.is_some()),
            nonce.map_or(null(), |n| n.as_ptr()),
            out.as_mut_ptr(),
        )
    };
    out.truncate(n);
    out
}

/// `full: None`: only the protocol, for a link that is closed next.
pub fn welcome(proto: u16, udp_port: u16, full: Option<(&str, u64)>) -> [u8; MP_WELCOME_LEN] {
    let mut out = [0; MP_WELCOME_LEN];
    let (build, mods) = full.unwrap_or_default();
    // SAFETY: a C string and the 32 bytes asked for.
    unsafe {
        mpnet::pn_coop_mp_welcome_encode(
            proto,
            udp_port,
            c_int::from(full.is_some()),
            cstring(build).as_ptr(),
            mods,
            out.as_mut_ptr(),
        );
    }
    out
}

pub fn challenge(nh: &Nonce) -> [u8; MP_CHAL_LEN] {
    let mut out = [0; MP_CHAL_LEN];
    // SAFETY: arrays of the sizes asked for.
    unsafe { mpnet::pn_coop_mp_chal_encode(nh.as_ptr(), out.as_mut_ptr()) };
    out
}

/// Whether the network lists `node` as a station with its own address.
pub fn info_lists(info: &Info, node: c_int) -> bool {
    // SAFETY: a whole NetworkInfo.
    unsafe { mpnet::pn_coop_mp_info_lists(info.as_ptr(), node) != 0 }
}

pub fn kick_reason(b: &[u8]) -> c_int {
    // SAFETY: the slice and its length.
    unsafe { mpnet::pn_coop_mp_kick_reason(b.as_ptr(), b.len()) }
}

/// What two peers differ in, if anything.
pub fn differs(own: (&str, u64), peer: (&str, u64)) -> Option<&'static str> {
    let (a, b) = (cstring(own.0), cstring(peer.0));
    // SAFETY: C strings.
    match unsafe { mpnet::pn_coop_mp_peer_compat(a.as_ptr(), own.1, b.as_ptr(), peer.1) } {
        1 => Some("game build"),
        2 => Some("mods or cheats"),
        _ => None,
    }
}

// ---------- LDN ----------

/// Whether a scope takes an address of this class.
pub fn allowed(scope: c_int, ip: u32) -> bool {
    ldn::pn_coop_ldn_addr_allowed(scope, ldn::pn_coop_ldn_addr4_class(ip)) != 0
}

pub fn is_loopback(ip: u32) -> bool {
    ip >> 24 == 127
}

/// " (Radmin VPN's range)" and the like, else "".
pub fn vpn_hint(ip: u32) -> &'static str {
    // SAFETY: a literal of ldn's.
    let hint = unsafe { CStr::from_ptr(ldn::pn_coop_ldn_addr4_vpn(ip)) };
    hint.to_str().unwrap_or_default()
}

/// The first 4 bytes of a device's MAC, which are the same in every network.
pub fn device(uid: &[u8; 16]) -> [u8; 4] {
    let mut mac = [0; 6];
    // SAFETY: arrays of the sizes asked for.
    unsafe { ldn::pn_coop_ldn_node_mac(0, uid.as_ptr(), 0, mac.as_mut_ptr()) };
    [mac[0], mac[1], mac[2], mac[3]]
}

/// A printable copy of an untrusted name for logs.
pub fn name(b: &[u8]) -> String {
    let mut out = vec![0; b.len() + 1];
    // SAFETY: the slice, and one byte more for the NUL.
    unsafe { ldn::pn_coop_ldn_name(out.as_mut_ptr(), b.as_ptr(), b.len()) };
    text(&out)
}

/// Checks a NetworkInfo from the network and clears what the game must not read in it; `Err` says why it may read none of it.
pub fn info_check(info: &mut Info) -> Result<(), String> {
    let mut why = [0; 96];
    // SAFETY: a whole NetworkInfo, and the text's length.
    match unsafe { ldn::pn_coop_ldn_info_sane(info.as_mut_ptr(), why.as_mut_ptr(), why.len()) } {
        0 => Err(text(&why)),
        _ => Ok(()),
    }
}

pub fn filter_match(info: &Info, filter: &[u8; 0x60], lcid: u64) -> bool {
    // SAFETY: a whole NetworkInfo and ScanFilter.
    unsafe { ldn::pn_coop_ldn_filter_match(info.as_ptr(), filter.as_ptr(), lcid) != 0 }
}
