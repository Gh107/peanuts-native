// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use crate::layouts::{OPS, PARAMS};

pub(crate) fn instructions(mut words: &[u32]) -> impl Iterator<Item = &[u32]> {
    std::iter::from_fn(move || {
        let n = (*words.first()? >> 16) as usize;
        if n == 0 || n > words.len() {
            words = &[];
            return Some(&[][..]);
        }
        let (ins, rest) = words.split_at(n);
        words = rest;
        Some(ins)
    })
}

#[derive(Default)]
pub(crate) struct Ids {
    pub positions: Vec<u32>,
    pub result: usize,
    pub ty: usize,
}
impl Ids {
    // Only decode an instruction when a candidate word could refer to a tracked ID.
    // OpSwitch is the one layout whose case literals depend on the selector type.
    pub fn uses(
        &mut self,
        w: &[u32],
        wide_switch: bool,
        mut tracked: impl FnMut(usize, u32) -> bool,
    ) -> Option<u32> {
        if !w.iter().enumerate().skip(1).any(|(k, &id)| tracked(k, id)) {
            return None;
        }
        if wide_switch {
            if w.len() < 3 || (w.len() - 3) % 3 != 0 {
                return w
                    .iter()
                    .enumerate()
                    .skip(1)
                    .find(|&(k, &id)| tracked(k, id))
                    .map(|(_, &id)| id);
            }
            return (1..=2)
                .chain((5..w.len()).step_by(3))
                .find(|&k| tracked(k, w[k]))
                .map(|k| w[k]);
        }
        self.read(w);
        self.positions
            .iter()
            .map(|&k| k as usize)
            .find(|&k| tracked(k, w[k]))
            .map(|k| w[k])
    }

    pub fn read(&mut self, w: &[u32]) -> bool {
        self.positions.clear();
        self.result = 0;
        self.ty = 0;
        if w.is_empty() {
            return false;
        }
        let mut i = 1;
        if let Ok(k) = OPS.binary_search_by_key(&(w[0] as u16), |x| x.0)
            && self.walk(OPS[k].1, w, &mut i).is_some()
            && i == w.len()
        {
            return true;
        }
        // An unknown layout cannot prove that a word is a literal.
        self.positions.clear();
        self.positions.extend(1..w.len() as u32);
        self.result = 0;
        self.ty = 0;
        false
    }
    fn walk(&mut self, layout: &str, w: &[u32], i: &mut usize) -> Option<()> {
        let mut codes = layout.bytes().peekable();
        while let Some(c) = codes.next() {
            let q = codes.next_if(|x| matches!(x, b'?' | b'*'));
            loop {
                if q.is_some() && *i == w.len() {
                    break;
                }
                if c == b'n' {
                    *i = w.len();
                    break;
                }
                let p = *i;
                let x = *w.get(p)?;
                *i += 1;
                match c {
                    b't' | b'i' => {
                        if c == b't' {
                            self.ty = p
                        }
                        self.positions.push(p as u32)
                    }
                    b'r' => self.result = p,
                    b'l' => (),
                    b's' => {
                        *i = p + 1 + w[p..].iter().position(|x| x.to_le_bytes().contains(&0))?
                    }
                    b'w' | b'g' | b'p' => {
                        w.get(*i)?;
                        *i += 1;
                        if c != b'w' {
                            self.positions.push(p as u32)
                        }
                        if c != b'g' {
                            self.positions.push(p as u32 + 1)
                        }
                    }
                    b'D' | b'E' | b'X' | b'M' | b'C' => {
                        // Decoration and ExecutionMode take one value. Masks consume parameters in bit order.
                        let mask = !matches!(c, b'D' | b'E');
                        let mut bits = x;
                        loop {
                            let v = if mask { bits & bits.wrapping_neg() } else { x };
                            if (!mask || v != 0)
                                && let Ok(k) = PARAMS.binary_search_by_key(&(c, v), |x| x.0)
                            {
                                self.walk(PARAMS[k].1, w, i)?;
                            }
                            if !mask || bits == 0 {
                                break;
                            }
                            bits &= bits - 1;
                            if bits == 0 {
                                break;
                            }
                        }
                    }
                    _ => return None,
                }
                if q != Some(b'*') {
                    break;
                }
            }
        }
        Some(())
    }
}

#[test]
fn unknown_or_incomplete_layouts_keep_all_operands() {
    let mut ids = Ids::default();
    for w in [&[65535, 1, 2][..], &[61, 1, 2, 3, 2], &[5, 3, 0xffffffff]] {
        assert!(!ids.read(w));
        assert_eq!((ids.result, ids.ty), (0, 0));
        assert_eq!(ids.positions, (1..w.len() as u32).collect::<Vec<_>>());
    }
    assert!(ids.read(&[61, 1, 2, 3, 2, 16]));
    assert_eq!(ids.positions, [1, 3]);
}

#[test]
fn operand_positions() {
    type Case<'a> = (&'a [u32], bool, usize, &'a [u32]);
    let cases: &[Case] = &[
        (&[6 << 16 | 61, 10, 11, 12, 0x2, 4], true, 2, &[1, 3]),
        (
            &[7 << 16 | 61, 10, 11, 12, 0x12, 8, 13],
            true,
            2,
            &[1, 3, 6],
        ),
        (&[4 << 16 | 71, 5, 6, 8], true, 0, &[1]),
        (&[6 << 16 | 75, 3, 4, 0, 5, 1], true, 0, &[1, 2, 4]),
        (
            &[7 << 16 | 251, 9, 20, 1, 21, 2, 22],
            true,
            0,
            &[1, 2, 4, 6],
        ),
        (&[7 << 16 | 12, 7, 8, 1, 32, 30, 31], true, 2, &[1, 3, 5, 6]),
        (&[4 << 16 | 43, 7, 9, 8], true, 2, &[1]),
        (
            &[7 << 16 | 88, 7, 9, 10, 11, 0x2, 12],
            true,
            2,
            &[1, 3, 4, 6],
        ),
        (&[3 << 16 | 5, 5, 0x00006261], true, 0, &[1]),
        (&[3 << 16 | 0x7ffe, 5, 6], false, 0, &[1, 2]),
        (&[5 << 16 | 61, 10, 11, 12, 0x2], false, 0, &[1, 2, 3, 4]),
        (
            &[9 << 16 | 63, 3, 4, 0xa, 16, 14, 0x12, 4, 15],
            true,
            0,
            &[1, 2, 5, 8],
        ),
    ];
    let mut ids = Ids::default();
    for &(w, ok, result, positions) in cases {
        assert_eq!(ids.read(w), ok, "{w:?}");
        assert_eq!(ids.result, result);
        assert_eq!(ids.positions, positions, "{w:?}");
    }
}

#[test]
fn incomplete_wide_case_is_not_a_narrow_case() {
    assert_eq!(
        Ids::default().uses(&[5 << 16 | 251, 1, 2, 10, 3], true, |_, id| id == 10),
        Some(10)
    );
}
