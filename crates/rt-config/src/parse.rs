// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Single-boundary startup parsers (`std::env` + `runtime.toml`) inside `rt-config`.
//!
//! `crates/rt-config` is the ONLY runtime crate permitted to read environment variables.
//! `profile/runtime.toml` parsing delegates directly to `pnk-profile` (single TOML parser).

use std::fmt;
use std::panic::catch_unwind;

use pnk_profile::{parse_runtime_toml, RuntimeProfile};

use crate::policy::{
    PnAdpfPolicy, PnAudioClockPolicy, PnBarrierModePolicy, PnCorePreemptPolicy, PnEngineConfig,
    PnEngineFamily, PnGpuFloorPolicy, PnNvnReplayThreadingPolicy, PnOpModePolicy,
    PnPresentIntervalPolicy, PnPsoAsyncPolicy, PnPsoPrepPolicy, PnRenderPassPolicy,
    PnSparseTexturePolicy, PnTexLingerPolicy, PnTexResidencyPolicy, PnTexSoftMipsPolicy,
    PnTexUploadTrackPolicy, PnThreadPacingPolicy,
};
use crate::strings::refresh_strings_from_env;
use crate::vulkan::{
    AUTO_ENV_KEYS, PN_DBG_BIND_LOG, PN_DBG_BISECT, PN_DBG_BOOT_PROF, PN_DBG_COMPILE_TRACE,
    PN_DBG_DISPATCH_LOG, PN_DBG_DISPATCH_SKIP, PN_DBG_DISPATCH_SKIP_KEY, PN_DBG_DISP_OBJ,
    PN_DBG_DONE_LAST, PN_DBG_DRAW_SKIP_KEY, PN_DBG_EAGER_TEX, PN_DBG_EVENT_LOG, PN_DBG_FS_LOG,
    PN_DBG_GMEM_REACH, PN_DBG_GPL_PROBE, PN_DBG_GPUPROF, PN_DBG_GPUPROF_LIST,
    PN_DBG_GPU_FLOOR_LOG, PN_DBG_GUEST_DBG, PN_DBG_GUEST_FPCR, PN_DBG_LSFG_DUMP,
    PN_DBG_MEMLOG_IMG, PN_DBG_MESH_LOG, PN_DBG_NANSCAN, PN_DBG_NANSCAN_DUMP,
    PN_DBG_NVN_CAPTURE, PN_DBG_NVN_SHDUMP, PN_DBG_PARTLOG, PN_DBG_PEEK_DUMP,
    PN_DBG_POOL_SLOT_BIND, PN_DBG_PRESENT_TRACE, PN_DBG_PROF, PN_DBG_RANGE_WATCH, PN_DBG_RC_LOG,
    PN_DBG_RT_LOG, PN_DBG_SAMP_LOG, PN_DBG_SB_PEEK, PN_DBG_SB_WATCH, PN_DBG_SHADER_STATS,
    PN_DBG_SHARE_MISS, PN_DBG_SHLIB_CHECK, PN_DBG_SKIP_FS, PN_DBG_STATS_OVERLAY, PN_DBG_SYNCLOG,
    PN_DBG_TBUF_LOG, PN_DBG_TEST_HANG, PN_DBG_TEX_PEEK, PN_DBG_TEX_STATS,
    PN_DBG_TEX_STATS_TABLE, PN_DBG_TL_POLL, PN_DBG_TS_LOG, PN_DBG_UB_PEEK, PN_DBG_VK_VALIDATE,
    PN_DBG_XP_TS, PN_DBG_ZEROLOG, PN_DBG_ZLOG, auto_env_key_bit,
};

/// Error returned when parsing or validating a `profile/runtime.toml` payload fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnConfigParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for PnConfigParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: {}", self.line, self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for PnConfigParseError {}

fn parse_err(field: &str, val: &str, msg: &str) -> PnConfigParseError {
    PnConfigParseError {
        line: 0,
        message: format!("{field}: {msg} (`{val}`)"),
    }
}

/// Policy mode for adaptive occlusion culling (`[policies.gpu].oq_auto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OqAutoPolicy {
    Auto,
    On,
    Off,
}

/// Policy mode for startup prewarm selection (`[policies.gpu].prewarm_pick_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrewarmPickPolicy {
    AutoStrong,
    On,
    Off,
}

/// Optional extended `[policies.gpu]` keys in `profile/runtime.toml` covering generic raw-load,
/// occlusion-query, and prewarm knobs while preserving full backward compatibility with
/// `pnk-runtime/1` manifests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuPolicyExtensions {
    pub rawload_mode: Option<u32>,
    pub rawload_one: Option<bool>,
    pub rawload_runs: Option<bool>,
    pub oq_cond: Option<bool>,
    pub oq_auto: Option<OqAutoPolicy>,
    pub prewarm_pick_mode: Option<PrewarmPickPolicy>,
    pub prewarm_max: Option<u32>,
}

fn strip_toml_hash_comment(line: &str) -> &str {
    let mut in_quote = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quote => escaped = true,
            '"' => in_quote = !in_quote,
            '#' if !in_quote => return &line[..i],
            _ => {}
        }
    }
    line
}

fn parse_toml_ext_bool(field: &str, raw: &str) -> Result<bool, PnConfigParseError> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(parse_err(field, other, "expected TOML boolean")),
    }
}

fn parse_toml_ext_u32(field: &str, raw: &str) -> Result<u32, PnConfigParseError> {
    let cleaned = raw.trim().replace('_', "");
    cleaned
        .parse::<u32>()
        .map_err(|_| parse_err(field, raw.trim(), "expected non-negative integer"))
}

fn parse_toml_ext_str<'a>(field: &str, raw: &'a str) -> Result<&'a str, PnConfigParseError> {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        Ok(&t[1..t.len() - 1])
    } else {
        Err(parse_err(field, t, "expected quoted TOML string"))
    }
}

/// Parses optional typed `[policies.gpu]` extension keys directly from `runtime.toml`.
/// Unknown keys are ignored here because `pnk_profile::parse_runtime_toml` validates the base
/// schema.
pub fn parse_gpu_policy_extensions(src: &str) -> Result<GpuPolicyExtensions, PnConfigParseError> {
    let mut ext = GpuPolicyExtensions::default();
    let mut in_gpu_section = false;
    for (idx, raw_line) in src.lines().enumerate() {
        let line = strip_toml_hash_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_gpu_section = line == "[policies.gpu]";
            continue;
        }
        if !in_gpu_section {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let map_line = |mut e: PnConfigParseError| {
            e.line = idx + 1;
            e
        };
        match key {
            "rawload_mode" => {
                let mode = parse_toml_ext_u32("policies.gpu.rawload_mode", val).map_err(map_line)?;
                if mode > 2 {
                    return Err(map_line(parse_err(
                        "policies.gpu.rawload_mode",
                        val.trim(),
                        "expected 0..=2",
                    )));
                }
                ext.rawload_mode = Some(mode);
            }
            "rawload_one" => {
                ext.rawload_one =
                    Some(parse_toml_ext_bool("policies.gpu.rawload_one", val).map_err(map_line)?);
            }
            "rawload_runs" => {
                ext.rawload_runs =
                    Some(parse_toml_ext_bool("policies.gpu.rawload_runs", val).map_err(map_line)?);
            }
            "oq_cond" => {
                ext.oq_cond =
                    Some(parse_toml_ext_bool("policies.gpu.oq_cond", val).map_err(map_line)?);
            }
            "oq_auto" => {
                let s = parse_toml_ext_str("policies.gpu.oq_auto", val).map_err(map_line)?;
                ext.oq_auto = Some(match s {
                    "auto" => OqAutoPolicy::Auto,
                    "on" => OqAutoPolicy::On,
                    "off" => OqAutoPolicy::Off,
                    other => {
                        return Err(map_line(parse_err(
                            "policies.gpu.oq_auto",
                            other,
                            "expected auto, on, or off",
                        )));
                    }
                });
            }
            "prewarm_pick_mode" => {
                let s =
                    parse_toml_ext_str("policies.gpu.prewarm_pick_mode", val).map_err(map_line)?;
                ext.prewarm_pick_mode = Some(match s {
                    "auto_strong" => PrewarmPickPolicy::AutoStrong,
                    "on" => PrewarmPickPolicy::On,
                    "off" => PrewarmPickPolicy::Off,
                    other => {
                        return Err(map_line(parse_err(
                            "policies.gpu.prewarm_pick_mode",
                            other,
                            "expected auto_strong, on, or off",
                        )));
                    }
                });
            }
            "prewarm_max" => {
                let max = parse_toml_ext_u32("policies.gpu.prewarm_max", val).map_err(map_line)?;
                if max > 65536 {
                    return Err(map_line(parse_err(
                        "policies.gpu.prewarm_max",
                        val.trim(),
                        "expected 0..=65536",
                    )));
                }
                ext.prewarm_max = Some(max);
            }
            _ => {}
        }
    }
    Ok(ext)
}

// ---- Shared C-Compatible Env Parsing Helpers ----

#[inline]
pub(crate) fn first_token(s: &str) -> Option<&str> {
    let tok = s.split(',').next()?.trim();
    if tok.is_empty() { None } else { Some(tok) }
}

pub(crate) fn parse_bool_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

/// Parses `DM_VK_PRESENT_SCALE` (`device`, `1`/`true`/`on`/`yes` -> `true`; `off`/`0`/other -> `false`).
pub(crate) fn parse_present_scale_device(s: &str) -> bool {
    let Some(tok) = first_token(s) else {
        return false;
    };
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "device" | "1" | "true" | "on" | "yes"
    )
}

/// Parses a `VKA_ENV`-compatible boolean (`"0"/"false"/"off"/"no"` -> `false`, `"1"/"true"/"on"/"yes"` -> `true`,
/// or `first_token` parsed as finite `f64 != 0.0`).
pub(crate) fn parse_c_bool(s: &str) -> Option<bool> {
    let tok = first_token(s)?;
    if let Some(b) = parse_bool_str(tok) {
        return Some(b);
    }
    tok.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v != 0.0)
}

/// Parses a `VKA_ENV`-compatible signed integer (`(int)strtod(first_token, NULL)` or boolean keywords).
pub(crate) fn parse_c_i32(s: &str) -> Option<i32> {
    let tok = first_token(s)?;
    if let Some(b) = parse_bool_str(tok) {
        return Some(i32::from(b));
    }
    if let Some(hex) = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X"))
        && let Ok(u) = u64::from_str_radix(hex, 16)
    {
        return Some(u as i32);
    }
    if let Ok(i) = tok.parse::<i32>() {
        return Some(i);
    }
    tok.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v as i32)
}

/// Parses a `VKA_ENV`-compatible signed 64-bit integer (`first_token`).
pub(crate) fn parse_c_i64(s: &str) -> Option<i64> {
    let tok = first_token(s)?;
    if let Some(b) = parse_bool_str(tok) {
        return Some(i64::from(b));
    }
    if let Some(hex) = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X"))
        && let Ok(u) = u64::from_str_radix(hex, 16)
    {
        return Some(u as i64);
    }
    if let Ok(i) = tok.parse::<i64>() {
        return Some(i);
    }
    tok.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v as i64)
}

/// Parses `DM_VK_NANSCAN_DRAWS=<from>[-<to>]` matching `strtoul` semantics in `rt-vk-backend diag/host/nanscan.rs`.
fn parse_nanscan_draws(s: &str) -> (u32, u32) {
    let s = s.trim();
    let digits_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    let from = if digits_len > 0 {
        s[..digits_len].parse::<u32>().unwrap_or(u32::MAX)
    } else {
        0
    };
    let rest = &s[digits_len..];
    let to = if let Some(after_dash) = rest.strip_prefix('-') {
        let to_len = after_dash.bytes().take_while(|b| b.is_ascii_digit()).count();
        if to_len > 0 {
            after_dash[..to_len].parse::<u32>().unwrap_or(u32::MAX)
        } else {
            0
        }
    } else {
        u32::MAX
    };
    (from, to)
}

/// Parses `DM_VK_ONE_LANE` mode (`0` -> `-1`, `1[,...]` -> `1`, else `0`) and up to 16 hex shader keys.
fn parse_one_lane(v: &str, keys: &mut [u64; 16]) -> (i32, u32) {
    if v == "0" {
        return (-1, 0);
    }
    let (mode, rest) = if v == "1" {
        (1, "")
    } else if let Some(after) = v.strip_prefix("1,") {
        (1, after)
    } else {
        (0, v)
    };
    if rest.is_empty() {
        return (mode, 0);
    }
    let mut n = 0usize;
    for part in rest.split(',') {
        if n >= keys.len() {
            break;
        }
        let tok = part.trim();
        let hex = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
        let Ok(k) = u64::from_str_radix(hex, 16) else {
            break;
        };
        if k != 0 {
            keys[n] = k;
            n += 1;
        }
    }
    (mode, n as u32)
}

/// Parses `DM_VK_FS_NAN_ZERO` (`0` = off, `1`/`*` = all FS, `<hex64>[,<hex64>...]` = up to 32 hex shader keys).
fn parse_fs_nan_zero(v: &str, keys: &mut [u64; 32]) -> (i32, u32) {
    *keys = [0; 32];
    let trimmed = v.trim();
    if trimmed.is_empty() || matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no") {
        return (0, 0);
    }
    if matches!(trimmed.to_ascii_lowercase().as_str(), "1" | "*" | "all" | "true" | "on" | "yes") {
        return (1, 0);
    }
    let mut n = 0usize;
    for part in trimmed.split(',') {
        if n >= keys.len() {
            break;
        }
        let tok = part.trim();
        let hex = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
        let Ok(k) = u64::from_str_radix(hex, 16) else {
            break;
        };
        if k != 0 {
            keys[n] = k;
            n += 1;
        }
    }
    if n > 0 { (2, n as u32) } else { (0, 0) }
}

/// Parses a `VKA_ENV`-compatible non-negative `u32` (negative values clamp to `0`, matching `rt-vk-backend diag/host/live.rs`).
pub(crate) fn parse_c_u32(s: &str) -> Option<u32> {
    let tok = first_token(s)?;
    if let Some(b) = parse_bool_str(tok) {
        return Some(u32::from(b));
    }
    if let Some(hex) = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X"))
        && let Ok(u) = u64::from_str_radix(hex, 16)
    {
        return Some(u.min(u64::from(u32::MAX)) as u32);
    }
    if let Ok(i) = tok.parse::<i64>() {
        return Some(if i <= 0 { 0 } else { (i as u64).min(u64::from(u32::MAX)) as u32 });
    }
    tok.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| if v <= 0.0 { 0 } else { v.min(f64::from(u32::MAX)) as u32 })
}

/// Parses a leading decimal integer from `s` (e.g. after `'x'` in `0x81x1024`), clamping `< 0` to `0`.
pub(crate) fn parse_u32_clamped_zero(s: &str) -> Option<u32> {
    let tok = first_token(s)?;
    let val = tok.parse::<i64>().ok()?;
    Some(if val <= 0 { 0 } else { (val as u64).min(u64::from(u32::MAX)) as u32 })
}

/// Parses a `VKA_ENVF`-compatible `f32` from `first_token`.
pub(crate) fn parse_c_f32(s: &str) -> Option<f32> {
    let tok = first_token(s)?;
    if let Some(b) = parse_bool_str(tok) {
        return Some(if b { 1.0 } else { 0.0 });
    }
    tok.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Mirrors `vka_opt_find(s, opt)` returning the raw option value slice up to the next `,`.
pub(crate) fn find_opt<'a>(s: &'a str, opt: &str) -> Option<&'a str> {
    for part in s.split(',') {
        let trimmed = part.trim_start();
        if let Some(rest) = trimmed.strip_prefix(opt)
            && let Some(val) = rest.strip_prefix('=')
        {
            let v = val.trim();
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

pub(crate) fn parse_opt_f32(s: &str, opt: &str) -> Option<f32> {
    find_opt(s, opt)?.parse::<f32>().ok().filter(|v| v.is_finite())
}

pub(crate) fn parse_opt_i32(s: &str, opt: &str) -> Option<i32> {
    let val = find_opt(s, opt)?;
    if let Ok(i) = val.parse::<i32>() {
        return Some(i);
    }
    val.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v as i32)
}

pub(crate) fn parse_opt_u32(s: &str, opt: &str) -> Option<u32> {
    let val = find_opt(s, opt)?;
    if let Ok(i) = val.parse::<i64>() {
        return Some(if i <= 0 { 0 } else { (i as u64).min(u64::from(u32::MAX)) as u32 });
    }
    val.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| if v <= 0.0 { 0 } else { v.min(f64::from(u32::MAX)) as u32 })
}

/// Parses comma-separated hex keys into `out`, stopping at the first non-hex token (matching `strtoull` loop in C).
pub(crate) fn parse_hex_list(s: &str, out: &mut [u64]) -> usize {
    let mut n = 0;
    for part in s.split(',') {
        if n >= out.len() {
            break;
        }
        let tok = part.trim();
        let hex = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
        if hex.is_empty() {
            break;
        }
        let Ok(v) = u64::from_str_radix(hex, 16) else {
            break;
        };
        out[n] = v;
        n += 1;
    }
    n
}

/// Parses `DM_VK_DISPATCH_SKIP=<from>[,<to>]`.
pub(crate) fn parse_dispatch_skip(s: &str) -> Option<(u64, u64)> {
    let mut it = s.split(',');
    let a = it.next()?.trim();
    if a.is_empty() {
        return None;
    }
    let from = a.parse::<u64>().ok()?;
    let to = match it.next().map(str::trim).filter(|t| !t.is_empty()) {
        Some(b) => b.parse::<u64>().ok().unwrap_or(u64::MAX),
        None => u64::MAX,
    };
    Some((from, to))
}

/// Parses `DM_VK_RANGE_WATCH=<hex addr>[+<hex bytes>]` using exact C alignment/bounds (`4..=64`).
fn parse_range_watch(s: &str) -> (u64, i32) {
    let mut parts = s.trim().splitn(2, '+');
    let addr_str = parts.next().unwrap_or("").trim();
    let addr_hex = addr_str
        .strip_prefix("0x")
        .or_else(|| addr_str.strip_prefix("0X"))
        .unwrap_or(addr_str);
    let Ok(addr) = u64::from_str_radix(addr_hex, 16) else {
        return (0, 0);
    };
    if addr == 0 {
        return (0, 0);
    }
    let raw_len = match parts.next() {
        Some(len_str) => {
            let clean = len_str.trim();
            let hex = clean
                .strip_prefix("0x")
                .or_else(|| clean.strip_prefix("0X"))
                .unwrap_or(clean);
            i32::from_str_radix(hex, 16).unwrap_or(16)
        }
        None => 16,
    };
    let clamped = if raw_len <= 0 {
        16
    } else if raw_len > 64 {
        64
    } else {
        raw_len
    };
    (addr, (clamped + 3) & !3)
}

/// Parses `words=<w0>:<w1>:...` option for `DM_VK_SB_PEEK` / `DM_VK_UB_PEEK`.
fn parse_peek_words(s: &str, out: &mut [i32; 8]) -> u32 {
    *out = [0; 8];
    let Some(w_str) = find_opt(s, "words") else {
        return 1;
    };
    let mut n = 0usize;
    for tok in w_str.split(':') {
        if n >= out.len() {
            break;
        }
        let Ok(v) = tok.trim().parse::<i64>() else {
            break;
        };
        out[n] = if v < 0 { 0 } else { v.min(i64::from(i32::MAX)) as i32 };
        n += 1;
    }
    if n == 0 { 1 } else { n as u32 }
}

impl PnEngineConfig {
    /// Applies key startup environment overrides on top of `Self::with_baseline(...)`.
    ///
    /// Keeps all features off unless explicitly requested by the environment.
    pub fn from_env(baseline: u32, holds_mask: u64) -> Self {
        let mut cfg = Self::with_baseline(baseline, holds_mask);
        cfg.apply_env_with(crate::env_store::get_var);
        cfg
    }

    /// Pure testable helper accepting any `Fn(&str) -> Option<String>` env lookup.
    pub fn apply_env_with<F>(&mut self, get: F)
    where
        F: Fn(&str) -> Option<String>,
    {
        let get_nonempty = |k: &str| get(k).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());

        // Record `auto_defaults.rs` env presence mask (all of `AUTO_ENV_KEYS`).
        let mut auto_mask = 0u32;
        for &k in &AUTO_ENV_KEYS {
            if get_nonempty(k).is_some()
                && let Some(bit) = auto_env_key_bit(k)
            {
                auto_mask |= bit;
            }
        }
        self.dev.auto_env_set_mask = auto_mask;

        // ---- Existing policy / feature switches ----
        if let Some(v) = get("DM_VK_CHUNK").and_then(|s| s.parse::<u32>().ok()) {
            self.gpu.chunk_draws = v;
        }
        if let Some(v) = get("DM_VK_CHUNK_PASS").and_then(|s| s.parse::<u32>().ok()) {
            self.gpu.chunk_pass_draws = v;
        }
        if let Some(v) = get("DM_VK_GPU_FLOOR").and_then(|s| s.parse::<u8>().ok()) {
            if v > 0 {
                self.power.gpu_floor = PnGpuFloorPolicy::FixedPct;
                self.power.gpu_floor_pct = v.min(100);
            } else {
                self.power.gpu_floor = PnGpuFloorPolicy::Off;
                self.power.gpu_floor_pct = 0;
            }
        }
        if let Some(v) = get("PN_GPU_FLOOR_BEAT")
            && v == "0"
        {
            self.power.gpu_floor = PnGpuFloorPolicy::Off;
            self.power.gpu_floor_pct = 0;
        }
        if let Some(v) = get("PN_GPU_FLOOR_BEAT_MS").and_then(|s| s.parse::<u32>().ok()) {
            self.power.gpu_floor_beat_ms = v;
        }
        if let Some(v) = get("DM_COOP") {
            let off = v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off");
            self.features.coop_active = !off;
        }
        if let Some(v) = get("PN_COMPANION") {
            self.features.companion_active = parse_bool_str(&v).unwrap_or(false);
        }
        if let Some(v) = get("PN_ONLINE") {
            self.features.online_active = parse_bool_str(&v).unwrap_or(false);
        }
        if let Some(v) = get("DM_VK_OVERLAY")
            && let Some(b) = parse_bool_str(&v)
        {
            self.features.overlay_active = b;
        }
        if let Some(v) = get("DM_FPS_LIMIT").and_then(|s| s.parse::<u32>().ok()) {
            self.pacing.fps_limit = v;
        }
        if let Some(v) = get("DM_FPS_TARGET").and_then(|s| s.parse::<u32>().ok()) {
            self.pacing.fps_target = v;
        }
        if let Some(v) = get("DM_VK_VALIDATE") {
            let on = parse_c_bool(&v).unwrap_or(false);
            self.debug.vk_validate = on;
            self.dev.validate = on;
        }
        if let Some(v) = get("DM_BOOTPROF") {
            self.debug.boot_prof = parse_c_bool(&v).unwrap_or(false);
        }

        // ---- PnVulkanDevConfig (`vka_dev.c`) ----
        if let Some(v) = get_nonempty("DM_VK_GUEST_FPCR") {
            let pos = parse_bool_str(&v).unwrap_or_else(|| parse_c_i32(&v).unwrap_or(0) > 0);
            self.dev.guest_fpcr = pos;
        }
        if let Some(v) = get_nonempty("DM_VK_COMPILE_TRACE") {
            self.dev.compile_trace = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_DESC_LOCK")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.desc_lock = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_PUSH_STORAGE")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.push_storage = if i == 2 { 2 } else { i32::from(i != 0) };
        }
        if let Some(v) = get_nonempty("DM_VK_FILL_SPLIT")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.fill_split = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_MESH")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.mesh = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_MESH_EMU")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.mesh_emu = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_MESH_PAYLOAD_DIRECT") {
            self.dev.mesh_payload_direct = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_DEVICE_FAULT") {
            self.dev.device_fault_env_set = true;
            self.dev.device_fault = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_XFB") {
            self.dev.xfb = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_FB_LOOP") {
            self.dev.fb_loop = parse_c_bool(&v).unwrap_or(true);
        } else if let Some(v) = get_nonempty("DM_VK_NO_FB_LOOP")
            && parse_c_i32(&v) == Some(1)
        {
            self.dev.fb_loop = false;
        }
        if let Some(v) = get_nonempty("DM_VK_UBWC_RAWVIEW") {
            self.dev.ubwc_rawview = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_RC_GPU") {
            self.dev.rc_gpu = parse_c_i32(&v) == Some(1);
        }
        if let Some(v) = get_nonempty("DM_VK_TU_FLUSHALL") {
            self.dev.tu_flushall = parse_c_bool(&v).unwrap_or(true);
        }
        self.dev.ir3_nopreamble = get("DM_VK_IR3_NOPREAMBLE").is_some();
        if let Some(v) = get_nonempty("DM_VK_ROBUST_BUFFER")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.robust_buffer = if i < 0 { -1 } else { i32::from(i != 0) };
        }
        if let Some(v) = get_nonempty("DM_COMPAT") {
            self.dev.compat = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_GPL") {
            self.dev.gpl = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_VIN_DYN")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.vin_dyn = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_VIN_SCALED_CVT")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.vin_scaled_cvt = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_TL_HOST")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.tl_host = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_GATE_EVENT") {
            self.dev.gate_event = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_EVENT_WAIT")
            && let Some(i) = parse_c_i32(&v)
        {
            self.dev.event_wait = i;
        }
        if self.dev.event_wait != 0
            && let Some(v) = get_nonempty("DM_VK_EVENT_GATE")
            && !parse_c_bool(&v).unwrap_or(true)
        {
            self.dev.event_wait = 2;
        }
        if let Some(v) = get_nonempty("DM_VK_MEMLOG") {
            self.dev.memlog_mb = parse_c_u32(&v).unwrap_or(0);
        }
        if let Some(v) = get_nonempty("DM_VK_GPU_FLOOR_KGSL") {
            self.dev.gpu_floor_kgsl = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_THERMAL_CAP") {
            self.power.thermal_cap_30fps = v != "0";
        }
        if let Some(v) = get_nonempty("DM_VK_RED_REPEAT")
            && let Some(i) = parse_c_i32(&v)
            && i > 0
        {
            self.dev.red_repeat = i;
        }
        if let Some(v) = get_nonempty("DM_LONGFRAME_THREADS") {
            self.dev.longframe_threads_ms = parse_c_u32(&v).unwrap_or(0);
        }
        if let Some(v) = get_nonempty("DM_VK_WORKER") {
            self.dev.worker_enabled = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_WORKER_FRAMES")
            && let Some(i) = parse_c_i32(&v)
            && i > 0
        {
            self.dev.worker_frames = i as u32;
        }
        if let Some(v) = get_nonempty("DM_VK_QS_TRACE") {
            self.dev.qs_trace = parse_c_u32(&v).unwrap_or(0).min(65536);
        }
        if let Some(v) = get_nonempty("DM_VK_EVENT_LOG") {
            self.dev.event_log = parse_c_i32(&v).unwrap_or(0);
        }
        if let Some(v) = get_nonempty("DM_VK_FORCE_SHADOW") {
            self.dev.force_shadow = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_FORCE_BCN_FALLBACK") {
            self.dev.force_bcn_fallback = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_FORCE_NO_NULL_DESC") {
            self.dev.force_no_null_desc = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_ADPF") {
            self.dev.adpf_enabled = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_ADPF_PIPELINE") {
            self.dev.adpf_pipeline = parse_c_bool(&v).unwrap_or(false);
        }

        // ---- PnPresentConfig (`vka_present.c`) ----
        if let Some(v) = get_nonempty("NXHOST_VK_SELFTEST")
            && let Some(i) = parse_c_i32(&v)
        {
            self.present.selftest_frames = i.max(0);
        }
        if let Some(v) = get_nonempty("DM_VK_PRESENT_TL_NO_PREWAIT") {
            self.present.tl_no_prewait = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_MAILBOX") {
            self.present.mailbox = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_PRESENT_SCALE") {
            self.present.present_scale_device = parse_present_scale_device(&v);
        }
        self.present.latency = get_nonempty("DM_VK_LATENCY")
            .and_then(|v| v.parse().ok())
            .filter(|mode| (1..=7).contains(mode))
            .unwrap_or(0);
        self.present.pacing = 0;
        for (bit, key) in [
            (1, "DM_VK_PRESENT_QUEUE_LIMIT"),
            (2, "DM_VK_PRESENT_EARLY"),
            (4, "DM_VK_INPUT_PREDICT"),
            (8, "DM_VK_PRESENT_DRAIN"),
            (16, "DM_VK_PRESENT_ORDER"),
        ] {
            if get_nonempty(key)
                .and_then(|v| parse_c_bool(&v))
                .unwrap_or(false)
            {
                self.present.pacing |= bit;
            }
        }
        if self.present.latency == 7 {
            self.present.pacing |= 16; // it compares DM_VK_PRESENT_ORDER with the wait
        }
        if let Some(v) = get_nonempty("DM_VK_TEST_HANG") {
            let mut it = v.split(',');
            if let Some(m) = it.next().and_then(parse_c_i32) {
                self.present.test_hang_mode = m;
                if let Some(at) = it.next().and_then(parse_c_i32)
                    && at > 0
                {
                    self.present.test_hang_at = at;
                }
            }
        }
        if let Some(v) = get_nonempty("DM_FPS")
            && let Some(fps) = parse_c_i32(&v)
            && (fps == 30 || fps == 60)
        {
            self.present.dm_fps = fps;
        }

        // ---- PnPsoConfig (`vka_pso.c`) ----
        if let Some(v) = get_nonempty("DM_VK_PCACHE") {
            self.pso.pcache_disabled = v == "0";
        }
        if let Some(v) = get_nonempty("DM_VK_PCACHE_KEEP")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.pcache_keep_pct = i;
        }
        if let Some(v) = get_nonempty("DM_VK_PREWARM")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.prewarm = i;
        }
        if let Some(v) = get_nonempty("DM_VK_PREWARM_SEED") {
            self.pso.prewarm_seed = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PREWARM_MAX")
            && let Some(u) = parse_c_u32(&v)
        {
            self.pso.prewarm_max = u;
        }
        if let Some(v) = get_nonempty("DM_VK_PREWARM_MEM_MB")
            && let Some(u) = parse_c_u32(&v)
        {
            self.pso.prewarm_mem_mb = u;
        }
        if let Some(v) = get_nonempty("DM_VK_PREWARM_WAIT_S")
            && let Some(u) = parse_c_u32(&v)
        {
            self.pso.prewarm_wait_s = u;
        }
        if let Some(v) = get_nonempty("DM_VK_PREWARM_WHY")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.prewarm_why = i;
        }
        if let Some(v) = get_nonempty("DM_VK_DEPTH_ONLY_BLEND")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.depth_only_blend = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_GS_FIXED_TOPOLOGY")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.gs_fixed_topology = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("PN_SHADERWATCH") {
            self.pso.shaderwatch = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_CS_WARM") {
            if let Some(i) = parse_c_i32(&v) {
                self.pso.cs_warm = i32::from(i != 0);
            }
            if let Some(max) = parse_opt_i32(&v, "max") {
                self.pso.cs_warm_max = max;
            }
            if let Some(stop) = parse_opt_u32(&v, "stop") {
                self.pso.cs_warm_stop_ms = stop;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_ASYNC")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.pso_async = i.clamp(0, 4);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_LINK_NOW") {
            self.pso.pso_link_now = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_CAREFUL") {
            self.pso.pso_careful = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_CONTAIN") {
            self.pso.pso_contain = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.pso_prep = i;
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP_COVER") {
            self.pso.pso_prep_cover = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP_DEPTH0")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.pso_prep_depth0 = i;
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PARTS_KEEP_MB")
            && let Some(u) = parse_c_u32(&v)
        {
            self.pso.pso_parts_keep_mb = u;
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PARTS_DELTA") {
            self.pso.pso_parts_delta = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP_GUARD") {
            self.pso.pso_prep_guard = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP_STUCK_S")
            && let Some(u) = parse_c_u32(&v)
        {
            self.pso.pso_prep_stuck_s = u;
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP_MIN_AVAIL_MB")
            && let Some(u) = parse_c_u32(&v)
        {
            self.pso.pso_prep_min_avail_mb = u;
        }
        if let Some(v) = get_nonempty("DM_VK_PSO_PREP_THREADS")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.pso_prep_threads = i.clamp(1, 8);
        }
        if let Some(v) = get_nonempty("DM_VK_CS_LANE") {
            if let Some(i) = parse_c_i32(&v) {
                self.pso.cs_lane = i.min(2);
            }
            if let Some(mem) = parse_opt_u32(&v, "mem") {
                self.pso.cs_lane_mem_mb = mem;
            }
        }
        if get_nonempty("DM_GLSLC_CAPTURE").is_some() {
            self.pso.glslc_capture = true;
        }
        if let Some(v) = get_nonempty("DM_VK_ADAPT")
            && let Some(i) = parse_c_i32(&v)
        {
            self.pso.adapt = i.clamp(0, 1);
        }

        // ---- PnDrawConfig (`vka_draw.c`) ----
        if let Some(v) = get_nonempty("DM_VK_CLASSIC_RP")
            && let Some(i) = parse_c_i32(&v)
        {
            self.draw.classic_rp = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_ZLOG") {
            self.draw.zlog = parse_c_bool(&v).unwrap_or(false);
            if let Some(min_px) = parse_opt_i32(&v, "min") {
                self.draw.zlog_min_px = min_px;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_GMEM_REACH")
            && let Some(i) = parse_c_i32(&v)
        {
            self.draw.gmem_reach_mb = i;
        }
        if let Some(v) = get_nonempty("DM_VK_SB_UNBOUNDED") {
            self.draw.sb_unbounded = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_SHARED_SPILL_MB")
            && let Some(u) = parse_c_u32(&v)
        {
            self.draw.shared_spill_mb = u;
        }
        if let Some(v) = get_nonempty("DM_VK_RS_PAIR_RECHECK") {
            self.draw.rs_pair_recheck = v == "1";
        }
        if let Some(v) = get_nonempty("DM_VK_COLOR_FEEDBACK_COPY") {
            self.draw.color_feedback_copy = v == "1";
        }
        if let Some(v) = get_nonempty("DM_VK_MESH_LOG") {
            self.draw.mesh_log = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_DISP_OBJ") {
            if v == "1" {
                self.draw.disp_obj_all = true;
            } else {
                self.draw.disp_obj_nkeys = parse_hex_list(&v, &mut self.draw.disp_obj_keys) as u32;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_RANGE_WATCH") {
            let (addr, len) = parse_range_watch(&v);
            self.draw.range_watch_addr = addr;
            self.draw.range_watch_len = len;
        }
        if let Some(v) = get_nonempty("DM_VK_SB_PEEK") {
            self.draw.sb_peek_nkeys = parse_hex_list(&v, &mut self.draw.sb_peek_keys) as u32;
            self.draw.sb_peek_nwords = parse_peek_words(&v, &mut self.draw.sb_peek_words);
        }
        if let Some(v) = get_nonempty("DM_VK_UB_PEEK") {
            self.draw.ub_peek_nkeys = parse_hex_list(&v, &mut self.draw.ub_peek_keys) as u32;
            self.draw.ub_peek_nwords = parse_peek_words(&v, &mut self.draw.ub_peek_words);
            if let Some(rr) = parse_opt_i32(&v, "reread") {
                self.draw.ub_peek_reread = rr != 0;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_TEX_PEEK") {
            if v == "all" {
                self.draw.tex_peek_all = true;
            } else {
                self.draw.tex_peek_nkeys = parse_hex_list(&v, &mut self.draw.tex_peek_keys) as u32;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_DRAW_SKIP_KEY") {
            self.draw.draw_skip_nkeys = parse_hex_list(&v, &mut self.draw.draw_skip_keys) as u32;
        }

        // ---- PnTexConfig (`vka_tex.c`) ----
        if let Some(v) = get_nonempty("DM_VK_IMG_FAMILY") {
            self.tex.img_family = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_SPARSE_PLAIN_TRACK") {
            self.tex.sparse_plain_track = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_SPARSE_PLAIN_ALL")
            && let Some(i) = parse_c_i32(&v)
        {
            self.tex.sparse_plain_all = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_ZEROLOG")
            && let Some(i) = parse_c_i32(&v)
        {
            self.tex.zerolog_limit = i;
        }
        if let Some(v) = get_nonempty("DM_VK_TEX_LINGER") {
            self.tex.tex_linger = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_TEX_LINGER_FRESH")
            && let Some(i) = parse_c_i32(&v)
        {
            self.tex.tex_linger_fresh = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_POOL_FB") {
            self.tex.pool_fb = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_SAMP_SLOTS")
            && let Some(u) = parse_c_u32(&v)
        {
            self.tex.samp_slots = u;
        }
        if let Some(v) = get_nonempty("DM_VK_SHARE_MISS") {
            self.tex.share_miss = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_IMG_DECL_REMAKE")
            && let Some(i) = parse_c_i32(&v)
        {
            self.tex.img_decl_remake = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_SPARSE_RES") {
            self.tex.sparse_res = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_TEX_MIP_WRITEBACK") {
            self.tex.tex_mip_writeback = parse_c_bool(&v).unwrap_or(false);
        }

        // ---- PnExecConfig (`vka_exec.c`, `rt-vk-backend diag/host/nanscan.rs`) ----
        if let Some(v) = get_nonempty("DM_VK_MESH_SCAN_ALWAYS") {
            self.exec.mesh_scan_always = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_OCCLUSION") {
            self.exec.occlusion = parse_c_bool(&v).unwrap_or(true);
        } else if let Some(v) = get_nonempty("DM_VK_NO_OCCLUSION") {
            self.exec.occlusion = !parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_SKIP_WARN")
            && let Some(i) = parse_c_i32(&v)
        {
            self.exec.skip_warn_pct = i;
        }
        if let Some(v) = get_nonempty("DM_VK_TS_LOG")
            && let Some(i) = parse_c_i32(&v)
        {
            self.exec.ts_log = i;
        }
        if let Some(v) = get_nonempty("DM_VK_RC_LOG")
            && let Some(i) = parse_c_i32(&v)
        {
            self.exec.rc_log_lines = i;
        }
        if let Some(v) = get_nonempty("DM_VK_NANSCAN") {
            let level = parse_c_i32(&v).unwrap_or(0).max(0);
            self.exec.nanscan_level = level;
            if level > 0 {
                self.debug.nanscan = true;
            }
            if let Some(bf) = parse_opt_f32(&v, "big")
                && bf > 0.0
            {
                self.exec.nanscan_big_bits = bf.to_bits();
            }
            if let Some(ml) = parse_opt_i32(&v, "lines")
                && ml > 0
            {
                self.exec.nanscan_lines = ml;
            }
            if let Some(ff) = parse_opt_f32(&v, "from")
                && ff >= 0.0
            {
                self.exec.nanscan_from_frame = ff as i64;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_NANSCAN_SERIAL")
            && let Ok(serial) = v.parse::<u64>()
        {
            self.exec.nanscan_serial = serial;
        }
        if let Some(v) = get_nonempty("DM_VK_NANSCAN_FS") {
            let hex = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")).unwrap_or(&v);
            if let Ok(key) = u64::from_str_radix(hex, 16) {
                self.exec.nanscan_fs = key;
            }
        }
        if let Some(v) = get_nonempty("DM_VK_NANSCAN_STEP")
            && let Some(i) = parse_c_i32(&v)
            && i > 0
        {
            self.exec.nanscan_step = i as u32;
        }
        if let Some(v) = get_nonempty("DM_VK_NANSCAN_DRAWS") {
            let (from, to) = parse_nanscan_draws(&v);
            self.exec.nanscan_draws_from = from;
            self.exec.nanscan_draws_to = to;
        }

        // ---- PnMemConfig (`vka_mem.c`, `vka_fd_alias.h`) ----
        if let Some(v) = get_nonempty("DM_VK_PLACED") {
            self.mem.placed = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PREFAULT") {
            self.mem.prefault = v != "0";
        }
        if let Some(v) = get_nonempty("DM_VK_RELEASE_PART") {
            self.mem.release_part = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_DEFER_FREE") {
            self.mem.defer_free = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_LC_GLOBAL") {
            self.mem.lc_global = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_PLACE_PART_MB")
            && let Some(u) = parse_c_u32(&v)
        {
            self.mem.place_part_mb = u;
        }
        if let Some(v) = get_nonempty("DM_VK_VWIN") {
            self.mem.vwin = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_FD_ALIAS") {
            self.mem.fd_alias = v != "0";
        }
        if let Some(v) = get_nonempty("DM_VK_POOL_BLOCKS") {
            self.mem.pool_blocks = v != "0";
        }
        if let Some(v) = get_nonempty("DM_VK_GIVEBACK_ASYNC")
            && let Some(i) = parse_c_i32(&v)
        {
            self.mem.giveback_async = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_MEM_FILEBACK")
            && let Some(i) = parse_c_i32(&v)
        {
            self.mem.mem_fileback = i32::from(i > 0);
        }
        if let Some(v) = get_nonempty("DM_MEM_FILEBACK_RAM_GB")
            && let Some(i) = parse_c_i64(&v)
        {
            self.mem.mem_fileback_ram_gb = i;
        }

        // ---- PnShaderConfig (`vka_shader.c`) ----
        if let Some(v) = get_nonempty("DM_VK_SUBGROUP_PIN")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.subgroup_pin = i;
        }
        if let Some(v) = get_nonempty("DM_VK_SUBGROUP_GS")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.subgroup_gs = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_SHUFFLE_LDS")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.shuffle_lds = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_ONE_LANE_BASE") {
            self.shader.one_lane_base = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_SHLIB_CHECK") {
            self.shader.shlib_check = parse_c_i32(&v).is_some_and(|i| i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_I64_ADDR_LOWER")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.i64_addr_lower = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_TABLE_POOL") {
            self.shader.table_pool = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_TEX_DYN")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.tex_dyn = i;
        }
        if let Some(v) = get_nonempty("DM_VK_CS_IMG_UBO") {
            self.shader.cs_img_ubo = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_GMEM_BYPASS") {
            self.shader.gmem_bypass = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_ONE_LANE") {
            let (mode, nkeys) = parse_one_lane(&v, &mut self.shader.one_lane_keys);
            self.shader.one_lane_mode = mode;
            self.shader.one_lane_nkeys = nkeys;
        }
        if let Some(v) = get_nonempty("DM_VK_FOUT_COMPS") {
            self.shader.fout_comps = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_GS_CLAIM") {
            self.shader.gs_claim = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_SPEC_FOLD") {
            self.shader.spec_fold = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_POS_INVARIANT") {
            self.shader.pos_invariant = parse_c_bool(&v).unwrap_or(false);
        }
        if let Some(v) = get_nonempty("DM_VK_DEMOTE_KILL") {
            self.shader.demote_kill = parse_c_bool(&v).unwrap_or(true);
        }
        if let Some(v) = get_nonempty("DM_VK_ALPHA_FREEZE") {
            self.shader.alpha_freeze = parse_c_bool(&v).unwrap_or(true);
        }
        self.shader.fold = i32::from(self.shader.alpha_freeze) | i32::from(self.shader.spec_fold) << 1 | i32::from(self.shader.pos_invariant) << 2;
        if let Some(v) = get_nonempty("DM_VK_POOL_RELAY")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.pool_relay = i.clamp(0, 1);
        }
        if let Some(v) = get_nonempty("DM_VK_GS_FILL")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.gs_fill = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_QUAD_SHFL")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.quad_shfl = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_HALF_BCAST")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.half_bcast = i.clamp(-1, 2);
        }
        if let Some(v) = get_nonempty("DM_VK_MEMU_SINK")
            && let Some(b) = parse_c_bool(&v)
        {
            self.shader.memu_sink = b;
        }
        if let Some(v) = get_nonempty("DM_VK_GUARDED_LOG2")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.guarded_log2 = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_VS_LAYER")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.vs_layer = i.clamp(-1, 3);
        }
        if let Some(v) = get_nonempty("DM_VK_MSAA_DOWN")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.msaa_down = i.clamp(0, 2);
        }
        if let Some(v) = get_nonempty("DM_VK_PRECISE_POS")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.precise_pos = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_QUAD_DERIV")
            && let Some(i) = parse_c_i32(&v)
            && i >= 0
        {
            self.shader.quad_deriv = i != 0;
        }
        if let Some(v) = get_nonempty("DM_VK_IMG_DECL")
            && let Some(i) = parse_c_i32(&v)
        {
            self.shader.img_decl = i32::from(i != 0);
        }
        if let Some(v) = get_nonempty("DM_VK_FS_NAN_ZERO") {
            let (mode, nkeys) = parse_fs_nan_zero(&v, &mut self.shader.fs_nan_zero_keys);
            self.shader.fs_nan_zero_mode = mode;
            self.shader.fs_nan_zero_nkeys = nkeys;
        }

        // ---- Populate PnDebugConfig bitmask (`flags` + `any_active`) ----
        let mut flags = 0u64;
        if self.debug.boot_prof {
            flags |= PN_DBG_BOOT_PROF;
        }
        if self.debug.guest_dbg {
            flags |= PN_DBG_GUEST_DBG;
        }
        if self.debug.fs_log {
            flags |= PN_DBG_FS_LOG;
        }
        if self.debug.rt_log || get_nonempty("DM_VK_RT_LOG").is_some() {
            if let Some(v) = get_nonempty("DM_VK_RT_LOG")
                && let Some((a, b)) = v.split_once('x').or_else(|| v.split_once('X'))
                && a.trim().parse::<u32>().is_ok_and(|w| w > 0)
                && b.trim().parse::<u32>().is_ok_and(|h| h > 0)
            {
                self.debug.rt_log = true;
                flags |= PN_DBG_RT_LOG;
            } else if self.debug.rt_log {
                flags |= PN_DBG_RT_LOG;
            }
        }
        if self.debug.vk_validate || self.dev.validate {
            flags |= PN_DBG_VK_VALIDATE;
        }
        if self.debug.nanscan {
            flags |= PN_DBG_NANSCAN;
        }
        if self.debug.stats_overlay {
            flags |= PN_DBG_STATS_OVERLAY;
        }
        if self.dev.compile_trace {
            flags |= PN_DBG_COMPILE_TRACE;
        }
        if self.dev.guest_fpcr {
            flags |= PN_DBG_GUEST_FPCR;
        }
        if self.draw.zlog {
            flags |= PN_DBG_ZLOG;
        }
        if self.draw.sb_peek_nkeys > 0 {
            flags |= PN_DBG_SB_PEEK;
        }
        if self.draw.ub_peek_nkeys > 0 {
            flags |= PN_DBG_UB_PEEK;
        }
        if self.draw.tex_peek_all || self.draw.tex_peek_nkeys > 0 {
            flags |= PN_DBG_TEX_PEEK;
        }
        if self.draw.range_watch_len > 0 {
            flags |= PN_DBG_RANGE_WATCH;
        }
        if get_nonempty("DM_VK_PEEK_DUMP").is_some() {
            flags |= PN_DBG_PEEK_DUMP;
        }
        if get_nonempty("DM_VK_BIND_LOG").is_some() {
            flags |= PN_DBG_BIND_LOG;
        }
        if get_nonempty("DM_VK_BISECT").is_some() {
            flags |= PN_DBG_BISECT;
        }
        if get_nonempty("DM_VK_SKIP_FS").is_some() {
            flags |= PN_DBG_SKIP_FS;
        }
        if self.draw.draw_skip_nkeys > 0 || get_nonempty("DM_VK_DRAW_SKIP_KEY").is_some() {
            flags |= PN_DBG_DRAW_SKIP_KEY;
        }
        if get_nonempty("DM_VK_DISPATCH_LOG").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_DISPATCH_LOG;
        }
        if get_nonempty("DM_VK_DISPATCH_SKIP").and_then(|v| parse_dispatch_skip(&v)).is_some() {
            flags |= PN_DBG_DISPATCH_SKIP;
        }
        if get_nonempty("DM_VK_DISPATCH_SKIP_KEY").is_some() {
            flags |= PN_DBG_DISPATCH_SKIP_KEY;
        }
        if self.draw.disp_obj_all || self.draw.disp_obj_nkeys > 0 {
            flags |= PN_DBG_DISP_OBJ;
        }
        if self.draw.mesh_log {
            flags |= PN_DBG_MESH_LOG;
        }
        if get_nonempty("DM_VK_SAMP_LOG").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_SAMP_LOG;
        }
        if get_nonempty("DM_VK_SHADER_STATS").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_SHADER_STATS;
        }
        if get_nonempty("DM_VK_TBUF_LOG").and_then(|v| parse_c_i32(&v)).is_some_and(|n| n > 0) {
            flags |= PN_DBG_TBUF_LOG;
        }
        if get_nonempty("DM_VK_SB_WATCH").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_SB_WATCH;
        }
        if self.draw.gmem_reach_mb > 0 {
            flags |= PN_DBG_GMEM_REACH;
        }
        if get_nonempty("DM_VK_PROF").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_PROF;
        }
        if self.tex.zerolog_limit > 0 {
            flags |= PN_DBG_ZEROLOG;
        }
        if self.tex.share_miss {
            flags |= PN_DBG_SHARE_MISS;
        }
        if get_nonempty("DM_VK_NANSCAN_DUMP").is_some() {
            flags |= PN_DBG_NANSCAN_DUMP;
        }
        if get_nonempty("DM_VK_PRESENT_TRACE").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_PRESENT_TRACE;
        }
        if self.present.test_hang_mode != 0 {
            flags |= PN_DBG_TEST_HANG;
        }
        if get_nonempty("DM_VK_XP_TS").and_then(|v| parse_c_u32(&v)).is_some_and(|m| m != 0) {
            flags |= PN_DBG_XP_TS;
        }
        if get_nonempty("DM_VK_TL_POLL").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_TL_POLL;
        }
        if get_nonempty("DM_VK_DONE_LAST").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_DONE_LAST;
        }
        if get_nonempty("DM_VK_GPU_FLOOR_LOG").and_then(|v| parse_c_u32(&v)).is_some_and(|lv| lv > 0) {
            flags |= PN_DBG_GPU_FLOOR_LOG;
        }
        if get_nonempty("DM_VK_GPL_PROBE").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_GPL_PROBE;
        }
        if get_nonempty("DM_VK_POOL_SLOT_BIND").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_POOL_SLOT_BIND;
        }
        if get_nonempty("DM_VK_EAGER_TEX").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_EAGER_TEX;
        }
        if get_nonempty("DM_VK_TEX_STATS_TABLE").is_some() {
            flags |= PN_DBG_TEX_STATS_TABLE;
        }
        if get_nonempty("DM_VK_MEMLOG").and_then(|v| parse_opt_f32(&v, "img")).is_some_and(|s| s > 0.0) {
            flags |= PN_DBG_MEMLOG_IMG;
        }
        if get_nonempty("DM_VK_PARTLOG").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_PARTLOG;
        }
        if get_nonempty("DM_VK_SYNCLOG").and_then(|v| parse_c_i32(&v)).is_some_and(|n| n > 0) {
            flags |= PN_DBG_SYNCLOG;
        }
        if self.exec.rc_log_lines > 0 {
            flags |= PN_DBG_RC_LOG;
        }
        if self.exec.ts_log > 0 {
            flags |= PN_DBG_TS_LOG;
        }
        if self.dev.event_log > 0 {
            flags |= PN_DBG_EVENT_LOG;
        }
        if get_nonempty("DM_VK_GPUPROF").and_then(|v| parse_c_i32(&v)).is_some_and(|n| n > 0) {
            flags |= PN_DBG_GPUPROF;
        }
        if get_nonempty("DM_VK_GPUPROF_LIST").and_then(|v| parse_c_bool(&v)) == Some(true) {
            flags |= PN_DBG_GPUPROF_LIST;
        }
        if get_nonempty("DM_LSFG_DUMP").and_then(|v| parse_c_i32(&v)).is_some_and(|n| n > 0) {
            flags |= PN_DBG_LSFG_DUMP;
        }
        if get_nonempty("DM_VK_TEX_STATS").is_some_and(|v| {
            let mut keys = [0u64; 8];
            parse_hex_list(&v, &mut keys) > 0
        }) {
            flags |= PN_DBG_TEX_STATS;
        }
        if self.shader.shlib_check {
            flags |= PN_DBG_SHLIB_CHECK;
        }
        if get_nonempty("DM_NVN_SHDUMP").is_some() {
            flags |= PN_DBG_NVN_SHDUMP;
        }
        if get_nonempty("DM_NVN_CAPTURE").is_some() {
            flags |= PN_DBG_NVN_CAPTURE;
        }

        self.debug.flags = flags;
        self.debug.any_active = flags != 0;
    }

    /// Constructs a `PnEngineConfig` starting from `Self::cool_baseline()` and applying `profile`.
    pub fn from_runtime_profile(profile: &RuntimeProfile) -> Result<Self, PnConfigParseError> {
        let mut cfg = Self::cool_baseline();
        cfg.apply_runtime_profile(profile)?;
        Ok(cfg)
    }

    /// Parses a `profile/runtime.toml` string via `pnk_profile::parse_runtime_toml` into a `PnEngineConfig`.
    pub fn from_runtime_toml(src: &str) -> Result<Self, PnConfigParseError> {
        let mut cfg = Self::cool_baseline();
        cfg.apply_runtime_toml(src)?;
        Ok(cfg)
    }

    /// Parses a `profile/runtime.toml` payload via `pnk_profile::parse_runtime_toml` and applies it to `self`.
    pub fn apply_runtime_toml(&mut self, src: &str) -> Result<(), PnConfigParseError> {
        let profile = parse_runtime_toml(src.as_bytes()).map_err(|e| PnConfigParseError {
            line: 0,
            message: e.to_string(),
        })?;
        let ext = parse_gpu_policy_extensions(src)?;
        self.apply_runtime_profile(&profile)?;
        if let Some(max) = ext.prewarm_max {
            self.pso.prewarm_max = max;
        }
        Ok(())
    }

    /// Applies a validated `pnk_profile::RuntimeProfile` into `self`.
    pub fn apply_runtime_profile(&mut self, profile: &RuntimeProfile) -> Result<(), PnConfigParseError> {
        if !profile.metadata.title_id.is_empty() {
            let tid = profile.metadata.title_id.trim();
            self.identity.title_id = u64::from_str_radix(tid, 16)
                .map_err(|_| parse_err("metadata.title_id", tid, "invalid hex title_id"))?;
        }

        self.identity.engine_family = match profile.engine.family.as_str() {
            "nintendo_sead" => PnEngineFamily::NintendoSead,
            "unity_modern" => PnEngineFamily::UnityModern,
            "unity_2018" => PnEngineFamily::Unity2018,
            "ue3" => PnEngineFamily::Ue3,
            "ue4" => PnEngineFamily::Ue4,
            "ue5" => PnEngineFamily::Ue5,
            "game_freak" => PnEngineFamily::GameFreak,
            "monolith" => PnEngineFamily::Monolith,
            "platinum" => PnEngineFamily::Platinum,
            "ktgl" => PnEngineFamily::Ktgl,
            "dotnet_monogame" => PnEngineFamily::DotnetMonogame,
            "guest_vk_spirv" => PnEngineFamily::GuestVkSpirv,
            "falcom" => PnEngineFamily::Falcom,
            "custom" => PnEngineFamily::Custom,
            other => return Err(parse_err("engine.family", other, "unknown engine family")),
        };

        self.memory.mem_reserve = profile.memory.mem_reserve;
        self.memory.mem_alias = profile.memory.mem_alias;
        self.memory.sys_resource = profile.memory.sys_resource;
        self.memory.app_pool = profile.memory.app_pool;
        self.memory.mem_stack = profile.memory.mem_stack;
        self.memory.stdalloc_cap = profile.memory.stdalloc_cap;
        self.memory.address_space_bits = profile.memory.address_space_bits;
        self.memory.alloc_big_align = profile
            .memory
            .alloc_big_align
            .unwrap_or(profile.policies.host.alloc_big_align);

        self.pacing.fps_limit = u32::from(profile.pacing.fps_limit);
        self.pacing.fps_limit_max = u32::from(profile.pacing.fps_limit_max);
        self.pacing.fps_limit_min = u32::from(profile.pacing.fps_limit_min);
        self.pacing.fps_target = u32::from(profile.pacing.fps_target);
        self.pacing.present_interval = match profile.pacing.present_interval.as_str() {
            "display" => PnPresentIntervalPolicy::Display,
            "game" => PnPresentIntervalPolicy::Game,
            other => return Err(parse_err("pacing.present_interval", other, "invalid present_interval")),
        };
        self.pacing.fps_limit_present = profile.pacing.fps_limit_present;
        self.pacing.fps_hold = profile.pacing.fps_hold;
        if let Some(decouple) = &profile.pacing.fps_decouple {
            self.pacing.fps_decouple = !matches!(
                decouple.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            );
        }
        self.pacing.fps_step_elapsed = profile.pacing.fps_step_elapsed;

        self.display.op_mode = match profile.display_defaults.op_mode.as_str() {
            "auto" => PnOpModePolicy::Auto,
            "handheld" => PnOpModePolicy::Handheld,
            "docked" => PnOpModePolicy::Docked,
            other => return Err(parse_err("display_defaults.op_mode", other, "invalid op_mode")),
        };
        self.display.needs_firmware_fonts = profile.display_defaults.needs_firmware_fonts;
        self.display.movie_nv12_colorspace = profile.display_defaults.movie_nv12_colorspace;

        let gpu = &profile.policies.gpu;
        self.draw.tail_declared_sizes = gpu.tail_declared_sizes;
        self.draw.tail_release = gpu.tail_release;
        self.gpu.tex_residency = match gpu.tex_residency.as_str() {
            "standard" => PnTexResidencyPolicy::Standard,
            "preserve_gpu_once" => PnTexResidencyPolicy::PreserveGpuOnce,
            "aggressive_evict" => PnTexResidencyPolicy::AggressiveEvict,
            "fixed_mb" => PnTexResidencyPolicy::FixedMb,
            other => return Err(parse_err("policies.gpu.tex_residency", other, "invalid tex_residency")),
        };
        self.gpu.tex_upload_track = match gpu.tex_upload_track.as_str() {
            "follow" => PnTexUploadTrackPolicy::Follow,
            "flush" => PnTexUploadTrackPolicy::Flush,
            "flush_and_dirty" => PnTexUploadTrackPolicy::FlushAndDirty,
            other => return Err(parse_err("policies.gpu.tex_upload_track", other, "invalid tex_upload_track")),
        };
        self.gpu.tex_linger = match gpu.tex_linger.as_str() {
            "off" => PnTexLingerPolicy::Off,
            "gpu_drawn" => PnTexLingerPolicy::GpuDrawn,
            "fresh_frame_rt" => PnTexLingerPolicy::FreshFrameRt,
            other => return Err(parse_err("policies.gpu.tex_linger", other, "invalid tex_linger")),
        };
        self.gpu.tex_soft_mips = match gpu.tex_soft_mips {
            0 => PnTexSoftMipsPolicy::Off,
            1 => PnTexSoftMipsPolicy::Drop1,
            2 => PnTexSoftMipsPolicy::Drop2,
            3 => PnTexSoftMipsPolicy::Drop3,
            n => return Err(parse_err("policies.gpu.tex_soft_mips", &n.to_string(), "expected 0..=3")),
        };
        self.gpu.render_pass = match gpu.render_pass.as_str() {
            "dynamic" => PnRenderPassPolicy::Dynamic,
            "classic_rp" => PnRenderPassPolicy::ClassicRp,
            other => return Err(parse_err("policies.gpu.render_pass", other, "invalid render_pass")),
        };
        self.gpu.barrier_mode = match gpu.barrier_mode.as_str() {
            "coalesced" => PnBarrierModePolicy::Coalesced,
            "strict_legacy" => PnBarrierModePolicy::StrictLegacy,
            other => return Err(parse_err("policies.gpu.barrier_mode", other, "invalid barrier_mode")),
        };
        self.gpu.pso_prep = match gpu.pso_prep.as_str() {
            "disabled" => PnPsoPrepPolicy::Disabled,
            "seeded_and_learned" => PnPsoPrepPolicy::SeededAndLearned,
            "forced_ignore_ram" => PnPsoPrepPolicy::ForcedIgnoreRam,
            other => return Err(parse_err("policies.gpu.pso_prep", other, "invalid pso_prep")),
        };
        self.gpu.pso_async = match gpu.pso_async.as_str() {
            "async_skip_warm" => PnPsoAsyncPolicy::AsyncSkipWarm,
            "sync_on_frame" => PnPsoAsyncPolicy::SyncOnFrame,
            other => return Err(parse_err("policies.gpu.pso_async", other, "invalid pso_async")),
        };
        self.gpu.sparse_textures = match gpu.sparse_textures.as_str() {
            "auto" => PnSparseTexturePolicy::Auto,
            "force_emulated" => PnSparseTexturePolicy::ForceEmulated,
            "disabled" => PnSparseTexturePolicy::Disabled,
            other => return Err(parse_err("policies.gpu.sparse_textures", other, "invalid sparse_textures")),
        };
        if let Some(chunk) = gpu.chunk_draws {
            self.gpu.chunk_draws = chunk;
            self.gpu.chunk_pass_draws = chunk;
        }
        if let Some(mb) = gpu.tex_residency_mb {
            self.gpu.tex_residency_mb = mb;
        }

        let nvn = &profile.policies.nvn;
        self.nvn.replay_threading = match nvn.replay_threading.as_str() {
            "worker" => PnNvnReplayThreadingPolicy::Worker,
            "inline" => PnNvnReplayThreadingPolicy::Inline,
            other => return Err(parse_err("policies.nvn.replay_threading", other, "invalid replay_threading")),
        };
        self.nvn.dirty_block_kb = u32::from(nvn.dirty_block_kb);

        let host = &profile.policies.host;
        self.host.thread_pacing = match host.thread_pacing.as_str() {
            "power_save" => PnThreadPacingPolicy::PowerSave,
            "balanced" => PnThreadPacingPolicy::Balanced,
            "low_latency" => PnThreadPacingPolicy::LowLatency,
            other => return Err(parse_err("policies.host.thread_pacing", other, "invalid thread_pacing")),
        };
        self.host.spin_budget_us = u32::from(host.spin_budget_us);
        self.host.core_preempt = match host.core_preempt.as_str() {
            "off" => PnCorePreemptPolicy::Off,
            "yield_on_svc" => PnCorePreemptPolicy::YieldOnSvc,
            "timed_lock_20s" => PnCorePreemptPolicy::TimedLock20s,
            other => return Err(parse_err("policies.host.core_preempt", other, "invalid core_preempt")),
        };
        self.host.audio_clock = match host.audio_clock.as_str() {
            "own" => PnAudioClockPolicy::Own,
            "frames" => PnAudioClockPolicy::Frames,
            other => return Err(parse_err("policies.host.audio_clock", other, "invalid audio_clock")),
        };
        self.host.audio_feeder_ring = host.audio_feeder_ring;

        let power = &profile.policies.power;
        self.power.gpu_floor = match power.gpu_floor.as_str() {
            "off" => PnGpuFloorPolicy::Off,
            "auto_hysteresis" => PnGpuFloorPolicy::AutoHysteresis,
            "fixed_pct" => PnGpuFloorPolicy::FixedPct,
            other => return Err(parse_err("policies.power.gpu_floor", other, "invalid gpu_floor")),
        };
        if let Some(pct) = power.gpu_floor_pct {
            self.power.gpu_floor_pct = pct.min(100);
        }
        self.power.adpf = match power.adpf.as_str() {
            "off" => PnAdpfPolicy::Off,
            "hint_only" => PnAdpfPolicy::HintOnly,
            "gpu_boost" => PnAdpfPolicy::GpuBoost,
            other => return Err(parse_err("policies.power.adpf", other, "invalid adpf")),
        };
        self.power.thermal_cap_30fps = power.thermal_cap_30fps;

        Ok(())
    }
}

/// Resolves startup configuration from environment overrides + `(baseline, holds_mask)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_engine_config_from_env(baseline: u32, holds_mask: u64) -> PnEngineConfig {
    catch_unwind(|| {
        refresh_strings_from_env();
        refresh_cached_oq_env();
        PnEngineConfig::from_env(baseline, holds_mask)
    })
    .unwrap_or_else(|_| PnEngineConfig::cool_baseline())
}

#[inline]
fn env_nonempty(key: &str) -> Option<String> {
    crate::env_store::get_var(key)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Reads `NXHOST_VK_SELFTEST` directly from the process environment without latching global config.
/// Used by early Android surface creation (`nxhost_set_window`) before `profile_rt_load()` runs.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_selftest_frames_env() -> i32 {
    catch_unwind(|| {
        env_nonempty("NXHOST_VK_SELFTEST")
            .and_then(|s| parse_c_i32(&s))
            .unwrap_or(0)
            .max(0)
    })
    .unwrap_or(0)
}

/// Reads `DM_VK_RED_REPEAT` without latching global config (used by `vka_red_repeat()` in `vka.h`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_red_repeat_env() -> i32 {
    catch_unwind(|| {
        env_nonempty("DM_VK_RED_REPEAT")
            .and_then(|s| parse_c_i32(&s))
            .filter(|&i| i > 0)
            .unwrap_or(1)
    })
    .unwrap_or(1)
}

/// Reads `DM_VK_FORCE_NO_NULL_DESC` without latching global config (used by `vka_framegen.c` & `lsfg_chain.c`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_force_no_null_desc_env() -> bool {
    catch_unwind(|| {
        env_nonempty("DM_VK_FORCE_NO_NULL_DESC")
            .and_then(|s| parse_c_bool(&s))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// Reads `DM_LSFG`, `DM_LSFG_MULT`, `DM_LSFG_TARGET`, and `DM_LSFG_FLOW` without latching global config.
///
/// # Safety
///
/// Each non-null output pointer must be valid and aligned for its type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_config_lsfg_env(
    enabled: *mut bool,
    mult: *mut i32,
    target: *mut i32,
    flow: *mut i32,
) {
    let _ = catch_unwind(|| {
        let on = env_nonempty("DM_LSFG").and_then(|s| parse_c_bool(&s)).unwrap_or(false);
        let m = env_nonempty("DM_LSFG_MULT").and_then(|s| parse_c_i32(&s)).unwrap_or(2);
        let t = env_nonempty("DM_LSFG_TARGET").and_then(|s| parse_c_i32(&s)).unwrap_or(0);
        let f = env_nonempty("DM_LSFG_FLOW").and_then(|s| parse_c_i32(&s)).unwrap_or(0);
        unsafe {
            if !enabled.is_null() {
                *enabled = on;
            }
            if !mult.is_null() {
                *mult = m;
            }
            if !target.is_null() {
                *target = t;
            }
            if !flow.is_null() {
                *flow = f;
            }
        }
    });
}

/// Reads `DM_VK_FORCE_SHADOW` and `DM_VK_FORCE_BCN_FALLBACK` without latching global config (`vka_hal.c`).
///
/// # Safety
///
/// Each non-null output pointer must be valid and aligned for `bool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_config_hal_force_flags_env(
    force_shadow: *mut bool,
    force_bcn_fallback: *mut bool,
) {
    let _ = catch_unwind(|| {
        let shadow = env_nonempty("DM_VK_FORCE_SHADOW")
            .and_then(|s| parse_c_bool(&s))
            .unwrap_or(false);
        let bcn = env_nonempty("DM_VK_FORCE_BCN_FALLBACK")
            .and_then(|s| parse_c_bool(&s))
            .unwrap_or(false);
        unsafe {
            if !force_shadow.is_null() {
                *force_shadow = shadow;
            }
            if !force_bcn_fallback.is_null() {
                *force_bcn_fallback = bcn;
            }
        }
    });
}

/// Reads `DM_VK_FD_ALIAS` without latching global config (used by `rt-vk-backend diag/host/readiness.rs` / `vka_fd_alias.h`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_fd_alias_env() -> bool {
    catch_unwind(|| env_nonempty("DM_VK_FD_ALIAS").is_none_or(|s| s != "0")).unwrap_or(true)
}

/// Reads `DM_VK_FORCE_NO_VSTORES` without latching global config (`crates/rt-texture` pool.rs): the
/// texture pool reads take the device as one without `vertexPipelineStoresAndAtomics` (a test of
/// such devices, default `false`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_force_no_vstores_env() -> bool {
    catch_unwind(|| {
        env_nonempty("DM_VK_FORCE_NO_VSTORES")
            .and_then(|s| parse_c_bool(&s))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// Reads `DM_THERMAL_CAP` without latching global config (used by `rt-vk-backend diag/host/perf`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_thermal_cap_env() -> bool {
    catch_unwind(|| env_nonempty("DM_THERMAL_CAP").is_some_and(|s| s != "0")).unwrap_or(false)
}

/// Maximum retention window allowed for `DM_VK_IMG_PARK` (in frames).
const IMG_PARK_MAX_FRAMES: u64 = 120;

fn parse_default_on_bool(raw: Option<&str>) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    !matches!(
        s.to_ascii_lowercase().as_str(),
        "0" | "false" | "off" | "no"
    )
}

fn parse_img_park_frames(raw: Option<&str>) -> u64 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let Ok(val) = text.parse::<i64>() else {
        return 0;
    };
    if val <= 0 {
        0
    } else {
        (val as u64).min(IMG_PARK_MAX_FRAMES)
    }
}

fn parse_fadd_reduce(raw: Option<&str>) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    parse_c_bool(s).unwrap_or(false)
}

/// Reads `DM_VK_FADD_REDUCE` (default `false`, opt-in): subgroup-reduce uniform-address float
/// atomic add CAS loops in compute shaders. Defaults off until `subgroup_vote`, `subgroup_arith`,
/// and native float atomic add bits are plumbed through `PnModuleHost`.
pub fn pn_rt_config_fadd_reduce_env() -> bool {
    parse_fadd_reduce(env_nonempty("DM_VK_FADD_REDUCE").as_deref())
}

/// Verified guest virtual-address window and zero-page address for `DM_VK_RAWLOAD=2`.
///
/// Addresses whose upper 32-bit word lies in `[hi0, hi0 + nhi)` load directly from the guest
/// virtual address; out-of-window addresses select `zero_addr`, a 16-byte-aligned zero-filled
/// imported page so the shader performs no `gmem_map` lookup and no branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawloadWindow {
    pub hi0: u32,
    pub nhi: u32,
    pub zero_addr: u64,
}

impl RawloadWindow {
    /// Constructs a window matching the 4 GiB zero-page block form `(zhi << 32)`.
    pub const fn from_zhi(hi0: u32, nhi: u32, zhi: u32) -> Self {
        Self {
            hi0,
            nhi,
            zero_addr: (zhi as u64) << 32,
        }
    }

    /// Returns `true` when the window covers at least one 4 GiB block and `zero_addr` is non-null,
    /// 16-byte aligned, and has room for a full 16-byte load without wrapping `u64::MAX`.
    pub const fn is_valid(self) -> bool {
        self.nhi > 0
            && self.hi0.checked_add(self.nhi).is_some()
            && self.zero_addr != 0
            && (self.zero_addr & 0xf) == 0
            && self.zero_addr.checked_add(16).is_some()
    }

    /// Returns `true` when `addr` falls inside `[hi0 << 32, (hi0 + nhi) << 32)`.
    pub const fn contains(self, addr: u64) -> bool {
        let hi = (addr >> 32) as u32;
        hi.wrapping_sub(self.hi0) < self.nhi
    }
}

/// Reads `DM_VK_RAWLOAD` (default `0`, opt-in):
/// - `0`: disabled
/// - `1`: caches the last matched `gmem_map` pool-table entry in six `Private` words around wide
///   16-byte raw global load helpers in `rt-pso`
/// - `2`: direct physical loads within a verified identity VA window (`gident_all_identity` +
///   `rawload_window`), falling back to `1` whenever the probe has not passed or was poisoned
pub fn pn_rt_config_rawload_env() -> u32 {
    parse_rawload(env_nonempty("DM_VK_RAWLOAD").as_deref())
}

fn parse_rawload(raw: Option<&str>) -> u32 {
    match raw.and_then(parse_c_u32) {
        Some(1) => 1,
        Some(2) => 2,
        _ => 0,
    }
}

/// Reads `DM_VK_RAWLOAD_ONE` (default `true` when `DM_VK_RAWLOAD=2` and verified identity is
/// active): strips the redundant pool-table body from two-body vertex shaders.
pub fn rawload_one_env() -> bool {
    parse_default_on_bool(env_nonempty("DM_VK_RAWLOAD_ONE").as_deref())
}

/// Reads `DM_VK_RAWLOAD_RUNS` (default `true` when `DM_VK_RAWLOAD=2` and verified identity is
/// active): rewrites cached raw-load run helpers without a wide helper to direct windowed loads.
pub fn rawload_runs_env() -> bool {
    parse_default_on_bool(env_nonempty("DM_VK_RAWLOAD_RUNS").as_deref())
}

/// Reads `DM_VK_UBO_ROWS` (default `false`, opt-in): hoists repeated scalar loads from the same
/// constant `vec4` row of a read-only `Uniform` `Block` array into one `OpLoad %v4float` plus
/// `OpCompositeExtract`s in `rt-pso`.
pub fn ubo_rows_env() -> bool {
    parse_fadd_reduce(env_nonempty("DM_VK_UBO_ROWS").as_deref())
}

/// Reads `DM_VK_RAWLOAD_BASE` (default `false`, opt-in): hoists range checks for same-block
/// groups of `gmem_map` raw-load helper calls sharing a read-only base pointer pair in `rt-pso`.
pub fn rawload_base_env() -> bool {
    parse_fadd_reduce(env_nonempty("DM_VK_RAWLOAD_BASE").as_deref())
}

/// Process-global latch indicating whether identity guest memory (`DM_VK_GIDENT`) is active.
static GIDENT_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sticky tri-state latch for all-identity guest memory verification:
/// `0` = unprobed, `1` = verified (all imports identity, probe passed), `2` = poisoned permanently
/// (a probe failed or a `PlacedMap` fallback occurred).
static GIDENT_ALL_IDENTITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

static RAWLOAD_WINDOW: std::sync::RwLock<Option<RawloadWindow>> = std::sync::RwLock::new(None);

const GIDENT_UNPROBED: u8 = 0;
const GIDENT_VERIFIED: u8 = 1;
const GIDENT_POISONED: u8 = 2;

/// Reads `DM_VK_GIDENT` (`-1` auto/default, `0` off, `1` force on when extension is present).
pub fn pn_rt_config_gident_env() -> i32 {
    match env_nonempty("DM_VK_GIDENT").as_deref().and_then(parse_c_bool) {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    }
}

/// Returns whether identity guest memory (`VK_EXT_external_memory_host`) is currently active.
pub fn pn_rt_config_gident_active() -> bool {
    GIDENT_ACTIVE.load(std::sync::atomic::Ordering::Acquire)
}

/// Sets the process-global identity guest memory latch and returns its previous value.
pub fn pn_rt_config_set_gident_active(active: bool) -> bool {
    GIDENT_ACTIVE.swap(active, std::sync::atomic::Ordering::AcqRel)
}

/// Returns `true` only when the 1-page identity probe passed and no `PlacedMap` fallback poisoned
/// the latch.
pub fn gident_all_identity() -> bool {
    GIDENT_ALL_IDENTITY.load(std::sync::atomic::Ordering::Acquire) == GIDENT_VERIFIED
}

/// Attempts to transition the sticky identity latch from unprobed (`0`) to verified (`1`).
/// Returns `false` if the latch was already poisoned (`2`).
pub fn latch_gident_all_identity() -> bool {
    use std::sync::atomic::Ordering;
    let mut slot = RAWLOAD_WINDOW
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match GIDENT_ALL_IDENTITY.compare_exchange(
        GIDENT_UNPROBED,
        GIDENT_VERIFIED,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => true,
        Err(prev) => {
            if prev == GIDENT_POISONED {
                *slot = None;
            }
            prev == GIDENT_VERIFIED
        }
    }
}

/// Permanently clears/poisons the sticky all-identity latch and discards any installed window so
/// subsequent shaders fall back to cached table lookups (`DM_VK_RAWLOAD=1`).
pub fn poison_gident_all_identity() {
    let mut slot = RAWLOAD_WINDOW
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GIDENT_ALL_IDENTITY.store(GIDENT_POISONED, std::sync::atomic::Ordering::Release);
    *slot = None;
}

/// Installs or clears the verified raw-load guest VA window (ignored once poisoned).
pub fn set_rawload_window(win: Option<RawloadWindow>) {
    let mut slot = RAWLOAD_WINDOW
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if GIDENT_ALL_IDENTITY.load(std::sync::atomic::Ordering::Acquire) == GIDENT_POISONED {
        *slot = None;
        return;
    }
    *slot = win.filter(|w| w.is_valid());
}

/// Returns the verified raw-load window if and only if `gident_all_identity()` is true.
pub fn rawload_window() -> Option<RawloadWindow> {
    if !gident_all_identity() {
        return None;
    }
    let guard = RAWLOAD_WINDOW
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !gident_all_identity() {
        return None;
    }
    *guard
}

const OQ_CACHE_UNSET_U8: u8 = 2;
const OQ_CACHE_UNSET_I8: i8 = 2;
static OQ_COND_CACHE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(OQ_CACHE_UNSET_U8);
static OQ_AUTO_CACHE: std::sync::atomic::AtomicI8 =
    std::sync::atomic::AtomicI8::new(OQ_CACHE_UNSET_I8);
const TU_OQ_WFI_EXPLICIT_OTHER: u8 = 0;
const TU_OQ_WFI_EXPLICIT_TWO: u8 = 1;
const TU_OQ_WFI_NONE: u8 = 2;
const TU_OQ_WFI_UNINIT: u8 = 3;
static TU_OQ_WFI2_CACHE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(TU_OQ_WFI_UNINIT);

fn parse_tu_oq_wfi(raw: Option<&str>) -> u8 {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => TU_OQ_WFI_NONE,
        Some("2") => TU_OQ_WFI_EXPLICIT_TWO,
        Some(_) => TU_OQ_WFI_EXPLICIT_OTHER,
    }
}

fn parse_oq_auto(raw: Option<&str>) -> i32 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    if s.eq_ignore_ascii_case("auto") || s == "-1" {
        return -1;
    }
    match parse_c_bool(s) {
        Some(true) => 1,
        Some(false) | None => 0,
    }
}

/// Re-parses `DM_VK_OQ_COND`, `DM_VK_OQ_AUTO`, and `TU_OQ_WFI` into lock-free atomics so hot
/// draw/reset/report paths never read the process environment or lock `env_store`.
pub(crate) fn refresh_cached_oq_env() {
    use std::sync::atomic::Ordering::Release;
    let cond = env_nonempty("DM_VK_OQ_COND")
        .as_deref()
        .and_then(parse_c_bool)
        .unwrap_or(false);
    let auto = parse_oq_auto(env_nonempty("DM_VK_OQ_AUTO").as_deref());
    let wfi = parse_tu_oq_wfi(env_nonempty("TU_OQ_WFI").as_deref());
    OQ_COND_CACHE.store(u8::from(cond), Release);
    OQ_AUTO_CACHE.store(auto as i8, Release);
    TU_OQ_WFI2_CACHE.store(wfi, Release);
}

/// Reads cached `DM_VK_OQ_COND` (default `false`, opt-in until verified on device): skips
/// beginning an occlusion query for draws already guarded by a single render condition and derives
/// the samples-passed report from that condition's counter pair.
#[inline]
pub fn oq_cond_env() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let v = OQ_COND_CACHE.load(Relaxed);
    if v != OQ_CACHE_UNSET_U8 {
        return v != 0;
    }
    refresh_cached_oq_env();
    OQ_COND_CACHE.load(Relaxed) != 0
}

/// Reads cached `DM_VK_OQ_AUTO` (default `0` off; `auto`/`-1` enables only when the loaded custom
/// driver advertises `supportsQueryWaitSkip` and `TU_OQ_WFI=2` is active; `1` enables gated on
/// `TU_OQ_WFI=2`).
#[inline]
pub fn oq_auto_env() -> i32 {
    use std::sync::atomic::Ordering::Relaxed;
    let v = OQ_AUTO_CACHE.load(Relaxed);
    if v != OQ_CACHE_UNSET_I8 {
        return i32::from(v);
    }
    refresh_cached_oq_env();
    i32::from(OQ_AUTO_CACHE.load(Relaxed))
}

/// Returns the explicit `TU_OQ_WFI` override cached from the process environment:
/// `None` when unset/empty, `Some(true)` for `"2"`, `Some(false)` for any other explicit value (e.g. `"0"`).
#[inline]
pub fn tu_oq_wfi_env() -> Option<bool> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut v = TU_OQ_WFI2_CACHE.load(Relaxed);
    if v == TU_OQ_WFI_UNINIT {
        refresh_cached_oq_env();
        v = TU_OQ_WFI2_CACHE.load(Relaxed);
    }
    match v {
        TU_OQ_WFI_EXPLICIT_TWO => Some(true),
        TU_OQ_WFI_EXPLICIT_OTHER => Some(false),
        _ => None,
    }
}

/// Returns whether `TU_OQ_WFI=2` is cached from the process environment.
#[inline]
pub fn pn_rt_config_tu_oq_wfi2_env() -> bool {
    tu_oq_wfi_env() == Some(true)
}

/// Returns whether `DM_VK_OCCLUSION` or `DM_VK_NO_OCCLUSION` is explicitly set in the process environment.
pub fn pn_rt_config_occlusion_env_set() -> bool {
    env_nonempty("DM_VK_OCCLUSION").is_some() || env_nonempty("DM_VK_NO_OCCLUSION").is_some()
}

/// Reads `DM_VK_LIGHT_ATLAS_PREFETCH` (default `true`): eagerly prepare baked-lighting atlases on
/// sampled pool registration.
pub fn pn_rt_config_light_atlas_prefetch_env() -> bool {
    parse_default_on_bool(env_nonempty("DM_VK_LIGHT_ATLAS_PREFETCH").as_deref())
}

/// Reads `DM_VK_POOL_HANDLES` (default `true`): scan compute dispatch UBOs and push constants for
/// bindless texture handles.
pub fn pn_rt_config_pool_handles_env() -> bool {
    parse_default_on_bool(env_nonempty("DM_VK_POOL_HANDLES").as_deref())
}

/// Reads `DM_VK_POOL_SWAP_LATE_LIVE` (default `true`): defer live sampled pool slot swaps behind
/// the frame gate.
pub fn pn_rt_config_pool_swap_late_live_env() -> bool {
    parse_default_on_bool(env_nonempty("DM_VK_POOL_SWAP_LATE_LIVE").as_deref())
}

/// Reads `DM_VK_IMG_PARK` (default `0` = off, clamped to `0..=120` frames): retain retired
/// `VkImage` handles and their memory briefly for exact-match reuse.
pub fn pn_rt_config_img_park_frames_env() -> u64 {
    parse_img_park_frames(env_nonempty("DM_VK_IMG_PARK").as_deref())
}

#[cfg(test)]
mod texture_switch_tests {
    use super::*;

    #[test]
    fn default_on_bool_parsing() {
        assert!(parse_default_on_bool(None));
        assert!(parse_default_on_bool(Some("")));
        assert!(parse_default_on_bool(Some("   ")));
        assert!(parse_default_on_bool(Some("1")));
        assert!(parse_default_on_bool(Some("true")));
        assert!(parse_default_on_bool(Some("on")));
        assert!(parse_default_on_bool(Some("yes")));
        assert!(parse_default_on_bool(Some("invalid")));
        for off in ["0", "false", "FALSE", "off", "Off", "no", " 0 "] {
            assert!(!parse_default_on_bool(Some(off)), "{off}");
        }
    }

    #[test]
    fn fadd_reduce_env_defaults_off_and_respects_zero_one() {
        assert!(!parse_fadd_reduce(None));
        assert!(!parse_fadd_reduce(Some("")));
        assert!(!parse_fadd_reduce(Some("0")));
        assert!(parse_fadd_reduce(Some("1")));
        assert!(parse_fadd_reduce(Some("true")));
        assert!(!parse_fadd_reduce(Some("invalid")));
        let _ = pn_rt_config_fadd_reduce_env();
    }

    #[test]
    fn rawload_parses_modes_0_1_2_and_rejects_others() {
        assert_eq!(parse_rawload(None), 0);
        assert_eq!(parse_rawload(Some("0")), 0);
        assert_eq!(parse_rawload(Some("1")), 1);
        assert_eq!(parse_rawload(Some("2")), 2);
        assert_eq!(parse_rawload(Some("3")), 0);
    }

    #[test]
    fn ubo_rows_and_rawload_base_default_off() {
        assert!(!parse_fadd_reduce(None));
        assert!(!parse_fadd_reduce(Some("")));
        assert!(!parse_fadd_reduce(Some("   ")));
        assert!(!parse_fadd_reduce(Some("0")));
        assert!(!parse_fadd_reduce(Some("false")));
        assert!(!parse_fadd_reduce(Some("invalid")));
        assert!(parse_fadd_reduce(Some("1")));
        assert!(parse_fadd_reduce(Some("true")));
        let _ = ubo_rows_env();
        let _ = rawload_base_env();
    }

    #[test]
    fn oq_cond_defaults_off_and_updates_cached_override() {
        let k_cond = std::ffi::CString::new("DM_VK_OQ_COND").unwrap();
        let v_on = std::ffi::CString::new("1").unwrap();
        let v_off = std::ffi::CString::new("0").unwrap();
        unsafe {
            crate::env_store::pn_rt_env_set_override(k_cond.as_ptr(), std::ptr::null());
            assert!(!oq_cond_env());
            crate::env_store::pn_rt_env_set_override(k_cond.as_ptr(), v_on.as_ptr());
            assert!(oq_cond_env());
            crate::env_store::pn_rt_env_set_override(k_cond.as_ptr(), v_off.as_ptr());
            assert!(!oq_cond_env());
            crate::env_store::pn_rt_env_set_override(k_cond.as_ptr(), std::ptr::null());
        }
    }

    #[test]
    fn oq_auto_defaults_off_and_parses_explicit_auto_or_on() {
        assert_eq!(parse_oq_auto(None), 0);
        assert_eq!(parse_oq_auto(Some("")), 0);
        assert_eq!(parse_oq_auto(Some("0")), 0);
        assert_eq!(parse_oq_auto(Some("invalid")), 0);
        assert_eq!(parse_oq_auto(Some("1")), 1);
        assert_eq!(parse_oq_auto(Some("true")), 1);
        assert_eq!(parse_oq_auto(Some("-1")), -1);
        assert_eq!(parse_oq_auto(Some("auto")), -1);
        assert_eq!(parse_oq_auto(Some("AUTO")), -1);
        assert_eq!(oq_auto_env(), 0);
        let k_auto = std::ffi::CString::new("DM_VK_OQ_AUTO").unwrap();
        let v_auto = std::ffi::CString::new("auto").unwrap();
        let v_on = std::ffi::CString::new("1").unwrap();
        unsafe {
            crate::env_store::pn_rt_env_set_override(k_auto.as_ptr(), v_auto.as_ptr());
            assert_eq!(oq_auto_env(), -1);
            crate::env_store::pn_rt_env_set_override(k_auto.as_ptr(), v_on.as_ptr());
            assert_eq!(oq_auto_env(), 1);
            crate::env_store::pn_rt_env_set_override(k_auto.as_ptr(), std::ptr::null());
            assert_eq!(oq_auto_env(), 0);
        }
    }

    #[test]
    fn runtime_toml_gpu_policy_extensions_parse_and_validate() {
        let toml = "\
format = \"pnk-runtime/1\"\n\
[engine]\n\
family = \"custom\"\n\
preset = \"custom_v1\"\n\
[metadata]\n\
baseline = 4\n\
[policies.gpu]\n\
rawload_mode = 2\n\
rawload_one = true\n\
rawload_runs = false\n\
oq_cond = true\n\
oq_auto = \"auto\"\n\
prewarm_pick_mode = \"auto_strong\"\n\
prewarm_max = 12288\n";
        let ext = parse_gpu_policy_extensions(toml).expect("valid gpu extensions");
        assert_eq!(ext.rawload_mode, Some(2));
        assert_eq!(ext.rawload_one, Some(true));
        assert_eq!(ext.rawload_runs, Some(false));
        assert_eq!(ext.oq_cond, Some(true));
        assert_eq!(ext.oq_auto, Some(OqAutoPolicy::Auto));
        assert_eq!(ext.prewarm_pick_mode, Some(PrewarmPickPolicy::AutoStrong));
        assert_eq!(ext.prewarm_max, Some(12288));

        let cfg = PnEngineConfig::from_runtime_toml(toml).expect("runtime.toml applies");
        assert_eq!(cfg.pso.prewarm_max, 12288);

        // Existing pnk-runtime/1 manifests without extensions stay valid and untouched.
        let minimal = "format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = 4\n";
        let cfg_min = PnEngineConfig::from_runtime_toml(minimal).expect("minimal manifest");
        assert_eq!(cfg_min.pso.prewarm_max, 16384);

        // Invalid extension values fail closed.
        for bad in [
            "[policies.gpu]\nrawload_mode = 3\n",
            "[policies.gpu]\noq_auto = \"maybe\"\n",
            "[policies.gpu]\nprewarm_pick_mode = \"always\"\n",
            "[policies.gpu]\nprewarm_max = 999999\n",
        ] {
            assert!(parse_gpu_policy_extensions(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rawload_window_validation_and_bounds() {
        let win = RawloadWindow::from_zhi(0x10, 8, 0x20);
        assert!(win.is_valid());
        assert!(win.contains(0x10_0000_0000));
        assert!(win.contains(0x17_ffff_fff0));
        assert!(!win.contains(0x0f_ffff_fff0));
        assert!(!win.contains(0x18_0000_0000));
        assert!(!RawloadWindow::from_zhi(0x10, 0, 0x20).is_valid());
        assert!(!RawloadWindow::from_zhi(0xffff_fffe, 4, 0x20).is_valid());
        assert!(
            !RawloadWindow {
                hi0: 0x10,
                nhi: 4,
                zero_addr: 0x1008
            }
            .is_valid()
        );
        assert!(
            !RawloadWindow {
                hi0: 0x10,
                nhi: 4,
                zero_addr: 0
            }
            .is_valid()
        );
    }

    #[test]
    fn gident_all_identity_latch_is_sticky_on_poison() {
        GIDENT_ALL_IDENTITY.store(GIDENT_UNPROBED, std::sync::atomic::Ordering::Release);
        *RAWLOAD_WINDOW.write().unwrap() = None;
        let win = RawloadWindow::from_zhi(0x10, 4, 0x20);
        set_rawload_window(Some(win));
        assert!(!gident_all_identity());
        assert_eq!(rawload_window(), None);
        assert!(latch_gident_all_identity());
        assert!(gident_all_identity());
        assert_eq!(rawload_window(), Some(win));
        poison_gident_all_identity();
        assert!(!gident_all_identity());
        assert_eq!(rawload_window(), None);
        assert!(!latch_gident_all_identity());
        set_rawload_window(Some(win));
        assert_eq!(rawload_window(), None);
        // Leave latch clean in unprobed state for other tests in the same binary.
        GIDENT_ALL_IDENTITY.store(GIDENT_UNPROBED, std::sync::atomic::Ordering::Release);
        *RAWLOAD_WINDOW.write().unwrap() = None;
    }

    #[test]
    fn img_park_frames_parsing() {
        assert_eq!(parse_img_park_frames(None), 0);
        assert_eq!(parse_img_park_frames(Some("")), 0);
        assert_eq!(parse_img_park_frames(Some("0")), 0);
        assert_eq!(parse_img_park_frames(Some("-5")), 0);
        assert_eq!(parse_img_park_frames(Some("abc")), 0);
        assert_eq!(parse_img_park_frames(Some(" 30 ")), 30);
        assert_eq!(parse_img_park_frames(Some("120")), 120);
        assert_eq!(parse_img_park_frames(Some("999")), IMG_PARK_MAX_FRAMES);
    }

    #[test]
    fn tu_oq_wfi_env_distinguishes_unset_zero_and_two() {
        assert_eq!(parse_tu_oq_wfi(None), TU_OQ_WFI_NONE);
        assert_eq!(parse_tu_oq_wfi(Some("")), TU_OQ_WFI_NONE);
        assert_eq!(parse_tu_oq_wfi(Some("  ")), TU_OQ_WFI_NONE);
        assert_eq!(parse_tu_oq_wfi(Some("0")), TU_OQ_WFI_EXPLICIT_OTHER);
        assert_eq!(parse_tu_oq_wfi(Some("1")), TU_OQ_WFI_EXPLICIT_OTHER);
        assert_eq!(parse_tu_oq_wfi(Some("2")), TU_OQ_WFI_EXPLICIT_TWO);
        assert_eq!(parse_tu_oq_wfi(Some(" 2 ")), TU_OQ_WFI_EXPLICIT_TWO);
    }
}
