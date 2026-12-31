// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether a finished module lacks something this rewriter does.
//!
//! A pack's code key names the Python rewriter's files, not this crate. A pack that an earlier version of this crate made without one
//! of the rules therefore has a current key. This asks the finished code itself: `.changed.tsv` and `.orig.bin` give the module's own
//! text back, the rules look for their sites in it, and a site whose words are still the file's was left out.

use std::collections::HashSet;

use crate::rewrite::{code_ranges, fits_before_base, unity_2018_version, unity_tsb_sites};

/// The files of a finished module this needs.
pub struct Finished<'a> {
    /// Owned: the module's own words are put back in place, as two copies of a long module are too much for a phone.
    pub patched_bin: Vec<u8>,
    pub fixups_tsv: &'a str,
    pub changed_tsv: &'a str,
    pub orig_bin: &'a [u8],
}

fn number(v: &str) -> Option<i64> {
    let (sign, hex) = v.strip_prefix('-').map_or((1, v), |x| (-1, x));
    Some(sign * i64::from_str_radix(hex.strip_prefix("0x")?, 16).ok()?)
}

/// What the finished module `name` lacks (a rule's name, or "patch area" for a long module whose patch area does not fit where it
/// is), or None for nothing. An error: the files do not say.
pub fn lacks(name: &str, f: Finished<'_>) -> Result<Option<&'static str>, &'static str> {
    const NO_LAYOUT: &str = "the fixups do not describe the module";
    let key = |k: &str| number(f.fixups_tsv.lines().find_map(|l| l.strip_prefix("# ")?.strip_prefix(k)?.strip_prefix('\t'))?);
    let at = |k: &str| key(k).and_then(|v| usize::try_from(v).ok()).ok_or(NO_LAYOUT);
    let (text_end, ro_off, data_off, patch_off) = (at("TEXT_END")?, at("RO_OFF")?, at("DATA_OFF")?, key("PATCH_OFF").ok_or(NO_LAYOUT)?);
    // the module as the loader places it, without the patch area; the file has it before the patch area when that is before the base
    let far = at("FILE_IMAGE_LEN");
    let end = far.or(at("KEY_PAGE_OFF"))?;
    let mut img = f.patched_bin;
    if text_end > end || end > img.len() {
        return Err(NO_LAYOUT);
    }
    if far.is_ok() {
        let back = key("BACK_LEN").unwrap_or(0);
        let area = usize::try_from((img.len() - end) as i64 - back).map_err(|_| NO_LAYOUT)?;
        let front = usize::try_from(-patch_off).map_err(|_| NO_LAYOUT)?;
        if !fits_before_base(area, front) || key("BACK_OFF").is_some_and(|b| Some(b + back) != key("IMAGE_SIZE")) {
            return Ok(Some("patch area"));
        }
    }
    img.truncate(end);
    let (mut orig, mut rewritten) = (f.orig_bin, HashSet::new());
    for row in f.changed_tsv.lines().filter(|l| !l.starts_with('#')) {
        let run = || {
            let (off, len) = row.split_once('\t')?;
            Some((usize::try_from(number(off)?).ok()?, usize::try_from(number(len)?).ok()?))
        };
        let (off, len) = run().ok_or("a row of the changed runs cannot be read")?;
        let (words, rest) = orig.split_at_checked(len).ok_or("the changed runs are longer than their bytes")?;
        let at = off.checked_add(len).and_then(|to| img.get_mut(off..to)).ok_or("a changed run outside the module")?;
        rewritten.extend((0..len).step_by(4).filter(|&k| at[k..len.min(k + 4)] != words[k..len.min(k + 4)]).map(|k| off + k));
        at.copy_from_slice(words);
        orig = rest;
    }
    if !orig.is_empty() {
        return Err("the changed runs are shorter than their bytes");
    }
    let kept = |o: usize| !rewritten.contains(&o);
    if name == "main"
        && key("UE_MALLOC_VT").is_none()
        && let [s] = crate::ue3_gmalloc::sites(&img, text_end, ro_off, data_off)[..]
        && kept(s.cut)
    {
        return Ok(Some("ue3_gmalloc"));
    }
    let ranges = code_ranges(&crate::eh_frame::data_blocks(&img, text_end, false), text_end);
    if crate::ue3_ring::sites(&img, &ranges).iter().any(|s| s.words.iter().all(|&(o, _)| kept(o))) {
        return Ok(Some("ue3_task_ring"));
    }
    Ok((unity_2018_version(&img).is_some() && unity_tsb_sites(&img, &ranges).0.into_iter().any(kept)).then_some("unity_tsb"))
}

#[cfg(test)]
mod tests {
    use super::{lacks, Finished};

    /// A long module without code in it: 0x3000 bytes, and a patch area of `area` bytes that starts at `patch_off`.
    fn far(patch_off: &str, area: usize, changed_tsv: &str, orig_bin: &[u8]) -> Result<Option<&'static str>, &'static str> {
        let fixups = format!("# PATCH_OFF\t{patch_off}\n# TEXT_END\t0x1000\n# RO_OFF\t0x1000\n# DATA_OFF\t0x2000\n# IMAGE_SIZE\t0x8000\n# FILE_IMAGE_LEN\t0x3000\n");
        lacks("main", Finished { patched_bin: vec![0; 0x3000 + area], fixups_tsv: &fixups, changed_tsv, orig_bin })
    }

    #[test]
    fn a_patch_area_without_room_is_found() {
        assert_eq!(far("-0x10000", 0xC000, "", &[]), Ok(None));
        assert_eq!(far("-0x10000", 0xC004, "", &[]), Ok(Some("patch area")));
        assert_eq!(far("0x0", 0x40, "", &[]), Ok(Some("patch area")));
    }

    #[test]
    fn tables_that_do_not_fit_say_nothing() {
        assert_eq!(far("-0x10000", 0, "# BUILD_ID\t00\n0x100\t0x4\n", &[0; 4]), Ok(None));
        for (changed, orig) in [("0x100\t0x4\n", &[0u8; 3][..]), ("0x100\t0x4\n", &[0; 8]), ("0x100\n", &[]), ("0x2ffe\t0x4\n", &[0; 4])] {
            assert!(far("-0x10000", 0, changed, orig).is_err(), "{changed:?}");
        }
        assert!(lacks("main", Finished { patched_bin: vec![0; 0x3000], fixups_tsv: "", changed_tsv: "", orig_bin: &[] }).is_err());
    }
}
