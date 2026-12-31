// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

#[derive(Clone, Copy)]
pub(super) struct Candidate {
    pub(super) at: u64,
    pub(super) last: u64,
}

pub(super) fn clear(values: &mut Vec<Candidate>) {
    *values = Vec::new();
}

/// Keep the original order even when the next mapping starts below this one.
/// Stop at large gaps and page boundaries. If a bulk read fails, only failed
/// individual reads lose their candidates.
pub(super) fn refine(
    values: &mut Vec<Candidate>,
    size: usize,
    mut read: impl FnMut(u64, &mut [u8]) -> bool,
    mut keep: impl FnMut(&[u8], &mut u64) -> bool,
) {
    let mut buf = [0; 4096];
    let (mut start, mut kept) = (0, 0);
    while start < values.len() {
        let base = values[start].at;
        let mut end = start + 1;
        while end < values.len() {
            let at = values[end].at;
            if at >> 12 != base >> 12
                || at.wrapping_sub(values[end - 1].at) > 64
                || at as usize % 4096 + size > 4096
            {
                break;
            }
            end += 1;
        }
        let len = (values[end - 1].at - base) as usize + size;
        let whole = end > start + 1 && read(base, &mut buf[..len]);
        for i in start..end {
            let mut c = values[i];
            let offset = (c.at - base) as usize;
            let bytes = &mut buf[offset..offset + size];
            if (whole || read(c.at, bytes)) && keep(bytes, &mut c.last) {
                values[kept] = c;
                kept += 1;
            }
        }
        start = end;
    }
    values.truncate(kept);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dense_reads_split_at_pages_and_clear_releases_storage() {
        let mut v: Vec<_> = (0..8192).map(|at| Candidate { at, last: 0 }).collect();
        let mut calls = 0;
        refine(
            &mut v,
            1,
            |_, b| {
                calls += 1;
                b.fill(7);
                true
            },
            |b, last| {
                *last = b[0].into();
                true
            },
        );
        assert_eq!(calls, 2);
        assert!(v.iter().all(|c| c.last == 7));
        clear(&mut v);
        assert_eq!(v.capacity(), 0);
    }
    #[test]
    fn failed_range_preserves_only_readable_matches_in_order() {
        let mut v = [8, 12, 16, 4].map(|at| Candidate { at, last: 2 }).to_vec();
        refine(
            &mut v,
            4,
            |a, b| {
                b.fill(a as u8);
                b.len() == 4 && a != 12
            },
            |b, last| {
                *last += u64::from(b[0]);
                *last != 18
            },
        );
        assert_eq!(
            v.iter().map(|c| (c.at, c.last)).collect::<Vec<_>>(),
            [(8, 10), (4, 6)]
        );
    }
}
