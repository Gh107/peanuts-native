// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The vendored Mbed TLS (`third_party/mbedtls`) as [`super::ssl`] calls it, the random numbers and the signing key.
//!
//! Mbed TLS has no functions that allocate its structures, so they lie in rooms of this file's, whose sizes the compiler checks
//! ([`crate::online::mbed_layout`]).

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::time::Instant;

use rt_config::log::log;

use crate::online::mbed_layout::*;
use crate::online::trust::tls::Crt;

/// Zeroed memory for one of Mbed TLS's structures, which it initializes itself.
#[repr(C, align(16))]
pub(super) struct Room<const N: usize>([u8; N]);
const _: () = assert!(align_of::<Room<16>>() == PN_MBED_ALIGN);

pub(super) type Ssl = Room<PN_MBED_SSL_ROOM>;
pub(super) type Config = Room<PN_MBED_CONFIG_ROOM>;

impl<const N: usize> Room<N> {
    /// A room of its own, until [`Room::free`].
    pub(super) fn new() -> *mut Self {
        Box::into_raw(Box::new(Self([0; N])))
    }

    /// # Safety
    /// [`Room::new`] gave it, and nothing uses it any more.
    pub(super) unsafe fn free(room: *mut Self) {
        // SAFETY: the caller's.
        drop(unsafe { Box::from_raw(room) });
    }
}

type Random = unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> c_int;
type SendFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> c_int;
type ReceiveFn = unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> c_int;

unsafe extern "C" {
    fn mbedtls_entropy_init(entropy: *mut c_void);
    fn mbedtls_entropy_func(entropy: *mut c_void, out: *mut u8, n: usize) -> c_int;
    fn mbedtls_ctr_drbg_init(drbg: *mut c_void);
    fn mbedtls_ctr_drbg_seed(
        drbg: *mut c_void,
        entropy: Random,
        user: *mut c_void,
        custom: *const u8,
        len: usize,
    ) -> c_int;
    fn mbedtls_ctr_drbg_random(drbg: *mut c_void, out: *mut u8, n: usize) -> c_int;
    safe fn psa_crypto_init() -> i32;

    fn mbedtls_pk_init(pk: *mut c_void);
    safe fn mbedtls_pk_info_from_type(kind: c_int) -> *const c_void;
    fn mbedtls_pk_setup(pk: *mut c_void, info: *const c_void) -> c_int;
    fn mbedtls_pk_sign(
        pk: *mut c_void,
        digest: c_int,
        hash: *const u8,
        hash_len: usize,
        signature: *mut u8,
        room: usize,
        len: *mut usize,
        random: Random,
        user: *mut c_void,
    ) -> c_int;
    fn mbedtls_rsa_gen_key(
        rsa: *mut c_void,
        random: Random,
        user: *mut c_void,
        bits: c_uint,
        exponent: c_int,
    ) -> c_int;

    pub(super) fn mbedtls_ssl_config_init(config: *mut Config);
    pub(super) fn mbedtls_ssl_config_free(config: *mut Config);
    pub(super) fn mbedtls_ssl_config_defaults(
        config: *mut Config,
        endpoint: c_int,
        transport: c_int,
        preset: c_int,
    ) -> c_int;
    pub(super) fn mbedtls_ssl_conf_rng(config: *mut Config, random: Random, user: *mut c_void);
    /// Keeps the list, which ends with a null.
    pub(super) fn mbedtls_ssl_conf_alpn_protocols(
        config: *mut Config,
        names: *const *const c_char,
    ) -> c_int;
    pub(super) fn mbedtls_ssl_init(ssl: *mut Ssl);
    pub(super) fn mbedtls_ssl_free(ssl: *mut Ssl);
    /// Keeps the configuration.
    pub(super) fn mbedtls_ssl_setup(ssl: *mut Ssl, config: *const Config) -> c_int;
    pub(super) fn mbedtls_ssl_set_hostname(ssl: *mut Ssl, name: *const c_char) -> c_int;
    pub(super) fn mbedtls_ssl_set_bio(
        ssl: *mut Ssl,
        user: *mut c_void,
        send: SendFn,
        receive: ReceiveFn,
        receive_timeout: *const c_void,
    );
    pub(super) fn mbedtls_ssl_handshake(ssl: *mut Ssl) -> c_int;
    pub(super) fn mbedtls_ssl_read(ssl: *mut Ssl, to: *mut u8, n: usize) -> c_int;
    pub(super) fn mbedtls_ssl_write(ssl: *mut Ssl, data: *const u8, n: usize) -> c_int;
    pub(super) fn mbedtls_ssl_close_notify(ssl: *mut Ssl) -> c_int;
    pub(super) fn mbedtls_ssl_get_bytes_avail(ssl: *const Ssl) -> usize;
    pub(super) fn mbedtls_ssl_get_verify_result(ssl: *const Ssl) -> u32;
    pub(super) fn mbedtls_ssl_get_peer_cert(ssl: *const Ssl) -> *const Crt;
    pub(super) fn mbedtls_ssl_get_version(ssl: *const Ssl) -> *const c_char;
    pub(super) fn mbedtls_ssl_get_ciphersuite(ssl: *const Ssl) -> *const c_char;
    /// Points into the list of `mbedtls_ssl_conf_alpn_protocols`; null for none.
    pub(super) fn mbedtls_ssl_get_alpn_protocol(ssl: *const Ssl) -> *const c_char;

    fn mbedtls_strerror(error: c_int, to: *mut c_char, n: usize);
    fn mbedtls_x509_crt_verify_info(
        to: *mut c_char,
        n: usize,
        prefix: *const c_char,
        flags: u32,
    ) -> c_int;
    fn mbedtls_x509_dn_gets(to: *mut c_char, n: usize, name: *const c_void) -> c_int;
}

/// What a function that writes a C string into `N` bytes says.
fn said<const N: usize>(initial: &CStr, write: impl FnOnce(*mut c_char, usize)) -> String {
    let mut to = [0u8; N];
    let initial = initial.to_bytes();
    to[..initial.len()].copy_from_slice(initial);
    write(to.as_mut_ptr().cast(), N);
    let end = to.iter().position(|c| *c == 0).unwrap_or(N);
    String::from_utf8_lossy(&to[..end]).into_owned()
}

/// Mbed TLS's words for an error of its own.
pub(super) fn error_text(error: c_int) -> String {
    // SAFETY: the room's size, here and below.
    said::<160>(c"", |to, n| unsafe { mbedtls_strerror(error, to, n) })
}

/// What it holds against a certificate, on one line.
pub(super) fn verify_text(flags: u32) -> String {
    // SAFETY: as above.
    let text = said::<256>(c"", |to, n| unsafe {
        mbedtls_x509_crt_verify_info(to, n, c"".as_ptr(), flags);
    });
    text.strip_suffix('\n').unwrap_or(&text).replace('\n', ";")
}

/// A name of a certificate, "(none)" for null.
///
/// # Safety
/// `name` is an `mbedtls_x509_name` or null.
pub(super) unsafe fn name_text(name: *const c_void) -> String {
    said::<256>(c"(none)", |to, n| {
        if !name.is_null() {
            // SAFETY: as above.
            unsafe { mbedtls_x509_dn_gets(to, n, name) };
        }
    })
}

// ---------- random numbers, and the key that signs the account's tokens ----------

/// The one random number generator, made at the first use and kept.
struct Generator {
    drbg: *mut c_void,
    ok: bool,
}
// SAFETY: Mbed TLS locks it itself (MBEDTLS_THREADING_C, pn_mbedtls_config.h).
unsafe impl Send for Generator {}
// SAFETY: as above.
unsafe impl Sync for Generator {}

/// Makes the generator, and Mbed TLS's own (PSA), which TLS 1.3 needs.
pub(super) fn start() -> bool {
    generator().ok
}

fn generator() -> &'static Generator {
    static GENERATOR: OnceLock<Generator> = OnceLock::new();
    GENERATOR.get_or_init(|| {
        let entropy = Room::<PN_MBED_ENTROPY_ROOM>::new().cast();
        let drbg = Room::<PN_MBED_DRBG_ROOM>::new().cast();
        let custom = b"peanuts-nextendo";
        // SAFETY: rooms for the two, which stay.
        let ok = unsafe {
            mbedtls_entropy_init(entropy);
            mbedtls_ctr_drbg_init(drbg);
            let from = (mbedtls_entropy_func as Random, entropy);
            mbedtls_ctr_drbg_seed(drbg, from.0, from.1, custom.as_ptr(), custom.len()) == 0
        };
        let psa = psa_crypto_init();
        if !ok || psa != 0 {
            log(format_args!(
                "[RED] online: ssl: random number generator {}, PSA {psa}",
                if ok { "ok" } else { "failed" }
            ));
        }
        Generator { drbg, ok }
    })
}

/// Random numbers as Mbed TLS asks for them.
pub(super) unsafe extern "C" fn random(_: *mut c_void, out: *mut u8, n: usize) -> c_int {
    let g = generator();
    if !g.ok {
        return PN_MBED_NO_ENTROPY;
    }
    // SAFETY: the generator, and the caller's room.
    unsafe { mbedtls_ctr_drbg_random(g.drbg, out, n) }
}

/// Fills `out` with random numbers, false when there are none.
pub(crate) fn fill_random(out: &mut [u8]) -> bool {
    // SAFETY: the slice's own length.
    unsafe { random(null_mut(), out.as_mut_ptr(), out.len()) == 0 }
}

/// The RS256 key of this run, made at the first use; `None` when it could not be made.
fn signing_key() -> Option<*mut c_void> {
    struct Key(Option<*mut c_void>);
    // SAFETY: made once; Mbed TLS locks it itself for a signature.
    unsafe impl Send for Key {}
    // SAFETY: as above.
    unsafe impl Sync for Key {}
    static KEY: OnceLock<Key> = OnceLock::new();
    let make = || {
        let started = Instant::now();
        let pk: *mut c_void = Room::<PN_MBED_PK_ROOM>::new().cast();
        // SAFETY: room for the key, which stays; after the setup it holds an RSA context.
        let ok = unsafe {
            mbedtls_pk_init(pk);
            mbedtls_pk_setup(pk, mbedtls_pk_info_from_type(PN_MBED_PK_RSA)) == 0
                && mbedtls_rsa_gen_key(
                    *pk.byte_add(PN_MBED_PK_KEY).cast::<*mut c_void>(),
                    random,
                    null_mut(),
                    2048,
                    65537,
                ) == 0
        };
        log(format_args!(
            "online: account: id_token signing key {} ({} ms)",
            if ok {
                "made"
            } else {
                "[RED] could not be made"
            },
            started.elapsed().as_millis()
        ));
        Key(ok.then_some(pk))
    };
    KEY.get_or_init(make).0
}

/// Makes the signing key now, as that takes a while.
pub(crate) fn make_signing_key() {
    signing_key();
}

/// The RS256 signature of a SHA-256 digest.
pub(crate) fn sign_sha256(hash: &[u8; 32]) -> Option<Vec<u8>> {
    let pk = signing_key()?;
    let mut signature = vec![0; 512];
    let mut n = 0;
    // SAFETY: the key, the digest and the room with their lengths.
    let result = unsafe {
        mbedtls_pk_sign(
            pk,
            PN_MBED_MD_SHA256,
            hash.as_ptr(),
            hash.len(),
            signature.as_mut_ptr(),
            signature.len(),
            &mut n,
            random,
            null_mut(),
        )
    };
    if result != 0 {
        return None;
    }
    signature.truncate(n);
    Some(signature)
}

/// For the comparison with the old C (`tests/old_c/compare_online_host.c`), which has no account.
#[cfg(feature = "c-host")]
mod for_tests {
    use super::*;

    /// Signs a digest: the signature's length, 0 for none.
    ///
    /// # Safety
    /// `hash` has 32 bytes, `out` room for 512.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn pn_test_online_sign(hash: *const [u8; 32], out: *mut u8) -> usize {
        make_signing_key();
        // SAFETY: the caller's.
        let Some(signature) = sign_sha256(unsafe { &*hash }) else {
            return 0;
        };
        // SAFETY: as above.
        unsafe { out.copy_from_nonoverlapping(signature.as_ptr(), signature.len()) };
        signature.len()
    }

    /// # Safety
    /// `out` has room for `n` bytes.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn pn_test_online_random(out: *mut u8, n: usize) -> bool {
        // SAFETY: the caller's.
        fill_random(unsafe { std::slice::from_raw_parts_mut(out, n) })
    }
}
