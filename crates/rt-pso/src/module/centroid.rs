// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The profile's `centroid_input`: Turnip on the Adreno 740 interpolated one game's terrain normal sideways across
//! 16-pixel squares (PR #164). In a single-sample pass the centroid is the pixel's only sample, its centre, so the
//! result is the same wherever the driver interpolates right.

use crate::operands::instructions;

const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_DECORATE: u32 = 71;
const LOCATION: u32 = 30;
const CENTROID: u32 = 16;
const INPUT: u32 = 1;

/// `w` with the input variable at `loc` made Centroid; the output at the same location stays as it is. `None`: no such
/// input, or more than two variables at that location.
pub fn centroid_input(w: &[u32], loc: u32) -> Option<Vec<u32>> {
    let mut at = 5;
    let mut found: Vec<(u32, usize)> = Vec::new();
    for ins in instructions(w.get(5..)?) {
        match *ins {
            [head, id, LOCATION, l] if head & 0xffff == OP_DECORATE && l == loc => {
                if found.len() == 2 {
                    return None;
                }
                found.push((id, at));
            }
            [head, _, id, INPUT, ..] if head & 0xffff == OP_VARIABLE => {
                if let Some(&(id, k)) = found.iter().find(|f| f.0 == id) {
                    let mut out = Vec::with_capacity(w.len() + 3);
                    out.extend_from_slice(&w[..k]);
                    out.extend([3 << 16 | OP_DECORATE, id, CENTROID]);
                    out.extend_from_slice(&w[k..]);
                    return Some(out);
                }
            }
            [] => return None,
            [head, ..] if head & 0xffff == OP_FUNCTION => return None,
            _ => {}
        }
        at += ins.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(variables: &[(u32, u32, u32)]) -> Vec<u32> {
        let mut w = vec![0x0723_0203, 0x0001_0300, 0, 20, 0];
        for (id, loc, _) in variables {
            w.extend([4 << 16 | OP_DECORATE, *id, LOCATION, *loc]);
        }
        for (id, _, storage) in variables {
            w.extend([4 << 16 | OP_VARIABLE, 1, *id, *storage]);
        }
        w.extend([1 << 16 | OP_FUNCTION]);
        w
    }

    #[test]
    fn only_the_input_at_the_location() {
        let w = module(&[(7, 2, 3), (8, 2, 1), (9, 1, 1)]);
        let o = centroid_input(&w, 2).unwrap();
        assert_eq!(o.len(), w.len() + 3);
        assert_eq!(o[9..12], [3 << 16 | OP_DECORATE, 8, CENTROID]);
        assert_eq!(o[12..], w[9..]);
        assert!(centroid_input(&w, 5).is_none());
        assert!(centroid_input(&module(&[(7, 2, 3)]), 2).is_none());
        assert!(centroid_input(&module(&[(6, 2, 3), (7, 2, 3), (8, 2, 1)]), 2).is_none());
        assert!(centroid_input(&[0; 3], 2).is_none());
    }
}
