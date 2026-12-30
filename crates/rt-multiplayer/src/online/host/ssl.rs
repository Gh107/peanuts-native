// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nn::ssl` on Mbed TLS, for a game that is online. Server certificates are always verified, with their host name
//! ([`crate::online::trust::tls`]); the game's own settings for it are not taken, as the certificates it expects are Nintendo's.
//!
//! Threads share connections (readers, writers, Destroy). The table and each call in flight hold the connection ([`Arc`]), and it is
//! freed when the last of them lets go. A call works under the connection's lock, which it lets go while it waits
//! ([`Call::unlocked`]); no lock is held in a wait. Lock order: the table, then a connection. No call takes the table while it holds a
//! connection's lock.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ops::{Deref, DerefMut};
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::{Arc, Mutex, MutexGuard};

use libc::{EAGAIN, EINTR, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, pollfd};
use rt_config::log::{Hex, log};

use super::mbed::*;
use super::{Deadline, RES_OK, errno, lock, place, resolver, sockets, wait, wait_fd};
use crate::online::force::{on_big_stack, online_hooks};
use crate::online::mbed_layout::*;
use crate::online::net::{first_line, is_ipv4};
use crate::online::trust::tls::{
    PN_TRUST_CRT_RAW, PN_TRUST_CRT_RAW_LEN, PN_TRUST_CRT_SUBJECT, PnTrust, field, pn_trust_conf,
    pn_trust_how,
};

/// A result of the ssl service.
const fn result(description: u32) -> u32 {
    123 | description << 9
}
const NO_SOCKET: u32 = result(103);
const INVALID_SOCKET: u32 = result(106);
const WOULD_BLOCK: u32 = result(204);
const INTERNAL: u32 = result(999);

const NONBLOCKING: c_int = 2; // IoMode
const DO_NOT_CLOSE_SOCKET: c_int = 0; // OptionType

// PollEvent
const READ: u32 = 1;
const WRITE: u32 = 2;
const EXCEPT: u32 = 4;

thread_local! {
    /// The game's call site.
    static CALLER: Cell<usize> = const { Cell::new(0) };
}

macro_rules! trace {
    ($($what:tt)*) => {
        super::trace!("ssl {}, from {}", format_args!($($what)*), place(CALLER.get()))
    };
}

// ---------- the objects ----------

struct Context {
    key: usize,
    id: u64,
}

/// The game's protocols, offered at the handshake. Mbed TLS keeps the list and points into it, so it has one place while the connection
/// lives, and a later list is written over it.
struct Alpn {
    names: [[u8; 64]; 8],
    list: [*const c_char; 9],
}

/// What Mbed TLS holds for a connection. `config` and `trust` are pointed to by `ssl` and `config`.
struct Tls {
    ssl: *mut Ssl,
    config: *mut Config,
}

struct State {
    host: Vec<u8>,
    do_not_close: bool,
    /// The connection's IoMode is non-blocking.
    nonblocking: bool,
    handshaken: bool,
    /// The handshake failed for good: Mbed TLS takes no second try on its context.
    failed: bool,
    /// A blocking Write waits for the socket with its record half sent ([`write`]).
    writing: bool,
    last: u32,
    /// The handshake's certificate result (GetVerifyCertError).
    verify: u32,
    tls: Option<Tls>,
    trust: *mut PnTrust,
    alpn: *mut Alpn,
    alpn_asked: bool,
    /// Peek's data, handed out by the next Read.
    peek: Vec<u8>,
    received: u64,
    sent: u64,
    /// SetServerCertBuffer's buffer, and the size of the server's certificate that the handshake put in it.
    cert: *mut u8,
    cert_room: u32,
    cert_size: u32,
}
// SAFETY: the pointers are the connection's own and the game's buffer; all are used under its lock.
unsafe impl Send for State {}

struct Conn {
    key: usize,
    id: u64,
    context: u64,
    /// The game's socket, -1 once it is the connection's; and the duplicate it works on. Set under the lock, read without it by Destroy and
    /// Mbed TLS's callbacks.
    game: AtomicI32,
    host: AtomicI32,
    dead: AtomicBool,
    state: Mutex<State>,
}

const MOST: usize = 64;

struct Table {
    contexts: Vec<Context>,
    connections: [Option<Arc<Conn>>; MOST],
}
static TABLE: Mutex<Table> = Mutex::new(Table {
    contexts: Vec::new(),
    connections: [const { None }; MOST],
});
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

// The run's finished and failed handshakes, and the connections with a finished one that are not destroyed yet: the game is in its online menus
// while one is open
static FINISHED: AtomicU32 = AtomicU32::new(0);
static FAILED: AtomicU32 = AtomicU32::new(0);
static OPEN: AtomicI32 = AtomicI32::new(0);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Relaxed)
}

fn conn_of(this: usize) -> Option<Arc<Conn>> {
    let table = lock(&TABLE);
    let mut connections = table.connections.iter().flatten();
    connections.find(|c| c.key == this).cloned()
}

/// One call on a connection, with its lock.
struct Call<'a> {
    conn: &'a Conn,
    state: Option<MutexGuard<'a, State>>,
}

impl Conn {
    fn call(&self) -> Call<'_> {
        Call {
            conn: self,
            state: Some(lock(&self.state)),
        }
    }

    fn host(&self) -> c_int {
        self.host.load(SeqCst)
    }

    fn dead(&self) -> bool {
        self.dead.load(SeqCst)
    }
}

impl Deref for Call<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.state.as_ref().expect("locked outside of unlocked()")
    }
}

impl DerefMut for Call<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.state.as_mut().expect("locked outside of unlocked()")
    }
}

impl Call<'_> {
    /// Lets the connection's lock go for a wait.
    fn unlocked<T>(&mut self, wait: impl FnOnce() -> T) -> T {
        self.state = None;
        let r = wait();
        self.state = Some(lock(&self.conn.state));
        r
    }

    /// The call's result, which GetLastError gives.
    fn end(&mut self, result: u32) -> u32 {
        self.last = result;
        result
    }

    fn name(&self) -> String {
        String::from_utf8_lossy(&self.host).into_owned()
    }

    /// A line on this connection.
    fn say(&self, what: std::fmt::Arguments) {
        log(format_args!(
            "online: ssl {} ({}): {what}",
            self.conn.id,
            self.name()
        ));
    }

    fn tls_error(&self, what: &str, error: c_int) {
        let text = error_text(error);
        self.say(format_args!("{what}: {text} (-{:#x})", -error));
    }

    /// Decrypted bytes that wait.
    fn pending(&self) -> c_int {
        match &self.tls {
            _ if !self.handshaken => 0,
            Some(tls) => {
                // SAFETY: the connection's own, under its lock.
                self.peek.len() as c_int + unsafe { mbedtls_ssl_get_bytes_avail(tls.ssl) } as c_int
            }
            None => self.peek.len() as c_int,
        }
    }
}

impl Drop for Conn {
    /// No call holds it any more.
    fn drop(&mut self) {
        let host = self.host();
        let id = self.id;
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the connection's own, which nothing points to after this.
        unsafe {
            if state.handshaken {
                if let Some(tls) = &state.tls {
                    mbedtls_ssl_close_notify(tls.ssl);
                }
                OPEN.fetch_sub(1, SeqCst);
            }
            if let Some(tls) = state.tls.take() {
                mbedtls_ssl_free(tls.ssl);
                mbedtls_ssl_config_free(tls.config);
                Room::free(tls.ssl);
                Room::free(tls.config);
            }
            drop(Box::from_raw(state.trust));
            drop(Box::from_raw(state.alpn));
            if host >= 0 {
                libc::close(host);
            }
        }
        log(format_args!(
            "online: ssl {id} ({}) closed: sent {}, received {} bytes",
            String::from_utf8_lossy(&state.host),
            state.sent,
            state.received
        ));
    }
}

/// Decrypted bytes that wait over the game's socket, for Poll.
pub(super) fn pending_on(g: c_int) -> c_int {
    let table = lock(&TABLE);
    let on_it = |c: &&Arc<Conn>| c.game.load(SeqCst) == g;
    let connections = table.connections.iter().flatten().filter(on_it);
    connections.map(|c| c.call().pending()).sum()
}

/// "tls_ok N tls_failed N connect_failed N tls_open N session 0|1", for the quick menu's Online card (`rt-companion`'s
/// `host/bridge.rs`).
///
/// # Safety
/// `out` has room for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_online_state(out: *mut c_char, n: usize) -> usize {
    let text = format!(
        "tls_ok {} tls_failed {} connect_failed {} tls_open {} session {}",
        FINISHED.load(SeqCst),
        FAILED.load(SeqCst),
        sockets::connect_failed(),
        OPEN.load(SeqCst),
        crate::online::friends::pn_mp_online_session()
    );
    if n > 0 {
        let fits = text.len().min(n - 1);
        // SAFETY: the caller's room.
        unsafe {
            out.copy_from_nonoverlapping(text.as_ptr().cast(), fits);
            out.add(fits).write(0);
        }
    }
    text.len()
}

// ---------- the TLS session ----------

/// 0 to go on, else the result to give up with. Android's sockets do not block, so Mbed TLS says what it waits for.
fn io_wait(c: &mut Call, want: c_int) -> u32 {
    if c.nonblocking {
        return c.end(WOULD_BLOCK);
    }
    let host = c.conn.host(); // read under the lock: a SetSocketDescriptor on another thread may change it while this one waits
    let events = if want == PN_MBED_WANT_READ {
        POLLIN
    } else {
        POLLOUT
    };
    let came = c.unlocked(|| wait_fd(host, events, Deadline::after(-1)));
    if c.conn.dead() {
        return c.end(NO_SOCKET); // destroyed while it waited: Destroy shut the socket down to wake it
    }
    if let Err(error) = came {
        let text = super::error_text(error);
        c.say(format_args!("wait for the socket: {text}"));
        return c.end(INTERNAL);
    }
    0
}

/// What a call of Android's on the connection's socket says to Mbed TLS.
fn io_result(r: isize, want: c_int, failed: c_int) -> c_int {
    if r >= 0 {
        return r as c_int;
    }
    match errno() {
        EAGAIN | EINTR => want, // EWOULDBLOCK is EAGAIN on Linux
        _ => failed,
    }
}

unsafe extern "C" fn send(conn: *mut c_void, data: *const u8, n: usize) -> c_int {
    // SAFETY: the connection given to Mbed TLS, and its data.
    let r = unsafe {
        let host = (*conn.cast::<Conn>()).host();
        libc::send(host, data.cast(), n, libc::MSG_NOSIGNAL)
    };
    io_result(r, PN_MBED_WANT_WRITE, PN_MBED_NET_SEND_FAILED)
}

unsafe extern "C" fn receive(conn: *mut c_void, to: *mut u8, n: usize) -> c_int {
    // SAFETY: the connection given to Mbed TLS, and its room.
    let r = unsafe { libc::recv((*conn.cast::<Conn>()).host(), to.cast(), n, 0) };
    io_result(r, PN_MBED_WANT_READ, PN_MBED_NET_RECV_FAILED)
}

/// The host the DNS redirect stood in for, when the connection goes to one of its addresses.
fn redirected_for(conn: &Conn) -> Option<Vec<u8>> {
    // SAFETY: a structure of numbers with its own length.
    unsafe {
        let mut a: libc::sockaddr_in = std::mem::zeroed();
        let mut n = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let ok = libc::getpeername(conn.host(), (&raw mut a).cast(), &mut n) == 0;
        (ok && c_int::from(a.sin_family) == libc::AF_INET)
            .then(|| resolver::redirected_host(a.sin_addr.s_addr))
            .flatten()
    }
}

/// The name the server is asked for and verified by: the game's, but for an address the name of the redirect.
fn server_name(host: &[u8], redirected: Option<&[u8]>) -> Vec<u8> {
    match redirected {
        Some(name) if host.is_empty() || is_ipv4(host) => name.to_vec(),
        _ => host.to_vec(),
    }
}

/// Makes the session ready for its handshake. After a failure Mbed TLS refuses the handshake too.
fn setup(c: &mut Call) -> Result<(), ()> {
    start();
    let (ssl, config) = (Ssl::new(), Config::new());
    c.tls = Some(Tls { ssl, config });
    let redirected = redirected_for(c.conn);
    let name = server_name(&c.host, redirected.as_deref());
    let (trust, alpn) = (c.trust, c.alpn);
    let check = |c: &Call, what: &str, error: c_int| match error {
        0 => Ok(()),
        error => {
            c.tls_error(what, error);
            Err(())
        }
    };
    // SAFETY: the connection's own rooms, under its lock; what Mbed TLS keeps stays until the connection's end.
    unsafe {
        mbedtls_ssl_config_init(config);
        mbedtls_ssl_init(ssl);
        let defaults = mbedtls_ssl_config_defaults(
            config,
            PN_MBED_IS_CLIENT,
            PN_MBED_TRANSPORT_STREAM,
            PN_MBED_PRESET_DEFAULT,
        );
        check(c, "config", defaults)?;
        // a pinned key counts for this host alone
        (*trust).redirected = redirected.is_some().into();
        let host = &mut (*trust).host;
        host.fill(0);
        for (to, from) in host.iter_mut().zip(&name) {
            *to = *from as c_char;
        }
        pn_trust_conf(config.cast(), trust);
        mbedtls_ssl_conf_rng(config, random, null_mut());
        if !(*alpn).list[0].is_null() {
            let list = (&raw const (*alpn).list).cast();
            check(c, "ALPN", mbedtls_ssl_conf_alpn_protocols(config, list))?;
        }
        check(c, "setup", mbedtls_ssl_setup(ssl, config))?;
        if !name.is_empty() {
            let set = mbedtls_ssl_set_hostname(ssl, (&raw const (*trust).host).cast());
            check(c, "server name", set)?;
            c.host = name;
        }
        let conn: *const Conn = c.conn;
        mbedtls_ssl_set_bio(ssl, conn.cast_mut().cast(), send, receive, null());
    }
    Ok(())
}

/// What the server was checked against.
fn checked_by(c: &Call) -> String {
    // SAFETY: the connection's own; a literal.
    unsafe { CStr::from_ptr(pn_trust_how(c.trust)) }
        .to_string_lossy()
        .into_owned()
}

fn handshake(c: &mut Call) -> u32 {
    if c.conn.host() < 0 {
        return c.end(NO_SOCKET);
    }
    if c.handshaken {
        return RES_OK;
    }
    if c.failed || (c.tls.is_none() && setup(c).is_err()) {
        return c.end(INTERNAL);
    }
    let ssl = c.tls.as_ref().map_or(null_mut(), |tls| tls.ssl);
    loop {
        // SAFETY: the connection's own, under its lock, here and below.
        let error = match unsafe { mbedtls_ssl_handshake(ssl) } {
            0 => break,
            want @ (PN_MBED_WANT_READ | PN_MBED_WANT_WRITE) => match io_wait(c, want) {
                0 => continue,
                end => return end,
            },
            error => error,
        };
        c.tls_error("handshake", error);
        // SAFETY: as above.
        let flags = unsafe { mbedtls_ssl_get_verify_result(ssl) };
        if error == PN_MBED_CERT_VERIFY_FAILED && flags != 0 && flags != u32::MAX {
            let (by, why) = (checked_by(c), verify_text(flags));
            c.say(format_args!(
                "server certificate refused (checked against {by}): {why}"
            ));
            c.verify = INTERNAL;
        }
        c.failed = true;
        FAILED.fetch_add(1, SeqCst);
        return c.end(INTERNAL);
    }
    c.handshaken = true;
    FINISHED.fetch_add(1, SeqCst);
    OPEN.fetch_add(1, SeqCst);
    // SAFETY: Mbed TLS's own names, which stay, and the certificate while the lock is held.
    let (version, cipher, subject) = unsafe {
        let text = |s| CStr::from_ptr(s).to_string_lossy();
        let cert = mbedtls_ssl_get_peer_cert(ssl);
        let subject = if cert.is_null() {
            null()
        } else {
            field::<c_void>(cert, PN_TRUST_CRT_SUBJECT)
        };
        (
            text(mbedtls_ssl_get_version(ssl)),
            text(mbedtls_ssl_get_ciphersuite(ssl)),
            name_text(subject),
        )
    };
    log(format_args!(
        "online: ssl {} to {}: {version}, {cipher}; server certificate {subject}, verified by {}",
        c.conn.id,
        if c.host.is_empty() {
            "(no name)".into()
        } else {
            c.name()
        },
        checked_by(c)
    ));
    c.end(RES_OK)
}

/// An HTTP request's first line, or its answer's, into the log ([`first_line`] says what of it).
fn say_first_line(c: &Call, what: &str, data: &[u8], request: bool) {
    if let Some(line) = first_line(data, request) {
        log(format_args!(
            "online: ssl {} {what} {}: {line}",
            c.conn.id,
            c.name()
        ));
    }
}

/// # Safety
/// `to` has room for `n` bytes, `out` is an int or null.
unsafe fn read_bytes<const PEEK: bool>(c: &mut Call, to: *mut u8, out: *mut c_int, n: u32) -> u32 {
    // SAFETY: the caller's, here and below.
    let give = |count: usize| unsafe {
        if !out.is_null() {
            *out = count as c_int;
        }
    };
    give(0);
    if !c.handshaken {
        let r = handshake(c);
        if r != 0 {
            return r;
        }
    }
    let n = n as usize;
    let copy = |from: &[u8]| {
        let n = n.min(from.len());
        // SAFETY: as above.
        unsafe { to.copy_from_nonoverlapping(from.as_ptr(), n) };
        give(n);
        n
    };
    if !c.peek.is_empty() {
        let n = copy(&c.peek);
        if !PEEK {
            c.peek.drain(..n);
        }
        return c.end(RES_OK);
    }
    let ssl = c.tls.as_ref().map_or(null_mut(), |tls| tls.ssl);
    let mut peeked = vec![0; if PEEK { 16384 } else { 0 }];
    let (at, room) = if PEEK {
        (peeked.as_mut_ptr(), peeked.len())
    } else {
        (to, n)
    };
    loop {
        // SAFETY: the connection's own, under its lock; the room above.
        let r = unsafe { mbedtls_ssl_read(ssl, at, room) };
        match r {
            1.. => {
                let got = r as usize;
                if c.received == 0 {
                    // SAFETY: what was read.
                    let data = unsafe { std::slice::from_raw_parts(at, got) };
                    say_first_line(c, "answer from", data, false);
                }
                c.received += got as u64;
                if PEEK {
                    peeked.truncate(got);
                    copy(&peeked);
                    c.peek = peeked;
                } else {
                    give(got);
                }
                return c.end(RES_OK);
            }
            0 | PN_MBED_PEER_CLOSE_NOTIFY | PN_MBED_CONN_EOF => return c.end(RES_OK), // closed: 0 bytes
            PN_MBED_NEW_SESSION_TICKET => {}
            PN_MBED_WANT_READ | PN_MBED_WANT_WRITE => match io_wait(c, r) {
                0 => {}
                end => return end,
            },
            error => {
                c.tls_error("read", error);
                return c.end(INTERNAL);
            }
        }
    }
}

/// # Safety
/// `data` has `n` bytes, `out` is an int or null.
unsafe fn write_bytes(c: &mut Call, data: *const u8, out: *mut c_int, n: u32) -> u32 {
    // SAFETY: the caller's, here and below.
    let give = |count: c_int| unsafe {
        if !out.is_null() {
            *out = count;
        }
    };
    give(0);
    if !c.handshaken {
        let r = handshake(c);
        if r != 0 {
            return r;
        }
    }
    // Mbed TLS sends the rest of a half-sent record only with its own writer's data: a second writer would lose its bytes and repeat the
    // first's. Its turn is after that record.
    while c.writing {
        let _ = c.unlocked(|| wait(&mut [], Deadline::after(5)));
        if c.conn.dead() {
            return c.end(NO_SOCKET);
        }
    }
    let ssl = c.tls.as_ref().map_or(null_mut(), |tls| tls.ssl);
    loop {
        // SAFETY: the connection's own, under its lock; the game's data.
        let r = unsafe { mbedtls_ssl_write(ssl, data, n as usize) };
        match r {
            0.. => {
                if c.sent == 0 && r > 0 {
                    // SAFETY: what was sent.
                    let data = unsafe { std::slice::from_raw_parts(data, r as usize) };
                    say_first_line(c, "request to", data, true);
                }
                c.sent += r as u64;
                give(r);
                return c.end(RES_OK);
            }
            PN_MBED_WANT_READ | PN_MBED_WANT_WRITE => {
                c.writing = !c.nonblocking;
                let end = io_wait(c, r);
                c.writing = false;
                if end != 0 {
                    return end;
                }
            }
            error => {
                c.tls_error("write", error);
                return c.end(INTERNAL);
            }
        }
    }
}

// ---------- Context ----------

fn context_id(this: usize) -> Option<u64> {
    let table = lock(&TABLE);
    table.contexts.iter().find(|c| c.key == this).map(|c| c.id)
}

extern "C" fn context_create(this: usize, version: c_int, site: usize) -> u32 {
    CALLER.set(site);
    create_context(this, version)
}

fn create_context(this: usize, version: c_int) -> u32 {
    if context_id(this).is_some() {
        return RES_OK;
    }
    let id = next_id();
    let mut table = lock(&TABLE);
    let full = table.contexts.len() == MOST;
    if !full {
        table.contexts.push(Context { key: this, id });
    }
    drop(table);
    if full {
        log(format_args!("[RED] online: ssl: more than {MOST} contexts"));
        return INTERNAL;
    }
    log(format_args!(
        "online: ssl context {id} (version {})",
        Hex((version as u32).into())
    ));
    RES_OK
}

extern "C" fn context_destroy(this: usize, site: usize) -> u32 {
    CALLER.set(site);
    lock(&TABLE).contexts.retain(|c| c.key != this);
    RES_OK
}

/// A context the game uses without a Create seen here is taken as one, as the service would have it.
fn adopt_context(this: usize) -> Option<u64> {
    let id = context_id(this);
    if id.is_some() || this == 0 {
        return id;
    }
    log(format_args!(
        "online: ssl: a context never created here is in use: adopted"
    ));
    create_context(this, -1);
    context_id(this)
}

unsafe extern "C" fn context_get_id(this: usize, out: *mut u64, site: usize) -> u32 {
    CALLER.set(site);
    let id = adopt_context(this);
    // SAFETY: the game's.
    unsafe { give(out, id.unwrap_or(0)) };
    trace!("Context::GetContextId({this:#x}) = {}", id.unwrap_or(0));
    if id.is_some() { RES_OK } else { INTERNAL }
}

/// # Safety
/// `out` is null or the game's.
unsafe fn give<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: the caller's.
        unsafe { *out = value };
    }
}

/// Certificates the game brings: kept by nobody.
///
/// # Safety
/// `id` is null or the game's.
unsafe fn take_pki(this: usize, id: *mut u64, what: &str, n: u32) -> u32 {
    // SAFETY: the caller's.
    if !id.is_null() {
        // SAFETY: as above.
        unsafe { *id = next_id() };
    }
    log(format_args!(
        "online: ssl context {}: {what} ({n} bytes) taken, not used",
        context_id(this).unwrap_or(0)
    ));
    RES_OK
}

unsafe extern "C" fn import_server_pki(
    this: usize,
    id: *mut u64,
    _cert: *const u8,
    n: u32,
    _format: c_int,
) -> u32 {
    // SAFETY: the game's.
    unsafe { take_pki(this, id, "server certificate", n) }
}

unsafe extern "C" fn import_client_pki(
    this: usize,
    id: *mut u64,
    _cert: *const u8,
    _key: *const u8,
    n: u32,
    _key_len: u32,
) -> u32 {
    // SAFETY: the game's.
    unsafe { take_pki(this, id, "client certificate", n) }
}

unsafe extern "C" fn register_internal_pki(this: usize, id: *mut u64, _which: c_int) -> u32 {
    // SAFETY: the game's.
    unsafe { take_pki(this, id, "the system's client certificate", 0) }
}

extern "C" fn remove_pki(_this: usize, _id: u64) -> u32 {
    RES_OK
}

// ---------- Connection ----------

extern "C" fn create(this: usize, context: usize, site: usize) -> u32 {
    CALLER.set(site);
    let id = next_id();
    let context_id = adopt_context(context).unwrap_or(0);
    trace!("Connection::Create({this:#x}, context {context:#x} = {context_id})");
    let mut table = lock(&TABLE);
    if table.connections.iter().flatten().any(|c| c.key == this) {
        log(format_args!(
            "[RED] online: ssl connection object created twice without Destroy"
        ));
    }
    let Some(free) = table.connections.iter_mut().find(|c| c.is_none()) else {
        drop(table);
        log(format_args!(
            "[RED] online: ssl: more than {MOST} connections"
        ));
        return INTERNAL;
    };
    *free = Some(Arc::new(Conn {
        key: this,
        id,
        context: context_id,
        game: AtomicI32::new(-1),
        host: AtomicI32::new(-1),
        dead: AtomicBool::new(false),
        state: Mutex::new(State {
            host: Vec::new(),
            do_not_close: false,
            nonblocking: false,
            handshaken: false,
            failed: false,
            writing: false,
            last: 0,
            verify: 0,
            tls: None,
            trust: Box::into_raw(Box::new(PnTrust {
                redirected: 0,
                host: [0; 256],
                pinned: 0,
            })),
            alpn: Box::into_raw(Box::new(Alpn {
                names: [[0; 64]; 8],
                list: [null(); 9],
            })),
            alpn_asked: false,
            peek: Vec::new(),
            received: 0,
            sent: 0,
            cert: null_mut(),
            cert_room: 0,
            cert_size: 0,
        }),
    }));
    RES_OK
}

extern "C" fn destroy(this: usize, site: usize) -> u32 {
    CALLER.set(site);
    let mut table = lock(&TABLE);
    let mut slots = table.connections.iter_mut();
    let mine = slots.find_map(|c| c.take_if(|c| c.key == this));
    let Some(conn) = mine else {
        return INTERNAL;
    };
    conn.dead.store(true, SeqCst);
    // calls still in it (they came by the table, so no new one can): a waiting one wakes and ends, and the last of them frees it
    let host = conn.host();
    if Arc::strong_count(&conn) > 1 && host >= 0 {
        // SAFETY: the connection's own socket, which it closes at its end.
        unsafe { libc::shutdown(host, libc::SHUT_RDWR) };
    }
    drop(table);
    RES_OK
}

/// The connection of a call, or the call's end.
macro_rules! conn {
    ($this:expr, $at:literal) => {
        match conn_of($this) {
            Some(conn) => conn,
            None => {
                let this: usize = $this;
                trace!("{} on a connection never created here ({this:#x})", $at);
                return NO_SOCKET;
            }
        }
    };
}

extern "C" fn set_socket(this: usize, g: c_int, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_socket");
    let mut c = conn.call();
    let mut host = sockets::host_fd(g);
    if host >= 0 {
        // SAFETY: a new descriptor of our own.
        host = unsafe { libc::fcntl(host, libc::F_DUPFD_CLOEXEC, 0) };
    }
    if host < 0 {
        log(format_args!(
            "online: ssl {}: socket {g} is not one of ours",
            conn.id
        ));
        return c.end(INVALID_SOCKET);
    }
    let before = conn.host.swap(host, SeqCst);
    if before >= 0 {
        // SAFETY: the connection's own.
        unsafe { libc::close(before) };
    }
    conn.game.store(g, SeqCst);
    c.nonblocking = sockets::is_nonblocking(g); // the socket's mode until SetIoMode says otherwise
    if !c.do_not_close {
        sockets::close(g, c"nnsocketClose"); // Horizon's ssl owns the socket now
        conn.game.store(-1, SeqCst);
    }
    trace!("SetSocketDescriptor({}, {g})", conn.id);
    c.end(RES_OK)
}

unsafe extern "C" fn set_host(this: usize, name: *const u8, n: u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_host");
    let mut c = conn.call();
    let n = if name.is_null() {
        0
    } else {
        n.min(255) as usize
    };
    // SAFETY: the game's name: it ends with a 0 or has n bytes.
    let bytes = (0..n).map(|i| unsafe { *name.add(i) });
    c.host = bytes.take_while(|b| *b != 0).collect();
    trace!("SetHostName({}, \"{}\")", conn.id, c.name());
    RES_OK
}

/// SetVerifyOption and SetSessionCacheMode: not taken.
extern "C" fn set_verify(this: usize, _option: c_int) -> u32 {
    let _ = conn!(this, "pn_ssl_Verify");
    RES_OK
}

extern "C" fn set_cache(this: usize, _mode: c_int) -> u32 {
    let _ = conn!(this, "pn_ssl_Cache");
    RES_OK
}

/// The connection's own mode: the socket's `O_NONBLOCK` is shared with the game's descriptor and stays set.
extern "C" fn set_io_mode(this: usize, mode: c_int, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_iomode");
    let mut c = conn.call();
    if conn.host() < 0 {
        return c.end(NO_SOCKET);
    }
    c.nonblocking = mode == NONBLOCKING;
    trace!("SetIoMode({}, {mode})", conn.id);
    RES_OK
}

extern "C" fn set_option(this: usize, option: c_int, on: u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_option");
    let mut c = conn.call();
    let on = on & 1 != 0;
    trace!("SetOption({}, {option}, {})", conn.id, u8::from(on));
    if option == DO_NOT_CLOSE_SOCKET {
        c.do_not_close = on;
    } else {
        log(format_args!(
            "online: ssl {}: option {option} {} (taken, not used)",
            conn.id,
            if on { "on" } else { "off" }
        ));
    }
    RES_OK
}

// The server's certificate: with a buffer from SetServerCertBuffer, the handshake writes the server's own certificate (DER) into it, as
// Horizon's does without GetServerCertChain (no game here asks for the chain: that format, magic "CertChMN", is not written).
// DoHandshake's size and count, and GetServerCertDetail, describe it. The SDK's own GetServerCertDetail cannot: it reads them from its
// Connection object, which the SDK's handshake fills and this one never touches (Animal Crossing: New Horizons' libcurl, error 2219-1035
// before any byte was sent).

extern "C" fn set_cert_buffer(this: usize, buffer: *mut u8, n: u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_certbuf");
    let mut c = conn.call();
    c.cert = buffer;
    c.cert_room = if buffer.is_null() { 0 } else { n };
    c.cert_size = 0;
    trace!("SetServerCertBuffer({}, {n} bytes)", conn.id);
    RES_OK
}

/// # Safety
/// `size` and `count` are null or the game's.
unsafe fn shake_hands(this: usize, size: *mut u32, count: *mut u32) -> u32 {
    let conn = conn!(this, "cn_handshake");
    let mut c = conn.call();
    // SAFETY: the caller's, here and below.
    unsafe {
        give(size, 0);
        give(count, 0);
    }
    let r = handshake(&mut c);
    trace!("DoHandshake({}) = {}", conn.id, Hex(r.into()));
    let ssl = c.tls.as_ref().map_or(null_mut(), |tls| tls.ssl);
    if r != RES_OK {
        return r;
    }
    // SAFETY: the connection's own, and its certificate while the lock is held.
    let cert = unsafe {
        let cert = mbedtls_ssl_get_peer_cert(ssl);
        if cert.is_null() {
            return r;
        }
        std::slice::from_raw_parts(
            *field::<*const u8>(cert, PN_TRUST_CRT_RAW),
            *field::<usize>(cert, PN_TRUST_CRT_RAW_LEN),
        )
    };
    if !c.cert.is_null() && c.cert_size == 0 {
        if cert.len() <= c.cert_room as usize {
            // SAFETY: the game's buffer.
            unsafe { c.cert.copy_from_nonoverlapping(cert.as_ptr(), cert.len()) };
            c.cert_size = cert.len() as u32;
        } else {
            c.say(format_args!(
                "the server certificate ({} bytes) does not fit the game's buffer ({} bytes)",
                cert.len(),
                c.cert_room
            ));
        }
    }
    // SAFETY: as above.
    unsafe {
        give(size, c.cert_size);
        give(count, 1);
    }
    r
}

extern "C" fn do_handshake(this: usize, site: usize) -> u32 {
    CALLER.set(site);
    // SAFETY: nothing is asked for.
    unsafe { shake_hands(this, null_mut(), null_mut()) }
}

unsafe extern "C" fn do_handshake_with_cert(
    this: usize,
    size: *mut u32,
    count: *mut u32,
    site: usize,
) -> u32 {
    CALLER.set(site);
    // SAFETY: the game's.
    unsafe { shake_hands(this, size, count) }
}

/// The form with a buffer of its own, which is not taken.
unsafe extern "C" fn do_handshake_with_buffer(this: usize, size: *mut u32, count: *mut u32) -> u32 {
    // SAFETY: the game's.
    unsafe { shake_hands(this, size, count) }
}

/// `nn::ssl::Connection::ServerCertDetail`: the SDK's GetServerCertDetail writes +0 and +8.
#[repr(C)]
struct CertDetail {
    size: u32,
    pad: u32,
    der: *const u8,
}

unsafe extern "C" fn cert_detail(
    this: usize,
    out: *mut CertDetail,
    buffer: *const u8,
    index: u32,
    site: usize,
) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_certdetail");
    let c = conn.call();
    trace!(
        "GetServerCertDetail({}, index {index}) = {} bytes",
        conn.id, c.cert_size
    );
    if out.is_null() || index != 0 || c.cert_size == 0 {
        return INTERNAL;
    }
    // SAFETY: the game's.
    unsafe {
        (*out).size = c.cert_size;
        (*out).der = if buffer.is_null() { c.cert } else { buffer };
    }
    RES_OK
}

/// The game's protocols in TLS's wire form (each a length byte and the name), offered as they are.
unsafe extern "C" fn set_alpn(this: usize, wire: *const u8, n: u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_set_alpn");
    let mut c = conn.call();
    let mut rest: &[u8] = if wire.is_null() {
        &[]
    } else {
        // SAFETY: the game's list.
        unsafe { std::slice::from_raw_parts(wire, n as usize) }
    };
    // SAFETY: the connection's own, under its lock.
    let alpn = unsafe { &mut *c.alpn };
    let mut count = 0;
    let mut names = Vec::new();
    while count < alpn.names.len()
        && let [len, after @ ..] = rest
        && let len @ 1..64 = usize::from(*len)
        && let Some((name, after)) = after.split_at_checked(len)
    {
        let to = &mut alpn.names[count];
        to[..len].copy_from_slice(name);
        to[len] = 0;
        alpn.list[count] = to.as_ptr().cast();
        if count > 0 {
            names.extend(b", ");
        }
        names.extend(name);
        count += 1;
        rest = after;
    }
    alpn.list[count] = null();
    c.alpn_asked = count > 0;
    names.truncate(159);
    log(format_args!(
        "online: ssl {}: ALPN offers {}",
        conn.id,
        if count > 0 {
            String::from_utf8_lossy(&names)
        } else {
            "nothing".into()
        }
    ));
    RES_OK
}

/// The state: 0 none offered, 1 agreed, 2 the server took none of them.
unsafe extern "C" fn get_alpn(
    this: usize,
    state: *mut u32,
    out: *mut u8,
    len: *mut u32,
    room: u32,
    site: usize,
) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_get_alpn");
    let c = conn.call();
    let ssl = c.tls.as_ref().filter(|_| c.handshaken).map(|tls| tls.ssl);
    // SAFETY: the connection's own, under its lock; the game's room.
    unsafe {
        let name = ssl
            .map(|ssl| mbedtls_ssl_get_alpn_protocol(ssl))
            .filter(|name| !name.is_null())
            .map(|name| CStr::from_ptr(name));
        let mut n = 0;
        if let Some(name) = name
            && !out.is_null()
        {
            n = name.count_bytes().min(room as usize);
            out.copy_from_nonoverlapping(name.as_ptr().cast(), n);
        }
        let agreed = match name {
            Some(_) => 1,
            None if c.alpn_asked => 2,
            None => 0,
        };
        give(state, agreed);
        give(len, n as u32);
        trace!(
            "GetNextAlpnProto({}) = {}",
            conn.id,
            name.unwrap_or(c"(none)").to_string_lossy()
        );
    }
    RES_OK
}

unsafe extern "C" fn poll(
    this: usize,
    out: *mut u32,
    want: *const u32,
    ms: u32,
    site: usize,
) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_poll");
    let mut c = conn.call();
    // SAFETY: the game's, here and below.
    let want = unsafe { want.as_ref() }.copied().unwrap_or(READ);
    // SAFETY: as above.
    unsafe { give(out, 0) };
    if conn.host() < 0 {
        return c.end(NO_SOCKET);
    }
    let on = |event: u32, bits: i16| if want & event != 0 { bits } else { 0 };
    let mut got = if want & READ != 0 && c.pending() != 0 {
        READ
    } else {
        0
    };
    let mut p = [pollfd {
        fd: conn.host(),
        events: on(READ, POLLIN) | on(WRITE, POLLOUT),
        revents: 0,
    }];
    let ms = match ms {
        _ if got != 0 => 0,
        u32::MAX => -1,
        ms => ms.into(),
    };
    // the wait lets the lock go: a Write on another thread (the request this Poll waits to be answered) goes on
    let ready = c.unlocked(|| wait(&mut p, Deadline::after(ms)));
    if conn.dead() {
        return c.end(NO_SOCKET); // destroyed while it waited
    }
    if matches!(ready, Ok(1..)) {
        let came = |bits: i16| p[0].revents & bits != 0;
        if want & READ != 0 && came(POLLIN | POLLHUP) {
            got |= READ;
        }
        if want & WRITE != 0 && came(POLLOUT) {
            got |= WRITE;
        }
        if came(POLLERR | POLLNVAL) {
            got |= EXCEPT;
        }
    }
    // SAFETY: as above.
    unsafe { give(out, got) };
    RES_OK
}

unsafe extern "C" fn pending(this: usize, out: *mut c_int, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_pending");
    // SAFETY: the game's.
    unsafe { give(out, conn.call().pending()) };
    RES_OK
}

unsafe extern "C" fn last_error(this: usize, out: *mut u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_last");
    // SAFETY: the game's.
    unsafe { give(out, conn.call().last) };
    RES_OK
}

unsafe extern "C" fn verify_error(this: usize, out: *mut u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_verify_err");
    // SAFETY: the game's.
    unsafe { give(out, conn.call().verify) };
    RES_OK
}

unsafe extern "C" fn connection_id(this: usize, out: *mut u64, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_id");
    // SAFETY: the game's.
    unsafe { give(out, conn.id) };
    RES_OK
}

unsafe extern "C" fn connection_context(this: usize, out: *mut u64, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_id");
    // SAFETY: the game's.
    unsafe { give(out, conn.context) };
    RES_OK
}

/// A count for the trace, -1 for a game that does not ask for it.
///
/// # Safety
/// `out` is null or the game's.
unsafe fn count(out: *const c_int) -> c_int {
    // SAFETY: the caller's.
    unsafe { out.as_ref() }.copied().unwrap_or(-1)
}

unsafe extern "C" fn read(this: usize, to: *mut u8, out: *mut c_int, n: u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_read");
    // SAFETY: the game's room, here and below.
    let r = unsafe { read_bytes::<false>(&mut conn.call(), to, out, n) };
    trace!(
        "Read({}, {n}) = {}, {} bytes",
        conn.id,
        Hex(r.into()),
        // SAFETY: as above.
        unsafe { count(out) }
    );
    r
}

unsafe extern "C" fn peek(this: usize, to: *mut u8, out: *mut c_int, n: u32, site: usize) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_peek");
    // SAFETY: the game's room.
    unsafe { read_bytes::<true>(&mut conn.call(), to, out, n) }
}

unsafe extern "C" fn write(
    this: usize,
    data: *const u8,
    out: *mut c_int,
    n: u32,
    site: usize,
) -> u32 {
    CALLER.set(site);
    let conn = conn!(this, "cn_write");
    // SAFETY: the game's data, here and below.
    let r = unsafe { write_bytes(&mut conn.call(), data, out, n) };
    trace!(
        "Write({}, {n}) = {}, {} bytes",
        conn.id,
        Hex(r.into()),
        // SAFETY: as above.
        unsafe { count(out) }
    );
    r
}

// The older SDK's forms: the count, or -1, is the return value

unsafe extern "C" fn read_count(this: usize, to: *mut u8, n: u32) -> c_int {
    let mut got = 0;
    // SAFETY: the game's room.
    match unsafe { read(this, to, &mut got, n, CALLER.get()) } {
        RES_OK => got,
        _ => -1,
    }
}

unsafe extern "C" fn write_count(this: usize, data: *const u8, n: u32) -> c_int {
    let mut sent = 0;
    // SAFETY: the game's data.
    match unsafe { write(this, data, &mut sent, n, CALLER.get()) } {
        RES_OK => sent,
        _ => -1,
    }
}

extern "C" fn pending_count(this: usize) -> c_int {
    let mut waiting = 0;
    // SAFETY: a count of our own.
    match unsafe { pending(this, &mut waiting, CALLER.get()) } {
        RES_OK => waiting,
        _ => -1,
    }
}

// All on the big stack: Mbed TLS needs it.
on_big_stack! {
    context_create "x2";
    context_destroy "x1";
    context_get_id "x2";
    import_server_pki;
    import_client_pki;
    register_internal_pki;
    remove_pki;
    create "x2";
    destroy "x1";
    set_socket "x2";
    set_host "x3";
    set_verify;
    set_cache;
    set_io_mode "x2";
    set_option "x3";
    do_handshake "x1";
    do_handshake_with_cert "x3";
    do_handshake_with_buffer;
    set_cert_buffer "x3";
    cert_detail "x4";
    set_alpn "x3";
    get_alpn "x5";
    read "x4";
    write "x4";
    peek "x4";
    pending "x2";
    poll "x4";
    verify_error "x2";
    connection_id "x2";
    connection_context "x2";
    last_error "x2";
    read_count;
    write_count;
    pending_count;
}

const WHY: &CStr = c"online (engine/peanuts/net): nn::ssl on Mbed TLS";

online_hooks! { pn_ssl_force:
    c"_ZN2nn3ssl7Context6CreateENS1_10SslVersionE" => stub context_create, WHY;
    c"nnsslContextCreate" => stub context_create, WHY;
    c"_ZN2nn3ssl7Context7DestroyEv" => stub context_destroy, WHY;
    c"nnsslContextDestroy" => stub context_destroy, WHY;
    c"_ZN2nn3ssl7Context12GetContextIdEPm" => stub context_get_id, WHY;
    c"nnsslContextGetContextId" => stub context_get_id, WHY;
    c"_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE" => stub import_server_pki, WHY;
    c"_ZN2nn3ssl7Context15ImportClientPkiEPmPKcS4_jj" => stub import_client_pki, WHY;
    c"_ZN2nn3ssl7Context19RegisterInternalPkiEPmNS1_11InternalPkiE" => stub register_internal_pki, WHY;
    c"_ZN2nn3ssl7Context9RemovePkiEm" => stub remove_pki, WHY;

    c"_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE" => stub create, WHY;
    c"nnsslConnectionCreate" => stub create, WHY;
    c"_ZN2nn3ssl10Connection7DestroyEv" => stub destroy, WHY;
    c"nnsslConnectionDestroy" => stub destroy, WHY;
    c"_ZN2nn3ssl10Connection19SetSocketDescriptorEi" => stub set_socket, WHY;
    c"nnsslConnectionSetSocketDescriptor" => stub set_socket, WHY;
    c"_ZN2nn3ssl10Connection11SetHostNameEPKcj" => stub set_host, WHY;
    c"nnsslConnectionSetHostName" => stub set_host, WHY;
    c"_ZN2nn3ssl10Connection15SetVerifyOptionENS1_12VerifyOptionE" => stub set_verify, WHY;
    c"nnsslConnectionSetVerifyOption" => stub set_verify, WHY;
    c"_ZN2nn3ssl10Connection9SetIoModeENS1_6IoModeE" => stub set_io_mode, WHY;
    c"nnsslConnectionSetIoMode" => stub set_io_mode, WHY;
    c"_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE" => stub set_cache, WHY;
    c"nnsslConnectionSetSessionCacheMode" => stub set_cache, WHY;
    c"_ZN2nn3ssl10Connection9SetOptionENS1_10OptionTypeEb" => stub set_option, WHY;
    c"nnsslConnectionSetOption" => stub set_option, WHY;
    c"_ZN2nn3ssl10Connection11DoHandshakeEv" => stub do_handshake, WHY;
    c"nnsslConnectionDoHandshake" => stub do_handshake, WHY;
    c"_ZN2nn3ssl10Connection11DoHandshakeEPjS2_" => stub do_handshake_with_cert, WHY;
    c"nnsslConnectionDoHandshakeWithCertBuffer" => stub do_handshake_with_cert, WHY;
    c"_ZN2nn3ssl10Connection11DoHandshakeEPjS2_Pcj" => stub do_handshake_with_buffer, WHY;
    c"_ZN2nn3ssl10Connection19SetServerCertBufferEPcj" => stub set_cert_buffer, WHY;
    c"nnsslConnectionSetServerCertBuffer" => stub set_cert_buffer, WHY;
    c"_ZNK2nn3ssl10Connection19GetServerCertDetailEPNS1_16ServerCertDetailEPKcj" => stub cert_detail, WHY;
    c"nnsslConnectionGetServerCertDetail" => stub cert_detail, WHY;
    c"_ZN2nn3ssl10Connection16SetNextAlpnProtoEPKhj" => stub set_alpn, WHY;
    c"nnsslConnectionSetNextAlpnProto" => stub set_alpn, WHY;
    c"_ZN2nn3ssl10Connection16GetNextAlpnProtoEPNS1_14AlpnProtoStateEPhPjj" => stub get_alpn, WHY;
    c"nnsslConnectionGetNextAlpnProto" => stub get_alpn, WHY;
    c"_ZN2nn3ssl10Connection4ReadEPcPij" => stub read, WHY;
    c"nnsslConnectionRead" => stub read, WHY;
    c"_ZN2nn3ssl10Connection5WriteEPKcPij" => stub write, WHY;
    c"nnsslConnectionWrite" => stub write, WHY;
    c"_ZN2nn3ssl10Connection4PeekEPcPij" => stub peek, WHY;
    c"nnsslConnectionPeek" => stub peek, WHY;
    c"_ZN2nn3ssl10Connection7PendingEPi" => stub pending, WHY;
    c"nnsslConnectionPending" => stub pending, WHY;
    c"_ZN2nn3ssl10Connection4PollEPNS1_9PollEventES3_j" => stub poll, WHY;
    c"nnsslConnectionPoll" => stub poll, WHY;
    c"_ZN2nn3ssl10Connection18GetVerifyCertErrorEPNS_6ResultE" => stub verify_error, WHY;
    c"nnsslConnectionGetVerifyCertError" => stub verify_error, WHY;
    c"_ZN2nn3ssl10Connection15GetConnectionIdEPm" => stub connection_id, WHY;
    c"nnsslConnectionGetConnectionId" => stub connection_id, WHY;
    c"_ZN2nn3ssl10Connection12GetContextIdEPm" => stub connection_context, WHY;
    c"nnsslConnectionGetContextId" => stub connection_context, WHY;
    c"_ZN2nn3ssl10Connection12GetLastErrorEPNS_6ResultE" => stub last_error, WHY;
    c"_ZN2nn3ssl10Connection4ReadEPcj" => stub read_count, WHY;
    c"_ZN2nn3ssl10Connection5WriteEPKcj" => stub write_count, WHY;
    c"_ZN2nn3ssl10Connection7PendingEv" => stub pending_count, WHY;
}

/// The states a test server cannot bring about (`engine/host/tests/t_pn_ssl_destroy.c`): each is set by hand, under the connection's lock.
#[cfg(feature = "c-host")]
mod for_tests {
    use super::*;

    /// A handshake that finished, or none.
    #[unsafe(no_mangle)]
    extern "C" fn pn_test_ssl_handshaken(this: usize, on: bool) {
        let conn = conn_of(this).expect("a connection of the test's");
        conn.call().handshaken = on;
        OPEN.fetch_add(if on { 1 } else { -1 }, SeqCst);
    }

    /// A Write that waits with its record half sent.
    #[unsafe(no_mangle)]
    extern "C" fn pn_test_ssl_writing(this: usize) {
        let conn = conn_of(this).expect("a connection of the test's");
        conn.call().writing = true;
    }
}
