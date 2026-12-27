// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Generic, data-driven runtime tuning gates driven by a pack's `pnk_tune.tsv` rule table.
//!
//! A pack declares build-ID-guarded tuning sites (distance scaling, shadow cascade range clamping,
//! density clamping/scaling) with no game IDs, game names, or shader keys compiled into the host.
//! When no rules are loaded for the active build, [`pn_pnk_tune_apply`] returns after one relaxed
//! atomic load.

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

/// Maximum number of bytes in the per-thread scratch copy used by `scale_f32_load`.
pub const PNK_TUNE_SCRATCH_SIZE: usize = 4096;
/// Maximum number of entries tracked in each bounded restore table.
pub const PNK_TUNE_RESTORE_CAP: usize = 16;
/// Maximum number of cascade splits supported (`n` in `1..=4`, i.e. up to 5 floats).
const MAX_CASCADE_COUNT: usize = 4;
const MAX_SPLIT_FLOATS: usize = MAX_CASCADE_COUNT + 1;
/// Upper bound for valid finite `f32` values in `scale_f32_load` and cascade split validation.
const MAX_VALID_F32: f32 = 100_000.0;
/// Maximum guest offset accepted for in-place `u32` / cascade rules.
const MAX_FIELD_OFF: u32 = 0x1_0000;
/// Highest general-purpose register restored on observation gate return (`x0..=x29`).
const MAX_GATE_REG: u8 = 29;
/// Maximum length of a tuning key name.
const MAX_KEY_LEN: usize = 32;
/// Exact length of a build ID string (32 ASCII hex characters).
const BUILD_ID_LEN: usize = 32;
/// Maximum rules loaded from a single TSV file (keeps table bounded).
const MAX_RULES: usize = 256;

/// Supported generic tuning operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    /// Read `f32` at `[r[reg] + off]`, write `v * pct / 100.0` to a 16-byte-aligned TLS scratch
    /// copy at `off`, and redirect `r[reg]` to that scratch copy without mutating the source.
    ScaleF32Load,
    /// Read cascade count `n = min(*(i32*)(base + off), *(i32*)(base + a))` (in `1..=4`) and
    /// `splits_ptr = *(u64*)(base + b)`, cache original splits in a bounded table keyed by `base`,
    /// cap `splits[n] <= range`, and linearly pull down inner splits exceeding their share.
    ClampCascadeSplitsF32,
    /// Clamp `u32` at `[r[reg] + off]` to `[min_v, upper]`, optionally remembering the original
    /// value when `a != 0`.
    ClampU32Field,
    /// Scale `u32` at `[r[reg] + off]` by `pct / 100` and clamp to `[min_v, max_v]`, remembering
    /// the original value when `a != 0` so repeated calls never compound.
    ScaleU32Field,
}

/// One validated row from `pnk_tune.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TuneRule {
    pub site_id: u16,
    pub build_id: String,
    pub kind: RuleKind,
    pub key: String,
    pub reg: u8,
    pub off: u32,
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub min_v: i32,
    pub max_v: i32,
    pub default_v: i32,
    /// Precomputed effective parameter (`override` or `default_v`) when in valid range.
    effective: Option<i32>,
}

impl TuneRule {
    /// Returns the allowed override range `(lo, hi)` for this rule.
    fn override_range(&self) -> (i32, i32) {
        match self.kind {
            RuleKind::ScaleF32Load | RuleKind::ClampCascadeSplitsF32 | RuleKind::ClampU32Field => {
                (self.min_v, self.max_v)
            }
            RuleKind::ScaleU32Field => {
                if self.b >= 0 && self.c >= self.b && self.c > 0 {
                    (self.b, self.c)
                } else {
                    (0, 400)
                }
            }
        }
    }

    fn resolve_effective(&self, overrides: &HashMap<String, i32>) -> Option<i32> {
        let (lo, hi) = self.override_range();
        let raw = overrides.get(&self.key).copied().unwrap_or(self.default_v);
        (raw >= lo && raw <= hi).then_some(raw)
    }
}

#[derive(Clone, Copy, Debug)]
struct CascadeEntry {
    site_id: u16,
    base: u64,
    splits_ptr: u64,
    count: usize,
    orig: [f32; MAX_SPLIT_FLOATS],
    last_written: [f32; MAX_SPLIT_FLOATS],
    stamp: u64,
}

#[derive(Clone, Copy, Debug)]
struct U32Entry {
    site_id: u16,
    addr: u64,
    orig: u32,
    last_written: u32,
    stamp: u64,
}

#[derive(Default)]
struct RestoreTables {
    stamp: u64,
    cascades: Vec<CascadeEntry>,
    u32s: Vec<U32Entry>,
}

impl RestoreTables {
    fn next_stamp(&mut self) -> u64 {
        self.stamp = self.stamp.wrapping_add(1);
        self.stamp
    }

    fn clear(&mut self) {
        self.cascades.clear();
        self.u32s.clear();
    }

    fn find_cascade(&self, site_id: u16, base: u64) -> Option<&CascadeEntry> {
        self.cascades
            .iter()
            .find(|e| e.site_id == site_id && e.base == base)
    }

    fn upsert_cascade(&mut self, entry: CascadeEntry) {
        if let Some(slot) = self
            .cascades
            .iter_mut()
            .find(|e| e.site_id == entry.site_id && e.base == entry.base)
        {
            *slot = entry;
            return;
        }
        if self.cascades.len() < PNK_TUNE_RESTORE_CAP {
            self.cascades.push(entry);
            return;
        }
        if let Some(oldest) = self.cascades.iter_mut().min_by_key(|e| e.stamp) {
            *oldest = entry;
        }
    }

    fn find_u32(&self, site_id: u16, addr: u64) -> Option<&U32Entry> {
        self.u32s
            .iter()
            .find(|e| e.site_id == site_id && e.addr == addr)
    }

    fn upsert_u32(&mut self, entry: U32Entry) {
        if let Some(slot) = self
            .u32s
            .iter_mut()
            .find(|e| e.site_id == entry.site_id && e.addr == entry.addr)
        {
            *slot = entry;
            return;
        }
        if self.u32s.len() < PNK_TUNE_RESTORE_CAP {
            self.u32s.push(entry);
            return;
        }
        if let Some(oldest) = self.u32s.iter_mut().min_by_key(|e| e.stamp) {
            *oldest = entry;
        }
    }
}

/// Active tuning rule set for a single matched `main_build_id`.
pub struct TuneEngine {
    build_id: String,
    rules: Vec<TuneRule>,
    restore: Mutex<RestoreTables>,
}

#[repr(C, align(16))]
struct AlignedScratch([u8; PNK_TUNE_SCRATCH_SIZE]);

thread_local! {
    static TLS_SCRATCH: UnsafeCell<AlignedScratch> = const {
        UnsafeCell::new(AlignedScratch([0u8; PNK_TUNE_SCRATCH_SIZE]))
    };
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ENGINE: RwLock<Option<TuneEngine>> = RwLock::new(None);
static OVERRIDES: RwLock<Option<HashMap<String, i32>>> = RwLock::new(None);

fn normalize_build_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() != BUILD_ID_LEN || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn parse_kind(s: &str) -> Option<RuleKind> {
    match s {
        "scale_f32_load" => Some(RuleKind::ScaleF32Load),
        "clamp_cascade_splits_f32" => Some(RuleKind::ClampCascadeSplitsF32),
        "clamp_u32_field" => Some(RuleKind::ClampU32Field),
        "scale_u32_field" => Some(RuleKind::ScaleU32Field),
        _ => None,
    }
}

/// Parses one non-comment TSV rule line into a validated [`TuneRule`].
pub fn parse_rule_line(line: &str) -> Option<TuneRule> {
    let line = line.trim_end_matches('\r');
    let mut fields = line.split('\t');
    let site_id: u16 = fields.next()?.parse().ok()?;
    let build_id = normalize_build_id(fields.next()?)?;
    let kind = parse_kind(fields.next()?)?;
    let key = fields.next()?;
    let reg: u8 = fields.next()?.parse().ok()?;
    let off: u32 = fields.next()?.parse().ok()?;
    let a: i32 = fields.next()?.parse().ok()?;
    let b: i32 = fields.next()?.parse().ok()?;
    let c: i32 = fields.next()?.parse().ok()?;
    let min_v: i32 = fields.next()?.parse().ok()?;
    let max_v: i32 = fields.next()?.parse().ok()?;
    let default_v: i32 = fields.next()?.parse().ok()?;
    if fields.next().is_some() {
        return None;
    }

    if site_id == 0 || !valid_key(key) || reg > MAX_GATE_REG || min_v > max_v {
        return None;
    }

    match kind {
        RuleKind::ScaleF32Load => {
            if off % 4 != 0 || off.checked_add(4)? as usize > PNK_TUNE_SCRATCH_SIZE {
                return None;
            }
        }
        RuleKind::ClampCascadeSplitsF32 => {
            if off % 4 != 0
                || off > MAX_FIELD_OFF
                || a < 0
                || (a as u32) % 4 != 0
                || (a as u32) > MAX_FIELD_OFF
                || b < 0
                || (b as u32) % 8 != 0
                || (b as u32) > MAX_FIELD_OFF
            {
                return None;
            }
        }
        RuleKind::ClampU32Field | RuleKind::ScaleU32Field => {
            if off % 4 != 0 || off > MAX_FIELD_OFF || min_v < 0 {
                return None;
            }
            if kind == RuleKind::ScaleU32Field && (b < 0 || c < b) {
                return None;
            }
        }
    }

    Some(TuneRule {
        site_id,
        build_id,
        kind,
        key: key.to_string(),
        reg,
        off,
        a,
        b,
        c,
        min_v,
        max_v,
        default_v,
        effective: None,
    })
}

/// Parses a `key=value` override string separated by `,` or `;`. Invalid entries are ignored.
pub fn parse_overrides(spec: &str) -> HashMap<String, i32> {
    let mut map = HashMap::new();
    for part in spec.split([',', ';']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((key, raw_val)) = part.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !valid_key(key) {
            continue;
        }
        if let Ok(val) = raw_val.trim().parse::<i32>() {
            map.insert(key.to_string(), val);
        }
    }
    map
}

fn bits_equal_slice(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
}

fn valid_splits(splits: &[f32]) -> bool {
    if splits.len() < 2 {
        return false;
    }
    let mut prev = -1.0f32;
    for &v in splits {
        if !v.is_finite() || v < 0.0 || v >= MAX_VALID_F32 || v <= prev {
            return false;
        }
        prev = v;
    }
    true
}

impl TuneEngine {
    /// Builds a [`TuneEngine`] containing only rules matching `main_build_id`.
    /// Returns `None` if `main_build_id` is invalid (fail-closed) or no rules match.
    pub fn from_tsv(
        tsv: &str,
        main_build_id: &str,
        overrides: &HashMap<String, i32>,
    ) -> Option<Self> {
        let build_id = normalize_build_id(main_build_id)?;
        let mut rules = Vec::new();
        for line in tsv.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some(mut rule) = parse_rule_line(line) else {
                continue;
            };
            if rule.build_id != build_id {
                continue;
            }
            if rules.iter().any(|r: &TuneRule| r.site_id == rule.site_id) {
                continue;
            }
            rule.effective = rule.resolve_effective(overrides);
            rules.push(rule);
            if rules.len() >= MAX_RULES {
                break;
            }
        }
        if rules.is_empty() {
            return None;
        }
        Some(Self {
            build_id,
            rules,
            restore: Mutex::new(RestoreTables::default()),
        })
    }

    pub fn build_id(&self) -> &str {
        &self.build_id
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn set_overrides(&mut self, overrides: &HashMap<String, i32>) {
        for rule in &mut self.rules {
            rule.effective = rule.resolve_effective(overrides);
        }
    }

    pub fn clear_restore_tables(&self) {
        self.restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Applies the rule matching `site_id` to `regs` and guest memory reachable through `regs`.
    ///
    /// # Safety
    /// Any non-null pointer formed by `regs[rule.reg] + off` (and `splits_ptr` for
    /// `clamp_cascade_splits_f32`) must be valid, readable (and writable for in-place rules)
    /// memory for the rule's field width.
    pub unsafe fn apply(&self, site_id: u16, regs: &mut [u64]) {
        let Some(rule) = self.rules.iter().find(|r| r.site_id == site_id) else {
            return;
        };
        let idx = usize::from(rule.reg);
        if idx >= regs.len() {
            return;
        }
        match rule.kind {
            RuleKind::ScaleF32Load => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_scale_f32_load(rule, &mut regs[idx]) };
            }
            RuleKind::ClampCascadeSplitsF32 => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_clamp_cascade_splits(rule, regs[idx]) };
            }
            RuleKind::ClampU32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_clamp_u32(rule, regs[idx]) };
            }
            RuleKind::ScaleU32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_scale_u32(rule, regs[idx]) };
            }
        }
    }

    unsafe fn apply_scale_f32_load(&self, rule: &TuneRule, reg_val: &mut u64) {
        let Some(pct) = rule.effective else {
            return;
        };
        if pct == 100 || pct <= 0 {
            return;
        }
        let base = *reg_val;
        if base == 0 {
            return;
        }
        let Some(addr) = base.checked_add(u64::from(rule.off)) else {
            return;
        };
        if addr % 4 != 0 {
            return;
        }
        let off = rule.off as usize;
        if off + 4 > PNK_TUNE_SCRATCH_SIZE {
            return;
        }

        TLS_SCRATCH.with(|cell| {
            let scratch_ptr = cell.get().cast::<u8>();
            if base == scratch_ptr as u64 {
                return;
            }
            // SAFETY: `addr` is non-null, 4-byte aligned, and valid per `apply`'s contract.
            let val = unsafe { (addr as *const f32).read() };
            if !val.is_finite() || val <= 0.0 || val >= MAX_VALID_F32 {
                return;
            }
            let scaled = val * (pct as f32) / 100.0;
            if !scaled.is_finite() || scaled <= 0.0 {
                return;
            }
            // SAFETY: `off + 4 <= PNK_TUNE_SCRATCH_SIZE` and `TLS_SCRATCH` is thread-local.
            unsafe {
                scratch_ptr.add(off).cast::<f32>().write(scaled);
            }
            *reg_val = scratch_ptr as u64;
        });
    }

    unsafe fn apply_clamp_cascade_splits(&self, rule: &TuneRule, base: u64) {
        if base == 0 {
            return;
        }
        let (Some(n_addr), Some(max_addr), Some(ptr_addr)) = (
            base.checked_add(u64::from(rule.off)),
            base.checked_add(rule.a as u64),
            base.checked_add(rule.b as u64),
        ) else {
            return;
        };
        if n_addr % 4 != 0 || max_addr % 4 != 0 || ptr_addr % 8 != 0 {
            return;
        }

        // SAFETY: addresses are non-null, properly aligned, and valid per `apply`'s contract.
        let raw_n = unsafe { (n_addr as *const i32).read() };
        let max_casc = unsafe { (max_addr as *const i32).read() };
        if raw_n < 1 || max_casc < 1 {
            return;
        }
        let n = raw_n.min(max_casc).min(MAX_CASCADE_COUNT as i32) as usize;
        let count = n + 1;

        let splits_ptr = unsafe { (ptr_addr as *const u64).read() };
        if splits_ptr == 0 || splits_ptr % 4 != 0 {
            return;
        }

        let mut cur = [0.0f32; MAX_SPLIT_FLOATS];
        for (i, slot) in cur.iter_mut().take(count).enumerate() {
            let Some(elem_addr) = splits_ptr.checked_add((i * 4) as u64) else {
                return;
            };
            // SAFETY: `splits_ptr` is 4-byte aligned and valid for `count` floats per contract.
            *slot = unsafe { (elem_addr as *const f32).read() };
        }
        if !valid_splits(&cur[..count]) {
            return;
        }

        let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
        let orig = match tables.find_cascade(rule.site_id, base) {
            Some(entry)
                if entry.splits_ptr == splits_ptr
                    && entry.count == count
                    && (bits_equal_slice(&cur[..count], &entry.last_written[..count])
                        || bits_equal_slice(&cur[..count], &entry.orig[..count])) =>
            {
                entry.orig
            }
            _ => {
                if rule.effective.is_none() {
                    return;
                }
                cur
            }
        };

        let mut out = orig;
        if let Some(range_i32) = rule.effective {
            if range_i32 <= 0 {
                return;
            }
            let range = range_i32 as f32;
            if range <= orig[0] {
                return;
            }
            if orig[n] > range {
                out[n] = range;
                let start = orig[0];
                let span = range - start;
                for (i, slot) in out.iter_mut().enumerate().take(n).skip(1) {
                    let share = start + span * (i as f32) / (n as f32);
                    if *slot > share {
                        *slot = share;
                    }
                }
            }
        }

        for (i, &val) in out.iter().take(count).enumerate() {
            // SAFETY: checked above; `splits_ptr` is aligned and writable per contract.
            unsafe { (splits_ptr as *mut f32).add(i).write(val) };
        }

        let stamp = tables.next_stamp();
        tables.upsert_cascade(CascadeEntry {
            site_id: rule.site_id,
            base,
            splits_ptr,
            count,
            orig,
            last_written: out,
            stamp,
        });
    }

    unsafe fn apply_clamp_u32(&self, rule: &TuneRule, base: u64) {
        if base == 0 {
            return;
        }
        let Some(addr) = base.checked_add(u64::from(rule.off)) else {
            return;
        };
        if addr % 4 != 0 {
            return;
        }
        let ptr = addr as *mut u32;
        // SAFETY: `ptr` is non-null, 4-byte aligned, and valid per `apply`'s contract.
        let cur = unsafe { ptr.read() };
        let keep_orig = rule.a != 0;

        if keep_orig {
            let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
            let orig = match tables.find_u32(rule.site_id, addr) {
                Some(entry) if cur == entry.last_written || cur == entry.orig => entry.orig,
                _ => cur,
            };
            let next = match rule.effective {
                Some(upper) => orig.clamp(rule.min_v.max(0) as u32, upper.max(0) as u32),
                None => orig,
            };
            if next != cur {
                // SAFETY: `ptr` is aligned and writable per contract.
                unsafe { ptr.write(next) };
            }
            let stamp = tables.next_stamp();
            tables.upsert_u32(U32Entry {
                site_id: rule.site_id,
                addr,
                orig,
                last_written: next,
                stamp,
            });
        } else if let Some(upper) = rule.effective {
            let next = cur.clamp(rule.min_v.max(0) as u32, upper.max(0) as u32);
            if next != cur {
                // SAFETY: `ptr` is aligned and writable per contract.
                unsafe { ptr.write(next) };
            }
        }
    }

    unsafe fn apply_scale_u32(&self, rule: &TuneRule, base: u64) {
        if base == 0 {
            return;
        }
        let Some(addr) = base.checked_add(u64::from(rule.off)) else {
            return;
        };
        if addr % 4 != 0 {
            return;
        }
        let ptr = addr as *mut u32;
        // SAFETY: `ptr` is non-null, 4-byte aligned, and valid per `apply`'s contract.
        let cur = unsafe { ptr.read() };
        let lo = rule.min_v.max(0) as u64;
        let hi = rule.max_v.max(0) as u64;
        let keep_orig = rule.a != 0;

        let scale = |orig: u32, pct: i32| -> u32 {
            if pct == 100 {
                return orig;
            }
            let scaled = u64::from(orig).saturating_mul(pct.max(0) as u64) / 100;
            scaled.clamp(lo, hi) as u32
        };

        if keep_orig {
            let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
            let orig = match tables.find_u32(rule.site_id, addr) {
                Some(entry) if cur == entry.last_written || cur == entry.orig => entry.orig,
                _ => cur,
            };
            let next = match rule.effective {
                Some(pct) => scale(orig, pct),
                None => orig,
            };
            if next != cur {
                // SAFETY: `ptr` is aligned and writable per contract.
                unsafe { ptr.write(next) };
            }
            let stamp = tables.next_stamp();
            tables.upsert_u32(U32Entry {
                site_id: rule.site_id,
                addr,
                orig,
                last_written: next,
                stamp,
            });
        } else if let Some(pct) = rule.effective {
            if pct == 100 {
                return;
            }
            let next = scale(cur, pct);
            if next != cur {
                // SAFETY: `ptr` is aligned and writable per contract.
                unsafe { ptr.write(next) };
            }
        }
    }
}

/// Initializes the global tuning engine from a `pnk_tune.tsv` file path and `main_build_id`.
///
/// Returns the number of matching rules loaded, `0` when the file is missing/empty or no rules
/// match `main_build_id`, or `-1` on I/O error reading an existing file.
///
/// # Safety
/// `rules_path` and `main_build_id` must each be NULL or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_init(
    rules_path: *const c_char,
    main_build_id: *const c_char,
) -> c_int {
    if rules_path.is_null() || main_build_id.is_null() {
        unsafe { pn_pnk_tune_reset() };
        return 0;
    }
    // SAFETY: contract says pointers are valid NUL-terminated C strings.
    let path_str = match unsafe { CStr::from_ptr(rules_path) }.to_str() {
        Ok(s) if !s.is_empty() => s,
        _ => {
            unsafe { pn_pnk_tune_reset() };
            return 0;
        }
    };
    let build_str = match unsafe { CStr::from_ptr(main_build_id) }.to_str() {
        Ok(s) => s,
        Err(_) => {
            unsafe { pn_pnk_tune_reset() };
            return 0;
        }
    };
    let tsv = match fs::read_to_string(path_str) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            unsafe { pn_pnk_tune_reset() };
            return 0;
        }
        Err(_) => {
            unsafe { pn_pnk_tune_reset() };
            return -1;
        }
    };

    let overrides_guard = OVERRIDES.read().unwrap_or_else(|e| e.into_inner());
    let empty = HashMap::new();
    let overrides = overrides_guard.as_ref().unwrap_or(&empty);
    let engine = TuneEngine::from_tsv(&tsv, build_str, overrides);
    drop(overrides_guard);

    let count = engine.as_ref().map_or(0, TuneEngine::rule_count);
    let mut slot = ENGINE.write().unwrap_or_else(|e| e.into_inner());
    *slot = engine;
    ACTIVE.store(count > 0, Ordering::Release);
    count.min(c_int::MAX as usize) as c_int
}

/// Replaces the live override table from a `key=value,...` specification string.
///
/// Returns the number of valid overrides accepted.
///
/// # Safety
/// `spec` must be NULL or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_set_overrides(spec: *const c_char) -> c_int {
    let map = if spec.is_null() {
        HashMap::new()
    } else {
        // SAFETY: contract says `spec` is a valid NUL-terminated C string.
        match unsafe { CStr::from_ptr(spec) }.to_str() {
            Ok(s) => parse_overrides(s),
            Err(_) => HashMap::new(),
        }
    };
    let count = map.len();
    {
        let mut slot = OVERRIDES.write().unwrap_or_else(|e| e.into_inner());
        *slot = Some(map.clone());
    }
    if let Some(engine) = ENGINE.write().unwrap_or_else(|e| e.into_inner()).as_mut() {
        engine.set_overrides(&map);
    }
    count.min(c_int::MAX as usize) as c_int
}

/// Observation gate callback matching `gate_obs_set`'s `void (*)(uint64_t *, int)` signature.
///
/// Forwards `param` (the gate's `arg >> 8` site ID) and `regs` (`x0..=x29`) to
/// [`pn_pnk_tune_apply`]. Out-of-range or non-positive site IDs fail closed without touching state.
///
/// # Safety
/// When rules are active, `regs` must be valid for 30 `u64` elements (`x0..=x29`) and any guest
/// memory accessed by the matched rule must be valid and writable as required by its kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_obs_gate(regs: *mut u64, param: c_int) {
    if param <= 0 || param > u16::MAX as c_int {
        return;
    }
    // SAFETY: caller contract guarantees `regs` covers x0..=x29 when rules are active.
    unsafe { pn_pnk_tune_apply(param as u16, regs, usize::from(MAX_GATE_REG) + 1) };
}

fn discover_tune_path(explicit: Option<&str>, profile_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let dir = Path::new(profile_path.filter(|s| !s.is_empty())?).parent()?;
    for sub in ["", "profile", "tuning"] {
        let cand = if sub.is_empty() {
            dir.join("pnk_tune.tsv")
        } else {
            dir.join(sub).join("pnk_tune.tsv")
        };
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Initializes the global tuning engine from `DM_PNK_TUNE*` environment settings and `main_build_id`.
///
/// Reads `DM_PNK_TUNE` (default `true`; `"0"` disables without touching disk),
/// `DM_PNK_TUNE_PATH` (falling back to sibling `pnk_tune.tsv` next to `DM_PROFILE_PATH` in `""`,
/// `"profile"`, or `"tuning"`), and `DM_PNK_TUNE_OVERRIDES` (comma/semicolon `key=val` list).
///
/// Returns the number of matching rules loaded, `0` when disabled, missing, or unmatched, or `-1`
/// on I/O error reading an existing file.
///
/// # Safety
/// `main_build_id` must be NULL or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_init_from_env(main_build_id: *const c_char) -> c_int {
    let cfg = rt_config::env_store::pnk_tune_env();
    if !cfg.enabled {
        unsafe { pn_pnk_tune_reset() };
        return 0;
    }
    let Some(path) = discover_tune_path(cfg.path.as_deref(), cfg.profile_path.as_deref()) else {
        unsafe { pn_pnk_tune_reset() };
        return 0;
    };
    let Some(c_path) = path.to_str().and_then(|s| CString::new(s).ok()) else {
        unsafe { pn_pnk_tune_reset() };
        return 0;
    };
    match cfg.overrides.as_deref().and_then(|s| CString::new(s).ok()) {
        Some(c_ovr) => unsafe { pn_pnk_tune_set_overrides(c_ovr.as_ptr()) },
        None => unsafe { pn_pnk_tune_set_overrides(std::ptr::null()) },
    };
    // SAFETY: `c_path` is a valid NUL-terminated string; `main_build_id` follows caller contract.
    let loaded = unsafe { pn_pnk_tune_init(c_path.as_ptr(), main_build_id) };
    if loaded > 0 {
        rt_config::log::log(format_args!(
            "pnk_tune: loaded {loaded} rule(s) from {}",
            path.display()
        ));
    }
    loaded
}

/// Applies the tuning rule registered for `site_id` against the saved guest register frame.
///
/// Fast path when no rules are loaded is a single relaxed atomic load.
///
/// # Safety
/// When rules are active, `regs` must be valid for `nregs` `u64` elements and any guest memory
/// accessed by the matched rule must be valid and writable as required by its kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_apply(site_id: u16, regs: *mut u64, nregs: usize) {
    if !ACTIVE.load(Ordering::Relaxed) || regs.is_null() || nregs == 0 {
        return;
    }
    let guard = ENGINE.read().unwrap_or_else(|e| e.into_inner());
    let Some(engine) = guard.as_ref() else {
        return;
    };
    // SAFETY: caller guarantees `regs` covers `nregs` elements.
    let slice = unsafe { std::slice::from_raw_parts_mut(regs, nregs) };
    // SAFETY: caller guarantees guest pointers reached by the rule are valid.
    unsafe { engine.apply(site_id, slice) };
}

/// Returns the number of currently active tuning rules.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pnk_tune_rule_count() -> usize {
    if !ACTIVE.load(Ordering::Relaxed) {
        return 0;
    }
    ENGINE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, TuneEngine::rule_count)
}

/// Looks up a live override value by key name.
///
/// Returns `true` and writes `*out_value` if present.
///
/// # Safety
/// `key` must be NULL or a valid NUL-terminated C string; `out_value` may be NULL or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_get_override(key: *const c_char, out_value: *mut i32) -> bool {
    if key.is_null() || out_value.is_null() {
        return false;
    }
    // SAFETY: contract says `key` is a valid NUL-terminated C string.
    let Ok(key_str) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return false;
    };
    let guard = OVERRIDES.read().unwrap_or_else(|e| e.into_inner());
    let Some(val) = guard.as_ref().and_then(|m| m.get(key_str).copied()) else {
        return false;
    };
    // SAFETY: caller guarantees `out_value` is writable.
    unsafe { out_value.write(val) };
    true
}

/// Clears active tuning rules and restore tables (keeps global state ready for re-init).
///
/// # Safety
/// Must not race with concurrent callers passing dangling pointers; internal locks prevent data
/// races on engine state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pnk_tune_reset() {
    ACTIVE.store(false, Ordering::Release);
    if let Some(engine) = ENGINE.write().unwrap_or_else(|e| e.into_inner()).take() {
        engine.clear_restore_tables();
    }
    *OVERRIDES.write().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    const BUILD_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const BUILD_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const BUILD_C: &str = "cccccccccccccccccccccccccccccccc";

    static FFI_LOCK: Mutex<()> = Mutex::new(());

    #[repr(C, align(16))]
    struct Align16<const N: usize>([u8; N]);

    #[test]
    fn scale_f32_load_scales_via_tls_without_mutating_source() {
        let tsv = format!(
            "# comment\n\n\
             1\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t16\t0\t0\t0\t10\t200\t100\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut src = Align16([0u8; 64]);
        src.0[16..20].copy_from_slice(&120.0f32.to_ne_bytes());
        let src_ptr = src.0.as_mut_ptr() as u64;

        // pct = 100 is a no-op
        let mut regs = [0u64; 31];
        regs[0] = src_ptr;
        unsafe { engine.apply(1, &mut regs) };
        assert_eq!(regs[0], src_ptr);
        assert_eq!(f32::from_ne_bytes(src.0[16..20].try_into().unwrap()), 120.0);

        // live pct change to 50 scales TLS copy and leaves source untouched
        engine.set_overrides(&parse_overrides("foliage=50"));
        regs[0] = src_ptr;
        unsafe { engine.apply(1, &mut regs) };
        assert_ne!(regs[0], src_ptr);
        assert_eq!(regs[0] % 16, 0);
        let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
        assert!((scaled - 60.0).abs() < 1e-4);
        assert_eq!(f32::from_ne_bytes(src.0[16..20].try_into().unwrap()), 120.0);

        // live pct change to 150 takes effect immediately
        engine.set_overrides(&parse_overrides("foliage=150"));
        regs[0] = src_ptr;
        unsafe { engine.apply(1, &mut regs) };
        let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
        assert!((scaled - 180.0).abs() < 1e-4);
        assert_eq!(f32::from_ne_bytes(src.0[16..20].try_into().unwrap()), 120.0);

        // out-of-range pct falls back to no-op
        engine.set_overrides(&parse_overrides("foliage=500"));
        regs[0] = src_ptr;
        unsafe { engine.apply(1, &mut regs) };
        assert_eq!(regs[0], src_ptr);
    }

    #[test]
    fn scale_f32_load_ignores_invalid_values_and_unaligned_pointers() {
        let tsv = format!("1\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t8\t0\t0\t0\t10\t200\t50\n");
        let engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut buf = Align16([0u8; 64]);
        for bad in [f32::NAN, f32::INFINITY, -10.0, 0.0, 100_000.0, 250_000.0] {
            buf.0[8..12].copy_from_slice(&bad.to_ne_bytes());
            let mut regs = [buf.0.as_mut_ptr() as u64; 4];
            unsafe { engine.apply(1, &mut regs) };
            assert_eq!(regs[0], buf.0.as_mut_ptr() as u64);
        }

        // Unaligned pointer
        buf.0[10..14].copy_from_slice(&100.0f32.to_ne_bytes());
        let unaligned = (buf.0.as_mut_ptr() as u64) + 2;
        let mut regs = [unaligned; 4];
        unsafe { engine.apply(1, &mut regs) };
        assert_eq!(regs[0], unaligned);

        // Null pointer
        let mut regs = [0u64; 4];
        unsafe { engine.apply(1, &mut regs) };
        assert_eq!(regs[0], 0);
    }

    #[test]
    fn clamp_cascade_splits_caps_restores_and_rejects_bad_inputs() {
        #[repr(C, align(8))]
        struct Obj {
            n: i32,
            max_n: i32,
            splits_ptr: u64,
        }

        let tsv = format!(
            "2\t{BUILD_A}\tclamp_cascade_splits_f32\tshadow_range\t1\t0\t4\t8\t0\t10\t5000\t0\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut splits = [2.0f32, 32.0, 64.0, 3000.0];
        let mut obj = Obj {
            n: 3,
            max_n: 4,
            splits_ptr: splits.as_mut_ptr() as u64,
        };
        let mut regs = [0u64; 4];
        regs[1] = (&raw mut obj) as u64;

        // Cap to 40 -> 2, 14.6667, 27.3333, 40
        engine.set_overrides(&parse_overrides("shadow_range=40"));
        unsafe { engine.apply(2, &mut regs) };
        assert!((splits[0] - 2.0).abs() < 1e-4);
        assert!((splits[1] - (2.0 + 38.0 / 3.0)).abs() < 1e-4);
        assert!((splits[2] - (2.0 + 76.0 / 3.0)).abs() < 1e-4);
        assert!((splits[3] - 40.0).abs() < 1e-4);

        // Raising range to 1000 restores 2, 32, 64, 1000
        engine.set_overrides(&parse_overrides("shadow_range=1000"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(splits, [2.0, 32.0, 64.0, 1000.0]);

        // Disabling (out-of-range override) restores original 2, 32, 64, 3000
        engine.set_overrides(&parse_overrides("shadow_range=0"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(splits, [2.0, 32.0, 64.0, 3000.0]);

        // Reject non-monotonic, huge, and NaN splits
        engine.set_overrides(&parse_overrides("shadow_range=40"));
        for bad in [
            [2.0f32, 64.0, 32.0, 3000.0],
            [2.0, 32.0, 64.0, 1_000_000.0],
            [2.0, f32::NAN, 64.0, 3000.0],
        ] {
            splits = bad;
            unsafe { engine.apply(2, &mut regs) };
            for i in 0..4 {
                assert_eq!(splits[i].to_bits(), bad[i].to_bits());
            }
        }
    }

    #[test]
    fn clamp_and_scale_u32_fields_do_not_compound() {
        let tsv = format!(
            "3\t{BUILD_A}\tclamp_u32_field\tcascades\t2\t0\t1\t0\t0\t1\t4\t2\n\
             4\t{BUILD_A}\tscale_u32_field\tturf\t3\t0\t1\t10\t200\t10\t500\t50\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut cascades: u32 = 4;
        let mut turf: u32 = 100;
        let mut regs = [0u64; 4];
        regs[2] = (&raw mut cascades) as u64;
        regs[3] = (&raw mut turf) as u64;

        for _ in 0..5 {
            unsafe { engine.apply(3, &mut regs) };
            unsafe { engine.apply(4, &mut regs) };
        }
        assert_eq!(cascades, 2);
        assert_eq!(turf, 50);

        // Changing overrides restores from original, never compounding
        engine.set_overrides(&parse_overrides("cascades=4,turf=150"));
        unsafe { engine.apply(3, &mut regs) };
        unsafe { engine.apply(4, &mut regs) };
        assert_eq!(cascades, 4);
        assert_eq!(turf, 150);

        // Out-of-range override restores original
        engine.set_overrides(&parse_overrides("cascades=9,turf=999"));
        unsafe { engine.apply(3, &mut regs) };
        unsafe { engine.apply(4, &mut regs) };
        assert_eq!(cascades, 4);
        assert_eq!(turf, 100);
    }

    #[test]
    fn build_id_mismatch_fails_closed() {
        let tsv = format!("1\t{BUILD_A}\tclamp_u32_field\tdensity\t0\t0\t0\t0\t0\t1\t2\t1\n");
        assert!(TuneEngine::from_tsv(&tsv, BUILD_B, &HashMap::new()).is_none());
        assert!(TuneEngine::from_tsv(&tsv, "not-a-build-id", &HashMap::new()).is_none());
        assert!(TuneEngine::from_tsv(&tsv, "", &HashMap::new()).is_none());
    }

    #[test]
    fn malformed_tsv_rows_are_rejected_cleanly() {
        let bad_lines = [
            "",
            "   ",
            "# comment",
            "0\t00000000000000000000000000000000\tclamp_u32_field\tk\t0\t0\t0\t0\t0\t1\t4\t2",
            "1\tshort\tclamp_u32_field\tk\t0\t0\t0\t0\t0\t1\t4\t2",
            "1\t00000000000000000000000000000000\tunknown\tk\t0\t0\t0\t0\t0\t1\t4\t2",
            "1\t00000000000000000000000000000000\tscale_f32_load\tbad key\t0\t0\t0\t0\t0\t1\t4\t2",
            "1\t00000000000000000000000000000000\tscale_f32_load\tk\t30\t0\t0\t0\t0\t1\t4\t2",
            "1\t00000000000000000000000000000000\tscale_f32_load\tk\t0\t3\t0\t0\t0\t1\t4\t2",
            "1\t00000000000000000000000000000000\tscale_f32_load\tk\t0\t8192\t0\t0\t0\t1\t4\t2",
            "1\t00000000000000000000000000000000\tscale_f32_load\tk\t0\t0\t0\t0\t0\t200\t10\t100",
            "1\t00000000000000000000000000000000\tclamp_u32_field\tk\t0\t0\t0\t0\t0\t-1\t4\t2",
            "1\t00000000000000000000000000000000\tclamp_u32_field\tk\t0\t0\t0\t0\t0\t1\t4\t2\textra",
            "1\t00000000000000000000000000000000\tclamp_u32_field\tk\t0\t0",
        ];
        for line in bad_lines {
            assert!(parse_rule_line(line).is_none(), "expected reject: {line:?}");
        }
    }

    #[test]
    fn ffi_lifecycle_and_override_query() {
        let _guard = FFI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { pn_pnk_tune_reset() };
        assert_eq!(pn_pnk_tune_rule_count(), 0);

        let path = std::env::temp_dir().join(format!("pnk_tune_test_{}.tsv", std::process::id()));
        let tsv = format!(
            "10\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t16\t0\t0\t0\t10\t200\t100\n\
             11\t{BUILD_B}\tclamp_u32_field\tother\t0\t0\t0\t0\t0\t1\t4\t2\n"
        );
        fs::write(&path, tsv).unwrap();

        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let c_build_a = CString::new(BUILD_A).unwrap();
        let c_build_b = CString::new(BUILD_B.to_ascii_uppercase()).unwrap();
        let c_build_c = CString::new(BUILD_C).unwrap();
        let c_ovr = CString::new("foliage=50, cube_every=4, badtoken").unwrap();
        let c_cube = CString::new("cube_every").unwrap();

        assert_eq!(unsafe { pn_pnk_tune_set_overrides(c_ovr.as_ptr()) }, 2);
        let mut cube = 0i32;
        assert!(unsafe { pn_pnk_tune_get_override(c_cube.as_ptr(), &raw mut cube) });
        assert_eq!(cube, 4);

        // Unknown build ID fails closed (0 rules loaded)
        assert_eq!(
            unsafe { pn_pnk_tune_init(c_path.as_ptr(), c_build_c.as_ptr()) },
            0
        );
        assert_eq!(pn_pnk_tune_rule_count(), 0);

        // BUILD_B loads only rule 11, not rule 10
        assert_eq!(
            unsafe { pn_pnk_tune_init(c_path.as_ptr(), c_build_b.as_ptr()) },
            1
        );
        assert_eq!(pn_pnk_tune_rule_count(), 1);
        let mut probe_b = Align16([0u8; 32]);
        probe_b.0[16..20].copy_from_slice(&80.0f32.to_ne_bytes());
        let probe_b_ptr = probe_b.0.as_mut_ptr() as u64;
        let mut regs_b = [probe_b_ptr; 4];
        unsafe { pn_pnk_tune_apply(10, regs_b.as_mut_ptr(), regs_b.len()) };
        assert_eq!(regs_b[0], probe_b_ptr);

        // Matching BUILD_A loads rule 10 and applies pre-set override
        assert_eq!(
            unsafe { pn_pnk_tune_init(c_path.as_ptr(), c_build_a.as_ptr()) },
            1
        );
        let mut src = Align16([0u8; 32]);
        src.0[16..20].copy_from_slice(&80.0f32.to_ne_bytes());
        let src_ptr = src.0.as_mut_ptr() as u64;
        let mut regs = [src_ptr; 4];
        unsafe { pn_pnk_tune_apply(10, regs.as_mut_ptr(), regs.len()) };
        assert_ne!(regs[0], src_ptr);
        let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
        assert!((scaled - 40.0).abs() < 1e-4);

        // Missing file resets cleanly
        let c_missing = CString::new("/no/such/pnk_tune.tsv").unwrap();
        assert_eq!(
            unsafe { pn_pnk_tune_init(c_missing.as_ptr(), c_build_a.as_ptr()) },
            0
        );
        assert_eq!(pn_pnk_tune_rule_count(), 0);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn parse_overrides_accepts_comma_and_semicolon() {
        let map = parse_overrides("foliage=50; shadow_range=80, cascades=2; badtoken");
        assert_eq!(map.get("foliage"), Some(&50));
        assert_eq!(map.get("shadow_range"), Some(&80));
        assert_eq!(map.get("cascades"), Some(&2));
        assert_eq!(map.len(), 3);
    }

    #[test]
    fn obs_gate_forwards_valid_site_and_guards_invalid_inputs() {
        let _guard = FFI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { pn_pnk_tune_reset() };

        let path = std::env::temp_dir().join(format!("pnk_tune_gate_{}.tsv", std::process::id()));
        let tsv = format!("12\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t16\t0\t0\t0\t10\t200\t50\n");
        fs::write(&path, tsv).unwrap();
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let c_build_a = CString::new(BUILD_A).unwrap();
        assert_eq!(
            unsafe { pn_pnk_tune_init(c_path.as_ptr(), c_build_a.as_ptr()) },
            1
        );

        let mut src = Align16([0u8; 32]);
        src.0[16..20].copy_from_slice(&100.0f32.to_ne_bytes());
        let src_ptr = src.0.as_mut_ptr() as u64;

        // Invalid params and null regs fail closed.
        let mut regs = [src_ptr; 30];
        unsafe { pn_pnk_tune_obs_gate(std::ptr::null_mut(), 12) };
        unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), 0) };
        assert_eq!(regs[0], src_ptr);
        unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), -1) };
        assert_eq!(regs[0], src_ptr);
        unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), (u16::MAX as c_int) + 1) };
        assert_eq!(regs[0], src_ptr);

        // Valid site forwards x0..=x29 and scales through TLS scratch copy.
        unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), 12) };
        assert_ne!(regs[0], src_ptr);
        let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
        assert!((scaled - 50.0).abs() < 1e-4);

        unsafe { pn_pnk_tune_reset() };
        let _ = fs::remove_file(&path);
    }

    struct EnvOverrideGuard(&'static [&'static str]);

    impl EnvOverrideGuard {
        fn set(pairs: &[(&'static str, Option<&str>)], keys: &'static [&'static str]) -> Self {
            for (k, v) in pairs {
                let ck = CString::new(*k).unwrap();
                match v {
                    Some(val) => {
                        let cv = CString::new(*val).unwrap();
                        unsafe { rt_config::pn_rt_env_set_override(ck.as_ptr(), cv.as_ptr()) };
                    }
                    None => unsafe {
                        rt_config::pn_rt_env_set_override(ck.as_ptr(), std::ptr::null())
                    },
                }
            }
            Self(keys)
        }
    }

    impl Drop for EnvOverrideGuard {
        fn drop(&mut self) {
            for k in self.0 {
                let ck = CString::new(*k).unwrap();
                unsafe { rt_config::pn_rt_env_set_override(ck.as_ptr(), std::ptr::null()) };
            }
        }
    }

    #[test]
    fn init_from_env_disabled_missing_discovery_overrides_and_wrong_build() {
        const KEYS: &[&str] = &[
            "DM_PNK_TUNE",
            "DM_PNK_TUNE_PATH",
            "DM_PROFILE_PATH",
            "DM_PNK_TUNE_OVERRIDES",
        ];
        let _guard = FFI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("pnk_tune_env_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("profile")).unwrap();
        fs::create_dir_all(base.join("tuning")).unwrap();

        let profile_path = base.join("profile.bin");
        let tsv = format!("15\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t16\t0\t0\t0\t10\t200\t100\n");
        let c_build_a = CString::new(BUILD_A).unwrap();
        let c_build_b = CString::new(BUILD_B).unwrap();

        let _env = EnvOverrideGuard::set(
            &[
                ("DM_PNK_TUNE", None),
                ("DM_PNK_TUNE_PATH", None),
                ("DM_PROFILE_PATH", Some(profile_path.to_str().unwrap())),
                ("DM_PNK_TUNE_OVERRIDES", None),
            ],
            KEYS,
        );

        // Missing sibling file returns 0 cleanly.
        assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) }, 0);
        assert_eq!(pn_pnk_tune_rule_count(), 0);

        // Sibling discovery checks "", "profile", and "tuning" next to DM_PROFILE_PATH.
        for rel in [
            "tuning/pnk_tune.tsv",
            "profile/pnk_tune.tsv",
            "pnk_tune.tsv",
        ] {
            let file = base.join(rel);
            fs::write(&file, &tsv).unwrap();
            assert_eq!(
                unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) },
                1,
                "expected discovery for {rel}"
            );
            assert_eq!(pn_pnk_tune_rule_count(), 1);
            // Wrong build_id fails closed.
            assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_b.as_ptr()) }, 0);
            assert_eq!(pn_pnk_tune_rule_count(), 0);
        }

        // Disabled via DM_PNK_TUNE=0 does not load even with an explicit valid path.
        let explicit = base.join("pnk_tune.tsv");
        let _dis = EnvOverrideGuard::set(
            &[
                ("DM_PNK_TUNE", Some("0")),
                ("DM_PNK_TUNE_PATH", Some(explicit.to_str().unwrap())),
            ],
            &[],
        );
        assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) }, 0);
        assert_eq!(pn_pnk_tune_rule_count(), 0);

        // Re-enable with semicolon/comma overrides and verify override is applied.
        let _en = EnvOverrideGuard::set(
            &[
                ("DM_PNK_TUNE", Some("1")),
                ("DM_PNK_TUNE_OVERRIDES", Some("foliage=25; extra=7")),
            ],
            &[],
        );
        assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) }, 1);
        let mut extra = 0i32;
        let c_extra = CString::new("extra").unwrap();
        assert!(unsafe { pn_pnk_tune_get_override(c_extra.as_ptr(), &raw mut extra) });
        assert_eq!(extra, 7);

        let mut src = Align16([0u8; 32]);
        src.0[16..20].copy_from_slice(&80.0f32.to_ne_bytes());
        let mut regs = [src.0.as_mut_ptr() as u64; 30];
        unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), 15) };
        let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
        assert!((scaled - 20.0).abs() < 1e-4);

        unsafe { pn_pnk_tune_reset() };
        let _ = fs::remove_dir_all(&base);
    }
}
