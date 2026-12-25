// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The protections of a range of guest memory, read from `/proc/self/maps`: a swap of the range (placed for the GPU, given
//! back) puts them back afterwards.

use std::io::{self, BufRead};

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

/// The runs of a range, put together from its start on: neighbours with one protection are one run.
pub(crate) struct Cut<'a> {
    out: &'a mut [PnMemProtRun],
    n: usize,
    at: u64,
    hi: u64,
}

impl<'a> Cut<'a> {
    pub(crate) fn new(lo: u64, hi: u64, out: &'a mut [PnMemProtRun]) -> Self {
        Self {
            out,
            n: 0,
            at: lo,
            hi,
        }
    }

    /// Up to `end` the protection is `prot`; false: no room.
    pub(crate) fn to(&mut self, end: u64, prot: i32) -> bool {
        let end = end.min(self.hi);
        if end <= self.at {
            return true;
        }
        if self.n > 0 && self.out[self.n - 1].prot == prot {
            self.out[self.n - 1].hi = end;
        } else if self.n < self.out.len() {
            self.out[self.n] = PnMemProtRun {
                lo: self.at,
                hi: end,
                prot,
            };
            self.n += 1;
        } else {
            return false;
        }
        self.at = end;
        true
    }

    /// The next mapping, as the text has them in order; false: no room.
    fn map(&mut self, m: &PnMemProtRun) -> bool {
        m.hi <= self.at || (self.to(m.lo, -1) && self.to(m.hi, m.prot))
    }

    /// How many runs, the rest of the range not mapped; 0: no room.
    pub(crate) fn end(mut self) -> usize {
        if self.to(self.hi, -1) { self.n } else { 0 }
    }
}

/// Every mapping of the text to `take`, until it answers false. `lines` counts the lines read.
pub(crate) fn each(
    mut text: impl BufRead,
    lines: &mut u64,
    mut take: impl FnMut(PnMemProtRun) -> io::Result<bool>,
) -> io::Result<()> {
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if text.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        *lines += 1;
        if let Some(m) = line(&buf)
            && !take(m)?
        {
            return Ok(());
        }
    }
}

/// The runs of `[lo, hi)` in order, without a gap, into `out`; how many, or 0 when the text could not be read or `out` is
/// too short. `lines` counts the lines read.
pub fn prot_runs(
    text: impl BufRead,
    lo: u64,
    hi: u64,
    out: &mut [PnMemProtRun],
    lines: &mut u64,
) -> usize {
    let (mut cut, mut fits) = (Cut::new(lo, hi, out), true);
    let read = each(text, lines, |m| {
        fits = m.lo >= hi || cut.map(&m);
        Ok(fits && m.hi < hi)
    });
    if read.is_ok() && fits { cut.end() } else { 0 }
}

/// [`prot_runs`] of mappings already read, in order.
pub(crate) fn cut(maps: &[PnMemProtRun], lo: u64, hi: u64, out: &mut [PnMemProtRun]) -> usize {
    let mut cut = Cut::new(lo, hi, out);
    let from = maps.partition_point(|m| m.hi <= lo);
    let mut maps = maps[from..].iter().take_while(|m| m.lo < hi);
    if maps.all(|m| cut.map(m)) {
        cut.end()
    } else {
        0
    }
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
