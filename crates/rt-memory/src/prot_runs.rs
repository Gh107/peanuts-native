// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The protections of a range of guest memory, read from `/proc/self/maps`: a swap of the range (placed for the GPU, given
//! back) puts them back afterwards.

use std::io::BufRead;

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const PROT_EXEC: i32 = 4;

/// Pages in a row with the same protection.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemProtRun {
    pub lo: u64,
    pub hi: u64,
    /// `PROT_*`, or -1: not mapped.
    pub prot: i32,
}

/// `lo-hi perms ...`, one line of the text.
pub fn line(l: &[u8]) -> Option<PnMemProtRun> {
    let mut l = l.split(|&c| c == b' ');
    let (range, perms) = (std::str::from_utf8(l.next()?).ok()?, l.next()?);
    let (lo, hi) = range.split_once('-')?;
    let bit = |at: usize, c: u8, p: i32| if perms.get(at) == Some(&c) { p } else { 0 };
    Some(PnMemProtRun {
        lo: u64::from_str_radix(lo, 16).ok()?,
        hi: u64::from_str_radix(hi, 16).ok()?,
        prot: bit(0, b'r', PROT_READ) | bit(1, b'w', PROT_WRITE) | bit(2, b'x', PROT_EXEC),
    })
}

/// The runs of `[lo, hi)` in order, without a gap, into `out`; how many, or 0 when the text could not be read or `out` is
/// too short. `lines` counts the lines read.
pub fn prot_runs(
    mut text: impl BufRead,
    lo: u64,
    hi: u64,
    out: &mut [PnMemProtRun],
    lines: &mut u64,
) -> usize {
    let (mut n, mut at, mut buf) = (0, lo, Vec::new());
    while at < hi {
        buf.clear();
        match text.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => *lines += 1,
            Err(_) => return 0,
        }
        let Some(m) = line(&buf).filter(|m| m.hi > at) else {
            continue;
        };
        if m.lo >= hi {
            break;
        }
        for (end, prot) in [(m.lo, -1), (m.hi.min(hi), m.prot)] {
            if end <= at {
                continue;
            }
            if n > 0 && out[n - 1].prot == prot {
                out[n - 1].hi = end;
            } else if n < out.len() {
                out[n] = PnMemProtRun {
                    lo: at,
                    hi: end,
                    prot,
                };
                n += 1;
            } else {
                return 0;
            }
            at = end;
        }
    }
    if at < hi {
        if n == out.len() {
            return 0;
        }
        out[n] = PnMemProtRun {
            lo: at,
            hi,
            prot: -1,
        };
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "1000-3000 rw-p 00000000 00:00 0    [anon:guest]\n\
        3000-4000 rw-p 00000000 00:00 0 \n\
        4000-5000 r--p 00000000 00:00 0 \n\
        not a line\n\
        7000-9000 r-xp 00000000 00:00 0    /system/lib64/a b.so\n\
        a000-b000 ---p 00000000 00:00 0 \n";

    fn runs(lo: u64, hi: u64, max: usize) -> (Vec<(u64, u64, i32)>, u64) {
        let (mut out, mut lines) = (vec![PnMemProtRun::default(); max], 0);
        let n = prot_runs(TEXT.as_bytes(), lo, hi, &mut out, &mut lines);
        (
            out[..n].iter().map(|r| (r.lo, r.hi, r.prot)).collect(),
            lines,
        )
    }

    #[test]
    fn neighbours_of_one_protection_are_one_run_and_gaps_are_not_mapped() {
        let (r, lines) = runs(0x2000, 0x8000, 8);
        assert_eq!(
            r,
            [
                (0x2000, 0x4000, 3),
                (0x4000, 0x5000, 1),
                (0x5000, 0x7000, -1),
                (0x7000, 0x8000, 5)
            ]
        );
        assert_eq!(lines, 5);
        assert_eq!(
            runs(0x9800, 0xc000, 8).0,
            [
                (0x9800, 0xa000, -1),
                (0xa000, 0xb000, 0),
                (0xb000, 0xc000, -1)
            ]
        );
        assert_eq!(runs(0xd000, 0xe000, 8).0, [(0xd000, 0xe000, -1)]);
    }

    #[test]
    fn too_many_runs_are_no_answer() {
        assert_eq!(runs(0x2000, 0x8000, 3).0, []);
        assert_eq!(runs(0x9800, 0xc000, 2).0, []);
        assert_eq!(runs(0x2000, 0x8000, 4).0.len(), 4);
    }

    #[test]
    fn a_long_line_is_one_line_and_a_read_error_is_no_answer() {
        struct Broken;
        impl std::io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::Other.into())
            }
        }
        let first = format!("1000-2000 rw-p 0 0:0 0 /{}\n", "x".repeat(5000));
        let (mut out, mut lines) = ([PnMemProtRun::default(); 4], 0);
        let text = first.clone() + "2000-3000 r--p 0 0:0 0\n";
        assert_eq!(
            prot_runs(text.as_bytes(), 0x1000, 0x3000, &mut out, &mut lines),
            2
        );
        assert_eq!((out[1].lo, out[1].prot, lines), (0x2000, 1, 2));
        let broken = std::io::BufReader::new(std::io::Read::chain(first.as_bytes(), Broken));
        assert_eq!(prot_runs(broken, 0x1000, 0x3000, &mut out, &mut lines), 0);
    }
}
