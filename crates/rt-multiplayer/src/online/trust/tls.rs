// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which server certificates `nn::ssl`'s connections trust (`online/host/ssl.rs`): Mbed TLS checks the chain, always,
//! and a redirected connection may be trusted by its pinned key instead ([`super::verify_redirected`]).
//!
//! Linked where Mbed TLS is: on Android, and with the feature `mbedtls` for the tests that bring it.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::OnceLock;

use rt_config::env_store::trust_env;
use sha2::{Digest as _, Sha256};

use super::{PnTrustPins, is_legacy_provider, trust_how_cstr, verify_redirected};

/// The vendored Mbed TLS's `mbedtls_x509_crt`: its size and the fields read here and in `online/host/ssl.rs`. The compiler checks them
/// (the end of `pn_multiplayer.h`, `cbindgen.toml`).
pub const PN_TRUST_CRT_SIZE: usize = 744;
pub const PN_TRUST_CRT_RAW_LEN: usize = 16;
pub const PN_TRUST_CRT_RAW: usize = 24;
pub const PN_TRUST_CRT_SUBJECT: usize = 224;
pub const PN_TRUST_CRT_PK: usize = 360;
pub const PN_TRUST_CRT_NEXT: usize = 736;

/// Mbed TLS's own numbers, checked there too.
pub const PN_TRUST_VERIFY_REQUIRED: c_int = 2;
pub const PN_TRUST_PIN_FORGIVES: u32 = 0x08 | 0x04; // BADCERT_NOT_TRUSTED, BADCERT_CN_MISMATCH

/// The root certificate of Nextendo Network, for the hosts the DNS redirect sends to Nextendo. Public data: the file Nextendo
/// publishes for its clients to trust, `romfs/sd/rootCA.pem` of `NextendoNetwork/Prelude-Nextendo`
/// (<https://git.nextendo.network/NextendoNetwork/Prelude-Nextendo>) as of commit `ba4af9fa8f0558b45bad047bedd07ff879c6ce4e`,
/// SHA-256 `f718064f3cea82eb96983da934a61b7757b64730ff0466c046bb47cd574842fc`. CN=Nextendo Network CA, O=Nextendo; valid
/// 2026-06-30 to 2036-06-27; subject key identifier 0C:CF:CB:8A:7B:ED:72:42:80:12:64:41:76:19:D5:64:32:EB:71:47.
const NEXTENDO_CA: &str = concat!(include_str!("nextendo_ca.pem"), "\0"); // Mbed TLS wants the NUL of a PEM text

/// Where the system keeps its certificates, the first that has any.
const SYSTEM_DIRS: [&CStr; 2] = [
    c"/apex/com.android.conscrypt/cacerts",
    c"/system/etc/security/cacerts",
];

/// One connection's trust, kept as long as the connection.
#[repr(C)]
pub struct PnTrust {
    /// In: the connection goes to an address of the DNS redirect.
    pub redirected: c_int,
    /// In: the server's name (the connection's SNI). A pinned key is taken only for the host it is pinned to.
    pub host: [c_char; 256],
    /// Out: the handshake trusted the server by its pinned key.
    pub pinned: c_int,
}

#[repr(C, align(8))]
pub(in crate::online) struct Crt([u8; PN_TRUST_CRT_SIZE]);

type Verify = unsafe extern "C" fn(*mut c_void, *mut Crt, c_int, *mut u32) -> c_int;

/// cbindgen:ignore
mod ffi {
    use super::{Crt, Verify, c_char, c_int, c_void};

    unsafe extern "C" {
        pub fn mbedtls_x509_crt_init(crt: *mut Crt);
        pub fn mbedtls_x509_crt_parse(chain: *mut Crt, buf: *const u8, len: usize) -> c_int;
        pub fn mbedtls_x509_crt_parse_file(chain: *mut Crt, path: *const c_char) -> c_int;
        pub fn mbedtls_x509_crt_parse_path(chain: *mut Crt, path: *const c_char) -> c_int;
        pub fn mbedtls_pk_write_pubkey_der(pk: *const c_void, buf: *mut u8, size: usize) -> c_int;
        pub fn mbedtls_ssl_conf_authmode(conf: *mut c_void, mode: c_int);
        pub fn mbedtls_ssl_conf_ca_chain(conf: *mut c_void, ca: *mut Crt, crl: *mut c_void);
        pub fn mbedtls_ssl_conf_verify(
            conf: *mut c_void,
            verify: Option<Verify>,
            user: *mut c_void,
        );
    }
}
use ffi::*;

struct Store {
    system: *mut Crt,
    provider: *mut Crt,
    has_provider_ca: bool,
    pins: PnTrustPins,
}
// SAFETY: made once and kept for the process; Mbed TLS only reads the chains afterwards, as it does for any shared CA chain.
unsafe impl Send for Store {}
// SAFETY: as above.
unsafe impl Sync for Store {}

impl Store {
    fn load(system_dirs: &[&CStr]) -> Self {
        let chain = || {
            let crt = Box::into_raw(Box::new(Crt([0; PN_TRUST_CRT_SIZE])));
            // SAFETY: room for one certificate.
            unsafe { mbedtls_x509_crt_init(crt) };
            crt
        };
        let (system, provider) = (chain(), chain());
        for dir in system_dirs {
            // SAFETY: an initialized chain and a C string. raw.len is 0 until the first certificate was read.
            let any = unsafe {
                mbedtls_x509_crt_parse_path(system, dir.as_ptr());
                *field::<usize>(system, PN_TRUST_CRT_RAW_LEN) != 0
            };
            if any {
                break;
            }
        }
        let env = trust_env();
        let mut pins = PnTrustPins::EMPTY;
        let mut has_provider_ca = false;
        if let Some(file) = env.ca_file.filter(|file| !file.is_empty()) {
            // SAFETY: an initialized chain and a C string.
            has_provider_ca = unsafe { mbedtls_x509_crt_parse_file(provider, file.as_ptr()) } == 0;
        } else if is_legacy_provider(env.provider.map(CStr::to_bytes)) {
            // SAFETY: an initialized chain, and a PEM text with its NUL counted.
            has_provider_ca = unsafe {
                mbedtls_x509_crt_parse(provider, NEXTENDO_CA.as_ptr(), NEXTENDO_CA.len())
            } == 0;
            pins.add_legacy_defaults();
        }
        for list in [env.pin, env.nextendo_pin].into_iter().flatten() {
            pins.add_pins_env(list.to_bytes());
        }
        Self {
            system,
            provider,
            has_provider_ca,
            pins,
        }
    }

    /// What a connection's chain must lead to.
    fn anchors(&self, redirected: bool) -> *mut Crt {
        if redirected && self.has_provider_ca {
            self.provider
        } else {
            self.system
        }
    }
}

fn store() -> &'static Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    STORE.get_or_init(|| {
        #[cfg(feature = "mbedtls")]
        if let Some(dirs) = for_tests::SYSTEM_DIRS.get() {
            return Store::load(&dirs.iter().map(|dir| dir.as_c_str()).collect::<Vec<_>>());
        }
        Store::load(&SYSTEM_DIRS)
    })
}

/// # Safety
/// `at` is the offset of a `T` in Mbed TLS's certificate.
pub(in crate::online) unsafe fn field<T>(crt: *const Crt, at: usize) -> *const T {
    // SAFETY: the caller's
    unsafe { crt.cast::<u8>().add(at).cast() }
}

/// Mbed TLS asks for each certificate of the chain, the leaf last, with what it holds against it in `flags`.
unsafe extern "C" fn verify_cb(
    trust: *mut c_void,
    crt: *mut Crt,
    depth: c_int,
    flags: *mut u32,
) -> c_int {
    // a panic leaves the flags as they are, and the connection is refused
    // SAFETY: Mbed TLS's arguments as they came
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        forgive_pinned(trust, crt, depth, flags);
    }));
    0
}

/// Clears the flags of a self-signed server whose key is pinned to its name.
///
/// # Safety
/// Mbed TLS's arguments of [`verify_cb`].
unsafe fn forgive_pinned(trust: *mut c_void, crt: *mut Crt, depth: c_int, flags: *mut u32) {
    // SAFETY: the PnTrust given to Mbed TLS with this function, which outlives the handshake; the certificate and flags are Mbed TLS's.
    let (trust, flags, has_next) = unsafe {
        let next = *field::<*const Crt>(crt, PN_TRUST_CRT_NEXT);
        (&mut *trust.cast::<PnTrust>(), &mut *flags, !next.is_null())
    };
    // SAFETY: a name shorter than its room, which was zeroed.
    let host = unsafe { CStr::from_ptr(trust.host.as_ptr()) }.to_bytes();
    if host.is_empty()
        || !super::can_forgive_redirected(depth, has_next, *flags, PN_TRUST_PIN_FORGIVES)
    {
        return;
    }
    let mut der = [0u8; 2048]; // written from its end
    // SAFETY: the certificate's own key, and the buffer's size.
    let n = unsafe {
        mbedtls_pk_write_pubkey_der(field(crt, PN_TRUST_CRT_PK), der.as_mut_ptr(), der.len())
    };
    let Some(key) = usize::try_from(n)
        .ok()
        .filter(|n| (1..=der.len()).contains(n))
        .map(|n| &der[der.len() - n..])
    else {
        return;
    };
    if verify_redirected(
        &store().pins,
        host,
        &Sha256::digest(key).into(),
        depth,
        has_next,
        flags,
        PN_TRUST_PIN_FORGIVES,
    ) {
        trust.pinned = 1;
    }
}

/// Sets the verification of an `mbedtls_ssl_config`: always required, with the host name of `mbedtls_ssl_set_hostname`. A
/// redirected connection trusts its provider's CA and, for a self-signed server only, the key pinned to that server's name; any
/// other trusts the phone's system CAs.
///
/// # Safety
/// `conf` is an initialized `mbedtls_ssl_config`; `t` is filled in and outlives the handshake.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_trust_conf(conf: *mut c_void, t: *mut PnTrust) {
    // SAFETY: the caller's; the chains stay for the process
    unsafe {
        (*t).pinned = 0;
        let redirected = (*t).redirected != 0;
        mbedtls_ssl_conf_authmode(conf, PN_TRUST_VERIFY_REQUIRED);
        // without a chain nothing is trusted
        let Ok(store) = catch_unwind(store) else {
            return;
        };
        mbedtls_ssl_conf_ca_chain(conf, store.anchors(redirected), null_mut());
        if redirected {
            mbedtls_ssl_conf_verify(conf, Some(verify_cb), t.cast());
        }
    }
}

/// What the server was verified against, for the log.
///
/// # Safety
/// `t` was given to [`pn_trust_conf`].
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_trust_how(t: *const PnTrust) -> *const c_char {
    // SAFETY: the caller's
    let t = unsafe { &*t };
    trust_how_cstr(t.pinned != 0, t.redirected != 0, store().has_provider_ca).as_ptr()
}

/// What the tests need besides: other system folders, and the same verification outside a handshake.
///
/// cbindgen:ignore
#[cfg(feature = "mbedtls")]
mod for_tests {
    use super::*;
    use std::ffi::CString;

    pub(super) static SYSTEM_DIRS: OnceLock<Vec<CString>> = OnceLock::new();

    unsafe extern "C" {
        fn mbedtls_x509_crt_verify(
            crt: *mut Crt,
            ca: *mut Crt,
            crl: *mut c_void,
            name: *const c_char,
            flags: *mut u32,
            verify: Option<Verify>,
            user: *mut c_void,
        ) -> c_int;
    }

    /// Where the system CAs are, before the first certificate is checked.
    ///
    /// # Safety
    /// `dirs` is a list of C strings that ends with a null.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pn_trust_set_system_dirs(dirs: *const *const c_char) {
        // SAFETY: the caller's
        let list = (0..)
            .map(|i| unsafe { *dirs.add(i) })
            .take_while(|dir| !dir.is_null());
        // SAFETY: the caller's
        let list = list.map(|dir| unsafe { CStr::from_ptr(dir) }.to_owned());
        let _ = SYSTEM_DIRS.set(list.collect());
    }

    /// Mbed TLS's flags for a chain, 0 when it is trusted.
    ///
    /// # Safety
    /// `t` is filled in; `chain` is a read `mbedtls_x509_crt`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pn_trust_verify(t: *mut PnTrust, chain: *mut c_void) -> u32 {
        let mut flags = 0;
        // SAFETY: the caller's; the chains stay for the process
        unsafe {
            (*t).pinned = 0;
            let redirected = (*t).redirected != 0;
            let host = &raw const (*t).host;
            let name = if (*host)[0] != 0 {
                host.cast()
            } else {
                std::ptr::null()
            };
            let (cb, user) = if redirected {
                (Some(verify_cb as Verify), t.cast())
            } else {
                (None, null_mut())
            };
            let anchors = store().anchors(redirected);
            mbedtls_x509_crt_verify(
                chain.cast(),
                anchors,
                null_mut(),
                name,
                &mut flags,
                cb,
                user,
            );
        }
        flags
    }
}
