// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Regions for copies between a buffer and a texture. An array needs a region per layer
//! because the guest stride between layers may include padding. A volume uses one region.

use std::ops::Range;

/// Partition the relative layer indices without allocating a list for the whole image.
/// The view and z offset count against the selected mip's available slices.
pub fn copy_batches(
    first: u32,
    z: i32,
    layers: u32,
    available: u32,
    volume: bool,
    capacity: usize,
) -> Option<impl Iterator<Item = Range<u32>>> {
    let limit = u32::try_from(capacity).ok()?;
    let base = if volume { 0 } else { first };
    let start = base.checked_add(u32::try_from(z).ok()?)?;
    if limit == 0 || layers == 0 || start.checked_add(layers)? > available {
        return None;
    }
    let count = if volume { 1 } else { layers };
    Some(
        (0..count)
            .step_by(capacity)
            .map(move |i| i..i.saturating_add(limit).min(count)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_batches_cover_the_copy_once_with_absolute_buffer_indices() {
        let batches = copy_batches(4, 3, 129, 136, false, 64).unwrap();
        assert_eq!(batches.collect::<Vec<_>>(), [0..64, 64..128, 128..129]);
        let exact = copy_batches(0, 0, 128, 128, false, 64).unwrap();
        assert_eq!(
            exact.flatten().collect::<Vec<_>>(),
            (0..128).collect::<Vec<_>>()
        );
    }

    #[test]
    fn volumes_keep_one_region_and_out_of_bounds_copies_are_refused_up_front() {
        let mut volume = copy_batches(0, 1, 127, 128, true, 64).unwrap();
        assert_eq!(volume.next(), Some(0..1));
        assert_eq!(volume.next(), None);
        assert!(copy_batches(0, 2, 127, 128, true, 64).is_none());
        assert!(copy_batches(4, 3, 129, 135, false, 64).is_none());
        assert!(copy_batches(0, -1, 1, 2, false, 64).is_none());
        assert!(copy_batches(u32::MAX, 1, 1, u32::MAX, false, 64).is_none());
        assert!(copy_batches(0, 0, 1, 1, false, 0).is_none());
    }
}
