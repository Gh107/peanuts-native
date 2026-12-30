// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether a finished module lacks something this rewriter does.
//!
//! A pack's code key names the Python rewriter's files, not this crate. A pack that an earlier version of this crate made without one
//! of the rules therefore has a current key. This asks the finished code itself: `.changed.tsv` and `.orig.bin` give the module's own
//! text back, the rules look for their sites in it, and a site whose words are still the file's was left out.

use std::collections::HashSet;

use crate::rewrite::{code_ranges, unity_2018_version, unity_tsb_sites};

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
/// is), or None: nothing, or the files do not say.
pub fn lacks(name: &str, f: Finished<'_>) -> Option<&'static str> {
    let key = |k: &str| number(f.fixups_tsv.lines().find_map(|l| l.strip_prefix("# ")?.strip_prefix(k)?.strip_prefix('\t'))?);
    let at = |k: &str| key(k).and_then(|v| usize::try_from(v).ok());
    let (text_end, ro_off, data_off) = (at("TEXT_END")?, at("RO_OFF")?, at("DATA_OFF")?);
    // the module as the loader places it, without the patch area
    let end = at("FILE_IMAGE_LEN").or(at("KEY_PAGE_OFF"))?;
    let mut img = f.patched_bin;
    if text_end > end || end > img.len() {
        return None;
    }
    if let Some(front) = key("PATCH_OFF").filter(|&v| v < 0) {
        let back = key("BACK_LEN").unwrap_or(0);
        let area = (img.len() - end) as i64 - back;
        if area > -front || key("BACK_OFF").is_some_and(|b| Some(b + back) != key("IMAGE_SIZE")) {
            return Some("patch area");
        }
    }
    img.truncate(end);
    let (mut orig, mut rewritten) = (f.orig_bin, HashSet::new());
    for row in f.changed_tsv.lines().filter(|l| !l.starts_with('#')) {
        let (off, len) = row.split_once('\t')?;
        let (off, len) = (usize::try_from(number(off)?).ok()?, usize::try_from(number(len)?).ok()?);
        let (words, rest) = orig.split_at_checked(len)?;
        let at = img.get_mut(off..off.checked_add(len)?)?;
        rewritten.extend((0..len).step_by(4).filter(|&k| at[k..len.min(k + 4)] != words[k..len.min(k + 4)]).map(|k| off + k));
        at.copy_from_slice(words);
        orig = rest;
    }
    let kept = |o: usize| !rewritten.contains(&o);
    if name == "main"
        && key("UE_MALLOC_VT").is_none()
        && let [s] = crate::ue3_gmalloc::sites(&img, text_end, ro_off, data_off)[..]
        && kept(s.cut)
    {
        return Some("ue3_gmalloc");
    }
    let ranges = code_ranges(&crate::eh_frame::data_blocks(&img, text_end, false), text_end);
    if crate::ue3_ring::sites(&img, &ranges).iter().any(|s| s.words.iter().all(|&(o, _)| kept(o))) {
        return Some("ue3_task_ring");
    }
    (unity_2018_version(&img).is_some() && unity_tsb_sites(&img, &ranges).0.into_iter().any(kept)).then_some("unity_tsb")
}
