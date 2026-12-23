// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Each pipeline cache has a .lib stamp. Its first line is the 16-digit hex
//! library ID, also readable by legacy hosts. A missing or truncated table
//! still identifies the library. The remaining lines are:
//!
//! ```text
//! keep 1 dead <stale count> shaders <n>
//! <16-digit hex shader key> <16-digit hex entry hash>   (n rows, sorted by key)
//! ```
//!
//! Vulkan matches the module and pipeline state, so stale pipelines waste
//! space without matching changed shaders. Drivers such as Turnip can upload
//! every cached shader on load. Across updates, DM_VK_PCACHE_KEEP limits the
//! accumulated stale count as a percentage of the surviving entries.
use std::io::Read;
use std::path::Path;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnStampEntry {
    pub key: u64,
    pub hash: u64,
}

#[derive(Default)]
pub struct Stamp {
    /// The library, 0: no stamp.
    pub lib: u64,
    /// Whether it lists its shaders.
    pub table: bool,
    pub dead: u64,
    /// Sorted by key.
    pub entries: Vec<PnStampEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decision {
    Same,
    Carried,
    Unverified,
    NoStamp,
    Stale,
    Off,
}

impl Decision {
    pub fn reads(self) -> bool {
        matches!(self, Self::Same | Self::Carried | Self::Unverified)
    }
}

fn hex(s: &str) -> Option<u64> {
    (s.len() <= 16 && !s.starts_with('+'))
        .then(|| u64::from_str_radix(s, 16).ok())
        .flatten()
}

fn table(bytes: &[u8]) -> Option<(u64, Vec<PnStampEntry>)> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let (dead, n) = lines
        .next()?
        .strip_prefix("keep 1 dead ")?
        .split_once(" shaders ")?;
    let dead = dead.parse().ok()?;
    let n: usize = n.parse().ok()?;
    // Even a pair of single hex digits needs a separator and a line break.
    if n > 1 << 24 || n > bytes.len() / 4 {
        return None;
    }
    let mut entries = Vec::new();
    for _ in 0..n {
        let mut fields = lines.next()?.split_ascii_whitespace();
        let key = hex(fields.next()?)?;
        let hash = hex(fields.next()?)?;
        if hash == 0 || fields.next().is_some() {
            return None;
        }
        entries.try_reserve(1).ok()?;
        entries.push(PnStampEntry { key, hash });
    }
    entries.sort_unstable_by_key(|e| e.key);
    entries.dedup_by_key(|e| e.key);
    Some((dead, entries))
}

fn parse(bytes: &[u8]) -> Stamp {
    let mut parts = bytes.splitn(2, |b| *b == b'\n');
    let mut stamp = Stamp::default();
    let Some(lib) = parts
        .next()
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| hex(s.trim()))
    else {
        return stamp;
    };
    stamp.lib = lib;
    if let Some((dead, entries)) = parts.next().and_then(table) {
        (stamp.table, stamp.dead, stamp.entries) = (true, dead, entries);
    }
    stamp
}

/// The stamp at `path`, an empty one if there is none.
pub fn load(path: &Path) -> Stamp {
    let read = || {
        let mut file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        if len == 0 || len >= 64 << 20 {
            return None;
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len as usize).ok()?;
        data.resize(len as usize, 0);
        file.read_exact(&mut data).ok()?;
        Some(parse(&data))
    };
    read().unwrap_or_default()
}

/// What a run of the library `cur` does with the file stamped `old`: `out` takes what it keeps. Also the number of
/// `old`'s shaders that are the same in `cur`, by their hashes there, and of the others.
pub fn decide(
    old: &Stamp,
    cur: u64,
    pct: i32,
    mut hash: impl FnMut(u64) -> u64,
    out: &mut Stamp,
) -> (Decision, usize, usize) {
    *out = Stamp {
        lib: cur,
        table: true,
        ..Stamp::default()
    };
    let same = old.lib == cur;
    if old.lib == 0 {
        return (Decision::NoStamp, 0, 0);
    }
    if !same {
        if pct <= 0 {
            return (Decision::Off, 0, 0);
        }
        if !old.table {
            return (Decision::Unverified, 0, 0);
        }
    }
    let mut kept = Vec::new();
    if kept.try_reserve_exact(old.entries.len()).is_err() {
        // The blob is still valid for the same library without its optional table.
        if same {
            out.dead = old.dead;
            return (Decision::Same, 0, 0);
        }
        return (Decision::Stale, 0, 0);
    }
    let stays = |e: &&PnStampEntry| same || e.hash != 0 && hash(e.key) == e.hash;
    kept.extend(old.entries.iter().filter(stays));
    let (live, changed) = (kept.len(), old.entries.len() - kept.len());
    let dead = old.dead.saturating_add(changed as u64);
    if !same && (live == 0 || u128::from(dead) * 100 > live as u128 * pct as u128) {
        return (Decision::Stale, live, changed);
    }
    (out.dead, out.entries) = (dead, kept);
    let decision = if same {
        Decision::Same
    } else {
        Decision::Carried
    };
    (decision, live, changed)
}

/// The text of a stamp of `kept`'s entries and this run's, which replace them.
pub fn format(lib: u64, kept: &Stamp, run: &[PnStampEntry]) -> Option<Vec<u8>> {
    let mut all: Vec<&PnStampEntry> = Vec::new();
    all.try_reserve_exact(run.len() + kept.entries.len()).ok()?;
    all.extend(run.iter().chain(&kept.entries));
    // A current entry replaces an older one even if its zero hash removes the key.
    all.sort_by_key(|e| e.key);
    all.dedup_by_key(|e| e.key);
    all.retain(|e| e.hash != 0);
    let head = format!(
        "{lib:016x}\nkeep 1 dead {} shaders {}\n",
        kept.dead,
        all.len()
    );
    let mut text = Vec::new();
    text.try_reserve_exact(head.len() + all.len() * 34).ok()?;
    text.extend(head.bytes());
    for e in all {
        text.extend(format!("{:016x} {:016x}\n", e.key, e.hash).bytes());
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(list: &[(u64, u64)]) -> Vec<PnStampEntry> {
        list.iter()
            .map(|&(key, hash)| PnStampEntry { key, hash })
            .collect()
    }

    /// `lib`'s stamp after a run that kept `kept` and made `run`, as the next run reads it.
    fn save(lib: u64, kept: &Stamp, run: &[PnStampEntry]) -> Stamp {
        parse(&format(lib, kept, run).unwrap())
    }

    #[test]
    fn parses_what_older_hosts_wrote_too() {
        let read = |text: &str| {
            let s = parse(text.as_bytes());
            (s.lib, s.table, s.dead, s.entries)
        };
        let library = |lib| (lib, false, 0, Vec::new());
        assert_eq!(read(""), library(0));
        assert_eq!(read("not a stamp\n"), library(0));
        assert_eq!(read("72c5210a46e5abcd\n"), library(0x72c5210a46e5abcd));
        assert_eq!(
            read("aa\nkeep 1 dead 3 shaders 2\n2 b2\n1 b1\n"),
            (0xaa, true, 3, entries(&[(1, 0xb1), (2, 0xb2)]))
        );
        // a list cut short, too long a count, a zero hash, no text
        for cut in ["3\n1 b1\n", "16777216\na b\n", "1\n1 0\n"] {
            let text = format!("ab\nkeep 1 dead 0 shaders {cut}");
            assert_eq!(read(&text), library(0xab));
        }
        assert_eq!(parse(b"ab\n\xff").lib, 0xab);
    }

    #[test]
    fn this_runs_entries_replace_the_kept() {
        let kept = Stamp {
            dead: 2,
            entries: entries(&[(1, 0x11), (3, 0x33), (5, 0x55)]),
            ..Stamp::default()
        };
        let text = format(
            7,
            &kept,
            &entries(&[(4, 0x44), (1, 0x1f), (5, 0), (2, 0x22)]),
        )
        .unwrap();
        let mut want = String::from("0000000000000007\nkeep 1 dead 2 shaders 4\n");
        for (key, hash) in [(1, 0x1f), (2, 0x22), (3, 0x33), (4, 0x44)] {
            want += &format!("{key:016x} {hash:016x}\n");
        }
        assert_eq!(String::from_utf8(text).unwrap(), want);
    }

    #[test]
    fn retention_across_updates() {
        use Decision::*;
        // B is A made again, C changes two of its shaders and drops one, D changes three more
        let a = entries(&(0..10).map(|i| (0x100 + i, 0xa00 + i)).collect::<Vec<_>>());
        let mut c = a[..9].to_vec();
        (c[0].hash, c[1].hash) = (0xc00, 0xc01);
        let mut d = c.clone();
        (d[2].hash, d[3].hash, d[4].hash) = (0xd02, 0xd03, 0xd04);
        let run = |old: &Stamp, cur, pct, library: &[PnStampEntry]| {
            let hash = |k| library.iter().find(|e| e.key == k).map_or(0, |e| e.hash);
            let mut out = Stamp::default();
            let (decision, live, changed) = decide(old, cur, pct, hash, &mut out);
            ((decision, live, changed, out.dead, out.entries.len()), out)
        };
        let sa = save(0xa, &Stamp::default(), &a);
        assert_eq!(run(&sa, 0xa, 50, &a).0, (Same, 10, 0, 0, 10));
        let (did, out) = run(&sa, 0xb, 50, &a);
        assert_eq!(did, (Carried, 10, 0, 0, 10));
        let sb = save(0xb, &out, &a);
        let (did, out) = run(&sb, 0xc, 50, &c);
        assert_eq!(did, (Carried, 7, 3, 3, 7));
        assert_eq!(out.entries, a[2..9]);
        let sc = save(0xc, &out, &c);
        assert_eq!((sc.dead, &sc.entries), (3, &c));
        assert_eq!(run(&sc, 0xc, 50, &c).0, (Same, 9, 0, 3, 9));
        // six stale against six live: over 50 %, not over 100 %
        assert_eq!(run(&sc, 0xd, 50, &d).0, (Stale, 6, 3, 0, 0));
        assert_eq!(run(&sc, 0xd, 100, &d).0, (Carried, 6, 3, 6, 6));
        assert_eq!(run(&sb, 0xe, 50, &[]).0, (Stale, 0, 10, 0, 0));
        // off, a stamp without a list, none
        assert_eq!(run(&sb, 0xc, 0, &c).0, (Off, 0, 0, 0, 0));
        assert_eq!(run(&sb, 0xb, 0, &a).0, (Same, 10, 0, 0, 10));
        let old = parse(b"a\n");
        assert_eq!(run(&old, 0xb, 50, &a).0, (Unverified, 0, 0, 0, 0));
        assert_eq!(run(&old, 0xa, 50, &a).0, (Same, 0, 0, 0, 0));
        assert_eq!(run(&parse(b""), 0xb, 50, &a).0, (NoStamp, 0, 0, 0, 0));
        assert!([Same, Carried, Unverified].iter().all(|d| d.reads()));
        assert!([NoStamp, Stale, Off].iter().all(|d| !d.reads()));
        // the counts do not wrap
        for (dead, n) in [(u64::MAX, 2), (1 << 62, 1)] {
            let old = Stamp {
                lib: 1,
                table: true,
                dead,
                entries: entries(&[(1, 1), (2, 2)][..n]),
            };
            assert_eq!(
                run(&old, 2, 50, &entries(&[(1, 1)])).0,
                (Stale, 1, n - 1, 0, 0)
            );
        }
    }

    #[test]
    fn file_size_limit_is_exclusive() {
        let path = std::env::temp_dir().join(format!("pn-stamp-{}.lib", std::process::id()));
        std::fs::write(&path, "ab\n").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        assert_eq!(load(&path).lib, 0xab);
        file.set_len(64 << 20).unwrap();
        assert_eq!(load(&path).lib, 0);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
}
