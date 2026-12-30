// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Names: the DNS redirect to the provider's servers, `nn::socket`'s resolver, and nsd's server names.

use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::io::Write as _;
use std::mem::{offset_of, zeroed};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use libc::{addrinfo, hostent, sockaddr_in};
use rt_config::env_store::online_env;
use rt_config::log::log;

use super::sockets::set_error;
use super::{Deadline, RES_FAIL, RES_OK, first_times, lock, wait_fd};
use crate::online::net::*;

// ---------- the DNS redirect ----------

struct Redirect {
    server: CString,
    /// The answer of the NAT check's second responder.
    nat: CString,
    suffixes: &'static [u8],
    exact: &'static [u8],
}

fn redirect() -> &'static Redirect {
    static REDIRECT: OnceLock<Redirect> = OnceLock::new();
    REDIRECT.get_or_init(|| {
        let env = online_env();
        let text = |v: Option<&'static CStr>| v.map_or(&b""[..], CStr::to_bytes);
        let legacy = text(env.provider).eq_ignore_ascii_case(b"nextendo")
            || text(env.legacy).first() == Some(&b'1')
            || (text(env.provider).is_empty() && !text(env.legacy_pid).is_empty());
        let address = |set: Option<&'static CStr>, old: &'static str| {
            let set = text(set);
            let address = match set {
                b"" if legacy => old.as_bytes(),
                _ => &set[..set.len().min(127)],
            };
            CString::new(address).unwrap_or_default()
        };
        let r = Redirect {
            server: address(env.server, "51.178.29.194"),
            nat: address(env.nat, "164.132.111.120"),
            suffixes: text(env.redirect_suffixes),
            exact: text(env.redirect_exact),
        };
        if r.server.is_empty() {
            log(format_args!("online: no redirect server configured"));
        } else {
            let nat = if r.nat.is_empty() { &r.server } else { &r.nat };
            log(format_args!(
                "online: redirect server={} nat={}",
                r.server.to_string_lossy(),
                nat.to_string_lossy()
            ));
        }
        r
    })
}

/// An address as the log shows it: the configured servers' in full, others as "203.*.*.*" (Play together's contract 8).
pub(super) fn log_ip(ip: u32) -> String {
    let r = redirect();
    let (text, n) = format_log_ip(ip, r.server.to_bytes(), r.nat.to_bytes());
    String::from_utf8_lossy(&text[..n]).into_owned()
}

/// Where a name is looked up instead, `None` for itself.
fn redirect_of(host: &CStr) -> Option<&'static CStr> {
    let r = redirect();
    let (server, nat) = (r.server.to_bytes(), r.nat.to_bytes());
    match classify_redirect(host.to_bytes(), server, nat, r.suffixes, r.exact) {
        PnOnetRedirect::None => None,
        PnOnetRedirect::Server => Some(&r.server),
        PnOnetRedirect::Nat => Some(&r.nat),
    }
}

static REDIRECTED: Mutex<PnOnetRedirectCache> = Mutex::new(PnOnetRedirectCache::EMPTY);

/// The name a redirected address stands in for, for ssl's server name; `None` when the address was never redirected.
pub(super) fn redirected_host(ip: u32) -> Option<Vec<u8>> {
    lock(&REDIRECTED).lookup(ip).map(<[u8]>::to_vec)
}

// ---------- the resolver ----------

/// Android's answer, freed at its end.
struct Answers(*mut addrinfo);
// SAFETY: a list nobody else has.
unsafe impl Send for Answers {}

impl Answers {
    fn iter(&self) -> impl Iterator<Item = &addrinfo> {
        // SAFETY: the list lives as long as self.
        std::iter::successors(unsafe { self.0.as_ref() }, |a| unsafe {
            a.ai_next.as_ref()
        })
    }
}

impl Drop for Answers {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: getaddrinfo made it.
            unsafe { libc::freeaddrinfo(self.0) };
        }
    }
}

struct Hints {
    flags: c_int,
    socktype: c_int,
    protocol: c_int,
}

/// Android's `getaddrinfo`, for IPv4 addresses. It can take seconds (a DNS server that does not answer), so it runs on a thread of
/// its own, and the game's thread waits for it in slices. An error is Android's `EAI_*`, whose numbers are BSD's.
fn look_up(node: Option<&CStr>, service: Option<&CStr>, hints: Hints) -> Result<Answers, c_int> {
    let too_long = |s: Option<&CStr>, room| s.is_some_and(|s| s.count_bytes() >= room);
    if too_long(node, 256) || too_long(service, 64) {
        return Err(libc::EAI_FAIL);
    }
    // SAFETY: it takes numbers.
    let done = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
    if done < 0 {
        return Err(libc::EAI_SYSTEM);
    }
    // SAFETY: a descriptor of our own; the helper is joined before it closes.
    let done = unsafe { File::from_raw_fd(done) };
    let fd = done.as_raw_fd();
    let (node, service) = (node.map(CStr::to_owned), service.map(CStr::to_owned));
    let ask = move || {
        let text = |s: &Option<CString>| s.as_ref().map_or(null(), |s| s.as_ptr());
        let mut answers = Answers(null_mut());
        // SAFETY: C strings or null, a structure of numbers and null pointers, and room for the list.
        let result = unsafe {
            let mut wanted: addrinfo = zeroed();
            wanted.ai_family = libc::AF_INET;
            wanted.ai_flags = hints.flags;
            wanted.ai_socktype = hints.socktype;
            wanted.ai_protocol = hints.protocol;
            libc::getaddrinfo(text(&node), text(&service), &wanted, &mut answers.0)
        };
        if (&done).write(&1u64.to_ne_bytes()).is_err() {
            log(format_args!(
                "[RED] online: resolve: the helper could not say it is done"
            ));
        }
        (result, answers, done)
    };
    let Ok(helper) = std::thread::Builder::new().spawn(ask) else {
        return Err(libc::EAI_SYSTEM);
    };
    // the helper always writes once it is done
    while !matches!(wait_fd(fd, libc::POLLIN, Deadline::after(-1)), Ok(1..)) {}
    match helper.join() {
        Ok((0, answers, _)) => Ok(answers),
        Ok((error, ..)) => Err(error),
        Err(_) => Err(libc::EAI_FAIL),
    }
}

/// One answer to the game, in one block with its address and name behind it.
///
/// The SDK has two forms. The C library's `struct addrinfo` (`GetAddrInfo(..., addrinfo const*, addrinfo**)`, `nnsocketGetAddrInfo`)
/// has BSD's order, which is Android's: the name at +0x18, the address at +0x20. `nn::socket::AddrInfo` (the typed overloads) has
/// them the other way round, and its family is one byte: Animal Crossing: New Horizons 3.0.3 writes the hint's family with `strb` at
/// +4 and reads a result's address from +0x18 (main+0x1270f0, Pia's NAT check). With BSD's order there it took the canonical name for
/// the address (the NAT check sent to 49.45.37.46, "1-%." of "nncs1-%.n.n.srv.nintendo.net", and failed with 2618-0201). The address
/// is the guest's either way.
#[repr(C)]
pub(super) struct AddrInfo {
    flags: c_int,
    family: c_int,
    socktype: c_int,
    protocol: c_int,
    address_len: u32,
    /// The name and the address, for the typed form the address and the name.
    parts: [*mut c_void; 2],
    next: *mut AddrInfo,
}
const _: () = assert!(offset_of!(AddrInfo, parts) == 0x18 && offset_of!(AddrInfo, next) == 0x28);

#[repr(C)]
struct Answer {
    info: AddrInfo,
    address: PnOnetGuestSockAddrIn,
    // the name follows, with its end
}

/// The game's list of what Android answered, null when none of it is an IPv4 address.
fn to_game(answers: &Answers, redirected: Option<&CStr>, typed: bool) -> *mut AddrInfo {
    let mut head = null_mut();
    let mut tail = &raw mut head;
    for a in answers.iter().filter(|a| a.ai_family == libc::AF_INET) {
        // SAFETY: an IPv4 answer has a sockaddr_in and a C string or none; the block has room for the entry and the name.
        unsafe {
            let from = &*a.ai_addr.cast::<sockaddr_in>();
            let name = redirected
                .or_else(|| (!a.ai_canonname.is_null()).then(|| CStr::from_ptr(a.ai_canonname)))
                .map_or(&b""[..], CStr::to_bytes_with_nul);
            let block = libc::calloc(1, size_of::<Answer>() + name.len()).cast::<Answer>();
            if block.is_null() {
                break;
            }
            let address = &raw mut (*block).address;
            let mut parts = [null_mut(), address.cast()];
            if !name.is_empty() {
                let to = block.add(1).cast::<u8>();
                to.copy_from_nonoverlapping(name.as_ptr(), name.len());
                parts[0] = to.cast();
            }
            if typed {
                parts.reverse();
            }
            block.write(Answer {
                info: AddrInfo {
                    flags: a.ai_flags,
                    family: PN_ONET_AF_INET.into(),
                    socktype: a.ai_socktype,
                    protocol: a.ai_protocol,
                    address_len: size_of::<PnOnetGuestSockAddrIn>() as u32,
                    parts,
                    next: null_mut(),
                },
                address: PnOnetGuestSockAddrIn {
                    len: size_of::<PnOnetGuestSockAddrIn>() as u8,
                    family: PN_ONET_AF_INET,
                    port: from.sin_port,
                    addr: from.sin_addr.s_addr,
                    zero: [0; 8],
                },
            });
            if let Some(name) = redirected {
                // every redirected host shares one address, so the last name looked up wins
                lock(&REDIRECTED).remember(from.sin_addr.s_addr, name.to_bytes());
            }
            *tail = block.cast();
            tail = &raw mut (*block).info.next;
        }
    }
    head
}

/// # Safety
/// Each is a C string or null.
unsafe fn text<'a>(s: *const c_char) -> Option<&'a CStr> {
    // SAFETY: the caller's.
    (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) })
}

/// # Safety
/// `node` and `service` are C strings or null, `hints` one of the two forms or null, `out` room for a pointer or null.
unsafe fn resolve<const TYPED: bool>(
    node: *const c_char,
    service: *const c_char,
    hints: *const c_void,
    out: *mut *mut AddrInfo,
) -> c_int {
    // SAFETY: the caller's, here and below.
    let (node, service) = unsafe { (text(node), text(service)) };
    let mut wanted = Hints {
        flags: 0,
        socktype: 0,
        protocol: 0,
    };
    if !out.is_null() {
        // SAFETY: as above.
        unsafe { *out = null_mut() };
    }
    if !hints.is_null() {
        let [flags, family, socktype, protocol] =
            // SAFETY: as above.
            unsafe { hints.cast::<[c_int; 4]>().read_unaligned() };
        let family = if TYPED { family & 0xff } else { family };
        if family != 0 && family != PN_ONET_AF_INET.into() {
            return libc::EAI_FAMILY;
        }
        const KNOWN: c_int =
            libc::AI_PASSIVE | libc::AI_CANONNAME | libc::AI_NUMERICHOST | libc::AI_NUMERICSERV;
        wanted = Hints {
            flags: flags & KNOWN,
            socktype,
            protocol,
        };
    }
    let shown = node.map_or("(none)".into(), CStr::to_string_lossy);
    let redirected = node.and_then(redirect_of);
    let answers = match look_up(redirected.or(node), service, wanted) {
        Ok(answers) => answers,
        Err(error) => {
            // SAFETY: a literal of the C library's.
            let why = unsafe { CStr::from_ptr(libc::gai_strerror(error)) }.to_string_lossy();
            log(format_args!("online: resolve {shown}: {why}"));
            return error;
        }
    };
    let list = to_game(&answers, node.filter(|_| redirected.is_some()), TYPED);
    drop(answers);
    if list.is_null() {
        return libc::EAI_NONAME;
    }
    // SAFETY: the list's first entry.
    let first = unsafe { (*list.cast::<Answer>()).address.addr };
    log(format_args!(
        "online: resolve {shown} -> {}{}",
        log_ip(first),
        if redirected.is_some() {
            " (online redirect)"
        } else {
            ""
        }
    ));
    // SAFETY: as above.
    unsafe {
        if out.is_null() {
            free_addr_info(list);
        } else {
            *out = list;
        }
    }
    0
}

/// The C library's form.
pub(super) unsafe extern "C" fn get_addr_info(
    node: *const c_char,
    service: *const c_char,
    hints: *const c_void,
    out: *mut *mut AddrInfo,
) -> c_int {
    // SAFETY: the game's.
    unsafe { resolve::<false>(node, service, hints, out) }
}

/// `nn::socket::AddrInfo`.
pub(super) unsafe extern "C" fn get_addr_info_typed(
    node: *const c_char,
    service: *const c_char,
    hints: *const c_void,
    out: *mut *mut AddrInfo,
) -> c_int {
    // SAFETY: the game's.
    unsafe { resolve::<true>(node, service, hints, out) }
}

/// Frees a list of [`to_game`]'s.
pub(super) unsafe extern "C" fn free_addr_info(mut list: *mut AddrInfo) {
    while !list.is_null() {
        // SAFETY: an entry is a block of its own.
        unsafe {
            let next = (*list).next;
            libc::free(list.cast());
            list = next;
        }
    }
}

pub(super) extern "C" fn error_name(error: c_int) -> *const c_char {
    // SAFETY: it takes a number.
    unsafe { libc::gai_strerror(error) }
}

/// The answer of [`get_host_by_name`], the thread's until its next call.
struct Host {
    entry: hostent,
    name: [u8; 256],
    aliases: [*mut c_char; 1],
    addresses: [u32; 8],
    list: [*mut c_char; 9],
}

/// `nnsocketGetHostByNameWithOptions`. The options are not looked at: the redirect is the host's own.
pub(super) unsafe extern "C" fn get_host_by_name(
    name: *const c_char,
    _options: *const c_void,
    _count: u64,
) -> *mut c_void {
    thread_local! {
        // SAFETY: numbers and null pointers.
        static HOST: UnsafeCell<Host> = const { UnsafeCell::new(unsafe { zeroed() }) };
    }
    let mut list = null_mut();
    // SAFETY: the game's name, and room for the list.
    if unsafe { resolve::<false>(name, null(), null(), &mut list) } != 0 {
        set_error(libc::ENETDOWN, "GetHostByName");
        return null_mut();
    }
    let host = HOST.with(UnsafeCell::get);
    // SAFETY: this thread's own answer, which only this function writes; the list's entries.
    unsafe {
        host.write(zeroed());
        let host = &mut *host;
        let text = text(name).map_or(&b""[..], CStr::to_bytes);
        let n = text.len().min(host.name.len() - 1);
        host.name[..n].copy_from_slice(&text[..n]);
        let mut count = 0;
        let mut at = list;
        while !at.is_null() && count < host.addresses.len() {
            let address = (*at.cast::<Answer>()).address.addr;
            if !host.addresses[..count].contains(&address) {
                host.addresses[count] = address;
                host.list[count] = (&raw mut host.addresses[count]).cast();
                count += 1;
            }
            at = (*at).next;
        }
        free_addr_info(list);
        host.entry.h_name = host.name.as_mut_ptr().cast();
        host.entry.h_aliases = host.aliases.as_mut_ptr();
        host.entry.h_addrtype = libc::AF_INET;
        host.entry.h_length = 4;
        host.entry.h_addr_list = host.list.as_mut_ptr();
        (&raw mut host.entry).cast()
    }
}

// ---------- nsd: server names ----------

/// `nn::nsd::Resolve`: Horizon puts the environment ("lp1" on retail) in for '%' and sends the account front-ends to the BAAS host behind
/// them (citron-nextendo's mapping). A name is `Fqdn`, char[0x100].
pub(super) unsafe extern "C" fn resolve_server(out: *mut c_char, name: *const c_char) -> u32 {
    const FQDN: usize = 0x100;
    if out.is_null() || name.is_null() {
        return RES_FAIL;
    }
    // SAFETY: the game's name, which ends within its size.
    let name: Vec<u8> = (0..FQDN)
        .map(|i| unsafe { name.add(i).cast::<u8>().read() })
        .take_while(|c| *c != 0)
        .collect();
    let mapped: &[u8] = match name.as_slice() {
        b"api.accounts.nintendo.com" | b"accounts.nintendo.com" => {
            b"e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com"
        }
        b"e97b8a9d672e4ce4845ec6947cd66ef6-sb-api.accounts.nintendo.com"
        | b"e97b8a9d672e4ce4845ec6947cd66ef6-sb.accounts.nintendo.com" => {
            b"e97b8a9d672e4ce4845ec6947cd66ef6-sb.baas.nintendo.com"
        }
        _ => &[],
    };
    let mut to = mapped.to_vec();
    if to.is_empty() {
        for c in &name {
            if to.len() >= FQDN - 4 {
                break;
            }
            match c {
                b'%' => to.extend(b"lp1"),
                c => to.push(*c),
            }
        }
    }
    if first_times!(32) {
        log(format_args!(
            "online: nsd {} -> {}",
            String::from_utf8_lossy(&name),
            String::from_utf8_lossy(&to)
        ));
    }
    to.push(0);
    // SAFETY: the game's Fqdn, longer than the name.
    unsafe {
        out.cast::<u8>()
            .copy_from_nonoverlapping(to.as_ptr(), to.len())
    };
    RES_OK
}
