// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Conditional Frostbite reflection setting parser and live runtime applier (`DM_FB_SET`).
//!
//! Parses specs of the form `[<COND>?]<Class>.<Field>=<f|i|b|?>` (comma-separated),
//! scans relocated AArch64 `main` modules for Frostbite reflection class records and
//! instance-cache lookups, writes/restores typed fields safely via host callbacks,
//! and logs original/updated values.

use core::ffi::{CStr, c_char, c_void};
use std::collections::HashMap;
use std::ffi::CString;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};

/// Typed reflection setting value or query (`?`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FbSettingVal {
    /// 32-bit word (`f<float>` bit pattern or `i<i32>` cast to `u32`).
    Word(u32),
    /// Boolean byte (`b0` or `b1`).
    Byte(u8),
    /// Query-only entry (`?`) that logs the current value without writing.
    Ask,
}

impl FbSettingVal {
    /// Format a value for diagnostic logging.
    pub fn format_display(self) -> String {
        match self {
            Self::Word(w) => format!(
                "{w:#x} (f {}, i {}, b {})",
                f32::from_bits(w),
                w as i32,
                w & 0xff
            ),
            Self::Byte(b) => b.to_string(),
            Self::Ask => String::from("?"),
        }
    }
}

/// Parsed specification result separating accepted entries from malformed tokens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FbSetSpec {
    pub wanted: HashMap<String, FbSettingVal>,
    pub invalid: Vec<String>,
}

/// Parse a comma-separated `[<COND>?]<Class>.<Field>=<f|i|b|?>` specification.
///
/// `is_enabled` evaluates optional `<COND>?` guards (for example a config option
/// flag). Entries whose guard evaluates to `false` are silently skipped rather
/// than reported as invalid.
pub fn parse_fb_set_spec(spec: &str, is_enabled: impl Fn(&str) -> bool) -> FbSetSpec {
    let mut wanted = HashMap::new();
    let mut invalid = Vec::new();
    for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let eq = entry.find('=').unwrap_or(0);
        let (cond, rest) = match entry[..eq].split_once('?') {
            Some((c, _)) => (Some(c.trim()), &entry[c.len() + 1..]),
            None => (None, entry),
        };
        let parsed = rest
            .split_once('=')
            .filter(|(k, _)| {
                k.split_once('.')
                    .is_some_and(|(class, field)| !class.is_empty() && !field.is_empty())
            })
            .and_then(|(k, v)| {
                let tail = v.get(1..).unwrap_or("");
                let val = match v.get(..1)? {
                    "?" if tail.is_empty() => FbSettingVal::Ask,
                    "f" => FbSettingVal::Word(
                        tail.parse::<f32>()
                            .ok()
                            .filter(|x| x.is_finite())?
                            .to_bits(),
                    ),
                    "i" => FbSettingVal::Word(tail.parse::<i32>().ok()? as u32),
                    "b" => FbSettingVal::Byte(tail.parse::<u8>().ok().filter(|x| *x < 2)?),
                    _ => return None,
                };
                Some((k.trim(), val))
            });
        match parsed {
            None => invalid.push(entry.to_string()),
            Some((key, val)) => {
                if cond.is_none_or(&is_enabled) {
                    wanted.insert(key.to_string(), val);
                }
            }
        }
    }
    FbSetSpec { wanted, invalid }
}

/// Decode an AArch64 `adrp x<reg>, #page` + `add x<reg>, x<reg>, #off` instruction pair
/// at word index `word_idx` into `(reg, target_offset)`.
pub fn decode_aarch64_adrp_add(word_idx: usize, adrp: u32, add: u32) -> Option<(u32, u64)> {
    let reg = adrp & 31;
    if adrp & 0x9f00_0000 != 0x9000_0000
        || add & 0xffc0_0000 != 0x9100_0000
        || (add & 31) != reg
        || ((add >> 5) & 31) != reg
    {
        return None;
    }
    let imm_lo = (adrp >> 29) & 3;
    let imm_hi = (adrp >> 5) & 0x7ffff;
    let imm = (((imm_hi << 2) | imm_lo) << 11) as i32 >> 11;
    let pc_page = (word_idx as i64 * 4) & !0xfff;
    let add_imm = ((add >> 10) & 0xfff) as i64;
    let target = pc_page + (imm as i64) * 4096 + add_imm;
    u64::try_from(target).ok().map(|v| (reg, v))
}

/// Relocated `main` module geometry passed from `crates/rt-horizon/src/host_os/fps_lock.rs`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnFbMainImage {
    pub base: usize,
    pub text_end: usize,
    pub ro_off: usize,
    pub len: usize,
    pub span: usize,
}

/// Frostbite `SimulationTimeSettings` reflection match returned to `crates/rt-horizon/src/host_os/fps_lock/frostbite.rs`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnFbSimTimeFound {
    pub rec_off: u64,
    pub ti_off: u64,
    pub off_rate: u32,
    pub off_max: u32,
    pub ncache: u32,
    pub cache: [u64; 8],
}

/// Safe guest-memory read callback (`0` on success, non-zero on invalid address).
pub type PnFbMemReadFn =
    Option<unsafe extern "C" fn(addr: u64, out: *mut c_void, len: usize) -> i32>;

/// Pre-write guest-memory hook (`dm_guest_write_prepare`).
pub type PnFbWritePrepFn = Option<unsafe extern "C" fn(addr: *mut c_void, len: usize)>;

/// Environment lookup callback (`pn_env_get`); returns NUL-terminated string or null.
pub type PnFbEnvGetFn = Option<unsafe extern "C" fn(name: *const c_char) -> *const c_char>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    off: u64,
    ti: u64,
    caches: Vec<u64>,
}

impl PnFbMainImage {
    unsafe fn u64_at(&self, o: usize) -> u64 {
        // SAFETY: caller ensures `o + 8 <= self.len` within the relocated image.
        unsafe { ((self.base + o) as *const u64).read_unaligned() }
    }

    unsafe fn op_at(&self, i: usize) -> u32 {
        // SAFETY: caller ensures `i * 4 + 4 <= self.text_end <= self.len`.
        unsafe { ((self.base + i * 4) as *const u32).read_unaligned() }
    }

    fn ptr_offset(&self, p: u64, room: usize) -> Option<usize> {
        usize::try_from(p)
            .ok()?
            .checked_sub(self.base)
            .filter(|o| o.checked_add(room).is_some_and(|e| e <= self.len))
    }

    unsafe fn cstr_eq(&self, p: u64, s: &str) -> bool {
        self.ptr_offset(p, s.len() + 1).is_some_and(|o| {
            // SAFETY: `ptr_offset` verified `[o, o + s.len() + 1)` lies in `self.len`.
            let b =
                unsafe { core::slice::from_raw_parts((self.base + o) as *const u8, s.len() + 1) };
            &b[..s.len()] == s.as_bytes() && b[s.len()] == 0
        })
    }

    unsafe fn pair(&self, i: usize) -> Option<(u32, u64)> {
        // SAFETY: caller bounds `i + 1 < self.text_end / 4`.
        let (adrp, add) = unsafe { (self.op_at(i), self.op_at(i + 1)) };
        decode_aarch64_adrp_add(i, adrp, add)
    }

    fn is_valid(&self) -> bool {
        self.base != 0
            && self.text_end >= 16
            && self.text_end <= self.len
            && self.ro_off < self.len
            && self.len >= 0x48
            && self.len <= self.span
            && self.base.checked_add(self.span).is_some()
    }

    unsafe fn find_registration<T: Copy>(&self, recs: &[(u64, T)]) -> Option<(u64, T, u64)> {
        let n_words = self.text_end / 4;
        if n_words < 4 {
            return None;
        }
        (0..n_words - 3).find_map(|i| {
            let (r, v) = unsafe { self.pair(i)? };
            let &(rec_off, payload) = recs.iter().find(|x| x.0 == v)?;
            let st = unsafe { self.op_at(i + 2) };
            if st & 0xffff_fc00 != 0xf900_0000 || st & 31 != r {
                return None;
            }
            let xt = (st >> 5) & 31;
            (i.saturating_sub(6)..i)
                .rev()
                .find_map(|k| unsafe { self.pair(k) }.filter(|p| p.0 == xt))
                .map(|p| (rec_off, payload, p.1))
        })
    }

    unsafe fn find_caches(&self, ti: u64, limit: usize) -> Vec<u64> {
        let n_words = self.text_end / 4;
        let mut caches = Vec::new();
        if n_words <= 20 || limit == 0 {
            return caches;
        }
        for i in 8..n_words - 12 {
            if caches.len() >= limit {
                break;
            }
            if unsafe { self.pair(i) } != Some((1, ti)) {
                continue;
            }
            for k in i - 8..i + 10 {
                if let Some((2, c)) = unsafe { self.pair(k) }
                    && usize::try_from(c).is_ok_and(|u| u.saturating_add(8) <= self.span)
                    && !caches.contains(&c)
                {
                    caches.push(c);
                    break;
                }
            }
        }
        caches
    }

    /// Locate a Frostbite reflected `(class, field)` offset, its type info, and its lookup caches.
    unsafe fn find_place(&self, class: &str, field: &str) -> Option<Place> {
        if !self.is_valid() {
            return None;
        }
        let mut recs = Vec::new();
        let ro_start = self.ro_off.next_multiple_of(8);
        let ro_end = self.len.saturating_sub(0x47);
        for o in (ro_start..ro_end).step_by(8) {
            // SAFETY: `o + 0x48 <= self.len`.
            if !unsafe { self.cstr_eq(self.u64_at(o), class) } {
                continue;
            }
            // SAFETY: `o + 0x48 <= self.len`.
            let Some(mut f) = self.ptr_offset(unsafe { self.u64_at(o + 0x40) }, 0x20) else {
                continue;
            };
            while f + 0x20 <= self.len && self.ptr_offset(unsafe { self.u64_at(f) }, 1).is_some() {
                if unsafe { self.cstr_eq(self.u64_at(f), field) } {
                    let off = unsafe { self.u64_at(f + 0x10) } & 0xffff_ffff;
                    recs.push((o as u64, off));
                    break;
                }
                f += 0x20;
            }
        }
        if recs.is_empty() {
            return None;
        }
        let (_, off, ti) = unsafe { self.find_registration(&recs)? };
        let caches = unsafe { self.find_caches(ti, usize::MAX) };
        if caches.is_empty() {
            return None;
        }
        Some(Place { off, ti, caches })
    }

    /// Locate Frostbite's `SimulationTimeSettings` (`ForceSimRate`, `MaxSimFps`).
    /// Returns `(1, found)` on success, `(0, _)` when the class string is absent (not Frostbite),
    /// `(-1, _)` when fields are missing, `(-2, _)` when type info is missing, or `(-3, _)` when
    /// no instance cache lookups are found.
    unsafe fn find_sim_time(&self) -> (i32, PnFbSimTimeFound) {
        let mut out = PnFbSimTimeFound::default();
        if !self.is_valid() {
            return (0, out);
        }
        // SAFETY: `is_valid` verified `self.ro_off < self.len <= self.span`.
        let ro = unsafe {
            core::slice::from_raw_parts(
                (self.base + self.ro_off) as *const u8,
                self.len - self.ro_off,
            )
        };
        const NEEDLE: &[u8] = b"\0SimulationTimeSettings\0";
        let Some(pos) = ro.windows(NEEDLE.len()).position(|w| w == NEEDLE) else {
            return (0, out);
        };
        let name_ptr = (self.base + self.ro_off + pos + 1) as u64;
        let ro_start = self.ro_off.next_multiple_of(8);
        let ro_end = self.len.saturating_sub(0x47);
        let mut recs = Vec::new();
        for o in (ro_start..ro_end).step_by(8) {
            if unsafe { self.u64_at(o) } != name_ptr {
                continue;
            }
            let Some(mut f) = self.ptr_offset(unsafe { self.u64_at(o + 0x40) }, 0x20) else {
                continue;
            };
            let (mut off_rate, mut off_max) = (0u32, 0u32);
            while f + 0x20 <= self.len && self.ptr_offset(unsafe { self.u64_at(f) }, 1).is_some() {
                let fn_ptr = unsafe { self.u64_at(f) };
                let off = (unsafe { self.u64_at(f + 0x10) } & 0xffff_ffff) as u32;
                if unsafe { self.cstr_eq(fn_ptr, "ForceSimRate") } {
                    off_rate = off;
                } else if unsafe { self.cstr_eq(fn_ptr, "MaxSimFps") } {
                    off_max = off;
                }
                f += 0x20;
            }
            if off_rate != 0 && off_max != 0 {
                recs.push((o as u64, (off_rate, off_max)));
                break;
            }
        }
        if recs.is_empty() {
            return (-1, out);
        }
        let Some((rec_off, (off_rate, off_max), ti_off)) =
            (unsafe { self.find_registration(&recs) })
        else {
            return (-2, out);
        };
        let caches = unsafe { self.find_caches(ti_off, out.cache.len()) };
        if caches.is_empty() {
            return (-3, out);
        }
        out.rec_off = rec_off;
        out.ti_off = ti_off;
        out.off_rate = off_rate;
        out.off_max = off_max;
        out.ncache = caches.len() as u32;
        for (dst, src) in out.cache.iter_mut().zip(caches) {
            *dst = src;
        }
        (1, out)
    }
}

#[derive(Default)]
struct FbState {
    tick: u64,
    spec: String,
    want: HashMap<String, FbSettingVal>,
    /// `None` = scan in flight, `Some(None)` = not found, `Some(Some(p))` = located.
    place: HashMap<String, Option<Option<Place>>>,
    had: HashMap<(String, u64), FbSettingVal>,
    logged: HashMap<String, u8>,
}

static STATE: Mutex<Option<FbState>> = Mutex::new(None);

fn read_bytes<const N: usize>(
    mem_read: unsafe extern "C" fn(u64, *mut c_void, usize) -> i32,
    addr: u64,
) -> Option<[u8; N]> {
    if addr < 0x1000 {
        return None;
    }
    let mut buf = [0u8; N];
    // SAFETY: `buf` is valid for `N` writable bytes.
    let rc = unsafe { mem_read(addr, buf.as_mut_ptr().cast(), N) };
    (rc == 0).then_some(buf)
}

unsafe fn write_val(
    write_prep: Option<unsafe extern "C" fn(*mut c_void, usize)>,
    addr: u64,
    val: FbSettingVal,
) {
    match val {
        FbSettingVal::Word(w) => {
            if let Some(prep) = write_prep {
                unsafe { prep(addr as *mut c_void, 4) };
            }
            if addr & 3 == 0 {
                // SAFETY: `addr` is 4-byte aligned and points to a verified writable 32-bit field.
                unsafe { (*(addr as *const AtomicU32)).store(w, Relaxed) };
            } else {
                // SAFETY: unaligned fallback writes byte-by-byte atomically without misaligned AtomicU32 UB.
                for (i, b) in w.to_le_bytes().into_iter().enumerate() {
                    unsafe { (*((addr + i as u64) as *const AtomicU8)).store(b, Relaxed) };
                }
            }
        }
        FbSettingVal::Byte(b) => {
            if let Some(prep) = write_prep {
                unsafe { prep(addr as *mut c_void, 1) };
            }
            // SAFETY: caller verified `addr` points to a readable/writable reflected 8-bit field.
            unsafe { (*(addr as *const AtomicU8)).store(b, Relaxed) };
        }
        FbSettingVal::Ask => {}
    }
}

fn env_str(env_get: unsafe extern "C" fn(*const c_char) -> *const c_char, name: &str) -> String {
    let Ok(cname) = CString::new(name) else {
        return String::new();
    };
    // SAFETY: `cname` is NUL-terminated; callback returns null or NUL-terminated string.
    let ptr = unsafe { env_get(cname.as_ptr()) };
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: non-null string returned by `pn_env_get`.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn tick_inner(
    main_img: Option<PnFbMainImage>,
    env_get: unsafe extern "C" fn(*const c_char) -> *const c_char,
    mem_read: unsafe extern "C" fn(u64, *mut c_void, usize) -> i32,
    write_prep: Option<unsafe extern "C" fn(*mut c_void, usize)>,
    sync_scan: bool,
) {
    let Ok(mut guard) = STATE.try_lock() else {
        return;
    };
    let s = guard.get_or_insert_with(FbState::default);
    s.tick = s.tick.wrapping_add(1);
    if s.tick % 32 == 1 {
        let env = env_str(env_get, "DM_FB_SET");
        if env.is_empty() && s.spec.is_empty() {
            return;
        }
        let parsed = parse_fb_set_spec(&env, |cond| env_str(env_get, cond) == "1");
        if env != s.spec {
            for b in &parsed.invalid {
                eprintln!("[dm] [RED] DM_FB_SET: {b} is not <Class>.<Field>=<f|i|b><value>");
            }
        }
        for ((k, a), v) in s
            .had
            .iter()
            .filter(|((k, _), _)| matches!(parsed.wanted.get(k), None | Some(FbSettingVal::Ask)))
        {
            if read_bytes::<1>(mem_read, *a).is_some() {
                // SAFETY: `*a` was previously read and written as a valid reflected field.
                unsafe { write_val(write_prep, *a, *v) };
                eprintln!("[dm] DM_FB_SET: {k} back to the game's own");
            }
        }
        s.had
            .retain(|(k, _), _| !matches!(parsed.wanted.get(k), None | Some(FbSettingVal::Ask)));
        for (k, v) in &parsed.wanted {
            if s.want.get(k) != Some(v) {
                s.logged.remove(k);
            }
        }
        s.spec = env;
        s.want = parsed.wanted;
    }
    if s.want.is_empty() {
        return;
    }
    let Some(im) = main_img else {
        return;
    };
    let new_keys: Vec<String> = s
        .want
        .keys()
        .filter(|k| !s.place.contains_key(*k))
        .cloned()
        .collect();
    if !new_keys.is_empty() {
        for k in &new_keys {
            s.place.insert(k.clone(), None);
        }
        if sync_scan {
            for k in new_keys {
                let (c, f) = k.split_once('.').unwrap_or(("", ""));
                let p = unsafe { im.find_place(c, f) };
                s.place.insert(k, Some(p));
            }
        } else {
            let _ = std::thread::Builder::new()
                .name(String::from("fb-set-scan"))
                .spawn(move || {
                    for k in new_keys {
                        let Some((c, f)) = k.split_once('.') else {
                            continue;
                        };
                        let p = unsafe { im.find_place(c, f) };
                        match &p {
                            Some(p) => eprintln!(
                                "[dm] DM_FB_SET: {k} at +{:#x}, type info main+{:#x}, {} instance caches",
                                p.off,
                                p.ti,
                                p.caches.len()
                            ),
                            None => eprintln!("[dm] [RED] DM_FB_SET: {k}: not found in this game"),
                        }
                        if let Ok(mut g) = STATE.lock()
                            && let Some(st) = g.as_mut()
                        {
                            st.place.insert(k, Some(p));
                        }
                    }
                });
        }
    }
    let FbState {
        want,
        place,
        had,
        logged,
        ..
    } = s;
    for (k, v) in want.iter() {
        let Some(Some(Some(p))) = place.get(k) else {
            continue;
        };
        for c in &p.caches {
            let Some(inst) = read_bytes::<8>(mem_read, im.base as u64 + *c).map(u64::from_le_bytes)
            else {
                continue;
            };
            if inst == 0
                || read_bytes::<8>(mem_read, inst.wrapping_add(8)).map(u64::from_le_bytes)
                    != Some(im.base as u64 + p.ti)
            {
                continue;
            }
            let a = inst.wrapping_add(p.off);
            let now = match v {
                FbSettingVal::Byte(_) => {
                    read_bytes::<1>(mem_read, a).map(|b| FbSettingVal::Byte(b[0]))
                }
                _ => {
                    read_bytes::<4>(mem_read, a).map(|b| FbSettingVal::Word(u32::from_le_bytes(b)))
                }
            };
            let Some(now) = now.filter(|n| n != v) else {
                continue;
            };
            let n = logged.entry(k.clone()).or_default();
            if *n < if *v == FbSettingVal::Ask { 1 } else { 4 } {
                *n += 1;
                if *v == FbSettingVal::Ask {
                    eprintln!("[dm] DM_FB_SET: {k} is {}", now.format_display());
                } else {
                    eprintln!(
                        "[dm] DM_FB_SET: {k} {} to {}",
                        now.format_display(),
                        v.format_display()
                    );
                }
            }
            if *v != FbSettingVal::Ask {
                had.entry((k.clone(), a)).or_insert(now);
                // SAFETY: `a` matched Frostbite's verified instance type-info and read cleanly.
                unsafe { write_val(write_prep, a, *v) };
            }
        }
    }
}

/// Locate Frostbite's `SimulationTimeSettings` (`ForceSimRate`, `MaxSimFps`), its
/// type info, and up to 8 instance-cache offsets in `main_img`.
///
/// Returns `1` if found, `0` if not a Frostbite image (or null input), `-1` if the class
/// was found without both fields, `-2` if type info was not found, or `-3` if no lookup
/// caches were found.
///
/// # Safety
/// `main_img` and `out` must be null or point to valid memory; `main_img`'s backing image
/// must remain mapped for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_fb_find_sim_time(
    main_img: *const PnFbMainImage,
    out: *mut PnFbSimTimeFound,
) -> i32 {
    let (Some(img), Some(dst)) = (unsafe { main_img.as_ref() }, unsafe { out.as_mut() }) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let (rc, found) = unsafe { img.find_sim_time() };
        *dst = found;
        rc
    }))
    .unwrap_or(0)
}

/// Per-frame `DM_FB_SET` tick called from `crates/rt-horizon/src/host_os/fps_lock/frostbite.rs`.
///
/// Re-reads `DM_FB_SET` via `env_get` every 32 frames, scans `main_img` on a background thread
/// for any newly requested `<Class>.<Field>` entries, applies matching values to live instances,
/// and restores original values when entries are cleared or changed to `?`.
///
/// # Safety
/// `main_img` is null or points to a valid relocated `main` descriptor whose memory remains
/// mapped for the process lifetime; callbacks must be safe to call from the host frame thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_fb_set_tick(
    main_img: *const PnFbMainImage,
    env_get: PnFbEnvGetFn,
    mem_read: PnFbMemReadFn,
    write_prep: PnFbWritePrepFn,
) {
    let (Some(env_get), Some(mem_read)) = (env_get, mem_read) else {
        return;
    };
    // SAFETY: caller guarantees null or valid descriptor pointer.
    let img = unsafe { main_img.as_ref() }.copied();
    let _ = catch_unwind(AssertUnwindSafe(|| {
        tick_inner(img, env_get, mem_read, write_prep, false);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn parses_conditional_typed_entries_and_rejects_malformed() {
        let parsed = parse_fb_set_spec(
            "CrowdSettings.LodScale=f2.5, DM_X?A.B=i-3,DM_Y?C.D=b1,E.F=?,A.=i1,G.H=b2,I=f1,J.K=f1e99,L.M=?x",
            |cond| cond == "DM_X",
        );
        assert_eq!(
            parsed.wanted,
            HashMap::from([
                (
                    "CrowdSettings.LodScale".into(),
                    FbSettingVal::Word(2.5f32.to_bits())
                ),
                ("A.B".into(), FbSettingVal::Word(-3i32 as u32)),
                ("E.F".into(), FbSettingVal::Ask),
            ])
        );
        assert_eq!(
            parsed.invalid,
            vec!["A.=i1", "G.H=b2", "I=f1", "J.K=f1e99", "L.M=?x"]
        );
    }

    #[test]
    fn decode_aarch64_adrp_add_resolves_positive_and_negative_page_offsets() {
        // adrp x1, +0x2000 from PC=0x1000 (word_idx=0x400): page=0x1000, imm=+2 -> 0x3000
        let adrp_pos = 0x9000_0001u32 | (2u32 << 29);
        let add_pos = 0x9100_0021u32 | (0x120u32 << 10);
        assert_eq!(
            decode_aarch64_adrp_add(0x400, adrp_pos, add_pos),
            Some((1, 0x3120))
        );

        let add_wrong_reg = 0x9100_0022u32 | (0x120u32 << 10);
        assert_eq!(
            decode_aarch64_adrp_add(0x400, adrp_pos, add_wrong_reg),
            None
        );
    }

    fn enc_adrp(word_idx: usize, reg: u32, target: usize) -> u32 {
        let pc_page = (word_idx * 4) & !0xfff;
        let target_page = target & !0xfff;
        let imm = ((target_page as isize - pc_page as isize) >> 12) as i32;
        let imm_u = (imm as u32) & 0x1fffff;
        let immlo = imm_u & 3;
        let immhi = (imm_u >> 2) & 0x7ffff;
        0x9000_0000 | (immlo << 29) | (immhi << 5) | (reg & 31)
    }

    fn enc_add(reg: u32, target: usize) -> u32 {
        let off = (target & 0xfff) as u32;
        0x9100_0000 | (off << 10) | ((reg & 31) << 5) | (reg & 31)
    }

    fn enc_str_zero(src_reg: u32, dst_reg: u32) -> u32 {
        0xf900_0000 | ((dst_reg & 31) << 5) | (src_reg & 31)
    }

    thread_local! {
        static TEST_ENV: RefCell<HashMap<String, CString>> = RefCell::new(HashMap::new());
    }

    static TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

    unsafe extern "C" fn test_env_get(name: *const c_char) -> *const c_char {
        let key = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        TEST_ENV.with(|m| {
            m.borrow()
                .get(key.as_ref())
                .map_or(core::ptr::null(), |s| s.as_ptr())
        })
    }

    unsafe extern "C" fn test_mem_read(addr: u64, out: *mut c_void, len: usize) -> i32 {
        unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, out.cast::<u8>(), len) };
        0
    }

    #[test]
    fn synthetic_frostbite_image_finds_writes_and_restores_setting() {
        // Build a 16 KiB aligned synthetic AArch64 module:
        //   0x0000..0x1000: .text (registration + cache lookup)
        //   0x1000..0x2000: .rodata (strings, field record, class record)
        //   0x2000..0x3000: .data (type info at 0x2000, instance cache at 0x2080)
        let mut buf = vec![0u8; 0x3000];
        let base = buf.as_ptr() as usize;

        let cls_off = 0x1000usize;
        let fld_off = 0x1040usize;
        let flist_off = 0x1100usize;
        let rec_off = 0x1200usize;
        let ti_off = 0x2000usize;
        let cache_off = 0x2080usize;

        buf[cls_off..cls_off + 19].copy_from_slice(b"GameRenderSettings\0");
        buf[fld_off..fld_off + 20].copy_from_slice(b"ResolutionScaleMax\0\0");
        // Field record at 0x1100: [name_ptr, hash, field_offset=0x18, type_ptr]
        buf[flist_off..flist_off + 8].copy_from_slice(&((base + fld_off) as u64).to_le_bytes());
        buf[flist_off + 0x10..flist_off + 0x18].copy_from_slice(&0x18u64.to_le_bytes());
        // Class record at 0x1200: [class_name_ptr, ..., +0x40: field_list_ptr]
        buf[rec_off..rec_off + 8].copy_from_slice(&((base + cls_off) as u64).to_le_bytes());
        buf[rec_off + 0x40..rec_off + 0x48]
            .copy_from_slice(&((base + flist_off) as u64).to_le_bytes());

        // Synthetic Frostbite settings object with type_info at +8 and float field at +0x18 = 1.0f
        let mut inst = [0u8; 64];
        inst[8..16].copy_from_slice(&((base + ti_off) as u64).to_le_bytes());
        inst[0x18..0x1c].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
        let inst_addr = inst.as_ptr() as u64;
        buf[cache_off..cache_off + 8].copy_from_slice(&inst_addr.to_le_bytes());

        // Registration in .text:
        //   word 4..5: adrp/add x8, ti_off
        //   word 6..7: adrp/add x9, rec_off
        //   word 8:    str x9, [x8]
        let mut put_op = |w: usize, op: u32| {
            buf[w * 4..w * 4 + 4].copy_from_slice(&op.to_le_bytes());
        };
        put_op(4, enc_adrp(4, 8, ti_off));
        put_op(5, enc_add(8, ti_off));
        put_op(6, enc_adrp(6, 9, rec_off));
        put_op(7, enc_add(9, rec_off));
        put_op(8, enc_str_zero(9, 8));
        // Lookup in .text:
        //   word 20..21: adrp/add x1, ti_off
        //   word 22..23: adrp/add x2, cache_off
        put_op(20, enc_adrp(20, 1, ti_off));
        put_op(21, enc_add(1, ti_off));
        put_op(22, enc_adrp(22, 2, cache_off));
        put_op(23, enc_add(2, cache_off));

        let img = PnFbMainImage {
            base,
            text_end: 0x1000,
            ro_off: 0x1000,
            len: 0x2000,
            span: 0x3000,
        };

        // Reset global state for test isolation.
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *STATE.lock().unwrap() = None;
        TEST_ENV.with(|m| {
            let mut m = m.borrow_mut();
            m.clear();
            m.insert(
                "DM_FB_SET".into(),
                CString::new("DM_OPT?GameRenderSettings.ResolutionScaleMax=f0.7").unwrap(),
            );
            m.insert("DM_OPT".into(), CString::new("1").unwrap());
        });

        // Tick 1 parses spec, scans synchronously, and writes 0.7f into inst+0x18.
        tick_inner(Some(img), test_env_get, test_mem_read, None, true);
        let got = f32::from_bits(u32::from_le_bytes(inst[0x18..0x1c].try_into().unwrap()));
        assert!((got - 0.7).abs() < 1e-6, "expected 0.7, got {got}");

        // Turning off DM_OPT restores original 1.0f on the next 32-frame poll.
        TEST_ENV.with(|m| {
            m.borrow_mut()
                .insert("DM_OPT".into(), CString::new("0").unwrap());
        });
        for _ in 0..32 {
            tick_inner(Some(img), test_env_get, test_mem_read, None, true);
        }
        let restored = f32::from_bits(u32::from_le_bytes(inst[0x18..0x1c].try_into().unwrap()));
        assert!(
            (restored - 1.0).abs() < 1e-6,
            "expected restored 1.0, got {restored}"
        );
        *STATE.lock().unwrap() = None;
    }

    #[test]
    fn find_place_rejects_out_of_bounds_text_end_and_len() {
        let buf = [0u8; 0x200];
        let base = buf.as_ptr() as usize;
        // text_end > len must be rejected before any pointer read.
        let bad_text_end = PnFbMainImage {
            base,
            text_end: 0x300,
            ro_off: 0x100,
            len: 0x200,
            span: 0x200,
        };
        assert!(!bad_text_end.is_valid());
        assert!(unsafe { bad_text_end.find_place("A", "B") }.is_none());
        assert_eq!(unsafe { bad_text_end.find_sim_time() }.0, 0);

        // len > span must be rejected.
        let bad_len = PnFbMainImage {
            base,
            text_end: 0x100,
            ro_off: 0x100,
            len: 0x200,
            span: 0x180,
        };
        assert!(!bad_len.is_valid());
        assert!(unsafe { bad_len.find_place("A", "B") }.is_none());

        // ro_off >= len and address overflow must be rejected.
        let bad_ro = PnFbMainImage {
            base,
            text_end: 0x100,
            ro_off: 0x200,
            len: 0x200,
            span: 0x200,
        };
        assert!(!bad_ro.is_valid());
        let overflow = PnFbMainImage {
            base: usize::MAX - 0x40,
            text_end: 0x20,
            ro_off: 0x20,
            len: 0x100,
            span: 0x100,
        };
        assert!(!overflow.is_valid());
    }

    #[test]
    fn write_val_handles_aligned_and_unaligned_word_writes() {
        #[repr(align(8))]
        struct Buf([u8; 16]);
        let mut buf = Buf([0u8; 16]);
        let base = buf.0.as_mut_ptr() as u64;

        // 4-byte aligned word write at +4.
        unsafe { write_val(None, base + 4, FbSettingVal::Word(0x1234_5678)) };
        assert_eq!(&buf.0[4..8], &0x1234_5678u32.to_le_bytes());

        // Unaligned word write at +1 must not cast to misaligned AtomicU32.
        unsafe { write_val(None, base + 1, FbSettingVal::Word(0xdead_beef)) };
        assert_eq!(&buf.0[1..5], &0xdead_beefu32.to_le_bytes());

        // Byte write at +11 and Ask no-op.
        unsafe { write_val(None, base + 11, FbSettingVal::Byte(1)) };
        assert_eq!(buf.0[11], 1);
        unsafe { write_val(None, base + 11, FbSettingVal::Ask) };
        assert_eq!(buf.0[11], 1);
    }

    #[test]
    fn find_sim_time_locates_force_sim_rate_and_max_sim_fps() {
        let mut buf = vec![0u8; 0x3000];
        let base = buf.as_ptr() as usize;

        let cls_off = 0x1001usize; // preceded by NUL at 0x1000
        let fld1_off = 0x1040usize;
        let fld2_off = 0x1060usize;
        let flist_off = 0x1100usize;
        let rec_off = 0x1200usize;
        let ti_off = 0x2000usize;
        let cache_off = 0x2080usize;

        let img = PnFbMainImage {
            base,
            text_end: 0x1000,
            ro_off: 0x1000,
            len: 0x2000,
            span: 0x3000,
        };
        let mut out = PnFbSimTimeFound::default();
        // Empty image -> not Frostbite (0).
        assert_eq!(unsafe { pn_mem_fb_find_sim_time(&img, &mut out) }, 0);

        // Add class string only -> missing fields (-1).
        buf[cls_off..cls_off + 23].copy_from_slice(b"SimulationTimeSettings\0");
        assert_eq!(unsafe { pn_mem_fb_find_sim_time(&img, &mut out) }, -1);

        // Add both fields and class record -> missing type info (-2).
        buf[fld1_off..fld1_off + 13].copy_from_slice(b"ForceSimRate\0");
        buf[fld2_off..fld2_off + 10].copy_from_slice(b"MaxSimFps\0");
        buf[flist_off..flist_off + 8].copy_from_slice(&((base + fld1_off) as u64).to_le_bytes());
        buf[flist_off + 0x10..flist_off + 0x18].copy_from_slice(&0x24u64.to_le_bytes());
        buf[flist_off + 0x20..flist_off + 0x28]
            .copy_from_slice(&((base + fld2_off) as u64).to_le_bytes());
        buf[flist_off + 0x30..flist_off + 0x38].copy_from_slice(&0x28u64.to_le_bytes());
        buf[rec_off..rec_off + 8].copy_from_slice(&((base + cls_off) as u64).to_le_bytes());
        buf[rec_off + 0x40..rec_off + 0x48]
            .copy_from_slice(&((base + flist_off) as u64).to_le_bytes());
        assert_eq!(unsafe { pn_mem_fb_find_sim_time(&img, &mut out) }, -2);

        // Add registration -> missing caches (-3).
        let put_op = |buf: &mut [u8], w: usize, op: u32| {
            buf[w * 4..w * 4 + 4].copy_from_slice(&op.to_le_bytes());
        };
        put_op(&mut buf, 4, enc_adrp(4, 8, ti_off));
        put_op(&mut buf, 5, enc_add(8, ti_off));
        put_op(&mut buf, 6, enc_adrp(6, 9, rec_off));
        put_op(&mut buf, 7, enc_add(9, rec_off));
        put_op(&mut buf, 8, enc_str_zero(9, 8));
        assert_eq!(unsafe { pn_mem_fb_find_sim_time(&img, &mut out) }, -3);

        // Add cache lookup -> found (1).
        put_op(&mut buf, 20, enc_adrp(20, 1, ti_off));
        put_op(&mut buf, 21, enc_add(1, ti_off));
        put_op(&mut buf, 22, enc_adrp(22, 2, cache_off));
        put_op(&mut buf, 23, enc_add(2, cache_off));
        assert_eq!(unsafe { pn_mem_fb_find_sim_time(&img, &mut out) }, 1);
        assert_eq!(out.rec_off, rec_off as u64);
        assert_eq!(out.ti_off, ti_off as u64);
        assert_eq!(out.off_rate, 0x24);
        assert_eq!(out.off_max, 0x28);
        assert_eq!(out.ncache, 1);
        assert_eq!(out.cache[0], cache_off as u64);
    }

    #[test]
    fn tick_enables_live_when_env_set_after_initial_empty_ticks() {
        let mut buf = vec![0u8; 0x3000];
        let base = buf.as_ptr() as usize;
        let (cls_off, fld_off, flist_off, rec_off, ti_off, cache_off) =
            (0x1000, 0x1040, 0x1100, 0x1200, 0x2000, 0x2080);
        buf[cls_off..cls_off + 14].copy_from_slice(b"CrowdSettings\0");
        buf[fld_off..fld_off + 9].copy_from_slice(b"LodScale\0");
        buf[flist_off..flist_off + 8].copy_from_slice(&((base + fld_off) as u64).to_le_bytes());
        buf[flist_off + 0x10..flist_off + 0x18].copy_from_slice(&0x10u64.to_le_bytes());
        buf[rec_off..rec_off + 8].copy_from_slice(&((base + cls_off) as u64).to_le_bytes());
        buf[rec_off + 0x40..rec_off + 0x48]
            .copy_from_slice(&((base + flist_off) as u64).to_le_bytes());
        let mut inst = [0u8; 32];
        inst[8..16].copy_from_slice(&((base + ti_off) as u64).to_le_bytes());
        inst[0x10..0x14].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
        buf[cache_off..cache_off + 8].copy_from_slice(&(inst.as_ptr() as u64).to_le_bytes());
        let mut put_op = |w: usize, op: u32| {
            buf[w * 4..w * 4 + 4].copy_from_slice(&op.to_le_bytes());
        };
        put_op(4, enc_adrp(4, 8, ti_off));
        put_op(5, enc_add(8, ti_off));
        put_op(6, enc_adrp(6, 9, rec_off));
        put_op(7, enc_add(9, rec_off));
        put_op(8, enc_str_zero(9, 8));
        put_op(20, enc_adrp(20, 1, ti_off));
        put_op(21, enc_add(1, ti_off));
        put_op(22, enc_adrp(22, 2, cache_off));
        put_op(23, enc_add(2, cache_off));
        let img = PnFbMainImage {
            base,
            text_end: 0x1000,
            ro_off: 0x1000,
            len: 0x2000,
            span: 0x3000,
        };

        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *STATE.lock().unwrap() = None;
        TEST_ENV.with(|m| m.borrow_mut().clear());
        // Tick 1 sees empty DM_FB_SET and must NOT permanently latch off.
        tick_inner(Some(img), test_env_get, test_mem_read, None, true);
        assert_eq!(
            f32::from_bits(u32::from_le_bytes(inst[0x10..0x14].try_into().unwrap())),
            1.0
        );

        // Live-enable DM_FB_SET after tick 1; must apply on the next 32-frame poll.
        TEST_ENV.with(|m| {
            m.borrow_mut().insert(
                "DM_FB_SET".into(),
                CString::new("CrowdSettings.LodScale=f0.5").unwrap(),
            );
        });
        for _ in 0..32 {
            tick_inner(Some(img), test_env_get, test_mem_read, None, true);
        }
        let got = f32::from_bits(u32::from_le_bytes(inst[0x10..0x14].try_into().unwrap()));
        assert!((got - 0.5).abs() < 1e-6, "expected live 0.5, got {got}");
        *STATE.lock().unwrap() = None;
    }
}
