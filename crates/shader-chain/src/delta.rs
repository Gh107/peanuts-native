// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Delta manifest (`vk_delta.tsv`) parsing, validation, entry reuse, and fast restamp,
//! matching `packer/vk_android_delta.py` byte-for-byte.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::abi::{DMSH_VK_HEADER_SIZE, HASH_LEN, STAMP_FIELDS, restamped_header};
use crate::error::ShaderChainError;
use crate::job::build_keys;
use crate::library::{LibraryReader, RawLibraryEntry, TempFileGuard, ensure_parent_dir};

pub const MANIFEST: &str = "vk_delta.tsv";
pub const SELECTED: &str = "shader_seen.tsv";

/// Exact two-line comment header emitted by `vk_android_delta.py:format_manifest`.
pub const HEAD_TEXT: &str = concat!(
    "# The Android shader library delta manifest (dm/gfx/tools/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader's library entry in\n",
    "# the version below, from a full Mac build; \"-\" for a shader that did not build. Hashes only. \"from\" rows: shaders a phone with that older library translates\n",
);

const IO_CHUNK: usize = 1 << 22; // 4 MiB

/// Parsed `vk_delta.tsv` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub game: String,
    pub inputs: String,
    pub froms: BTreeMap<String, usize>,
    pub stamps: BTreeMap<String, (String, String)>,
    pub hashes: BTreeMap<String, String>,
}

fn is_lower_hex_len(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_upper_hex_len(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

fn is_decimal_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Validates a `vk_delta.tsv` manifest string (strict leak check matching
/// `vk_android_delta.py:manifest_problems`).
pub fn manifest_problems(text: &str) -> Vec<String> {
    let mut bad = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let head: Vec<&str> = HEAD_TEXT.trim_end_matches('\n').split('\n').collect();
    if lines.len() < head.len() || lines[..head.len()] != head[..] {
        bad.push("the comment at the top is not the one format_manifest writes".to_string());
    }
    let start = head.len().min(lines.len());
    for (idx, line) in lines[start..].iter().enumerate() {
        let lineno = start + idx + 1;
        let cols: Vec<&str> = line.split('\t').collect();
        match cols[0] {
            "version" => {
                if cols.len() != 2 || !is_lower_hex_len(cols[1], 12) {
                    bad.push(format!(
                        "line {lineno}: a version row that is not one value of its form"
                    ));
                } else if !seen.insert("version") {
                    bad.push(format!("line {lineno}: version twice"));
                }
            }
            "game" => {
                if cols.len() != 2 || !is_upper_hex_len(cols[1], 16) {
                    bad.push(format!(
                        "line {lineno}: a game row that is not one value of its form"
                    ));
                } else if !seen.insert("game") {
                    bad.push(format!("line {lineno}: game twice"));
                }
            }
            "inputs" => {
                if cols.len() != 2 || !is_lower_hex_len(cols[1], 12) {
                    bad.push(format!(
                        "line {lineno}: a inputs row that is not one value of its form"
                    ));
                } else if !seen.insert("inputs") {
                    bad.push(format!("line {lineno}: inputs twice"));
                }
            }
            "from" => {
                if cols.len() != 3 || !is_lower_hex_len(cols[1], 12) || !is_decimal_digits(cols[2])
                {
                    bad.push(format!(
                        "line {lineno}: not a key and a hash ({} characters)",
                        line.len()
                    ));
                }
            }
            "stamp" => {
                if cols.len() != 4
                    || !is_lower_hex_len(cols[1], 12)
                    || !is_lower_hex_len(cols[2], 64)
                    || !is_lower_hex_len(cols[3], 64)
                {
                    bad.push(format!(
                        "line {lineno}: not a key and a hash ({} characters)",
                        line.len()
                    ));
                }
            }
            _ => {
                let ok_key = cols.len() == 2
                    && is_lower_hex_len(cols[0], 16)
                    && (cols[1] == "-" || is_lower_hex_len(cols[1], HASH_LEN));
                if !ok_key {
                    bad.push(format!(
                        "line {lineno}: not a key and a hash ({} characters)",
                        line.len()
                    ));
                }
            }
        }
    }
    for req in ["version", "game", "inputs"] {
        if !seen.contains(req) {
            bad.push(format!("no {req} row"));
        }
    }
    bad
}

/// Parses and validates a `vk_delta.tsv` manifest.
pub fn parse_manifest(text: &str) -> Result<Manifest, ShaderChainError> {
    let bad = manifest_problems(text);
    if !bad.is_empty() {
        let preview = bad.iter().take(3).cloned().collect::<Vec<_>>().join("; ");
        return Err(ShaderChainError::Manifest(preview));
    }
    let mut version = String::new();
    let mut game = String::new();
    let mut inputs = String::new();
    let mut froms = BTreeMap::new();
    let mut stamps = BTreeMap::new();
    let mut hashes = BTreeMap::new();

    for line in text.split('\n') {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols[0] {
            "version" => version = cols[1].to_string(),
            "game" => game = cols[1].to_string(),
            "inputs" => inputs = cols[1].to_string(),
            "from" if cols.len() == 3 => {
                let count = cols[2].parse::<usize>().map_err(|_| {
                    ShaderChainError::Manifest(format!("bad from count: {}", cols[2]))
                })?;
                froms.insert(cols[1].to_string(), count);
            }
            "stamp" if cols.len() == 4 => {
                stamps.insert(
                    cols[1].to_string(),
                    (cols[2].to_string(), cols[3].to_string()),
                );
            }
            k if cols.len() == 2 && is_lower_hex_len(k, 16) => {
                hashes.insert(k.to_string(), cols[1].to_string());
            }
            _ => {}
        }
    }
    Ok(Manifest {
        version,
        game,
        inputs,
        froms,
        stamps,
        hashes,
    })
}

/// Formats a `vk_delta.tsv` manifest identically to `vk_android_delta.py:format_manifest`.
pub fn format_manifest(
    version: &str,
    game: &str,
    inputs: &str,
    hashes: &BTreeMap<String, String>,
    froms: &[(String, usize)],
    stamps: &[(String, String, String)],
) -> Result<String, ShaderChainError> {
    let mut out = String::new();
    out.push_str(HEAD_TEXT);
    out.push_str(&format!("version\t{version}\n"));
    out.push_str(&format!("game\t{game}\n"));
    out.push_str(&format!("inputs\t{inputs}\n"));

    let mut sorted_froms: Vec<&(String, usize)> = froms.iter().collect();
    sorted_froms.sort();
    for (v, n) in sorted_froms {
        out.push_str(&format!("from\t{v}\t{n}\n"));
    }

    let mut sorted_stamps: Vec<&(String, String, String)> = stamps.iter().collect();
    sorted_stamps.sort();
    for (v, old_sha, new_sha) in sorted_stamps {
        out.push_str(&format!("stamp\t{v}\t{old_sha}\t{new_sha}\n"));
    }

    for (k, h) in hashes {
        out.push_str(&format!("{k}\t{h}\n"));
    }

    let bad = manifest_problems(&out);
    if !bad.is_empty() {
        let preview = bad.iter().take(3).cloned().collect::<Vec<_>>().join("; ");
        return Err(ShaderChainError::Manifest(format!("manifest: {preview}")));
    }
    Ok(out)
}

/// Extracts sorted shader keys from `shader_seen.tsv` intersected with `map_keys`.
pub fn selection(seen_text: &str, map_keys: &BTreeSet<String>) -> Vec<String> {
    let mut out = BTreeSet::new();
    for line in seen_text.split('\n') {
        if let Some(prefix) = line.get(..16)
            && is_lower_hex_len(prefix, 16)
            && map_keys.contains(prefix)
        {
            out.insert(prefix.to_string());
        }
    }
    out.into_iter().collect()
}

/// Computes the exact set of shader keys built for a profile (`vk_android_delta.py:phone_keys`).
pub fn phone_keys(
    map_keys: &BTreeSet<String>,
    seen_text: Option<&str>,
    pairs: &BTreeMap<String, BTreeSet<String>>,
) -> Result<BTreeSet<String>, ShaderChainError> {
    let Some(seen) = seen_text else {
        return Ok(map_keys.clone());
    };
    let sel = selection(seen, map_keys);
    if sel.is_empty() {
        return Err(ShaderChainError::Manifest(format!(
            "the profile's {SELECTED} names none of the shaders of its shader_map.tsv"
        )));
    }
    let want: BTreeSet<String> = sel.into_iter().collect();
    Ok(build_keys(&want, map_keys, pairs).into_iter().collect())
}

/// Expands a selection respecting validated absent shaders (`vk_android_delta.py:package_keys`).
pub fn package_keys(
    want: &BTreeSet<String>,
    locations: &BTreeSet<String>,
    pairs: &BTreeMap<String, BTreeSet<String>>,
    absent: &BTreeSet<String>,
    runtime: &BTreeSet<String>,
) -> Result<Vec<String>, ShaderChainError> {
    if absent.is_empty() {
        return Ok(build_keys(want, locations, pairs));
    }
    let available: BTreeSet<String> = locations.difference(absent).cloned().collect();
    let selected: BTreeSet<String> = want.difference(absent).cloned().collect();
    if !locations.is_empty()
        && available.is_empty()
        && selected.is_empty()
        && locations.is_subset(runtime)
    {
        return Ok(Vec::new());
    }
    if available.is_empty() || (!want.is_empty() && selected.is_empty()) {
        return Err(ShaderChainError::Manifest(
            "the shader selection is empty after excluding the validated missing shaders"
                .to_string(),
        ));
    }
    Ok(build_keys(&selected, &available, pairs))
}

/// Splits `keys` into `(in_manifest, not_in_manifest)` preserving order.
pub fn coverage(manifest: Option<&Manifest>, keys: &[String]) -> (Vec<String>, Vec<String>) {
    let Some(m) = manifest else {
        return (Vec::new(), keys.to_vec());
    };
    let mut in_m = Vec::new();
    let mut out_m = Vec::new();
    for k in keys {
        if m.hashes.contains_key(k) {
            in_m.push(k.clone());
        } else {
            out_m.push(k.clone());
        }
    }
    (in_m, out_m)
}

/// Returns keys eligible for delta reuse (not in `done`, manifest hash != `"-"`).
pub fn reuse_candidates(
    manifest: Option<&Manifest>,
    keys: &[String],
    done: &HashSet<String>,
) -> Vec<String> {
    let Some(m) = manifest else {
        return Vec::new();
    };
    keys.iter()
        .filter(|k| {
            !done.contains(k.as_str()) && m.hashes.get(k.as_str()).is_some_and(|h| h != "-")
        })
        .cloned()
        .collect()
}

/// Searches `libs` (newest first) for an entry whose `DMVKENT1` hash matches `manifest.hashes[key]`.
/// Returns `(matched_version, entry, errors_encountered)`.
pub fn find_entry<F>(
    manifest: &Manifest,
    key: &str,
    libs: &[LibraryReader],
    decompress: &F,
) -> (Option<String>, Option<RawLibraryEntry>, Vec<String>)
where
    F: Fn(&[u8], u8) -> Result<Vec<u8>, ShaderChainError> + ?Sized,
{
    let mut errs = Vec::new();
    let Some(want) = manifest.hashes.get(key) else {
        return (None, None, errs);
    };
    for lib in libs {
        let Some(&idx) = lib.index.get(key) else {
            continue;
        };
        match lib.hash_of(idx, decompress) {
            Ok((_, got, ent)) => {
                if &got == want {
                    return (Some(lib.version()), Some(ent), errs);
                }
            }
            Err(ex) => errs.push(format!("{}: {ex}", lib.version())),
        }
    }
    (None, None, errs)
}

/// Checks whether a library hash matches the manifest expectation.
pub fn entry_as_manifest(want: Option<&str>, got: Option<&str>) -> bool {
    want == got || (got.is_none() && matches!(want, None | Some("-")))
}

/// A mismatch between a manifest expectation and a built library entry:
/// `(key, manifest_hash, library_hash_or_none)`.
pub type ManifestDiff = (String, String, Option<String>);

/// Compares built library hashes against a manifest (`vk_android_delta.py:check`).
/// Returns `(checked_keys, unchecked_keys, diffs)`.
pub fn check(
    manifest: Option<&Manifest>,
    keys: &[String],
    hashes: &HashMap<String, String>,
) -> (Vec<String>, Vec<String>, Vec<ManifestDiff>) {
    let (in_m, out_m) = coverage(manifest, keys);
    let Some(m) = manifest else {
        return (in_m, out_m, Vec::new());
    };
    let mut diffs = Vec::new();
    for k in &in_m {
        let want = m.hashes.get(k).map(String::as_str);
        let got = hashes.get(k).map(String::as_str);
        if !entry_as_manifest(want, got) {
            diffs.push((
                k.clone(),
                want.unwrap_or("-").to_string(),
                got.map(String::from),
            ));
        }
    }
    (in_m, out_m, diffs)
}

/// Keys in `new_hashes` that `old_hashes` does not already hold identically.
pub fn to_translate(
    old_hashes: &BTreeMap<String, String>,
    new_hashes: &BTreeMap<String, String>,
) -> Vec<String> {
    new_hashes
        .iter()
        .filter(|(k, h)| h.as_str() == "-" || old_hashes.get(k.as_str()) != Some(*h))
        .map(|(k, _)| k.clone())
        .collect()
}

/// Failure keys that also failed in the reference manifest (`"-"`).
pub fn not_built_there(manifest: Option<&Manifest>, keys: &[String]) -> BTreeSet<String> {
    let Some(m) = manifest else {
        return BTreeSet::new();
    };
    keys.iter()
        .filter(|k| m.hashes.get(k.as_str()).map(String::as_str) == Some("-"))
        .cloned()
        .collect()
}

/// Computes lowercase hex SHA-256 of a file using 4 MiB streaming reads.
pub fn sha256_file(path: &Path) -> Result<String, ShaderChainError> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_CHUNK];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Returns true if two `dmsh_vk.lib` files have the same size and differ only inside `STAMP_FIELDS`.
pub fn stamp_only(old_path: &Path, new_path: &Path) -> Result<bool, ShaderChainError> {
    let len_old = fs::metadata(old_path)?.len();
    let len_new = fs::metadata(new_path)?.len();
    if len_old != len_new || len_old < DMSH_VK_HEADER_SIZE as u64 {
        return Ok(false);
    }
    let mut fa = File::open(old_path)?;
    let mut fb = File::open(new_path)?;
    let mut ha = [0u8; DMSH_VK_HEADER_SIZE];
    let mut hb = [0u8; DMSH_VK_HEADER_SIZE];
    fa.read_exact(&mut ha)?;
    fb.read_exact(&mut hb)?;
    for (off, len) in STAMP_FIELDS {
        ha[off..off + len].fill(0);
        hb[off..off + len].fill(0);
    }
    if ha != hb {
        return Ok(false);
    }
    let mut ba = vec![0u8; IO_CHUNK];
    let mut bb = vec![0u8; IO_CHUNK];
    loop {
        let na = read_full_or_eof(&mut fa, &mut ba)?;
        let nb = read_full_or_eof(&mut fb, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn read_full_or_eof(file: &mut File, buf: &mut [u8]) -> Result<usize, std::io::Error> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

/// Fast restamp of an existing `dmsh_vk.lib`: verifies `old_path`'s SHA-256 against
/// `expected_old_sha256`, writes a copy with `version` and `abi` rewritten in `STAMP_FIELDS`,
/// verifies the output SHA-256 against `expected_new_sha256`, and atomically renames into `new_path`.
pub fn fast_restamp(
    old_path: &Path,
    new_path: &Path,
    version: &str,
    abi: &str,
    expected_old_sha256: &str,
    expected_new_sha256: &str,
) -> Result<(), ShaderChainError> {
    let actual_old = sha256_file(old_path)?;
    if actual_old != expected_old_sha256 {
        return Err(ShaderChainError::Format(format!(
            "restamp source SHA-256 mismatch (expected {expected_old_sha256}, got {actual_old})"
        )));
    }
    ensure_parent_dir(new_path)?;
    let mut tmp_name = new_path.as_os_str().to_os_string();
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = std::path::PathBuf::from(tmp_name);
    let guard = TempFileGuard::new(tmp.clone());

    let mut hasher = Sha256::new();
    {
        let mut src = File::open(old_path)?;
        let mut head = [0u8; DMSH_VK_HEADER_SIZE];
        src.read_exact(&mut head)?;
        let stamped = restamped_header(&head, version, abi);
        let dst_file = File::create(&tmp)?;
        let mut dst = BufWriter::with_capacity(256 * 1024, dst_file);
        hasher.update(stamped);
        dst.write_all(&stamped)?;
        let mut buf = vec![0u8; IO_CHUNK];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            dst.write_all(&buf[..n])?;
        }
        dst.flush()?;
        dst.get_ref().sync_all()?;
    }
    let actual_new = hex::encode(hasher.finalize());
    if actual_new != expected_new_sha256 {
        return Err(ShaderChainError::Format(format!(
            "restamp output SHA-256 mismatch (expected {expected_new_sha256}, got {actual_new})"
        )));
    }
    fs::rename(&tmp, new_path)?;
    guard.disarm();
    Ok(())
}
