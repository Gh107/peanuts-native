// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Generic, data-driven runtime tuning gates driven by a pack's `profile/tune.tsv` rule table
//! (with legacy `tuning.tsv` and `pnk_tune.tsv` fallbacks).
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
    /// Like [`Self::ClampCascadeSplitsF32`], but also accepts an optional default cascade count in
    /// column `c` (`1..=4`, or `0` to keep `orig_count`) and an optional `<key>_count` override
    /// (`1..=orig_count`; explicit `0` or out-of-range keeps/restores `orig_count`). Writes the
    /// clamped count `m` back to `[base + off]`, remaps `splits[m] = orig[orig_count]`, and clamps
    /// `splits[m] <= range`. Restores both count and splits when raised or unset.
    ClampCascadeCountSplitsF32,
    /// Clamp `u32` at `[r[reg] + off]` to `[min_v, upper]`, optionally remembering the original
    /// value when `a != 0`.
    ClampU32Field,
    /// Scale `u32` at `[r[reg] + off]` by `pct / 100` and clamp to `[min_v, max_v]`, remembering
    /// the original value when `a != 0` so repeated calls never compound.
    ScaleU32Field,
    /// Scale `f32` in place by `pct / 100.0`, always remembering the original `f32` bits in the
    /// bounded restore table keyed by target address so repeated calls never compound and
    /// disabling/out-of-ranging the override restores the original value.
    ///
    /// Column semantics:
    /// - `a < 0`: direct target at `[r[reg] + off]` (`off` 4-byte aligned, `<= MAX_FIELD_OFF`).
    /// - `a >= 0`: indirect target at `[*(u64*)(r[reg] + off) + a]` (`off` 8-byte aligned, `a`
    ///   4-byte aligned, both `<= MAX_FIELD_OFF`).
    /// - `b`, `c`: allowed override percentage range `(b, c)` when `b >= 0 && c >= b && c > 0`;
    ///   otherwise falls back to `(0, 400)`.
    /// - `min_v`, `max_v`: result clamp bounds `[min_v as f32, max_v as f32]` (`min_v >= 0`,
    ///   `max_v <= MAX_VALID_F32`). Setting both `min_v == 0 && max_v == 0` skips extra clamping
    ///   beyond `(0.0, MAX_VALID_F32)`.
    /// - `default_v`: default scale percentage (`0` or `100` leaves/restores the original value).
    ScaleF32Field,
    /// Clamp `f32` in place to `[min_v as f32, upper as f32]` (`upper` is the resolved override or
    /// `default_v`), always remembering the original `f32` bits in the bounded restore table keyed
    /// by target address so raising or disabling/out-of-ranging the override restores the original
    /// value.
    ///
    /// Column semantics:
    /// - `a < 0`: direct target at `[r[reg] + off]` (`off` 4-byte aligned, `<= MAX_FIELD_OFF`).
    /// - `a >= 0`: indirect target at `[*(u64*)(r[reg] + off) + a]` (`off` 8-byte aligned, `a`
    ///   4-byte aligned, both `<= MAX_FIELD_OFF`).
    /// - `b`, `c`: unused (`0`).
    /// - `min_v`, `max_v`: finite clamp floor and maximum upper bound (negative or positive,
    ///   `abs <= MAX_VALID_F32`, `min_v <= max_v`); override range is `(min_v, max_v)`.
    /// - `default_v`: default upper bound.
    ClampF32Field,
    /// Clamp signed `i32` in place to `[min_v, upper]` (`upper` is the resolved override or
    /// `default_v`).
    ///
    /// Column semantics:
    /// - `a < 0`: direct target at `[r[reg] + off]` (`off` 4-byte aligned, `<= MAX_FIELD_OFF`).
    /// - `a >= 0`: indirect target at `[*(u64*)(r[reg] + off) + a]` (`off` 8-byte aligned, `a`
    ///   4-byte aligned, both `<= MAX_FIELD_OFF`).
    /// - `b`: non-zero keeps original value in the bounded restore table so repeated calls do not
    ///   lose it and disabling/out-of-ranging restores the original value.
    /// - `c`: unused (`0`).
    /// - `min_v`, `max_v`: signed clamp floor and maximum upper bound (`min_v <= max_v`).
    /// - `default_v`: default upper bound.
    ClampI32Field,
    /// Scale a contiguous vector of `b` `f32` lanes (`2..=4`) in place by `pct / 100.0`, validating
    /// all lanes before writing any and tracking original lane bits in a bounded restore table.
    ///
    /// Column semantics:
    /// - `a < 0`: direct target at `[r[reg] + off]` (`off` 4-byte aligned, `<= MAX_FIELD_OFF`).
    /// - `a >= 0`: indirect target at `[*(u64*)(r[reg] + off) + a]` (`off` 8-byte aligned, `a`
    ///   4-byte aligned, both `<= MAX_FIELD_OFF`).
    /// - `b`: lane count (`2..=4`).
    /// - `c`: max allowed override percentage when `c > 0`, otherwise `400`.
    /// - `min_v`, `max_v`: optional per-lane clamp bounds (`0, 0` skips extra clamp).
    /// - `default_v`: default scale percentage (`0` or `100` leaves/restores originals).
    ScaleF32VecField,
}

/// One validated row from `profile/tune.tsv` (or legacy `tuning.tsv` / `pnk_tune.tsv`).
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
    /// Optional default (column `c`) or `<key>_count` override for
    /// [`RuleKind::ClampCascadeCountSplitsF32`] (`1..=4`).
    effective_count: Option<i32>,
}

impl TuneRule {
    /// Returns the allowed override range `(lo, hi)` for this rule.
    fn override_range(&self) -> (i32, i32) {
        match self.kind {
            RuleKind::ScaleF32Load
            | RuleKind::ClampCascadeSplitsF32
            | RuleKind::ClampCascadeCountSplitsF32
            | RuleKind::ClampU32Field
            | RuleKind::ClampI32Field
            | RuleKind::ClampF32Field => (self.min_v, self.max_v),
            RuleKind::ScaleU32Field | RuleKind::ScaleF32Field => {
                if self.b >= 0 && self.c >= self.b && self.c > 0 {
                    (self.b, self.c)
                } else {
                    (0, 400)
                }
            }
            RuleKind::ScaleF32VecField => (0, if self.c > 0 { self.c } else { 400 }),
        }
    }

    fn resolve_effective(&self, overrides: &HashMap<String, i32>) -> Option<i32> {
        let (lo, hi) = self.override_range();
        let raw = overrides.get(&self.key).copied().unwrap_or(self.default_v);
        (raw >= lo && raw <= hi).then_some(raw)
    }

    fn resolve_effective_count(&self, overrides: &HashMap<String, i32>) -> Option<i32> {
        if self.kind != RuleKind::ClampCascadeCountSplitsF32 {
            return None;
        }
        let count_key = format!("{}_count", self.key);
        let raw = if let Some(&v) = overrides.get(&count_key) {
            v
        } else {
            self.c
        };
        (1..=MAX_CASCADE_COUNT as i32).contains(&raw).then_some(raw)
    }
}

#[derive(Clone, Copy, Debug)]
struct CascadeEntry {
    site_id: u16,
    base: u64,
    splits_ptr: u64,
    orig_count: usize,
    written_count: usize,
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

#[derive(Clone, Copy, Debug)]
struct F32Entry {
    site_id: u16,
    addr: u64,
    orig: f32,
    last_written: f32,
    stamp: u64,
}

#[derive(Clone, Copy, Debug)]
struct I32Entry {
    site_id: u16,
    addr: u64,
    orig: i32,
    last_written: i32,
    stamp: u64,
}

#[derive(Clone, Copy, Debug)]
struct F32VecEntry {
    site_id: u16,
    addr: u64,
    lanes: usize,
    orig: [f32; 4],
    last_written: [f32; 4],
    stamp: u64,
}

#[derive(Default)]
struct RestoreTables {
    stamp: u64,
    cascades: Vec<CascadeEntry>,
    u32s: Vec<U32Entry>,
    i32s: Vec<I32Entry>,
    f32s: Vec<F32Entry>,
    f32_vecs: Vec<F32VecEntry>,
}

impl RestoreTables {
    fn next_stamp(&mut self) -> u64 {
        self.stamp = self.stamp.wrapping_add(1);
        self.stamp
    }

    fn clear(&mut self) {
        self.cascades.clear();
        self.u32s.clear();
        self.i32s.clear();
        self.f32s.clear();
        self.f32_vecs.clear();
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

    fn find_f32(&self, site_id: u16, addr: u64) -> Option<&F32Entry> {
        self.f32s
            .iter()
            .find(|e| e.site_id == site_id && e.addr == addr)
    }

    fn upsert_f32(&mut self, entry: F32Entry) {
        if let Some(slot) = self
            .f32s
            .iter_mut()
            .find(|e| e.site_id == entry.site_id && e.addr == entry.addr)
        {
            *slot = entry;
            return;
        }
        if self.f32s.len() < PNK_TUNE_RESTORE_CAP {
            self.f32s.push(entry);
            return;
        }
        if let Some(oldest) = self.f32s.iter_mut().min_by_key(|e| e.stamp) {
            *oldest = entry;
        }
    }

    fn find_i32(&self, site_id: u16, addr: u64) -> Option<&I32Entry> {
        self.i32s
            .iter()
            .find(|e| e.site_id == site_id && e.addr == addr)
    }

    fn upsert_i32(&mut self, entry: I32Entry) {
        if let Some(slot) = self
            .i32s
            .iter_mut()
            .find(|e| e.site_id == entry.site_id && e.addr == entry.addr)
        {
            *slot = entry;
            return;
        }
        if self.i32s.len() < PNK_TUNE_RESTORE_CAP {
            self.i32s.push(entry);
            return;
        }
        if let Some(oldest) = self.i32s.iter_mut().min_by_key(|e| e.stamp) {
            *oldest = entry;
        }
    }

    fn find_f32_vec(&self, site_id: u16, addr: u64) -> Option<&F32VecEntry> {
        self.f32_vecs
            .iter()
            .find(|e| e.site_id == site_id && e.addr == addr)
    }

    fn upsert_f32_vec(&mut self, entry: F32VecEntry) {
        if let Some(slot) = self
            .f32_vecs
            .iter_mut()
            .find(|e| e.site_id == entry.site_id && e.addr == entry.addr)
        {
            *slot = entry;
            return;
        }
        if self.f32_vecs.len() < PNK_TUNE_RESTORE_CAP {
            self.f32_vecs.push(entry);
            return;
        }
        if let Some(oldest) = self.f32_vecs.iter_mut().min_by_key(|e| e.stamp) {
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
static TUNE_META: RwLock<Vec<TuneMetaEntry>> = RwLock::new(Vec::new());

/// Returns a snapshot of metadata entries loaded from the sibling `tune_meta.tsv`, if any.
pub fn loaded_tune_meta() -> Vec<TuneMetaEntry> {
    TUNE_META
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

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
        "clamp_cascade_count_splits_f32" => Some(RuleKind::ClampCascadeCountSplitsF32),
        "clamp_u32_field" => Some(RuleKind::ClampU32Field),
        "scale_u32_field" => Some(RuleKind::ScaleU32Field),
        "scale_f32_field" => Some(RuleKind::ScaleF32Field),
        "clamp_f32_field" => Some(RuleKind::ClampF32Field),
        "clamp_i32_field" => Some(RuleKind::ClampI32Field),
        "scale_f32_vec_field" => Some(RuleKind::ScaleF32VecField),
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
        RuleKind::ClampCascadeSplitsF32 | RuleKind::ClampCascadeCountSplitsF32 => {
            if off % 4 != 0
                || off > MAX_FIELD_OFF
                || a < 0
                || (a as u32) % 4 != 0
                || (a as u32) > MAX_FIELD_OFF
                || b < 0
                || (b as u32) % 8 != 0
                || (b as u32) > MAX_FIELD_OFF
                || (kind == RuleKind::ClampCascadeCountSplitsF32
                    && (c < 0 || c > MAX_CASCADE_COUNT as i32))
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
        RuleKind::ScaleF32Field => {
            if off > MAX_FIELD_OFF || b < 0 || c < b || min_v < 0 {
                return None;
            }
            if (max_v as f32) > MAX_VALID_F32 {
                return None;
            }
            if a < 0 {
                if off % 4 != 0 {
                    return None;
                }
            } else if off % 8 != 0 || (a as u32) % 4 != 0 || (a as u32) > MAX_FIELD_OFF {
                return None;
            }
        }
        RuleKind::ClampF32Field => {
            if off > MAX_FIELD_OFF {
                return None;
            }
            let min_f = min_v as f32;
            let max_f = max_v as f32;
            if !min_f.is_finite()
                || !max_f.is_finite()
                || min_f.abs() > MAX_VALID_F32
                || max_f.abs() > MAX_VALID_F32
            {
                return None;
            }
            if a < 0 {
                if off % 4 != 0 {
                    return None;
                }
            } else if off % 8 != 0 || (a as u32) % 4 != 0 || (a as u32) > MAX_FIELD_OFF {
                return None;
            }
        }
        RuleKind::ClampI32Field => {
            if off > MAX_FIELD_OFF {
                return None;
            }
            if a < 0 {
                if off % 4 != 0 {
                    return None;
                }
            } else if off % 8 != 0 || (a as u32) % 4 != 0 || (a as u32) > MAX_FIELD_OFF {
                return None;
            }
        }
        RuleKind::ScaleF32VecField => {
            if off > MAX_FIELD_OFF || !(2..=4).contains(&b) || c < 0 {
                return None;
            }
            if !(min_v == 0 && max_v == 0) {
                let min_f = min_v as f32;
                let max_f = max_v as f32;
                if !min_f.is_finite()
                    || !max_f.is_finite()
                    || min_f.abs() > MAX_VALID_F32
                    || max_f.abs() > MAX_VALID_F32
                {
                    return None;
                }
            }
            if a < 0 {
                if off % 4 != 0 {
                    return None;
                }
            } else if off % 8 != 0 || (a as u32) % 4 != 0 || (a as u32) > MAX_FIELD_OFF {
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
        effective_count: None,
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
            rule.effective_count = rule.resolve_effective_count(overrides);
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
            rule.effective_count = rule.resolve_effective_count(overrides);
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
                unsafe { self.apply_clamp_cascade_splits(rule, regs[idx], false) };
            }
            RuleKind::ClampCascadeCountSplitsF32 => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_clamp_cascade_splits(rule, regs[idx], true) };
            }
            RuleKind::ClampU32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_clamp_u32(rule, regs[idx]) };
            }
            RuleKind::ScaleU32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_scale_u32(rule, regs[idx]) };
            }
            RuleKind::ScaleF32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_scale_f32(rule, regs[idx]) };
            }
            RuleKind::ClampF32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_clamp_f32(rule, regs[idx]) };
            }
            RuleKind::ClampI32Field => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_clamp_i32(rule, regs[idx]) };
            }
            RuleKind::ScaleF32VecField => {
                // SAFETY: guaranteed by caller contract for valid non-null aligned guest pointers.
                unsafe { self.apply_scale_f32_vec(rule, regs[idx]) };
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

    unsafe fn apply_clamp_cascade_splits(&self, rule: &TuneRule, base: u64, clamp_count: bool) {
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
        let max_n = max_casc.min(MAX_CASCADE_COUNT as i32) as usize;
        let n = (raw_n as usize).min(max_n);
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
        let matched = tables
            .find_cascade(rule.site_id, base)
            .copied()
            .filter(|e| {
                e.splits_ptr == splits_ptr
                    && e.orig_count >= 2
                    && e.orig_count <= max_n + 1
                    && ((e.written_count == count
                        && bits_equal_slice(&cur[..count], &e.last_written[..count]))
                        || (e.orig_count == count
                            && bits_equal_slice(&cur[..count], &e.orig[..count])))
            });

        let (orig_count, orig) = match matched {
            Some(entry) => (entry.orig_count, entry.orig),
            None => {
                if rule.effective.is_none() && (!clamp_count || rule.effective_count.is_none()) {
                    return;
                }
                (count, cur)
            }
        };

        let orig_n = orig_count - 1;
        let m = if clamp_count {
            match rule.effective_count {
                Some(c) if c >= 1 => (c as usize).min(orig_n),
                _ => orig_n,
            }
        } else {
            orig_n
        };
        let written_count = m + 1;

        let mut out = orig;
        if m < orig_n {
            out[m] = orig[orig_n];
        }
        if let Some(range_i32) = rule.effective {
            if !clamp_count && (range_i32 <= 0 || (range_i32 as f32) <= orig[0]) {
                return;
            }
            if range_i32 > 0 && (range_i32 as f32) > orig[0] {
                let range = range_i32 as f32;
                if out[m] > range {
                    out[m] = range;
                    let start = orig[0];
                    let span = range - start;
                    for (i, slot) in out.iter_mut().enumerate().take(m).skip(1) {
                        let share = start + span * (i as f32) / (m as f32);
                        if *slot > share {
                            *slot = share;
                        }
                    }
                }
            }
        }

        if clamp_count && raw_n != m as i32 {
            // SAFETY: `n_addr` is non-null, 4-byte aligned, and writable per contract.
            unsafe { (n_addr as *mut i32).write(m as i32) };
        }
        let write_len = if clamp_count {
            orig_count
        } else {
            written_count
        };
        for (i, &val) in out.iter().take(write_len).enumerate() {
            // SAFETY: checked above; `splits_ptr` is aligned and writable per contract.
            unsafe { (splits_ptr as *mut f32).add(i).write(val) };
        }

        let stamp = tables.next_stamp();
        tables.upsert_cascade(CascadeEntry {
            site_id: rule.site_id,
            base,
            splits_ptr,
            orig_count,
            written_count,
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

    unsafe fn resolve_f32_field_addr(rule: &TuneRule, base: u64) -> Option<*mut f32> {
        if base == 0 {
            return None;
        }
        if rule.a < 0 {
            let addr = base.checked_add(u64::from(rule.off))?;
            if addr % 4 != 0 {
                return None;
            }
            Some(addr as *mut f32)
        } else {
            let ptr_addr = base.checked_add(u64::from(rule.off))?;
            if ptr_addr % 8 != 0 {
                return None;
            }
            // SAFETY: `ptr_addr` is non-null, 8-byte aligned, and valid per `apply`'s contract.
            let inner = unsafe { (ptr_addr as *const u64).read() };
            if inner == 0 {
                return None;
            }
            let addr = inner.checked_add(rule.a as u64)?;
            if addr % 4 != 0 {
                return None;
            }
            Some(addr as *mut f32)
        }
    }

    unsafe fn apply_scale_f32(&self, rule: &TuneRule, base: u64) {
        let Some(ptr) = (unsafe { Self::resolve_f32_field_addr(rule, base) }) else {
            return;
        };
        // SAFETY: `ptr` is non-null, 4-byte aligned, and valid per `apply`'s contract.
        let cur = unsafe { ptr.read() };
        if !cur.is_finite() || cur <= 0.0 || cur >= MAX_VALID_F32 {
            return;
        }

        let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
        let existing = tables.find_f32(rule.site_id, ptr as u64).copied();
        let active_scale = rule.effective.filter(|&pct| pct > 0 && pct != 100);
        if active_scale.is_none() && existing.is_none() {
            return;
        }

        let orig = match existing {
            Some(entry)
                if cur.to_bits() == entry.last_written.to_bits()
                    || cur.to_bits() == entry.orig.to_bits() =>
            {
                entry.orig
            }
            _ => cur,
        };
        let next = match active_scale {
            Some(pct) => {
                let mut scaled = orig * (pct as f32) / 100.0;
                if !(rule.min_v == 0 && rule.max_v == 0) {
                    scaled = scaled.clamp(rule.min_v as f32, rule.max_v as f32);
                }
                if !scaled.is_finite() || scaled <= 0.0 || scaled >= MAX_VALID_F32 {
                    return;
                }
                scaled
            }
            None => orig,
        };
        if next.to_bits() != cur.to_bits() {
            // SAFETY: `ptr` is aligned and writable per contract.
            unsafe { ptr.write(next) };
        }
        let stamp = tables.next_stamp();
        tables.upsert_f32(F32Entry {
            site_id: rule.site_id,
            addr: ptr as u64,
            orig,
            last_written: next,
            stamp,
        });
    }

    unsafe fn apply_clamp_f32(&self, rule: &TuneRule, base: u64) {
        let Some(ptr) = (unsafe { Self::resolve_f32_field_addr(rule, base) }) else {
            return;
        };
        // SAFETY: `ptr` is non-null, 4-byte aligned, and valid per `apply`'s contract.
        let cur = unsafe { ptr.read() };
        if !cur.is_finite() || cur.abs() > MAX_VALID_F32 {
            return;
        }

        let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
        let existing = tables.find_f32(rule.site_id, ptr as u64).copied();
        if rule.effective.is_none() && existing.is_none() {
            return;
        }

        let orig = match existing {
            Some(entry)
                if cur.to_bits() == entry.last_written.to_bits()
                    || cur.to_bits() == entry.orig.to_bits() =>
            {
                entry.orig
            }
            _ => cur,
        };
        let next = match rule.effective {
            Some(upper) => orig.clamp(rule.min_v as f32, upper as f32),
            None => orig,
        };
        if !next.is_finite() {
            return;
        }
        if next.to_bits() != cur.to_bits() {
            // SAFETY: `ptr` is aligned and writable per contract.
            unsafe { ptr.write(next) };
        }
        let stamp = tables.next_stamp();
        tables.upsert_f32(F32Entry {
            site_id: rule.site_id,
            addr: ptr as u64,
            orig,
            last_written: next,
            stamp,
        });
    }

    unsafe fn apply_clamp_i32(&self, rule: &TuneRule, base: u64) {
        let Some(f_ptr) = (unsafe { Self::resolve_f32_field_addr(rule, base) }) else {
            return;
        };
        let ptr = f_ptr.cast::<i32>();
        // SAFETY: `ptr` is non-null, 4-byte aligned, and valid per `apply`'s contract.
        let cur = unsafe { ptr.read() };
        let keep_orig = rule.b != 0;

        if keep_orig {
            let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
            let existing = tables.find_i32(rule.site_id, ptr as u64).copied();
            if rule.effective.is_none() && existing.is_none() {
                return;
            }
            let orig = match existing {
                Some(entry) if cur == entry.last_written || cur == entry.orig => entry.orig,
                _ => cur,
            };
            let next = match rule.effective {
                Some(upper) => orig.clamp(rule.min_v, upper),
                None => orig,
            };
            if next != cur {
                // SAFETY: `ptr` is aligned and writable per contract.
                unsafe { ptr.write(next) };
            }
            let stamp = tables.next_stamp();
            tables.upsert_i32(I32Entry {
                site_id: rule.site_id,
                addr: ptr as u64,
                orig,
                last_written: next,
                stamp,
            });
        } else if let Some(upper) = rule.effective {
            let next = cur.clamp(rule.min_v, upper);
            if next != cur {
                // SAFETY: `ptr` is aligned and writable per contract.
                unsafe { ptr.write(next) };
            }
        }
    }

    unsafe fn apply_scale_f32_vec(&self, rule: &TuneRule, base: u64) {
        let lanes = rule.b as usize;
        if !(2..=4).contains(&lanes) {
            return;
        }
        let Some(ptr) = (unsafe { Self::resolve_f32_field_addr(rule, base) }) else {
            return;
        };
        let mut cur = [0.0f32; 4];
        for (i, slot) in cur.iter_mut().take(lanes).enumerate() {
            // SAFETY: `ptr` is non-null, 4-byte aligned, and valid for `lanes` floats per contract.
            let v = unsafe { ptr.add(i).read() };
            if !v.is_finite() || v.abs() > MAX_VALID_F32 {
                return;
            }
            *slot = v;
        }

        let mut tables = self.restore.lock().unwrap_or_else(|e| e.into_inner());
        let existing = tables.find_f32_vec(rule.site_id, ptr as u64).copied();
        let active_scale = rule.effective.filter(|&pct| pct > 0 && pct != 100);
        if active_scale.is_none() && existing.is_none() {
            return;
        }

        let orig = match existing {
            Some(entry)
                if entry.lanes == lanes
                    && (bits_equal_slice(&cur[..lanes], &entry.last_written[..lanes])
                        || bits_equal_slice(&cur[..lanes], &entry.orig[..lanes])) =>
            {
                entry.orig
            }
            _ => cur,
        };

        let mut next = orig;
        if let Some(pct) = active_scale {
            let scale = (pct as f32) / 100.0;
            let clamp = !(rule.min_v == 0 && rule.max_v == 0);
            for slot in next.iter_mut().take(lanes) {
                let mut v = *slot * scale;
                if clamp {
                    v = v.clamp(rule.min_v as f32, rule.max_v as f32);
                }
                if !v.is_finite() || v.abs() > MAX_VALID_F32 {
                    return;
                }
                *slot = v;
            }
        }

        for i in 0..lanes {
            if next[i].to_bits() != cur[i].to_bits() {
                // SAFETY: `ptr` is aligned and writable for `lanes` floats per contract.
                unsafe { ptr.add(i).write(next[i]) };
            }
        }
        let stamp = tables.next_stamp();
        tables.upsert_f32_vec(F32VecEntry {
            site_id: rule.site_id,
            addr: ptr as u64,
            lanes,
            orig,
            last_written: next,
            stamp,
        });
    }
}

/// Declarative UI/schema metadata entry loaded from `profile/tune_meta.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TuneMetaEntry {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub min_v: i32,
    pub max_v: i32,
    pub default_v: i32,
    pub step: i32,
    pub unit: String,
    pub description: String,
}

/// Parses declarative `profile/tune_meta.tsv` schema metadata rows:
/// `key\tlabel\tkind\tmin\tmax\tdefault\tstep\tunit\tdescription`.
///
/// Malformed rows, duplicate keys, invalid kinds (`int`, `bool`, `pct`, `enum`), or out-of-range
/// defaults are skipped so a bad row never breaks healthy controls.
pub fn parse_tune_meta_tsv(tsv: &str) -> Vec<TuneMetaEntry> {
    let mut out = Vec::new();
    for raw in tsv.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let (
            Some(key),
            Some(label),
            Some(kind),
            Some(min_s),
            Some(max_s),
            Some(def_s),
            Some(step_s),
            Some(unit),
            Some(desc),
        ) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        )
        else {
            continue;
        };
        if fields.next().is_some()
            || !valid_key(key)
            || label.trim().is_empty()
            || !matches!(kind, "int" | "bool" | "pct" | "enum")
        {
            continue;
        }
        let (Ok(min_v), Ok(max_v), Ok(default_v), Ok(step)) = (
            min_s.parse::<i32>(),
            max_s.parse::<i32>(),
            def_s.parse::<i32>(),
            step_s.parse::<i32>(),
        ) else {
            continue;
        };
        if min_v > max_v || default_v < min_v || default_v > max_v || step < 0 {
            continue;
        }
        if out.iter().any(|e: &TuneMetaEntry| e.key == key) {
            continue;
        }
        out.push(TuneMetaEntry {
            key: key.to_string(),
            label: label.to_string(),
            kind: kind.to_string(),
            min_v,
            max_v,
            default_v,
            step,
            unit: unit.to_string(),
            description: desc.to_string(),
        });
        if out.len() >= MAX_RULES {
            break;
        }
    }
    out
}

/// Discovers an optional sibling `tune_meta.tsv` alongside a resolved `tune.tsv` path.
pub fn discover_tune_meta_path(tune_path: &Path) -> Option<PathBuf> {
    let dir = tune_path.parent()?;
    for rel in ["tune_meta.tsv", "profile/tune_meta.tsv"] {
        let cand = rel
            .split('/')
            .fold(dir.to_path_buf(), |acc, part| acc.join(part));
        if cand.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Some(cand);
        }
    }
    None
}

/// Initializes the global tuning engine from a `profile/tune.tsv` (or legacy `tuning.tsv` /
/// `pnk_tune.tsv`) file path and `main_build_id`.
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

const TUNE_CANDIDATES: [&str; 7] = [
    "tune.tsv",
    "profile/tune.tsv",
    "tuning.tsv",
    "profile/tuning.tsv",
    "pnk_tune.tsv",
    "profile/pnk_tune.tsv",
    "tuning/pnk_tune.tsv",
];

fn discover_tune_path(explicit: Option<&str>, profile_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let dir = Path::new(profile_path.filter(|s| !s.is_empty())?).parent()?;
    for rel in TUNE_CANDIDATES {
        let cand = rel
            .split('/')
            .fold(dir.to_path_buf(), |acc, part| acc.join(part));
        if cand.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Some(cand);
        }
    }
    None
}

/// Initializes the global tuning engine from `DM_PNK_TUNE*` environment settings and `main_build_id`.
///
/// Reads `DM_PNK_TUNE` (default `true`; `"0"` disables without touching disk),
/// `DM_PNK_TUNE_PATH` (falling back to sibling candidates next to `DM_PROFILE_PATH` in priority
/// order: `tune.tsv`, `profile/tune.tsv`, `tuning.tsv`, `profile/tuning.tsv`, `pnk_tune.tsv`,
/// `profile/pnk_tune.tsv`, `tuning/pnk_tune.tsv`), and `DM_PNK_TUNE_OVERRIDES` (comma/semicolon
/// `key=val` list).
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
    let meta = discover_tune_meta_path(&path)
        .and_then(|mp| fs::read_to_string(mp).ok())
        .map(|src| parse_tune_meta_tsv(&src))
        .unwrap_or_default();
    let meta_count = meta.len();
    *TUNE_META.write().unwrap_or_else(|e| e.into_inner()) = meta;
    if meta_count > 0 {
        rt_config::log::log(format_args!(
            "pnk_tune: loaded {meta_count} metadata entr(ies) alongside {}",
            path.display()
        ));
    }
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
    TUNE_META.write().unwrap_or_else(|e| e.into_inner()).clear();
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
    fn clamp_cascade_count_splits_clamps_restores_and_caps_at_original() {
        #[repr(C, align(8))]
        struct Obj {
            n: i32,
            max_n: i32,
            splits_ptr: u64,
        }

        let tsv = format!(
            "2\t{BUILD_A}\tclamp_cascade_count_splits_f32\tshadow\t1\t0\t4\t8\t0\t10\t5000\t0\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut splits = [2.0f32, 15.0, 30.0, 60.0];
        let mut obj = Obj {
            n: 3,
            max_n: 4,
            splits_ptr: splits.as_mut_ptr() as u64,
        };
        let mut regs = [0u64; 4];
        regs[1] = (&raw mut obj) as u64;

        // 3 -> 2 cascades with range clamp 60 -> 25.
        // out[2] = min(orig[3]=60, 25) = 25; inner share[1] = 2 + (25-2)*1/2 = 13.5 < 15.
        engine.set_overrides(&parse_overrides("shadow=25,shadow_count=2"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 2);
        assert!((splits[0] - 2.0).abs() < 1e-4);
        assert!((splits[1] - 13.5).abs() < 1e-4);
        assert!((splits[2] - 25.0).abs() < 1e-4);
        assert!((splits[3] - 60.0).abs() < 1e-4);

        // Repeating the same call must not compound or lose original count/splits.
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 2);
        assert!((splits[1] - 13.5).abs() < 1e-4);
        assert!((splits[2] - 25.0).abs() < 1e-4);

        // Raising back 2 -> 3 and range 25 -> 60 restores both count and splits exactly.
        engine.set_overrides(&parse_overrides("shadow=60,shadow_count=3"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 3);
        assert_eq!(splits, [2.0, 15.0, 30.0, 60.0]);

        // Clamp 3 -> 2 with count only (range unset) remaps splits[2] = orig[3] = 60.
        engine.set_overrides(&parse_overrides("shadow_count=2"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 2);
        assert_eq!(splits, [2.0, 15.0, 60.0, 60.0]);

        // Asking for count=4 (> orig_count-1 = 3) restores to original 3, never exceeds it.
        engine.set_overrides(&parse_overrides("shadow_count=4"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 3);
        assert_eq!(splits, [2.0, 15.0, 30.0, 60.0]);

        // Setting count=0 also keeps original count (3).
        engine.set_overrides(&parse_overrides("shadow_count=2,shadow=25"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 2);
        engine.set_overrides(&parse_overrides("shadow_count=0,shadow=60"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 3);
        assert_eq!(splits, [2.0, 15.0, 30.0, 60.0]);

        // Unset <key>_count keeps orig_count (3) while still clamping range.
        engine.set_overrides(&parse_overrides("shadow=26"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 3);
        assert!((splits[0] - 2.0).abs() < 1e-4);
        assert!((splits[1] - 10.0).abs() < 1e-4);
        assert!((splits[2] - 18.0).abs() < 1e-4);
        assert!((splits[3] - 26.0).abs() < 1e-4);

        // Disabling restores full original state cleanly.
        engine.set_overrides(&HashMap::new());
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 3);
        assert_eq!(splits, [2.0, 15.0, 30.0, 60.0]);

        // Existing count=2 -> count=1 works and never goes below 1.
        engine.set_overrides(&parse_overrides("shadow_count=1,shadow=40"));
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 1);
        assert!((splits[0] - 2.0).abs() < 1e-4);
        assert!((splits[1] - 40.0).abs() < 1e-4);

        // Unsetting both restores 3 cascades and original splits.
        engine.set_overrides(&HashMap::new());
        unsafe { engine.apply(2, &mut regs) };
        assert_eq!(obj.n, 3);
        assert_eq!(splits, [2.0, 15.0, 30.0, 60.0]);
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

        // Sibling discovery checks all 7 candidates in canonical priority order:
        // tune.tsv > profile/tune.tsv > tuning.tsv > profile/tuning.tsv >
        // pnk_tune.tsv > profile/pnk_tune.tsv > tuning/pnk_tune.tsv.
        let ranked = [
            ("tune.tsv", 10i32),
            ("profile/tune.tsv", 20),
            ("tuning.tsv", 30),
            ("profile/tuning.tsv", 40),
            ("pnk_tune.tsv", 50),
            ("profile/pnk_tune.tsv", 60),
            ("tuning/pnk_tune.tsv", 70),
        ];
        for (rel, pct) in ranked {
            let file = rel
                .split('/')
                .fold(base.clone(), |acc, part| acc.join(part));
            let content =
                format!("15\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t16\t0\t0\t0\t10\t200\t{pct}\n");
            fs::write(&file, content).unwrap();
        }
        let mut probe = Align16([0u8; 32]);
        probe.0[16..20].copy_from_slice(&100.0f32.to_ne_bytes());
        for (rel, expected_pct) in ranked {
            let file = rel
                .split('/')
                .fold(base.clone(), |acc, part| acc.join(part));
            assert_eq!(
                discover_tune_path(None, profile_path.to_str()),
                Some(file.clone()),
                "expected {rel} to win discovery"
            );
            assert_eq!(
                unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) },
                1,
                "expected discovery for {rel}"
            );
            assert_eq!(pn_pnk_tune_rule_count(), 1);
            let mut regs = [probe.0.as_mut_ptr() as u64; 30];
            unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), 15) };
            let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
            assert!(
                (scaled - expected_pct as f32).abs() < 1e-4,
                "expected {rel} ({expected_pct}%) to win, got {scaled}"
            );
            // Wrong build_id fails closed.
            assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_b.as_ptr()) }, 0);
            assert_eq!(pn_pnk_tune_rule_count(), 0);
            fs::remove_file(&file).unwrap();
        }
        assert_eq!(discover_tune_path(None, profile_path.to_str()), None);
        assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) }, 0);
        assert_eq!(pn_pnk_tune_rule_count(), 0);

        // Empty higher-priority tune.tsv is skipped in favor of non-empty profile/tune.tsv.
        let empty_top = base.join("tune.tsv");
        let fallback = base.join("profile").join("tune.tsv");
        fs::create_dir_all(fallback.parent().unwrap()).unwrap();
        fs::write(&empty_top, "").unwrap();
        fs::write(&fallback, &tsv).unwrap();
        assert_eq!(
            discover_tune_path(None, profile_path.to_str()),
            Some(fallback.clone())
        );
        fs::remove_file(&empty_top).unwrap();
        fs::remove_file(&fallback).unwrap();

        // Explicit DM_PNK_TUNE_PATH beats all sibling candidates (including tune.tsv).
        let explicit = base.join("explicit_override.tsv");
        let explicit_tsv =
            format!("15\t{BUILD_A}\tscale_f32_load\tfoliage\t0\t16\t0\t0\t0\t10\t200\t85\n");
        fs::write(base.join("tune.tsv"), &tsv).unwrap();
        fs::write(&explicit, &explicit_tsv).unwrap();
        {
            let _exp = EnvOverrideGuard::set(
                &[("DM_PNK_TUNE_PATH", Some(explicit.to_str().unwrap()))],
                &["DM_PNK_TUNE_PATH"],
            );
            assert_eq!(
                discover_tune_path(explicit.to_str(), profile_path.to_str()),
                Some(explicit.clone())
            );
            assert_eq!(unsafe { pn_pnk_tune_init_from_env(c_build_a.as_ptr()) }, 1);
            let mut regs = [probe.0.as_mut_ptr() as u64; 30];
            unsafe { pn_pnk_tune_obs_gate(regs.as_mut_ptr(), 15) };
            let scaled = unsafe { ((regs[0] + 16) as *const f32).read() };
            assert!((scaled - 85.0).abs() < 1e-4);
        }

        // Disabled via DM_PNK_TUNE=0 does not load even with an explicit valid path.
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

    #[test]
    fn scale_f32_field_direct_indirect_non_compounding_and_restore() {
        #[repr(C, align(8))]
        struct Holder {
            _pad: u64,
            target_ptr: u64,
        }
        #[repr(C, align(8))]
        struct Target {
            val_zero: f32,
            _gap: f32,
            _pad: f32,
            val_twelve: f32,
        }

        let tsv = format!(
            "20\t{BUILD_A}\tscale_f32_field\tdirect_s\t0\t4\t-1\t10\t200\t10\t500\t50\n\
             21\t{BUILD_A}\tscale_f32_field\tindirect_s\t1\t8\t0\t10\t200\t0\t0\t50\n\
             22\t{BUILD_A}\tscale_f32_field\tindirect_off\t2\t8\t12\t10\t300\t20\t180\t150\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut direct_buf = Align16([0u8; 16]);
        direct_buf.0[4..8].copy_from_slice(&120.0f32.to_ne_bytes());

        let mut target = Target {
            val_zero: 80.0,
            _gap: 0.0,
            _pad: 0.0,
            val_twelve: 100.0,
        };
        let mut holder = Holder {
            _pad: 0,
            target_ptr: (&raw mut target) as u64,
        };

        let mut regs = [0u64; 4];
        regs[0] = direct_buf.0.as_mut_ptr() as u64;
        regs[1] = (&raw mut holder) as u64;
        regs[2] = (&raw mut holder) as u64;

        // Repeated calls never compound.
        for _ in 0..5 {
            unsafe { engine.apply(20, &mut regs) };
            unsafe { engine.apply(21, &mut regs) };
            unsafe { engine.apply(22, &mut regs) };
        }
        let read_direct = |buf: &Align16<16>| f32::from_ne_bytes(buf.0[4..8].try_into().unwrap());
        assert!((read_direct(&direct_buf) - 60.0).abs() < 1e-4);
        assert!((target.val_zero - 40.0).abs() < 1e-4);
        assert!((target.val_twelve - 150.0).abs() < 1e-4);

        // Override changes scale from original and respect [min_v, max_v] clamping.
        engine.set_overrides(&parse_overrides(
            "direct_s=200,indirect_s=150,indirect_off=250",
        ));
        unsafe { engine.apply(20, &mut regs) };
        unsafe { engine.apply(21, &mut regs) };
        unsafe { engine.apply(22, &mut regs) };
        assert!((read_direct(&direct_buf) - 240.0).abs() < 1e-4);
        assert!((target.val_zero - 120.0).abs() < 1e-4);
        // 100 * 250 / 100 = 250 -> clamped to max_v = 180.
        assert!((target.val_twelve - 180.0).abs() < 1e-4);

        // Lower bound clamp check (120 * 10 / 100 = 12; 100 * 10 / 100 = 10 -> min_v = 20).
        engine.set_overrides(&parse_overrides(
            "direct_s=10,indirect_s=100,indirect_off=10",
        ));
        unsafe { engine.apply(20, &mut regs) };
        unsafe { engine.apply(21, &mut regs) };
        unsafe { engine.apply(22, &mut regs) };
        assert!((read_direct(&direct_buf) - 12.0).abs() < 1e-4);
        assert!((target.val_zero - 80.0).abs() < 1e-4);
        assert!((target.val_twelve - 20.0).abs() < 1e-4);

        // Out-of-range overrides restore original values cleanly.
        engine.set_overrides(&parse_overrides(
            "direct_s=999,indirect_s=0,indirect_off=500",
        ));
        unsafe { engine.apply(20, &mut regs) };
        unsafe { engine.apply(21, &mut regs) };
        unsafe { engine.apply(22, &mut regs) };
        assert!((read_direct(&direct_buf) - 120.0).abs() < 1e-4);
        assert!((target.val_zero - 80.0).abs() < 1e-4);
        assert!((target.val_twelve - 100.0).abs() < 1e-4);

        // External write refreshes tracked original.
        engine.set_overrides(&parse_overrides("direct_s=50"));
        direct_buf.0[4..8].copy_from_slice(&200.0f32.to_ne_bytes());
        unsafe { engine.apply(20, &mut regs) };
        assert!((read_direct(&direct_buf) - 100.0).abs() < 1e-4);
        engine.set_overrides(&parse_overrides("direct_s=999"));
        unsafe { engine.apply(20, &mut regs) };
        assert!((read_direct(&direct_buf) - 200.0).abs() < 1e-4);
    }

    #[test]
    fn clamp_f32_field_direct_indirect_floor_negative_and_restore() {
        #[repr(C, align(8))]
        struct Holder {
            target_ptr: u64,
        }
        #[repr(C, align(8))]
        struct Target {
            a: f32,
            b: f32,
            c: f32,
        }

        let tsv = format!(
            "30\t{BUILD_A}\tclamp_f32_field\tdirect_c\t0\t0\t-1\t0\t0\t10\t200\t50\n\
             31\t{BUILD_A}\tclamp_f32_field\tindirect_c\t1\t0\t0\t0\t0\t-100\t100\t0\n\
             32\t{BUILD_A}\tclamp_f32_field\tindirect_off\t2\t0\t8\t0\t0\t5\t100\t40\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        let mut direct_val: f32 = 120.0;
        let mut target = Target {
            a: 25.0,
            b: 0.0,
            c: 2.0,
        };
        let mut holder = Holder {
            target_ptr: (&raw mut target) as u64,
        };
        let mut regs = [0u64; 4];
        regs[0] = (&raw mut direct_val) as u64;
        regs[1] = (&raw mut holder) as u64;
        regs[2] = (&raw mut holder) as u64;

        // Repeated calls never compound; min_v floor raises c from 2.0 -> 5.0; negative upper 0.0 clamps a from 25.0 -> 0.0.
        for _ in 0..5 {
            unsafe { engine.apply(30, &mut regs) };
            unsafe { engine.apply(31, &mut regs) };
            unsafe { engine.apply(32, &mut regs) };
        }
        assert_eq!(direct_val, 50.0);
        assert_eq!(target.a, 0.0);
        assert_eq!(target.c, 5.0);

        // Raising cap restores from original, never stuck at clamped value.
        engine.set_overrides(&parse_overrides("direct_c=150,indirect_c=50"));
        unsafe { engine.apply(30, &mut regs) };
        unsafe { engine.apply(31, &mut regs) };
        assert_eq!(direct_val, 120.0);
        assert_eq!(target.a, 25.0);

        // Out-of-range disables and restores original values (including below min_v).
        engine.set_overrides(&parse_overrides(
            "direct_c=999,indirect_c=999,indirect_off=999",
        ));
        unsafe { engine.apply(30, &mut regs) };
        unsafe { engine.apply(31, &mut regs) };
        unsafe { engine.apply(32, &mut regs) };
        assert_eq!(direct_val, 120.0);
        assert_eq!(target.a, 25.0);
        assert_eq!(target.c, 2.0);

        // Negative bounds clamp below floor as expected.
        target.a = -250.0;
        engine.set_overrides(&parse_overrides("indirect_c=-20"));
        unsafe { engine.apply(31, &mut regs) };
        assert_eq!(target.a, -100.0);
        engine.set_overrides(&parse_overrides("indirect_c=999"));
        unsafe { engine.apply(31, &mut regs) };
        assert_eq!(target.a, -250.0);
    }

    #[test]
    fn f32_field_verbs_fail_closed_and_cap_restore_table() {
        #[repr(C, align(8))]
        struct Holder {
            target_ptr: u64,
        }

        let tsv = format!(
            "40\t{BUILD_A}\tscale_f32_field\tsf\t0\t0\t-1\t10\t200\t0\t0\t50\n\
             41\t{BUILD_A}\tclamp_f32_field\tcf\t1\t0\t-1\t0\t0\t-100\t100\t50\n\
             42\t{BUILD_A}\tscale_f32_field\tsfi\t2\t0\t0\t10\t200\t0\t0\t50\n"
        );
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();

        // NaN / Inf / out-of-range fail closed without mutating memory.
        for bad in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -10.0,
            0.0,
            100_000.0,
            250_000.0,
        ] {
            let mut v = bad;
            let mut regs = [(&raw mut v) as u64, 0, 0, 0];
            unsafe { engine.apply(40, &mut regs) };
            assert_eq!(v.to_bits(), bad.to_bits());
        }
        for bad in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            100_001.0,
            -100_001.0,
        ] {
            let mut v = bad;
            let mut regs = [0, (&raw mut v) as u64, 0, 0];
            unsafe { engine.apply(41, &mut regs) };
            assert_eq!(v.to_bits(), bad.to_bits());
        }

        // Null base, null indirect pointer, and misaligned pointers are safe no-ops.
        let mut regs = [0u64; 4];
        unsafe { engine.apply(40, &mut regs) };
        unsafe { engine.apply(41, &mut regs) };
        unsafe { engine.apply(42, &mut regs) };

        let mut null_holder = Holder { target_ptr: 0 };
        regs[2] = (&raw mut null_holder) as u64;
        unsafe { engine.apply(42, &mut regs) };

        let mut align_buf = Align16([0u8; 32]);
        align_buf.0[2..6].copy_from_slice(&50.0f32.to_ne_bytes());
        let unaligned = (align_buf.0.as_mut_ptr() as u64) + 2;
        let mut bad_holder = Holder {
            target_ptr: unaligned,
        };
        regs = [unaligned, unaligned, (&raw mut bad_holder) as u64, 0];
        unsafe { engine.apply(40, &mut regs) };
        unsafe { engine.apply(41, &mut regs) };
        unsafe { engine.apply(42, &mut regs) };
        assert_eq!(
            f32::from_ne_bytes(align_buf.0[2..6].try_into().unwrap()),
            50.0
        );

        // Malformed TSV rows for the new verbs are rejected.
        for bad_line in [
            format!("1\t{BUILD_A}\tscale_f32_field\tk\t0\t2\t-1\t10\t200\t0\t0\t50"),
            format!("1\t{BUILD_A}\tscale_f32_field\tk\t0\t4\t0\t10\t200\t0\t0\t50"),
            format!("1\t{BUILD_A}\tscale_f32_field\tk\t0\t0\t2\t10\t200\t0\t0\t50"),
            format!("1\t{BUILD_A}\tscale_f32_field\tk\t0\t0\t-1\t200\t10\t0\t0\t50"),
            format!("1\t{BUILD_A}\tscale_f32_field\tk\t0\t0\t-1\t10\t200\t-1\t10\t50"),
            format!("1\t{BUILD_A}\tscale_f32_field\tk\t0\t0\t-1\t10\t200\t0\t100001\t50"),
            format!("1\t{BUILD_A}\tclamp_f32_field\tk\t0\t2\t-1\t0\t0\t0\t100\t50"),
            format!("1\t{BUILD_A}\tclamp_f32_field\tk\t0\t4\t0\t0\t0\t0\t100\t50"),
            format!("1\t{BUILD_A}\tclamp_f32_field\tk\t0\t0\t2\t0\t0\t0\t100\t50"),
            format!("1\t{BUILD_A}\tclamp_f32_field\tk\t0\t0\t-1\t0\t0\t-100001\t100\t50"),
            format!("1\t{BUILD_A}\tclamp_f32_field\tk\t0\t0\t-1\t0\t0\t0\t100001\t50"),
        ] {
            assert!(
                parse_rule_line(&bad_line).is_none(),
                "expected reject: {bad_line:?}"
            );
        }

        // Bounded restore table saturates cleanly at PNK_TUNE_RESTORE_CAP and evicts oldest entries.
        const COUNT: usize = PNK_TUNE_RESTORE_CAP + 4;
        let mut vals = [100.0f32; COUNT];
        for v in &mut vals {
            let mut r = [(&raw mut *v) as u64, 0, 0, 0];
            unsafe { engine.apply(40, &mut r) };
        }
        {
            let tables = engine.restore.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(tables.f32s.len(), PNK_TUNE_RESTORE_CAP);
            assert!(tables.find_f32(40, (&raw const vals[0]) as u64).is_none());
            assert!(
                tables
                    .find_f32(40, (&raw const vals[COUNT - 1]) as u64)
                    .is_some()
            );
        }
        // Disabling restores the newest retained entries back to 100.0.
        engine.set_overrides(&parse_overrides("sf=999"));
        for v in &mut vals[COUNT - PNK_TUNE_RESTORE_CAP..] {
            let mut r = [(&raw mut *v) as u64, 0, 0, 0];
            unsafe { engine.apply(40, &mut r) };
            assert_eq!(*v, 100.0);
        }
    }

    #[test]
    fn cascade_count_default_in_column_c_and_overrides() {
        let tsv = format!(
            "7\t{BUILD_A}\tclamp_cascade_count_splits_f32\tshadow_range\t0\t0\t4\t8\t2\t10\t20000\t100\n"
        );
        let mut splits = [2.0f32, 32.0, 64.0, 128.0, 3000.0];
        #[repr(C)]
        struct Mgr {
            count: i32,
            max_count: i32,
            splits_ptr: u64,
        }
        let mut mgr = Mgr {
            count: 4,
            max_count: 4,
            splits_ptr: splits.as_mut_ptr() as u64,
        };

        // Default column c = 2 clamps to 2 cascades with no env override.
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();
        let mut regs = [(&raw mut mgr) as u64, 0, 0, 0];
        unsafe { engine.apply(7, &mut regs) };
        assert_eq!(mgr.count, 2);
        assert_eq!(splits[2], 100.0);

        // Explicit shadow_range_count=3 overrides default c=2.
        engine.set_overrides(&parse_overrides("shadow_range_count=3"));
        unsafe { engine.apply(7, &mut regs) };
        assert_eq!(mgr.count, 3);
        assert_eq!(splits[3], 100.0);

        // Explicit shadow_range_count=0 restores original count (4).
        engine.set_overrides(&parse_overrides("shadow_range_count=0"));
        unsafe { engine.apply(7, &mut regs) };
        assert_eq!(mgr.count, 4);
        assert_eq!(splits[4], 100.0);

        // Invalid c values (< 0 or > 4) are rejected at parse time.
        for bad_c in [-1, 5, 99] {
            let bad = format!(
                "7\t{BUILD_A}\tclamp_cascade_count_splits_f32\tshadow_range\t0\t0\t4\t8\t{bad_c}\t10\t20000\t100"
            );
            assert!(
                parse_rule_line(&bad).is_none(),
                "expected reject for c={bad_c}"
            );
        }
    }

    #[test]
    fn clamp_i32_field_direct_indirect_and_restore() {
        let tsv = format!(
            "10\t{BUILD_A}\tclamp_i32_field\tlod_tier\t0\t0\t-1\t1\t0\t-2\t8\t2\n\
             11\t{BUILD_A}\tclamp_i32_field\tlod_ind\t0\t8\t4\t1\t0\t0\t10\t3\n"
        );
        #[repr(C)]
        struct BoxObj {
            val: i32,
            _pad: i32,
            ptr: u64,
        }
        let mut inner = [0i32, 9i32];
        let mut obj = BoxObj {
            val: 6,
            _pad: 0,
            ptr: inner.as_mut_ptr() as u64,
        };
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();
        let mut regs = [(&raw mut obj) as u64, 0];
        unsafe {
            engine.apply(10, &mut regs);
            engine.apply(11, &mut regs);
        }
        assert_eq!(obj.val, 2);
        assert_eq!(inner[1], 3);

        // Out-of-range override restores originals without losing them.
        engine.set_overrides(&parse_overrides("lod_tier=99,lod_ind=-5"));
        unsafe {
            engine.apply(10, &mut regs);
            engine.apply(11, &mut regs);
        }
        assert_eq!(obj.val, 6);
        assert_eq!(inner[1], 9);
    }

    #[test]
    fn scale_f32_vec_field_scales_atomically_and_restores() {
        let tsv =
            format!("12\t{BUILD_A}\tscale_f32_vec_field\tbounds\t0\t0\t-1\t3\t200\t0\t0\t50\n");
        let mut vec = [10.0f32, -20.0, 40.0, 99.0];
        let mut engine = TuneEngine::from_tsv(&tsv, BUILD_A, &HashMap::new()).unwrap();
        let mut regs = [vec.as_mut_ptr() as u64];
        unsafe { engine.apply(12, &mut regs) };
        assert_eq!(vec, [5.0, -10.0, 20.0, 99.0]);

        // Re-applying must not compound.
        unsafe { engine.apply(12, &mut regs) };
        assert_eq!(vec, [5.0, -10.0, 20.0, 99.0]);

        // 100% restores exact original lanes.
        engine.set_overrides(&parse_overrides("bounds=100"));
        unsafe { engine.apply(12, &mut regs) };
        assert_eq!(vec, [10.0, -20.0, 40.0, 99.0]);

        // NaN in any lane aborts before mutating earlier lanes.
        vec[2] = f32::NAN;
        engine.set_overrides(&parse_overrides("bounds=50"));
        unsafe { engine.apply(12, &mut regs) };
        assert_eq!(vec[0], 10.0);
        assert_eq!(vec[1], -20.0);
        assert!(vec[2].is_nan());

        // Reject invalid lane counts.
        for bad_b in [0, 1, 5] {
            let bad = format!(
                "12\t{BUILD_A}\tscale_f32_vec_field\tbounds\t0\t0\t-1\t{bad_b}\t200\t0\t0\t50"
            );
            assert!(parse_rule_line(&bad).is_none());
        }
    }

    #[test]
    fn parse_tune_meta_tsv_validates_rows_and_deduplicates() {
        let meta = "\
# comment\n\
\n\
draw_dist\tDraw distance\tpct\t25\t150\t100\t5\t%\tDistance multiplier\r\n\
draw_dist\tDuplicate\tpct\t25\t150\t100\t5\t%\tIgnored duplicate\n\
bad_kind\tLabel\tfloat\t0\t10\t5\t1\t\tUnsupported kind\n\
bad_def\tLabel\tint\t10\t20\t5\t1\t\tDefault below min\n\
shadow_on\tShadows\tbool\t0\t1\t1\t1\t\tToggle\n";
        let entries = parse_tune_meta_tsv(meta);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].key, "draw_dist");
        assert_eq!(entries[0].kind, "pct");
        assert_eq!(entries[0].default_v, 100);
        assert_eq!(entries[0].unit, "%");
        assert_eq!(entries[1].key, "shadow_on");
        assert_eq!(entries[1].kind, "bool");
    }

    #[test]
    fn tune_meta_loads_sibling_and_clears_on_reset() {
        let _guard = FFI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("pnk_tune_meta_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tune_path = dir.join("tune.tsv");
        let meta_path = dir.join("tune_meta.tsv");
        fs::write(
            &tune_path,
            format!("1\t{BUILD_A}\tclamp_i32_field\tquality\t0\t0\t-1\t1\t0\t0\t4\t2\n"),
        )
        .unwrap();
        fs::write(
            &meta_path,
            "quality\tQuality\tint\t0\t4\t2\t1\t\tQuality tier\n",
        )
        .unwrap();
        let c_tune = CString::new(tune_path.to_str().unwrap()).unwrap();
        let c_build = CString::new(BUILD_A).unwrap();
        unsafe {
            rt_config::pn_rt_env_set_override(c"DM_PNK_TUNE".as_ptr(), c"1".as_ptr());
            rt_config::pn_rt_env_set_override(c"DM_PNK_TUNE_PATH".as_ptr(), c_tune.as_ptr());
            assert_eq!(pn_pnk_tune_init_from_env(c_build.as_ptr()), 1);
            let meta = loaded_tune_meta();
            assert_eq!(meta.len(), 1);
            assert_eq!(meta[0].key, "quality");
            assert_eq!(meta[0].label, "Quality");
            assert_eq!(meta[0].default_v, 2);
            pn_pnk_tune_reset();
            assert!(loaded_tune_meta().is_empty());
            rt_config::pn_rt_env_set_override(c"DM_PNK_TUNE_PATH".as_ptr(), std::ptr::null());
            rt_config::pn_rt_env_set_override(c"DM_PNK_TUNE".as_ptr(), std::ptr::null());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
