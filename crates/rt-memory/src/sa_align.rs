// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nn::mem::StandardAllocator::Allocate(size)`: large blocks start on a 64 KB boundary, where a memory pool's GPU
//! address is on hardware. The policy and its counters; [`hook`] is the takeover itself, in the Android host only.
//!
//! On the Switch a memory pool's storage is the game's (4 KB aligned, NVN's rule), and NVN maps it at a GPU address of
//! its own, aligned to the GPU's big page (64 KB). The host has no GPU address space of its own: a pool's GPU address is
//! its CPU address (`rt-nvn host/pools.rs` `nvnMemoryPoolGetBufferAddress`). An engine that cuts a pool at 64 KB alignment relative
//! to the pool's GPU address loses up to 60 KB at the front when the storage is only 4 KB aligned (Vanillaware's ring
//! heaps: 13 Sentinels, Unicorn Overlord, peanuts-docs/reference/nvn-objects.md). A block of 64 KB or more from the SDK's
//! allocator therefore starts on a 64 KB boundary, so storage taken from it lands where hardware would put the pool's GPU
//! address.
//!
//! What it costs (the SDK's allocator, nlibsdk TlsHeapCentral: blocks above 0xbf0 bytes are whole 4 KB pages; an
//! alignment above 4 KB goes to `AllocPagesWithBigAlign_`, which searches a free span of the size plus the alignment and
//! leaves the pages before and after the block as free spans): no committed memory at the allocation, the block takes the
//! same pages; the pages left before a block (0 to 60 KB) are free for any later allocation that fits them, so the most it
//! can hold unused is 60 KB per live aligned block. A heap with a free span big enough for the block but not for the block
//! plus 60 KB refuses the aligned request; the hook then asks again without the alignment, as hardware would have been
//! asked (a fallback, counted and logged).

#[cfg(any(target_os = "android", feature = "c-host"))]
mod hook;

use std::ffi::{CStr, c_char};
#[cfg(any(target_os = "android", feature = "c-host", test))]
use std::fs;
#[cfg(any(target_os = "android", feature = "c-host", test))]
use std::io::Read;
#[cfg(any(target_os = "android", feature = "c-host", test))]
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Safe byte limit when probing a sibling `runtime.toml` next to `DM_PROFILE_PATH`.
#[cfg(any(target_os = "android", feature = "c-host", test))]
const MAX_RUNTIME_TOML_BYTES: u64 = 256 * 1024;

/// The GPU's big page: a pool's GPU address on hardware is aligned to it, and so are blocks of this size and more.
const BIG_ALIGN: usize = 0x10000;
/// NVN's pool storage alignment and size granularity.
const PAGE: usize = 0x1000;
/// Fallbacks, and failures, that are always logged.
const ALWAYS_LOGGED: u64 = 8;

/// How an aligned request ended.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnSaResult {
    /// Refused both ways (the SDK's own answer, null, goes back to the game).
    Refused = 0,
    Aligned = 1,
    /// Refused aligned and taken without the alignment.
    Fallback = 2,
}

/// The aligned requests of the run (64 KB and more while on).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnSaCounts {
    pub n: u64,
    /// Their sizes summed.
    pub bytes: u64,
    /// Of them, sizes that are a whole number of 4 KB pages (what a memory pool's storage must be).
    pub pool_shape: u64,
    pub fallback: u64,
    pub refused: u64,
    /// The most they can leave unused before them, in bytes: 60 KB each.
    pub unused_max: u64,
}

struct Stats {
    n: AtomicU64,
    bytes: AtomicU64,
    pool_shape: AtomicU64,
    fallback: AtomicU64,
    refused: AtomicU64,
}

impl Stats {
    const fn new() -> Self {
        Self {
            n: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            pool_shape: AtomicU64::new(0),
            fallback: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }

    /// Counts one aligned request; whether it is to be logged: every power of two, and the first fallbacks and failures.
    fn note(&self, size: usize, result: PnSaResult) -> bool {
        let n = self.n.fetch_add(1, Relaxed) + 1;
        self.bytes.fetch_add(size as u64, Relaxed);
        if size % PAGE == 0 {
            self.pool_shape.fetch_add(1, Relaxed);
        }
        let first = match result {
            PnSaResult::Aligned => false,
            PnSaResult::Fallback => self.fallback.fetch_add(1, Relaxed) < ALWAYS_LOGGED,
            PnSaResult::Refused => self.refused.fetch_add(1, Relaxed) < ALWAYS_LOGGED,
        };
        first || n.is_power_of_two()
    }

    fn counts(&self) -> PnSaCounts {
        let n = self.n.load(Relaxed);
        PnSaCounts {
            n,
            bytes: self.bytes.load(Relaxed),
            pool_shape: self.pool_shape.load(Relaxed),
            fallback: self.fallback.load(Relaxed),
            refused: self.refused.load(Relaxed),
            unused_max: n * (BIG_ALIGN - PAGE) as u64,
        }
    }
}

static STATS: Stats = Stats::new();

/// Whether large blocks are aligned. `env` (`DM_ALLOC_BIG_ALIGN`, 0 / 1) wins for one run, else `profile_mode`
/// (`0` unset -> default on for every game, `1` on, `2` off). `why` receives the source for the log line.
///
/// # Safety
/// `env` must be null or NUL-terminated; `why` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_sa_align_on(
    env: *const c_char,
    profile_mode: u32,
    why: *mut *const c_char,
) -> bool {
    // SAFETY: the caller passes null or a C string.
    let env = (!env.is_null()).then(|| unsafe { CStr::from_ptr(env) }.to_bytes());
    let (on, source) = mode(env, profile_mode);
    // SAFETY: the caller passes a writable pointer.
    unsafe { why.write(source.as_ptr()) };
    on
}

/// Whether they are aligned, and what says so (`profile_mode`: `0` unset, `1` on, `2` off).
fn mode(env: Option<&[u8]>, profile_mode: u32) -> (bool, &'static CStr) {
    match env {
        Some(v) if !v.is_empty() => (atoi_nonzero(v), c"DM_ALLOC_BIG_ALIGN"),
        _ => match profile_mode {
            1 => (true, c"game profile alloc_big_align on, also the default"),
            2 => (false, c"game profile alloc_big_align off"),
            _ => (true, c"the default for every game"),
        },
    }
}

/// Strips a `#` comment outside single/double quotes; returns `None` on an unclosed quote.
#[cfg(any(target_os = "android", feature = "c-host", test))]
fn strip_toml_comment(line: &str) -> Option<&str> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        match quote {
            Some('"') => {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                }
            }
            Some(_) => unreachable!(),
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '#' => return Some(&line[..idx]),
                _ => {}
            },
        }
    }
    quote.is_none().then_some(line)
}

/// Extracts explicit `alloc_big_align = true|false` from `[memory]` (preferred) or `[policies.host]`
/// in a `runtime.toml`. Returns `0` when absent or malformed so the default stays unchanged.
#[cfg(any(target_os = "android", feature = "c-host", test))]
pub(crate) fn parse_runtime_toml_alloc_big_align(text: &str) -> u32 {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Other,
        Memory,
        PoliciesHost,
    }

    let mut section = Section::Other;
    let mut memory_val: Option<bool> = None;
    let mut host_val: Option<bool> = None;
    let mut bracket_depth: usize = 0;

    for raw in text.lines() {
        let Some(clean) = strip_toml_comment(raw) else {
            return 0;
        };
        let line = clean.trim();
        if line.is_empty() {
            continue;
        }
        if bracket_depth == 0 && line.starts_with('[') {
            let inner = if let Some(rest) =
                line.strip_prefix("[[").and_then(|s| s.strip_suffix("]]"))
            {
                let _ = rest;
                section = Section::Other;
                continue;
            } else if let Some(rest) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                rest.trim()
            } else {
                return 0;
            };
            if inner.is_empty() {
                return 0;
            }
            let norm: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
            section = match norm.as_str() {
                "memory" => Section::Memory,
                "policies.host" => Section::PoliciesHost,
                _ => Section::Other,
            };
            continue;
        }
        if bracket_depth == 0 {
            let Some((k, v)) = line.split_once('=') else {
                return 0;
            };
            let key = k.trim();
            let val = v.trim();
            if key.is_empty() || val.is_empty() {
                return 0;
            }
            if matches!(section, Section::Memory | Section::PoliciesHost)
                && key == "alloc_big_align"
            {
                let parsed = match val {
                    "true" => true,
                    "false" => false,
                    _ => return 0,
                };
                if section == Section::Memory {
                    memory_val = Some(parsed);
                } else {
                    host_val = Some(parsed);
                }
            }
            update_bracket_depth(val, &mut bracket_depth);
        } else {
            update_bracket_depth(line, &mut bracket_depth);
        }
    }

    if bracket_depth != 0 {
        return 0;
    }
    match memory_val.or(host_val) {
        Some(true) => 1,
        Some(false) => 2,
        None => 0,
    }
}

#[cfg(any(target_os = "android", feature = "c-host", test))]
fn update_bracket_depth(s: &str, depth: &mut usize) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        match quote {
            Some('"') => {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                }
            }
            Some(_) => unreachable!(),
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '[' => *depth += 1,
                ']' => *depth = depth.saturating_sub(1),
                _ => {}
            },
        }
    }
}

/// Discovers an optional sibling `runtime.toml` or `profile/runtime.toml` next to `DM_PROFILE_PATH`.
#[cfg(any(target_os = "android", feature = "c-host", test))]
pub(crate) fn profile_mode_from_profile_path(profile_path: &Path) -> u32 {
    let base_dir = match profile_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    for rel in ["runtime.toml", "profile/runtime.toml"] {
        let candidate = base_dir.join(rel);
        let Ok(file) = fs::File::open(&candidate) else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            return 0;
        };
        if !meta.is_file() {
            continue;
        }
        let mut bytes = Vec::new();
        if file
            .take(MAX_RUNTIME_TOML_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_RUNTIME_TOML_BYTES
        {
            return 0;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return 0;
        };
        return parse_runtime_toml_alloc_big_align(text);
    }
    0
}

/// Uses explicit `profile_mode` (`1`/`2`) directly, else probes sibling `runtime.toml` for `0`.
#[cfg(any(target_os = "android", feature = "c-host", test))]
pub(crate) fn resolve_profile_mode(profile_mode: u32, profile_path: Option<&Path>) -> u32 {
    if profile_mode != 0 {
        profile_mode
    } else {
        profile_path.map_or(0, profile_mode_from_profile_path)
    }
}

/// C's `atoi(v) != 0`.
fn atoi_nonzero(v: &[u8]) -> bool {
    let v = v.trim_ascii_start();
    let v = v
        .strip_prefix(b"-")
        .or_else(|| v.strip_prefix(b"+"))
        .unwrap_or(v);
    v.iter()
        .take_while(|c| c.is_ascii_digit())
        .any(|&c| c != b'0')
}

/// The alignment to ask for: 64 KB for a block of 64 KB or more while on, else 0 (the SDK's own).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sa_align_for(size: usize, on: bool) -> usize {
    if on && size >= BIG_ALIGN {
        BIG_ALIGN
    } else {
        0
    }
}

/// Counts one aligned request. True when it is to be logged; `out` then holds the counts so far.
///
/// # Safety
/// `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_sa_note(
    size: usize,
    result: PnSaResult,
    out: *mut PnSaCounts,
) -> bool {
    let log = STATS.note(size, result);
    if log {
        // SAFETY: the caller passes a writable pointer.
        unsafe { out.write(STATS.counts()) };
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_log_points() {
        let s = Stats::new();
        let logged: Vec<u64> = (1..=40)
            .filter(|_| s.note(0x1_0800, PnSaResult::Aligned))
            .collect();
        assert_eq!(logged, [1, 2, 4, 8, 16, 32]);
        let logged = (0..20)
            .filter(|_| s.note(0x1_0000, PnSaResult::Refused))
            .count();
        assert_eq!(logged, 8);
        let c = s.counts();
        assert_eq!((c.n, c.pool_shape, c.refused, c.fallback), (60, 20, 20, 0));
        assert_eq!(
            (c.bytes, c.unused_max),
            (40 * 0x1_0800 + 20 * 0x1_0000, 60 * 0xf000)
        );
    }

    #[test]
    fn blocks_of_64_kb_and_more_are_aligned() {
        assert_eq!(pn_mem_sa_align_for(0xffff, true), 0);
        assert_eq!(pn_mem_sa_align_for(0x1_0000, true), 0x1_0000);
        assert_eq!(pn_mem_sa_align_for(0x100_0000, true), 0x1_0000);
        assert_eq!(pn_mem_sa_align_for(0x1_0000, false), 0);
        assert_eq!(pn_mem_sa_align_for(0, true), 0);
    }

    #[test]
    fn the_switch_decides_one_run() {
        let on = |env: Option<&CStr>, profile_mode: u32| {
            let mut why = std::ptr::null();
            let v = env.map_or(std::ptr::null(), CStr::as_ptr);
            // SAFETY: null or a C string, and a writable pointer that receives one.
            let on = unsafe { pn_mem_sa_align_on(v, profile_mode, &mut why) };
            (on, unsafe { CStr::from_ptr(why) })
        };
        assert_eq!(on(None, 0), (true, c"the default for every game"));
        assert_eq!(on(Some(c""), 0), (true, c"the default for every game"));
        assert_eq!(on(None, 3), (true, c"the default for every game"));
        assert_eq!(
            on(None, 1),
            (true, c"game profile alloc_big_align on, also the default")
        );
        assert_eq!(
            on(Some(c""), 1),
            (true, c"game profile alloc_big_align on, also the default")
        );
        assert_eq!(on(None, 2), (false, c"game profile alloc_big_align off"));
        assert_eq!(
            on(Some(c""), 2),
            (false, c"game profile alloc_big_align off")
        );
        for v in [c"1", c" 10", c"-1", c"+2x", c"007"] {
            assert_eq!(on(Some(v), 0), (true, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
            assert_eq!(on(Some(v), 2), (true, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
        }
        for v in [c"0", c"00", c"off", c"0x1", c"- 1", c" "] {
            assert_eq!(on(Some(v), 0), (false, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
            assert_eq!(on(Some(v), 1), (false, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
            assert_eq!(on(Some(v), 2), (false, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
        }
    }

    #[test]
    fn sibling_runtime_toml_resolves_alloc_big_align() {
        let base = std::env::temp_dir().join(format!(
            "pn_sa_align_test_{}_{}",
            std::process::id(),
            STATS.n.load(Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("profile")).unwrap();
        let profile_bin = base.join("profile.bin");
        fs::write(&profile_bin, b"stub").unwrap();
        let rt_direct = base.join("runtime.toml");
        let rt_nested = base.join("profile/runtime.toml");

        // Omitted file -> unset (0, default on).
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 0);
        assert_eq!(
            mode(None, resolve_profile_mode(0, Some(&profile_bin))),
            (true, c"the default for every game")
        );

        // [memory] alloc_big_align = false -> 2 (off); DM_ALLOC_BIG_ALIGN=1 still wins.
        fs::write(
            &rt_direct,
            "format = \"pnk-runtime/1\"\n[memory]\nalloc_big_align = false # disable\n",
        )
        .unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 2);
        assert_eq!(
            mode(None, resolve_profile_mode(0, Some(&profile_bin))),
            (false, c"game profile alloc_big_align off")
        );
        assert_eq!(
            mode(Some(b"1"), resolve_profile_mode(0, Some(&profile_bin))),
            (true, c"DM_ALLOC_BIG_ALIGN")
        );
        // Explicit profile_mode 1 overrides sibling runtime.toml.
        assert_eq!(resolve_profile_mode(1, Some(&profile_bin)), 1);

        // [memory] alloc_big_align = true -> 1 (on).
        fs::write(
            &rt_direct,
            "format = \"pnk-runtime/1\"\n[memory]\nalloc_big_align = true\n",
        )
        .unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 1);

        // [memory] takes precedence over [policies.host]; [policies.host] alone is honored too.
        fs::write(
            &rt_direct,
            "format = \"pnk-runtime/1\"\n[policies.host]\nalloc_big_align = false\n[memory]\nalloc_big_align = true\n",
        )
        .unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 1);
        fs::write(
            &rt_direct,
            "format = \"pnk-runtime/1\"\n[policies.host]\nalloc_big_align = false\n",
        )
        .unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 2);

        // Omitted key -> 0.
        fs::write(
            &rt_direct,
            "format = \"pnk-runtime/1\"\n[memory]\nmem_stack = 1\n",
        )
        .unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 0);

        // Invalid TOML / invalid value -> 0 (safe default on).
        fs::write(&rt_direct, "[memory\nalloc_big_align = false\n").unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 0);
        fs::write(&rt_direct, "[memory]\nalloc_big_align = maybe\n").unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 0);

        // Nested profile/runtime.toml fallback when direct sibling is absent.
        fs::remove_file(&rt_direct).unwrap();
        fs::write(
            &rt_nested,
            "format = \"pnk-runtime/1\"\n[memory]\nalloc_big_align = false\n",
        )
        .unwrap();
        assert_eq!(resolve_profile_mode(0, Some(&profile_bin)), 2);

        let _ = fs::remove_dir_all(&base);
    }
}
