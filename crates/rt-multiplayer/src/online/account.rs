// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Peanuts Online network service account, token renewal, id_token generation, and error applet
//! logging (`engine/peanuts/net/pn_account.c`).

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
use base64::Engine as _;
#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
use rt_config::env_store::pn_rt_env_get;
use rt_config::log::log;
use rt_config::online::valid_id_token;
#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
use rt_config::online::{token_claim_for_provider, token_kid_for_provider};
#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
use sha2::{Digest as _, Sha256};
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

const DEFAULT_PID: u64 = 0xcafe;
const GAME_TOKEN_MAX: usize = 2047;
#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
const ID_TOKEN_BUF_MAX: usize = 8192;
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
const RES_OK: u32 = 0;
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
const RES_FAIL: u32 = 0x2A2;
#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
const BAAS_ISS: &str = "https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com";
#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
const BAAS_JKU: &str =
    "https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com/1.0.0/certificates";

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn code_of(r: u32) -> (u32, u32) {
    (2000 + (r & 0x1ff), (r >> 9) & 0x1fff)
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn format_show_error_res(r: u32) -> String {
    let (a, b) = code_of(r);
    format!("online: game asks to show error {a:04}-{b:04} (Result {r:#x})")
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn format_show_error_code(c: u64) -> String {
    let a = (c & 0xffff_ffff) as u32;
    let b = (c >> 32) as u32;
    format!("online: game asks to show error {a:04}-{b:04}")
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn format_show_error_variant(raw: Option<&[u8; 16]>) -> String {
    let Some(v) = raw else {
        return "online: game asks to show an error (no variant)".to_owned();
    };
    let w = [
        u32::from_le_bytes([v[0], v[1], v[2], v[3]]),
        u32::from_le_bytes([v[4], v[5], v[6], v[7]]),
        u32::from_le_bytes([v[8], v[9], v[10], v[11]]),
        u32::from_le_bytes([v[12], v[13], v[14], v[15]]),
    ];
    match v[0] {
        1 => {
            let (a, b) = code_of(w[1]);
            format!(
                "online: game asks to show error {a:04}-{b:04} (Result {:#x})",
                w[1]
            )
        }
        2 => format!("online: game asks to show error {:04}-{:04}", w[1], w[2]),
        _ => format!(
            "online: game asks to show an error (variant {:08x} {:08x} {:08x} {:08x})",
            w[0], w[1], w[2], w[3]
        ),
    }
}

fn token_ok(t: &str) -> bool {
    let bytes = t.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= GAME_TOKEN_MAX
        && bytes
            .iter()
            .all(|&b| b >= 0x21 && b != 0x7f && b != b'"' && b != b'\\')
}

fn id_token_ok(t: &str) -> bool {
    valid_id_token(t)
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn parse_decimal_u64(s: &str) -> u64 {
    let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let end = digits
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return 0;
    }
    digits[..end].parse::<u64>().unwrap_or(u64::MAX)
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn clean_installed_version(raw: Option<&str>) -> Option<&str> {
    let v = raw?;
    if v.is_empty() || v.len() > 15 {
        return None;
    }
    v.bytes()
        .all(|b| b.is_ascii_digit() || b == b'.')
        .then_some(v)
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn valid_country_code(raw: &str) -> Option<[u8; 2]> {
    let b = raw.as_bytes();
    if b.len() == 2 && b[0].is_ascii_uppercase() && b[1].is_ascii_uppercase() {
        Some([b[0], b[1]])
    } else {
        None
    }
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn online_from(
    get: &impl Fn(&str) -> Option<String>,
    neutral: &str,
    legacy: Option<&str>,
) -> Option<String> {
    if let Some(v) = get(neutral) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    legacy.and_then(get).filter(|v| !v.is_empty())
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
fn get_var(key: &str) -> Option<String> {
    let c_key = std::ffi::CString::new(key).ok()?;
    // SAFETY: `c_key` is a valid NUL-terminated string and `pn_rt_env_get` returns null or a static/cached C string.
    let ptr = unsafe { pn_rt_env_get(c_key.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
fn online_env(neutral: &str, legacy: Option<&str>) -> Option<String> {
    online_from(&get_var, neutral, legacy)
}

struct AccountState {
    #[cfg_attr(
        not(all(target_os = "android", target_arch = "aarch64")),
        allow(dead_code)
    )]
    pid: u64,
    nex: String,
    id_tok: String,
    renewed: bool,
    id_renewed: bool,
    #[cfg_attr(
        not(all(target_os = "android", target_arch = "aarch64")),
        allow(dead_code)
    )]
    initialized: bool,
}

impl AccountState {
    const fn new() -> Self {
        Self {
            pid: DEFAULT_PID,
            nex: String::new(),
            id_tok: String::new(),
            renewed: false,
            id_renewed: false,
            initialized: false,
        }
    }

    #[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
    fn init_from_env_with(
        &mut self,
        get: impl Fn(&str) -> Option<String>,
    ) -> Option<(bool, bool, bool, bool, bool)> {
        if self.initialized {
            return None;
        }
        self.initialized = true;
        if let Some(p) = online_from(&get, "PN_ONLINE_PID", Some("PN_NEXTENDO_PID")) {
            self.pid = parse_decimal_u64(&p);
        }
        let mut bad_tok = false;
        if !self.renewed {
            if let Some(t) = online_from(&get, "PN_ONLINE_TOKEN", Some("PN_NEXTENDO_TOKEN")) {
                if token_ok(&t) {
                    self.nex = t;
                } else {
                    bad_tok = true;
                }
            }
        }
        let mut bad_id = false;
        if !self.id_renewed {
            if let Some(it) = get("PN_ONLINE_ID_TOKEN").filter(|v| !v.is_empty()) {
                if id_token_ok(&it) {
                    self.id_tok = it;
                } else {
                    bad_id = true;
                }
            }
        }
        Some((
            self.pid != DEFAULT_PID,
            !self.nex.is_empty(),
            !self.id_tok.is_empty(),
            bad_tok,
            bad_id,
        ))
    }

    fn renew_game_token(&mut self, t: &str) -> bool {
        if !token_ok(t) {
            return false;
        }
        self.nex.clear();
        self.nex.push_str(t);
        self.renewed = true;
        true
    }

    fn renew_id_token(&mut self, t: &str) -> bool {
        if !id_token_ok(t) {
            return false;
        }
        self.id_tok.clear();
        self.id_tok.push_str(t);
        self.id_renewed = true;
        true
    }
}

static ACCOUNT: Mutex<AccountState> = Mutex::new(AccountState::new());

fn lock_account() -> std::sync::MutexGuard<'static, AccountState> {
    ACCOUNT.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
fn ensure_init() {
    let summary = {
        let mut state = lock_account();
        state.init_from_env_with(get_var)
    };
    if let Some((pid_set, have, have_id, bad_tok, bad_id)) = summary {
        if bad_tok {
            log(format_args!(
                "[RED] online: account: invalid game token: left out"
            ));
        }
        if bad_id {
            log(format_args!(
                "[RED] online: account: invalid id_token: left out"
            ));
        }
        log(format_args!(
            "online: account: {}, {}, direct id_token {}",
            if pid_set { "PID set" } else { "no PID" },
            if have {
                "game token set"
            } else {
                "no game token"
            },
            if have_id { "yes" } else { "no" },
        ));
    }
}

/// Replaces the game token during a run without forcing early account initialization. Never logs `t`.
fn renew_game_token(t: &str) {
    if !token_ok(t) {
        log(format_args!(
            "[RED] online: account: a renewed game token that is not one: old one stays"
        ));
        return;
    }
    let _ = lock_account().renew_game_token(t);
    log(format_args!("online: account: a renewed game token"));
}

/// Replaces the direct provider `id_token` during a run without forcing early account initialization. Never logs `t`.
fn renew_id_token(t: &str) {
    if !id_token_ok(t) {
        log(format_args!(
            "[RED] online: account: a renewed id_token is invalid: old one stays"
        ));
        return;
    }
    let _ = lock_account().renew_id_token(t);
    log(format_args!("online: account: a renewed direct id_token"));
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(DIGITS[(b >> 4) as usize]));
        out.push(char::from(DIGITS[(b & 0x0f) as usize]));
    }
    out
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn build_id_token_with(
    direct: &str,
    nex: &str,
    now_secs: i64,
    provider: Option<&str>,
    installed_ver: Option<&str>,
    mut fill_random: impl FnMut(&mut [u8; 16]) -> bool,
    mut sign_sha256: impl FnMut(&[u8; 32]) -> Option<Vec<u8>>,
) -> Option<String> {
    if !direct.is_empty() {
        return Some(direct.to_owned());
    }
    let mut sub_b = [0u8; 16];
    let mut di_b = [0u8; 16];
    let mut bsdid_b = [0u8; 16];
    let mut r_b = [0u8; 16];
    if !fill_random(&mut sub_b)
        || !fill_random(&mut di_b)
        || !fill_random(&mut bsdid_b)
        || !fill_random(&mut r_b)
    {
        return None;
    }
    let sub = hex_lower(&sub_b);
    let di = hex_lower(&di_b);
    let bsdid = hex_lower(&bsdid_b);
    let r = hex_lower(&r_b);
    let jti = format!(
        "{}-{}-4{}-a{}-{}",
        &r[0..8],
        &r[8..12],
        &r[12..15],
        &r[15..18],
        &r[18..30]
    );
    let prov = provider.unwrap_or("");
    let kid = token_kid_for_provider(prov)
        .to_str()
        .unwrap_or("nextendo-baas-key-1");
    let claim = token_claim_for_provider(prov).to_str().unwrap_or("nnex");
    let tv = clean_installed_version(installed_ver);
    let tv_part = tv.map(|v| format!("\"tv\":\"{v}\",")).unwrap_or_default();
    let head = format!(
        "{{\"alg\":\"RS256\",\"kid\":\"{kid}\",\"typ\":\"id_token\",\"jku\":\"{BAAS_JKU}\"}}"
    );
    let exp = now_secs + 3 * 60 * 60;
    let body = format!(
        "{{\"sub\":\"{sub}\",\"aud\":\"ed9e2f05d286f7b8\",\"iss\":\"{BAAS_ISS}\",\"typ\":\"id_token\",\"iat\":{now_secs},\"exp\":{exp},\"jku\":\"{BAAS_JKU}\",\"jti\":\"{jti}\",\"di\":\"{di}\",\"sn\":\"XAW10000000000\",\"bs:did\":\"{bsdid}\",\"hm\":true,\"nintendo\":{{\"dt\":\"NX Prod 1\",\"pc\":\"HAC\",\"di\":\"{di}\",\"sn\":\"XAW10000000000\",\"ist\":false}},{tv_part}\"{claim}\":\"{nex}\"}}"
    );
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(head.as_bytes()),
        URL_SAFE_NO_PAD.encode(body.as_bytes())
    );
    let hash: [u8; 32] = Sha256::digest(signing_input.as_bytes()).into();
    let sig = sign_sha256(&hash)?;
    let jwt = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig));
    (jwt.len() < ID_TOKEN_BUF_MAX).then_some(jwt)
}

/// Renews the provider game token during a run (`app/src/main/cpp/nxlaunch.c`).
/// cbindgen:ignore
///
/// # Safety
/// `t` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_nextendo_token(t: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let s = if t.is_null() {
            ""
        } else {
            // SAFETY: caller guarantees `t` is NUL-terminated when non-null.
            unsafe { CStr::from_ptr(t) }.to_str().unwrap_or("")
        };
        renew_game_token(s);
    }));
}

/// Renews the direct provider `id_token` during a run (`app/src/main/cpp/nxlaunch.c`).
/// cbindgen:ignore
///
/// # Safety
/// `t` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_online_id_token(t: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let s = if t.is_null() {
            ""
        } else {
            // SAFETY: caller guarantees `t` is NUL-terminated when non-null.
            unsafe { CStr::from_ptr(t) }.to_str().unwrap_or("")
        };
        renew_id_token(s);
    }));
}

/// cbindgen:ignore
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
mod android_hooks {
    use super::*;
    use crate::online::force::{ForceEntry, pn_force_big_stub};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    const WHY_ERR: &CStr = c"online (engine/peanuts/net): error applet, logged on the host stack";
    const WHY_NSA: &CStr = c"online (engine/peanuts/net): the online account";
    const WHY_PID: &CStr = c"online (engine/peanuts/net): the online PID";
    const WHY_ENSURE: &CStr = c"online (engine/peanuts/net): succeeds";
    const WHY_ASYNC: &CStr = c"online (engine/peanuts/net): the account's requests succeed";
    const WHY_TOKEN: &CStr = c"online (engine/peanuts/net): the online id_token";
    const WHY_COUNTRY: &CStr = c"online (engine/peanuts/net): the account's country";
    const NA_INFO_SYM: &CStr =
        c"_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm";

    type LoadNaInfoFn = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, u64) -> u32;

    unsafe extern "C" {
        fn dm_applet_enter(name: *const c_char);
        fn dm_applet_leave();
        fn pn_upstream(name: *const c_char) -> *mut c_void;
        fn pn_random(unused: *mut c_void, out: *mut u8, n: usize) -> i32;
        fn pn_rsa_ensure_key() -> i32;
        fn pn_rsa_sign_sha256(
            hash: *const u8,
            sig: *mut u8,
            sig_cap: usize,
            sig_len: *mut usize,
        ) -> i32;
        fn pn_online_display_version() -> *const c_char;
    }

    struct AppletGuard;

    impl AppletGuard {
        fn enter() -> Self {
            // SAFETY: static NUL-terminated applet name.
            unsafe { dm_applet_enter(c"error".as_ptr()) };
            Self
        }
    }

    impl Drop for AppletGuard {
        fn drop(&mut self) {
            // SAFETY: balanced with `dm_applet_enter` in `enter`.
            unsafe { dm_applet_leave() };
        }
    }

    extern "C" fn err_show_res(r: u32) {
        let _applet = AppletGuard::enter();
        log(format_args!("{}", format_show_error_res(r)));
    }

    extern "C" fn err_show_code(c: u64) {
        let _applet = AppletGuard::enter();
        log(format_args!("{}", format_show_error_code(c)));
    }

    unsafe extern "C" fn err_show_var(v: *const u8) {
        let _applet = AppletGuard::enter();
        let raw = if v.is_null() {
            None
        } else {
            let mut arr = [0u8; 16];
            // SAFETY: Horizon passes a 16-byte `ErrorResultVariant` when non-null.
            unsafe { std::ptr::copy_nonoverlapping(v, arr.as_mut_ptr(), 16) };
            Some(arr)
        };
        log(format_args!("{}", format_show_error_variant(raw.as_ref())));
    }

    unsafe extern "C" fn acc_is_nsa(out: *mut u8, _u: *const c_void) -> u32 {
        if !out.is_null() {
            // SAFETY: caller provides writable `bool` out pointer.
            unsafe { out.write(1) };
        }
        RES_OK
    }

    extern "C" fn acc_ensure_nsa(_u: *const c_void) -> u32 {
        RES_OK
    }

    unsafe extern "C" fn acc_nsa_id(id: *mut u64, _u: *const c_void) -> u32 {
        ensure_init();
        let pid = lock_account().pid;
        if !id.is_null() {
            // SAFETY: caller provides writable `NetworkServiceAccountId` out pointer.
            unsafe { id.write(pid) };
        }
        RES_OK
    }

    extern "C" fn acc_ensure_token(_ctx: *mut c_void, _u: *const c_void) -> u32 {
        ensure_init();
        let direct = !lock_account().id_tok.is_empty();
        if !direct {
            // SAFETY: initializes the shared RSA-2048 signing key in `pn_ssl.c`.
            let _ = unsafe { pn_rsa_ensure_key() };
        }
        RES_OK
    }

    extern "C" fn acc_async_result(_self_ptr: *mut c_void) -> u32 {
        RES_OK
    }

    unsafe extern "C" fn acc_load_token(
        out_len: *mut u64,
        out_buf: *mut c_char,
        cap: u64,
        _u: *const c_void,
    ) -> u32 {
        static TV_LOGGED: AtomicBool = AtomicBool::new(false);
        ensure_init();
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let prov = get_var("PN_ONLINE_PROVIDER");
        let ver_ptr = unsafe { pn_online_display_version() };
        let ver = if ver_ptr.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(ver_ptr) }.to_str().ok()
        };
        let (direct, nex) = {
            let state = lock_account();
            (state.id_tok.clone(), state.nex.clone())
        };
        if direct.is_empty() && !TV_LOGGED.swap(true, Ordering::Relaxed) {
            match clean_installed_version(ver) {
                Some(tv) => log(format_args!(
                    "online: account: id_token's installed version (tv) {tv}"
                )),
                None => log(format_args!(
                    "online: account: id_token's installed version (tv) [RED] not known for this build: left out"
                )),
            }
        }
        let token = build_id_token_with(
            &direct,
            &nex,
            now_secs,
            prov.as_deref(),
            ver,
            |buf| unsafe { pn_random(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len()) == 0 },
            |hash| {
                let mut sig = vec![0u8; 512];
                let mut sig_len = 0usize;
                let rc = unsafe {
                    pn_rsa_sign_sha256(hash.as_ptr(), sig.as_mut_ptr(), sig.len(), &mut sig_len)
                };
                if rc != 0 || sig_len > sig.len() {
                    return None;
                }
                sig.truncate(sig_len);
                Some(sig)
            },
        );
        match token {
            Some(tok) if !out_buf.is_null() && (tok.len() as u64) < cap => {
                // SAFETY: `out_buf` has room for `tok.len() + 1` bytes (`tok.len() < cap`).
                unsafe {
                    std::ptr::copy_nonoverlapping(tok.as_ptr(), out_buf.cast::<u8>(), tok.len());
                    out_buf.add(tok.len()).write(0);
                }
                if !out_len.is_null() {
                    // SAFETY: caller provides writable length pointer.
                    unsafe { out_len.write(tok.len() as u64) };
                }
                log(format_args!(
                    "online: account: id_token handed out ({} bytes)",
                    tok.len()
                ));
                RES_OK
            }
            other => {
                let why = if other.is_none() {
                    "[RED] not made"
                } else {
                    "does not fit"
                };
                log(format_args!(
                    "online: account: id_token {why} (buffer {cap})"
                ));
                if !out_len.is_null() {
                    // SAFETY: caller provides writable length pointer.
                    unsafe { out_len.write(0) };
                }
                RES_FAIL
            }
        }
    }

    unsafe extern "C" fn acc_na_info(
        info: *mut c_void,
        u: *const c_void,
        buf: *mut c_void,
        n: u64,
    ) -> u32 {
        static LOGGED: AtomicBool = AtomicBool::new(false);
        let cc = online_env("PN_ONLINE_COUNTRY", Some("PN_NEXTENDO_COUNTRY"))
            .and_then(|s| valid_country_code(&s));
        if let Some(code) = cc {
            if !info.is_null() {
                // SAFETY: `CachedNintendoAccountInfo` holds at least 0x24 bytes with country at +0x20.
                unsafe {
                    let dst = info.cast::<u8>();
                    dst.write_bytes(0, 0x24);
                    std::ptr::copy_nonoverlapping(code.as_ptr(), dst.add(0x20), 2);
                }
                if !LOGGED.swap(true, Ordering::Relaxed) {
                    log(format_args!(
                        "online: account LoadCachedNintendoAccountInfo: country set (not logged)"
                    ));
                }
                return RES_OK;
            }
        }
        let ptr = unsafe { pn_upstream(NA_INFO_SYM.as_ptr()) };
        let r = if ptr.is_null() {
            RES_FAIL
        } else {
            // SAFETY: `pn_upstream` returns upstream's matching `LoadCachedNintendoAccountInfo`.
            let up = unsafe { std::mem::transmute::<*mut c_void, LoadNaInfoFn>(ptr) };
            unsafe { up(info, u, buf, n) }
        };
        if !LOGGED.swap(true, Ordering::Relaxed) {
            let (a, c) = code_of(r);
            log(format_args!(
                "online: account LoadCachedNintendoAccountInfo -> {a:04}-{c:04} (no country)"
            ));
        }
        r
    }

    pn_force_big_stub!(pn_mp_err_show_res_bs, err_show_res);
    pn_force_big_stub!(pn_mp_err_show_code_bs, err_show_code);
    pn_force_big_stub!(pn_mp_err_show_var_bs, err_show_var);
    pn_force_big_stub!(pn_mp_acc_is_nsa_bs, acc_is_nsa);
    pn_force_big_stub!(pn_mp_acc_ensure_nsa_bs, acc_ensure_nsa);
    pn_force_big_stub!(pn_mp_acc_nsa_id_bs, acc_nsa_id);
    pn_force_big_stub!(pn_mp_acc_ensure_token_bs, acc_ensure_token);
    pn_force_big_stub!(pn_mp_acc_async_result_bs, acc_async_result);
    pn_force_big_stub!(pn_mp_acc_load_token_bs, acc_load_token);
    pn_force_big_stub!(pn_mp_acc_na_info_bs, acc_na_info);

    #[unsafe(no_mangle)]
    #[unsafe(link_section = "pnforce")]
    static pn_account_force: [ForceEntry; 10] = [
        ForceEntry {
            name: c"_ZN2nn3err9ShowErrorENS_6ResultE".as_ptr(),
            function: (&raw const pn_mp_err_show_res_bs).cast(),
            why: WHY_ERR.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn3err9ShowErrorENS0_9ErrorCodeE".as_ptr(),
            function: (&raw const pn_mp_err_show_code_bs).cast(),
            why: WHY_ERR.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE".as_ptr(),
            function: (&raw const pn_mp_err_show_var_bs).cast(),
            why: WHY_ERR.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7account32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE".as_ptr(),
            function: (&raw const pn_mp_acc_is_nsa_bs).cast(),
            why: WHY_NSA.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7account36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE".as_ptr(),
            function: (&raw const pn_mp_acc_ensure_nsa_bs).cast(),
            why: WHY_NSA.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE".as_ptr(),
            function: (&raw const pn_mp_acc_nsa_id_bs).cast(),
            why: WHY_PID.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7account44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE".as_ptr(),
            function: (&raw const pn_mp_acc_ensure_token_bs).cast(),
            why: WHY_ENSURE.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7account12AsyncContext9GetResultEv".as_ptr(),
            function: (&raw const pn_mp_acc_async_result_bs).cast(),
            why: WHY_ASYNC.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7account37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE".as_ptr(),
            function: (&raw const pn_mp_acc_load_token_bs).cast(),
            why: WHY_TOKEN.as_ptr(),
        },
        ForceEntry {
            name: NA_INFO_SYM.as_ptr(),
            function: (&raw const pn_mp_acc_na_info_bs).cast(),
            why: WHY_COUNTRY.as_ptr(),
        },
    ];
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn token_validation_matrix() {
        let max_ok = "x".repeat(GAME_TOKEN_MAX);
        let too_long = "x".repeat(GAME_TOKEN_MAX + 1);
        assert!(token_ok("nx2.abcDEF-123_xyz"));
        assert!(token_ok(&max_ok));
        assert!(!token_ok(""));
        assert!(!token_ok("a\"b"));
        assert!(!token_ok("a\\b"));
        assert!(!token_ok("a b"));
        assert!(!token_ok("a\tb"));
        assert!(!token_ok("a\x7fb"));
        assert!(!token_ok(&too_long));

        assert!(id_token_ok("eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln"));
        assert!(!id_token_ok("short.a.b"));
        assert!(!id_token_ok("eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxIn0"));
    }

    #[test]
    fn renewal_before_init_and_decimal_pid() {
        let mut st = AccountState::new();
        assert!(st.renew_game_token("renewed.tok"));
        assert!(st.renew_id_token("eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiI5In0.c2ln"));
        assert!(!st.initialized);

        // Invalid renewals leave existing values intact.
        assert!(!st.renew_game_token("bad token"));
        assert!(!st.renew_id_token("not-a-jwt"));
        assert_eq!(st.nex, "renewed.tok");
        assert_eq!(st.id_tok, "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiI5In0.c2ln");

        // Startup env with leading zero PID parses base-10 and does not overwrite renewed tokens.
        let env = HashMap::from([
            ("PN_ONLINE_PID", "012345"),
            ("PN_ONLINE_TOKEN", "old.tok"),
            (
                "PN_ONLINE_ID_TOKEN",
                "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxIn0.old",
            ),
        ]);
        let info = st
            .init_from_env_with(|k| env.get(k).map(|v| (*v).to_owned()))
            .expect("first init");
        assert_eq!(info, (true, true, true, false, false));
        assert_eq!(st.pid, 12345);
        assert_eq!(st.nex, "renewed.tok");
        assert_eq!(st.id_tok, "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiI5In0.c2ln");
        assert!(st.init_from_env_with(|_| None).is_none());

        assert_eq!(parse_decimal_u64("00099"), 99);
        assert_eq!(parse_decimal_u64("  42abc"), 42);
        assert_eq!(parse_decimal_u64("invalid"), 0);
    }

    #[test]
    fn direct_id_token_bypasses_rsa_and_local_jwt_matches_provider() {
        let direct_tok = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiI0MiJ9.direct";
        let mut signed = false;
        let got = build_id_token_with(
            direct_tok,
            "unused",
            1_700_000_000,
            Some("openpak"),
            Some("1.0.0"),
            |_| panic!("must not generate random bytes for direct id_token"),
            |_| {
                signed = true;
                None
            },
        );
        assert_eq!(got.as_deref(), Some(direct_tok));
        assert!(!signed);

        // Local RS256 fallback uses provider kid/claim and sanitized tv.
        for (prov, want_kid, want_claim, ver, want_tv) in [
            (
                "openpak",
                "openpak-baas-key-1",
                "openpak",
                Some("4.0.1"),
                Some("4.0.1"),
            ),
            (
                "rustendo",
                "nextendo-baas-key-1",
                "nnex",
                Some("13.0.5"),
                Some("13.0.5"),
            ),
            (
                "nextendo",
                "nextendo-baas-key-1",
                "nnex",
                Some("bad\"ver"),
                None,
            ),
        ] {
            let mut step = 0u8;
            let mut got_hash = [0u8; 32];
            let jwt = build_id_token_with(
                "",
                "tok_value",
                1_700_000_000,
                Some(prov),
                ver,
                |buf| {
                    step += 1;
                    buf.fill(step);
                    true
                },
                |h| {
                    got_hash = *h;
                    Some(vec![0xAB, 0xCD, 0xEF])
                },
            )
            .expect("jwt");
            let mut parts = jwt.split('.');
            let (h_b64, b_b64, s_b64, extra) = (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next(),
            );
            assert!(extra.is_none());
            let expected_hash: [u8; 32] =
                Sha256::digest(format!("{h_b64}.{b_b64}").as_bytes()).into();
            assert_eq!(got_hash, expected_hash);
            assert_eq!(s_b64, URL_SAFE_NO_PAD.encode([0xAB, 0xCD, 0xEF]));
            let head = String::from_utf8(URL_SAFE_NO_PAD.decode(h_b64).unwrap()).unwrap();
            let body = String::from_utf8(URL_SAFE_NO_PAD.decode(b_b64).unwrap()).unwrap();
            assert!(head.contains(&format!("\"kid\":\"{want_kid}\"")), "{head}");
            assert!(
                body.contains(&format!("\"{want_claim}\":\"tok_value\"")),
                "{body}"
            );
            assert!(body.contains("\"exp\":1700010800"), "{body}");
            assert!(
                body.contains("\"jti\":\"04040404-0404-4040-a404-040404040404\""),
                "{body}"
            );
            match want_tv {
                Some(v) => assert!(body.contains(&format!("\"tv\":\"{v}\",")), "{body}"),
                None => assert!(!body.contains("\"tv\":"), "{body}"),
            }
        }
    }

    #[test]
    fn show_error_formats_and_country_validation() {
        assert_eq!(code_of(0x2A2), (2162, 1));
        assert!(format_show_error_res(0x2A2).contains("2162-0001 (Result 0x2a2)"));
        let ec = (12u64 << 32) | 2001u64;
        assert_eq!(
            format_show_error_code(ec),
            "online: game asks to show error 2001-0012"
        );
        assert_eq!(
            format_show_error_variant(None),
            "online: game asks to show an error (no variant)"
        );
        let mut v1 = [0u8; 16];
        v1[0] = 1;
        v1[4..8].copy_from_slice(&0x2A2u32.to_le_bytes());
        assert!(format_show_error_variant(Some(&v1)).contains("2162-0001 (Result 0x2a2)"));
        let mut v2 = [0u8; 16];
        v2[0] = 2;
        v2[4..8].copy_from_slice(&2123u32.to_le_bytes());
        v2[8..12].copy_from_slice(&4567u32.to_le_bytes());
        assert_eq!(
            format_show_error_variant(Some(&v2)),
            "online: game asks to show error 2123-4567"
        );
        let mut v3 = [0u8; 16];
        v3[0] = 3;
        assert!(format_show_error_variant(Some(&v3)).contains("variant 00000003"));

        assert_eq!(valid_country_code("DE"), Some(*b"DE"));
        assert_eq!(valid_country_code("de"), None);
        assert_eq!(valid_country_code("DEU"), None);
        assert_eq!(valid_country_code("D1"), None);
        assert_eq!(clean_installed_version(Some("13.0.5")), Some("13.0.5"));
        assert_eq!(clean_installed_version(Some("1234567890123456")), None);
        assert_eq!(clean_installed_version(Some("")), None);
        assert_eq!(clean_installed_version(Some("1.0a")), None);
    }

    #[test]
    fn ffi_renewal_accepts_null_and_valid_tokens() {
        let _guard = crate::online::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            nxhost_nextendo_token(std::ptr::null());
            nxhost_online_id_token(std::ptr::null());
            nxhost_nextendo_token(c"ffi.game.token".as_ptr());
            nxhost_online_id_token(c"eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiI3In0.c2ln".as_ptr());
        }
        let st = lock_account();
        assert_eq!(st.nex, "ffi.game.token");
        assert_eq!(st.id_tok, "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiI3In0.c2ln");
        assert!(st.renewed && st.id_renewed);
    }
}
