// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Links under stress and bad input, on 127.0.0.1 only: a station that stops reading, links that never join, malformed frames at both
//! ends, and random ones. `tests/test_coop_node_old_c.py` compares whole sessions with the old C.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::time::Duration;

use super::link::*;
use super::wire::{MP_IDENT_LEN, get32};
use super::*;

fn node(spec: &CStr) -> Arc<CoopNode> {
    let mut err = [0; 320];
    // SAFETY: numbers, addresses and optional functions, for which zero is a value.
    let mut c: CoopCfg = unsafe { std::mem::zeroed() };
    let uid = c"11111111111111112222222222222222".as_ptr();
    // SAFETY: C strings and the text's length.
    let r = unsafe { env::coop_cfg_parse(&mut c, spec.as_ptr(), uid, err.as_mut_ptr(), 320) };
    assert_eq!(r, 1, "{spec:?}");
    c.discovery = 0;
    CoopNode::new(&c)
}

fn call(r: u32) {
    assert_eq!(r, 0, "{r:#x}");
}

/// A node that hosts, on a port the system picked.
fn host() -> Arc<CoopNode> {
    let n = node(c"host:0");
    let (mut netcfg, sec, user) = ([0u8; 0x20], [0u8; 0x44], [b'h'; 4]);
    netcfg[0x12] = 8;
    let mut name = [0u8; 0x30];
    name[..4].copy_from_slice(&user);
    let p = Arc::as_ptr(&n);
    // SAFETY: a live node, and structs of nn::ldn's sizes.
    unsafe {
        call(calls::coop_ldn_initialize(p));
        call(calls::coop_ldn_open_ap(p));
        let (cfg, sec, user) = (netcfg.as_ptr(), sec.as_ptr(), name.as_ptr());
        call(calls::coop_ldn_create_network(
            p,
            cfg.cast(),
            sec.cast(),
            user.cast(),
        ));
    }
    n
}

/// The game reads the NetworkInfo.
fn info(n: &CoopNode) -> Info {
    let mut info = [0; 0x480];
    // SAFETY: a live node and room for a NetworkInfo.
    call(unsafe { calls::coop_ldn_network_info(n, info.as_mut_ptr().cast()) });
    info
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn until(what: impl Fn() -> bool) -> bool {
    (0..150).any(|_| {
        let done = what();
        if !done {
            sleep(20);
        }
        done
    })
}

fn frame(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut f = (body.len() as u32 + 1).to_le_bytes().to_vec();
    f.push(kind);
    f.extend(body);
    f
}

fn hello() -> Vec<u8> {
    wire::hello(MP_PROTO, 1, &[0x42; 16], None)
}

/// A JOIN for this network with an all-zero SecurityConfig, version 0 and an unknown build.
fn join(network: &[u8]) -> Vec<u8> {
    let mut j = network[..0x20].to_vec();
    j.extend(b"visitor");
    j.resize(0x52, 0);
    // SAFETY: a whole SecurityConfig.
    let hash = unsafe { crate::local::ldn::pn_coop_ldn_sec_config_hash([0u8; 0x44].as_ptr()) };
    j.extend(hash.to_le_bytes());
    j.resize(wire::MP_JOIN_LEN, 0);
    j
}

/// A raw link to a host from a loopback address of its own.
struct Raw(TcpStream);

impl Raw {
    fn dial(port: u16, last: u8, rcvbuf: Option<c_int>) -> Self {
        // SAFETY: numbers only; the descriptor is this link's own.
        let s =
            unsafe { TcpStream::from_raw_fd(libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0)) };
        let fd = s.as_raw_fd();
        // SAFETY: plain numbers, for which zero is a value.
        let mut a: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        a.sin_family = libc::AF_INET as libc::sa_family_t;
        a.sin_addr.s_addr = (0x7F00_0000 | u32::from(last)).to_be();
        let len = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        // SAFETY: an int, two addresses and their sizes.
        unsafe {
            if let Some(size) = rcvbuf {
                let p = (&raw const size).cast();
                libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, p, 4);
            }
            assert_eq!(libc::bind(fd, (&raw const a).cast(), len), 0);
            a.sin_addr.s_addr = 0x7F00_0001u32.to_be();
            a.sin_port = port.to_be();
            assert_eq!(libc::connect(fd, (&raw const a).cast(), len), 0);
        }
        s.set_nonblocking(true).unwrap();
        Self(s)
    }

    fn greeted(port: u16, last: u8) -> Self {
        let mut raw = Self::dial(port, last, None);
        raw.send(M_HELLO, &hello());
        raw
    }

    /// HELLO, JOIN, the host's game reads the NetworkInfo, ACCEPT. Its datagrams then ride the link: it never says UHELLO.
    fn joined(n: &CoopNode, rcvbuf: Option<c_int>) -> Self {
        let mut raw = Self::dial(n.port(), 1, rcvbuf);
        raw.send(M_HELLO, &hello());
        sleep(100);
        let had = joined(n);
        raw.send(M_JOIN, &join(&info(n)));
        assert!(until(|| joined(n) == had + 1));
        info(n);
        sleep(100);
        raw.drain();
        raw
    }

    fn send(&mut self, kind: u8, body: &[u8]) {
        let _ = self.0.write(&frame(kind, body));
    }

    /// Reads what is there; false once the host closed the link.
    fn drain(&mut self) -> bool {
        let mut b = [0; 65536];
        loop {
            match self.0.read(&mut b) {
                Ok(0) => return false,
                Ok(_) => {}
                Err(e) => return e.kind() == std::io::ErrorKind::WouldBlock,
            }
        }
    }

    fn closed(&mut self) -> bool {
        (0..100).any(|_| {
            sleep(20);
            !self.drain()
        })
    }
}

fn joined(n: &CoopNode) -> usize {
    n.hold().hc.iter().filter(|c| c.has_joined()).count()
}

fn held(n: &CoopNode) -> usize {
    n.hold().hc.iter().filter(|c| !c.is_free()).count()
}

// ---------- frames given to a link directly ----------

/// A link of a node whose lock is held, so its I/O thread keeps out; `far` is the test's end.
struct Fed {
    at: At,
    far: TcpStream,
}

impl Fed {
    fn new(s: &mut State, at: At, stage: Stage) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let far = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (near, _) = l.accept().unwrap();
        near.set_nonblocking(true).unwrap();
        far.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        far.set_nodelay(true).unwrap();
        if let At::Host(j) = at {
            s.pr[j] = Peer {
                used: true,
                ip: 0x7F00_0001,
                port: 1,
                ..Peer::free()
            };
        }
        *s.conn(at) = Conn {
            peer_ip: 0x7F00_0009,
            peer_port: 1,
            ..Conn::new(Some(near), stage)
        };
        Self { at, far }
    }

    fn feed(&mut self, s: &mut State, b: &[u8]) {
        for part in b.chunks(8192) {
            self.far.write_all(part).unwrap();
            s.serve_link(self.at);
        }
    }

    fn frame(&mut self, s: &mut State, kind: u8, body: &[u8]) {
        self.feed(s, &frame(kind, body));
    }

    /// The type of the first frame the node answered, 0 for none.
    fn reply(&mut self) -> u8 {
        let mut b = [0; 8192];
        match self.far.read(&mut b) {
            Ok(5..) => b[4],
            _ => 0,
        }
    }
}

impl State {
    /// Reads a link whose bytes were just written, as the I/O thread would.
    fn serve_link(&mut self, at: At) {
        if let Some(fd) = self.conn(at).fd() {
            let mut set = plat::PollSet::new();
            set.add((), fd, true, false);
            set.wait(1000);
            let got = plat::Got {
                read: true,
                write: false,
                error: false,
            };
            self.link_io(at, fd, got);
        }
    }
}

#[test]
fn a_host_closes_malformed_links_and_ignores_the_rest() {
    let n = host();
    let mut held = n.hold();
    let s = &mut *held;
    let last = At::Station(HOST_CONNS - 1);
    let good = hello();
    let bad_magic = [&[good[0] ^ 1], &good[1..]].concat();
    let long = (wire::MP_FRAME_MAX as u32 + 1).to_le_bytes();
    let network = *s.info;
    let mut bad_build = join(&network[..]);
    bad_build[0x5A..0x6A].fill(b'z');
    let cases: [(&str, bool, Vec<u8>); 9] = [
        ("length 0", false, vec![0; 5]),
        ("length over the limit", false, [&long[..], &[1]].concat()),
        ("length 0xFFFFFFFF", false, vec![0xFF, 0xFF, 0xFF, 0xFF, 1]),
        ("a PING before the HELLO", false, frame(M_PING, &[])),
        ("a HELLO of 5 bytes", false, frame(M_HELLO, &good[..5])),
        ("a bad magic", false, frame(M_HELLO, &bad_magic)),
        (
            "a HELLO cut after the protocol",
            false,
            frame(M_HELLO, &good[..10]),
        ),
        (
            "a JOIN cut short",
            true,
            frame(M_JOIN, &join(&network[..])[..0x40]),
        ),
        ("a bad build ID", true, frame(M_JOIN, &bad_build)),
    ];
    for (what, greeted, bytes) in cases {
        let mut f = Fed::new(s, last, Stage::Hello);
        if greeted {
            f.frame(s, M_HELLO, &good);
        }
        let before = s.stats.bad_input;
        f.feed(s, &bytes);
        assert_eq!(s.stats.bad_input, before + 1, "{what}");
        assert_eq!(s.conn(last).closing, Closing::Error, "{what}");
    }

    let before = s.stats.bad_input;
    // another protocol: told this host's, closed after it, not malformed
    let mut f = Fed::new(s, last, Stage::Hello);
    f.frame(s, M_HELLO, &wire::hello(77, 1, &[0; 16], None));
    assert_eq!(s.conn(last).closing, Closing::Flush);
    assert_eq!(f.reply(), M_WELCOME);

    // a frame cut short waits for the rest
    let mut f = Fed::new(s, last, Stage::Hello);
    let whole = frame(M_HELLO, &good);
    f.feed(s, &whole[..12]);
    let c = s.conn(last);
    assert_eq!(
        (c.rx.len(), c.closing, c.stage),
        (12, Closing::No, Stage::Hello)
    );
    f.feed(s, &whole[12..]);
    assert!(s.conn(last).is_open() && s.conn(last).rx.is_empty());
    assert_eq!(f.reply(), M_WELCOME);
    f.frame(s, M_PING, &[]);
    assert_eq!(f.reply(), M_PONG);

    // a JOIN for another network is refused, the link stays; what a link may not say before joining is ignored
    let mut other = network;
    other[0] ^= 1;
    f.frame(s, M_JOIN, &join(&other[..]));
    assert_eq!((f.reply(), s.stats.refused_join), (M_REFUSE, 1));
    let rx = s.stats.tcp_rx;
    for (kind, body) in [
        (M_DGRAM, &[0; 20][..]),
        (200, b"zz"),
        (M_LEAVE, b""),
        (M_ACCEPT, b""),
    ] {
        f.frame(s, kind, body);
    }
    assert_eq!(s.stats.tcp_rx, rx);
    assert!(s.conn(last).is_open() && s.conn(last).node <= 0);

    // closed in the middle of a frame: closed, not malformed
    f.feed(s, &[100, 0, 0, 0, 1, 2, 3]);
    f.far.shutdown(std::net::Shutdown::Write).unwrap();
    s.serve_link(last);
    assert_eq!(s.conn(last).closing, Closing::ByPeer);
    assert_eq!(s.stats.bad_input, before);
}

/// The host's network with a station in it as node 1.
fn with_station(n: &CoopNode) -> Info {
    let mut info = info(n);
    let station = 0x50 + 0x18 + 0x40;
    let ip = get32(&info[0x68..]) & 0xFFFF_FF00 | 2;
    info[station..station + 4].copy_from_slice(&ip.to_le_bytes());
    info[station + 0xA] = 1;
    info[station + 0xB] = 1;
    info[station + 0xC..station + 0x13].copy_from_slice(b"station");
    info[0x50 + 0x17] = 2;
    info
}

fn accept(node: u8, info: &Info) -> Vec<u8> {
    [&[node], &0x1234u64.to_le_bytes()[..], &info[..]].concat()
}

/// A station that scanned the host and waits for its ACCEPT.
fn waits(s: &mut State) {
    s.ls = COOP_LS_STATION;
    s.upi = None;
    s.join_wait = true;
    s.join_peer = Some(0);
    s.join_result = None;
}

#[test]
fn a_station_checks_all_that_a_host_says() {
    let h = host();
    let good = with_station(&h);
    let n = node(c"join:127.0.0.1:1");
    let mut held = n.hold();
    let s = &mut *held;
    s.cfg.tcp_only = 1;
    let at = At::Host(0);
    let welcome = wire::welcome(MP_PROTO, 0, Some(("", 0)));
    let scan = [&[1][..], &[0; MP_IDENT_LEN], &good[..]].concat();
    let mut bad_welcome = welcome;
    bad_welcome[8..24].fill(b'G');
    let mut bad_scan = scan.clone();
    bad_scan[1] = b'!';
    waits(s);
    let cases: [(&str, Stage, u8, &[u8]); 10] = [
        (
            "a SCAN_RESP before the WELCOME",
            Stage::Hello,
            M_SCAN_RESP,
            &scan,
        ),
        ("a cut WELCOME", Stage::Hello, M_WELCOME, &welcome[..6]),
        ("a bad build ID", Stage::Hello, M_WELCOME, &bad_welcome),
        (
            "a SCAN_RESP of 3 bytes",
            Stage::Ready,
            M_SCAN_RESP,
            &scan[..3],
        ),
        ("an empty SCAN_RESP", Stage::Ready, M_SCAN_RESP, &[]),
        (
            "a cut NetworkInfo",
            Stage::Ready,
            M_SCAN_RESP,
            &scan[..0x119],
        ),
        (
            "a scan's bad build ID",
            Stage::Ready,
            M_SCAN_RESP,
            &bad_scan,
        ),
        (
            "a cut ACCEPT",
            Stage::Ready,
            M_ACCEPT,
            &accept(1, &good)[..100],
        ),
        ("a REFUSE of 2 bytes", Stage::Ready, M_REFUSE, b"ab"),
        ("a cut SYNC", Stage::Ready, M_SYNC, &good[..10]),
    ];
    for (what, stage, kind, body) in cases {
        let mut f = Fed::new(s, at, stage);
        let before = s.stats.bad_input;
        f.frame(s, kind, body);
        assert_eq!(s.stats.bad_input, before + 1, "{what}");
        assert_eq!(s.pr[0].c.closing, Closing::Error, "{what}");
    }
    let mut f = Fed::new(s, at, Stage::Hello);
    f.frame(s, M_WELCOME, &wire::welcome(9, 0, None));
    assert_eq!(s.pr[0].compat, Compat::Protocol);
    assert_eq!(s.pr[0].c.closing, Closing::Flush);

    let mut f = Fed::new(s, at, Stage::Hello);
    f.frame(s, M_WELCOME, &welcome);
    assert!(s.pr[0].c.is_open());
    s.pr[0].scan_wait = true;
    let mut ssid = scan.clone();
    ssid[1 + MP_IDENT_LEN + 0x26] = 40;
    f.frame(s, M_SCAN_RESP, &ssid);
    assert!(s.pr[0].scan_done && !s.pr[0].scan_has && s.pr[0].c.is_open());
    f.frame(s, M_SCAN_RESP, &scan);
    assert!(s.pr[0].scan_has && *s.pr[0].scan_info == good);

    // ACCEPTs the game must not read: the station leaves, Connect fails, the link stays
    let changed = |at: usize, to: &[u8]| {
        let mut info = good;
        info[at..at + to.len()].copy_from_slice(to);
        info
    };
    for a in [
        accept(3, &good),
        accept(0, &good),
        accept(200, &good),
        accept(1, &changed(0x67, &[9])),
        accept(1, &changed(0x50 + 0x21A, &[0, 4])),
        accept(1, &changed(0x26, &[200])),
        accept(1, &changed(0x10, &[!good[0x10]])),
    ] {
        waits(s);
        let before = s.stats.bad_input;
        f.frame(s, M_ACCEPT, &a);
        assert_eq!(s.stats.bad_input, before + 1);
        assert_eq!(s.join_result, Some(COOP_LDN_CONNECT_REJECTED));
        assert!(s.ls == COOP_LS_STATION && s.pr[0].c.is_open());
        assert_eq!(f.reply(), M_LEAVE);
    }
    s.join_wait = false;
    s.join_result = None;
    f.frame(s, M_ACCEPT, &accept(1, &good));
    assert_eq!((f.reply(), s.ls), (M_LEAVE, COOP_LS_STATION));
    waits(s);
    f.frame(s, M_ACCEPT, &accept(1, &good));
    assert_eq!((s.join_result, s.ls), (Some(0), COOP_LS_STATION_CONNECTED));
    assert_eq!((s.self_id, s.upi, s.token), (1, Some(0), 0x1234));

    // SYNCs the game must not read are ignored
    let mut alone = changed(0x67, &[1]);
    alone[0x50 + 0x18 + 0x40 + 0xB] = 0;
    let mut subnet = good;
    subnet[0x69] ^= 1;
    subnet[0x69 + 0x40] ^= 1;
    for bad in [
        changed(0x67, &[9]),
        alone,
        subnet,
        changed(0, &[!good[0]]),
        changed(0x50 + 0x21A, &[0x81, 1]),
    ] {
        let (before, gen_) = (s.stats.bad_input, s.info_gen);
        f.frame(s, M_SYNC, &bad);
        assert_eq!((s.stats.bad_input, s.info_gen), (before + 1, gen_));
        assert!(s.pr[0].c.is_open());
    }
    let gen_ = s.info_gen;
    f.frame(s, M_SYNC, &good);
    assert_eq!(s.info_gen, gen_ + 1);
    f.frame(s, M_DGRAM, &[7; 16]);
    f.frame(s, M_DGRAM, &[7; 5]);
    assert!(s.pr[0].c.is_open());
    f.frame(s, M_KICK, &[200]);
    assert_eq!((s.ls, s.reason), (COOP_LS_STATION, COOP_DR_SIGNAL_LOST));
    s.join_wait = false;
    s.ls = COOP_LS_NONE;
}

#[test]
fn a_station_that_stops_reading_loses_datagrams_not_its_link() {
    let n = host();
    let mut raw = Raw::joined(&n, Some(4096));
    let rx = n.stats().tcp_rx;
    raw.send(M_DGRAM, &[0; 5]);
    raw.send(M_DGRAM, &[0; 12 + 4097]);
    sleep(100);
    assert_eq!(
        (n.stats().tcp_rx, joined(&n)),
        (rx, 1),
        "cut short or too long"
    );

    let p = Arc::as_ptr(&n);
    let subnet = n.hold().subnet;
    let to = [16, 2, 0xC1, 0x7A, 169, 254, (subnet >> 8) as u8, 255];
    let game = [0x5Au8; 1460];
    // SAFETY: a live node, a datagram and an address with their lengths.
    let fd = unsafe { sockets::coop_vnet_socket(p, 2, 2, 17) };
    let send = || unsafe {
        sockets::coop_vnet_sendto(p, fd, game.as_ptr().cast(), 1460, 0, to.as_ptr().cast(), 8)
    };
    let mut most = 0;
    for _ in 0..180 {
        for _ in 0..10 {
            assert_eq!(send(), 1460);
        }
        let s = n.hold();
        most = s.hc.iter().map(|c| c.tx.len()).max().unwrap_or(0).max(most);
        drop(s);
        sleep(5);
    }
    assert!(
        most <= DGRAM_TX_MAX + 5 + 12 + 4096 + 64,
        "{most} bytes waiting"
    );
    assert!(n.stats().rate_drops > 1000, "{:?}", n.stats());
    assert_eq!((n.stats().links, joined(&n)), (1, 1));
    for _ in 0..50 {
        raw.drain();
        sleep(20);
    }
    let tx = n.stats().tcp_tx;
    send();
    assert_eq!(n.stats().tcp_tx, tx + 1, "once it reads again");
    n.finalize();

    // the station's side: its link to the host takes no more bytes
    let n = node(c"join:127.0.0.1:1");
    let mut held = n.hold();
    let s = &mut *held;
    s.cfg.tcp_only = 1;
    let far = Fed::new(s, At::Host(0), Stage::Ready);
    // buffers of one size, or the kernel lets them grow and takes more
    for (fd, option) in [
        (far.far.as_raw_fd(), libc::SO_RCVBUF),
        (s.pr[0].c.fd().unwrap(), libc::SO_SNDBUF),
    ] {
        let size: c_int = 4096;
        // SAFETY: an int and its size.
        unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, option, (&raw const size).cast(), 4) };
    }
    s.ls = COOP_LS_STATION_CONNECTED;
    s.upi = Some(0);
    s.self_id = 1;
    s.subnet = 0xA9FE_0500;
    let r = wire::Route {
        src_ip: 0xA9FE_0502,
        src_port: 5000,
        dst_ip: 0xA9FE_0501,
        dst_port: 5000,
    };
    let mut most = 0;
    for _ in 0..12_000 {
        s.route(1, r, &game);
        most = most.max(s.pr[0].c.tx.len());
    }
    assert!(most <= DGRAM_TX_MAX + 5 + 12 + 4096, "{most} bytes waiting");
    assert!(s.stats.rate_drops > 1000 && s.pr[0].c.is_open());
    sleep(100);
    s.pr[0].c.flush(); // the kernel has taken all it will
    let was = s.pr[0].c.tx.len();
    s.pr[0].c.send(M_SYNC, &[0; 0x480]);
    let queued = s.pr[0].c.tx.len();
    assert_eq!(queued, was + 5 + 0x480, "control frames still queue");
    s.ls = COOP_LS_NONE;
}

#[test]
fn links_that_never_join_do_not_keep_a_player_out() {
    // 16 links from one address: 4 are held
    let n = host();
    let mut many: Vec<_> = (0..16)
        .map(|_| {
            sleep(60);
            Raw::greeted(n.port(), 2)
        })
        .collect();
    for raw in &mut many {
        raw.send(M_PING, &[]);
        raw.drain();
    }
    sleep(100);
    assert_eq!(held(&n), 4);
    n.finalize();

    // every slot taken: the oldest link of the address with the most makes room, never a joined one, nor a scanning one that is alone
    let n = host();
    let mut player = Raw::joined(&n, None);
    let mut scanner = Raw::greeted(n.port(), 9);
    sleep(60);
    let mut many: Vec<_> = (0..14)
        .map(|k| {
            sleep(60);
            Raw::greeted(n.port(), 3 + k / 4)
        })
        .collect();
    assert!(until(|| held(&n) == 16));
    let mut late = Raw::greeted(n.port(), 7);
    assert!(many[0].closed());
    for raw in [&mut late, &mut player, &mut scanner] {
        raw.send(M_PING, &[]);
        assert!(raw.drain());
    }
    assert_eq!((joined(&n), held(&n)), (1, 16));
    n.finalize();

    // 9 links queued at once at a full host: 8 let in, for the 8 evicted sockets that may wait for the end of the poll
    let n = host();
    let mut old: Vec<_> = (0..16)
        .map(|k| {
            sleep(60);
            Raw::greeted(n.port(), 3 + k / 4)
        })
        .collect();
    assert!(until(|| held(&n) == 16));
    sleep(1100);
    let port = n.port();
    let io_waits = n.hold();
    let mut new: Vec<_> = (0..9).map(|k| Raw::greeted(port, 10 + k)).collect();
    sleep(100); // all 9 are in the listen queue
    drop(io_waits);
    sleep(300);
    let closed = |list: &mut Vec<Raw>| {
        list.iter_mut()
            .filter_map(|r| (!r.drain()).then_some(()))
            .count()
    };
    let (gone_new, gone_old) = (closed(&mut new), closed(&mut old));
    assert_eq!(held(&n), 16);
    assert!(n.hold().zap.is_empty());
    assert_eq!((gone_new, gone_old), (1, 8));
}

#[test]
fn found_hosts_are_lan_hosts_with_names() {
    let n = node(c"auto:47698");
    let host = |name: &str, ip, port| FoundHost {
        name: name.to_owned(),
        ip,
        port,
    };
    let (a, b) = (host("a", 0xC0A8_0114, 47600), host("b", 0x0A00_0007, 47601));
    let found = [
        a.clone(),
        b.clone(),
        host("", 0x0A00_0008, 1),
        host("c", 0x0808_0808, 47600),
        host("d", 0x0A00_0009, 0),
        host("e\n", 0x0A00_0009, 1),
        host(&"x".repeat(64), 0x0A00_0009, 1),
    ];
    assert_eq!(n.set_hosts(found.into_iter()), 2);
    assert_eq!(*locked(&n.hosts), [a, b.clone()]);
    assert_eq!(n.set_hosts([b].into_iter()), 1);
    assert_eq!(n.stats().discovered, 1);
    let many = (0..40).map(|k| host("h", 0x0A00_0001 + k, 1));
    assert_eq!(n.set_hosts(many), HOSTS_MAX);
    assert_eq!(n.set_hosts(std::iter::empty()), 0);
}

#[test]
fn a_snapshot_does_not_count_as_the_games_read() {
    let n = host();
    let mut snap = PnLocalRoomSnap::zeroed();
    let marks = || {
        let s = n.hold();
        (s.info_gen, s.info_seen)
    };
    let before = marks();
    n.snap(&mut snap);
    assert_eq!(marks(), before);
    assert_ne!(before.0, before.1);
    assert_eq!((snap.have, snap.port), (1, n.port()));
    info(&n);
    assert_eq!(n.hold().info_seen, before.0);
}

// ---------- random input ----------

struct Random(u64);

impl Random {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) as usize % n
    }

    /// A few changes to a valid body: bytes, a cut, a longer tail.
    fn change(&mut self, b: &mut Vec<u8>) {
        for _ in 0..=self.next(4) {
            let (n, to) = (b.len(), self.next(256) as u8);
            match self.next(5) {
                0 if n > 0 => b.truncate(self.next(n)),
                1 => b.resize(n + self.next(64), to),
                _ if n > 0 => {
                    let i = self.next(n);
                    b[i] = to;
                }
                _ => {}
            }
        }
    }
}

#[test]
fn random_frames_do_not_harm_either_end() {
    let h = host();
    let good = with_station(&h);
    let mut held = h.hold();
    let s = &mut *held;
    let mut r = Random(0x9E37_79B9_7F4A_7C15);
    let mut frames = 0;
    for _ in 0..60 {
        let station = r.next(2) == 0;
        let at = if station {
            At::Host(0)
        } else {
            At::Station(HOST_CONNS - 1)
        };
        let mut f = Fed::new(s, at, Stage::Hello);
        if station {
            waits(s);
            f.frame(s, M_WELCOME, &wire::welcome(MP_PROTO, 0, Some(("", 0))));
            s.pr[0].scan_wait = true;
            *s.pr[0].scan_info = good;
        } else {
            s.ls = COOP_LS_AP_CREATED;
            s.info.copy_from_slice(&good);
            f.frame(s, M_HELLO, &hello());
            f.frame(s, M_JOIN, &join(&good));
            s.info_seen = u64::MAX;
            s.accepts_due();
        }
        for _ in 0..200 {
            let kind = if r.next(10) == 0 {
                r.next(256) as u8
            } else {
                1 + r.next(13) as u8
            };
            let mut body = match kind {
                M_HELLO => hello(),
                M_WELCOME => wire::welcome(MP_PROTO, 0, Some(("", 0))).to_vec(),
                M_JOIN => join(&good),
                M_SCAN_RESP => [&[1][..], &[0; MP_IDENT_LEN], &good[..]].concat(),
                M_ACCEPT => accept(1, &good),
                M_SYNC => good.to_vec(),
                M_DGRAM => vec![0xFF; 12 + r.next(1600)],
                _ => vec![7; r.next(32)],
            };
            if r.next(4) != 0 {
                r.change(&mut body);
            }
            let mut bytes = frame(kind, &body);
            if r.next(16) == 0 {
                bytes[r.next(4)] = r.next(256) as u8; // a wrong length
            }
            f.feed(s, &bytes);
            frames += 1;
            f.far.set_nonblocking(true).unwrap();
            f.reply();
            f.far.set_nonblocking(false).unwrap();
            let c = s.conn(at);
            if c.is_free() || c.closing != Closing::No {
                break;
            }
        }
        if !station && s.conn(at).node > 0 {
            s.station_gone(HOST_CONNS - 1);
        }
        *s.conn(at) = Conn::free();
        s.pr[0] = Peer::free();
        s.upi = None;
    }
    assert!(frames > 100, "{frames}");
    s.join_wait = false;
    s.ls = COOP_LS_AP_CREATED;
}
