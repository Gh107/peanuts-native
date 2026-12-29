// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on the memory probes in engine/gfx/vk_android/vka_conformance.c.
//! Process and system memory sampled during Vulkan conformance runs.
//! procfs reports resident pages in statm and KiB in status and meminfo.

use std::fs;

fn resident(statm: &[u8], page_bytes: i64) -> f64 {
    let mut fields = statm
        .split(|b| b.is_ascii_whitespace())
        .filter(|s| !s.is_empty());
    let mut number = || {
        std::str::from_utf8(fields.next()?)
            .ok()?
            .parse::<u64>()
            .ok()
    };
    let Some(resident_pages) = number().and_then(|_| number()) else {
        return 0.0;
    };
    let page = if page_bytes > 0 { page_bytes } else { 4096 };
    resident_pages as f64 * page as f64 / 1_048_576.0
}

/// Current RSS in MiB, zero if unavailable.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_resident(page_bytes: i64) -> f64 {
    resident(
        &fs::read("/proc/self/statm").unwrap_or_default(),
        page_bytes,
    )
}

// Match a complete key at the start of the line. A process name on an
// unrelated line may contain non-UTF-8 bytes.
fn kb(data: &[u8], key: &[u8]) -> Option<i64> {
    let value = data
        .split(|&c| c == b'\n')
        .find_map(|line| line.strip_prefix(key))?;
    std::str::from_utf8(value)
        .ok()?
        .split_ascii_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Resident memory breakdown in MiB, zero for any unavailable field.
#[derive(Debug, PartialEq)]
#[repr(C)]
pub struct PnVkbConfRss {
    pub anon: f64,
    pub file: f64,
    pub shmem: f64,
}

fn breakdown(status: &[u8]) -> PnVkbConfRss {
    let mib = |key: &[u8]| kb(status, key).unwrap_or(0) as f64 / 1024.0;
    PnVkbConfRss {
        anon: mib(b"RssAnon:"),
        file: mib(b"RssFile:"),
        shmem: mib(b"RssShmem:"),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_rss_breakdown() -> PnVkbConfRss {
    breakdown(&fs::read("/proc/self/status").unwrap_or_default())
}

fn peak(status: &[u8], fallback: impl FnOnce() -> f64) -> f64 {
    kb(status, b"VmHWM:")
        .filter(|&n| n >= 0)
        .map_or_else(fallback, |n| n as f64 / 1024.0)
}

/// Peak resident MiB, falling back to the current RSS.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_rss_peak(page_bytes: i64) -> f64 {
    peak(&fs::read("/proc/self/status").unwrap_or_default(), || {
        pn_vkb_conf_resident(page_bytes)
    })
}

/// A single meminfo snapshot. Whole MiB, or -1 for unavailable fields.
#[derive(Debug, PartialEq)]
#[repr(C)]
pub struct PnVkbConfMemInfo {
    pub total: i64,
    pub available: i64,
    pub swap: i64,
}

fn meminfo(data: &[u8]) -> PnVkbConfMemInfo {
    let mib = |key: &[u8]| kb(data, key).filter(|&n| n >= 0).map_or(-1, |n| n / 1024);
    PnVkbConfMemInfo {
        total: mib(b"MemTotal:"),
        available: mib(b"MemAvailable:"),
        swap: mib(b"SwapTotal:"),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_meminfo() -> PnVkbConfMemInfo {
    meminfo(&fs::read("/proc/meminfo").unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_pages_follow_device_page_size() {
        assert_eq!(resident(b"123 64 12\n", 16384), 1.0);
        assert_eq!(resident(b"123\t64", -1), 0.25);
        assert_eq!(resident(b"123", 4096), 0.0);
        assert_eq!(resident(b"short 64", 4096), 0.0);
    }

    #[test]
    fn status_reports_components_and_falls_back_for_missing_peak() {
        let status =
            b"Name:\t\xff\nRssFile:\t1536 kB\nRssAnon: 3072 kB\nVmHWM: 5120 kB\nRssShmem: 128 kB\n";
        assert_eq!(
            breakdown(status),
            PnVkbConfRss {
                anon: 3.0,
                file: 1.5,
                shmem: 0.125
            }
        );
        assert_eq!(peak(status, || unreachable!()), 5.0);
        assert_eq!(peak(b"VmHWM: -1", || 3.5), 3.5);
        assert_eq!(breakdown(b"RssFile: ?").file, 0.0);
    }

    #[test]
    fn system_memory_fields_are_independent_and_truncate_to_mib() {
        let data = b"MemTotal: 8193 kB\nSomeMemAvailable: 8000 kB\nSwapTotal: 0 kB\n";
        assert_eq!(
            meminfo(data),
            PnVkbConfMemInfo {
                total: 8,
                available: -1,
                swap: 0
            }
        );
        assert_eq!(meminfo(b"MemAvailable: 3072 kB").available, 3);
        assert_eq!(meminfo(b"SwapTotal: -1").swap, -1);
    }
}
