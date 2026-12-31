// SPDX-License-Identifier: GPL-3.0-only
//
// PhyreEngine effects (`RYHP`) with NVN programs: loose files, and the files of a `kit!` archive
// (packer/formats/ssr_kit.py, shader_split.py phyre_shaders and phyre_compute). Nothing here is one game's: an archive is
// known by its magic and its parts, an effect by the class its header names.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek};

use archives::phyre_kit::{KIT_MAGIC, KitEntry, parse_kit_index, read_kit_entry};

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::types::{CTL_MAGIC, GFX_MAGIC, ShaderStage, check_shader, sph_stage, u32_le};

use super::{ExtractedShader, NEST_DEPTH_LIMIT, bad, find_all};

/// Magic of a PhyreEngine file.
pub const PHYRE_MAGIC: [u8; 4] = *b"RYHP";
/// A PhyreEngine file with NVN programs names this class in its header; models and textures do not.
const EFFECT_CLASS: &[u8] = b"PVertexShaderProgramBindingNVN";

/// Whether `d` is a PhyreEngine file, or a loose program of one (its two lengths, then the code).
pub fn is_phyre(d: &[u8]) -> bool {
    d.starts_with(&PHYRE_MAGIC) || d.get(8..12) == Some(&GFX_MAGIC)
}

/// The programs of an effect. The code lies right before its control section, unaligned. Graphics programs come first, then
/// compute programs, whose code has no header: their control section names the stage at +0x714 (0 vertex, 1 pixel, 5 compute).
pub fn extract_phyre(d: &[u8], label: &str) -> Vec<ExtractedShader> {
    let mut out = Vec::new();
    let mut compute = Vec::new();
    let mut end = 0;
    for c in find_all(d, &CTL_MAGIC) {
        let word = |o: usize| u32_le(d, c + o).map(|v| v as usize);
        let (Some(cn), Some(kn)) = (word(0x20), word(0x704)) else {
            continue;
        };
        let (Some(ctl), Some(k)) = (
            c.checked_add(cn).and_then(|e| d.get(c..e)),
            c.checked_sub(kn),
        ) else {
            continue;
        };
        if cn < 0x760 || kn == 0 || k < end {
            continue;
        }
        let code = &d[k..c];
        let mut take = |stage| {
            check_shader(stage, ctl, code).is_none().then(|| {
                end = c + cn;
                ExtractedShader {
                    source: format!("{label}#PHYRE@{k:#x}"),
                    stage,
                    ctl: ctl.to_vec(),
                    code: code.to_vec(),
                }
            })
        };
        if kn >= 0x80 && code.starts_with(&GFX_MAGIC) {
            out.extend(sph_stage(code).and_then(take));
        } else if word(0x714) == Some(5)
            && (0..3).all(|i| word(0x748 + 4 * i).is_some_and(|v| v != 0))
        {
            compute.extend(take(ShaderStage::Cs));
        }
    }
    out.append(&mut compute);
    out
}

/// The `kit!` archives among a RomFS's files: which file is an index, and which are its parts.
#[derive(Default)]
pub struct KitArchives {
    parts: HashMap<usize, BTreeMap<u32, usize>>,
    members: HashSet<usize>,
}

impl KitArchives {
    /// Looks through `paths` for `<name>` with a `<name>.0` beside it. Only the heads of those files are read: `head` gives
    /// the first four bytes of the file at an index.
    pub fn find<'a, E>(
        paths: impl Iterator<Item = &'a str> + Clone,
        mut head: impl FnMut(usize) -> Result<Option<[u8; 4]>, E>,
    ) -> Result<Self, E> {
        let mut numbered: HashMap<&str, BTreeMap<u32, usize>> = HashMap::new();
        for (i, path) in paths.clone().enumerate() {
            if let Some((stem, n)) = path.rsplit_once('.') {
                let plain =
                    n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0'));
                if let (true, Ok(n)) = (plain, n.parse()) {
                    numbered.entry(stem).or_default().insert(n, i);
                }
            }
        }
        let mut found = Self::default();
        if numbered.is_empty() {
            return Ok(found);
        }
        for (i, path) in paths.enumerate() {
            let Some(parts) = numbered.get(path).filter(|p| p.contains_key(&0)) else {
                continue;
            };
            if head(i)? == Some(KIT_MAGIC) {
                found.members.extend(parts.values());
                found.parts.insert(i, parts.clone());
            }
        }
        Ok(found)
    }

    /// Whether the file is a part, which is read through its index only.
    pub fn is_part(&self, file: usize) -> bool {
        self.members.contains(&file)
    }

    /// The parts of the index `file`, by number, or `None` when it is no index.
    pub fn parts(&self, file: usize) -> Option<&BTreeMap<u32, usize>> {
        self.parts.get(&file)
    }
}

/// The files of one archive, to be read part by part.
pub struct KitScan {
    label: String,
    files: Vec<KitEntry>,
    part_bytes: u64,
    decoded_bytes: u64,
}

impl KitScan {
    pub fn new(index: &[u8], label: &str) -> Result<Self, SplitError> {
        Ok(Self {
            label: label.to_string(),
            files: parse_kit_index(index)?,
            part_bytes: 0,
            decoded_bytes: 0,
        })
    }

    /// The parts that hold files, in order, each with its file in the RomFS (`beside`: [`KitArchives::parts`]).
    pub fn parts(&self, beside: &BTreeMap<u32, usize>) -> Result<Vec<(u32, usize)>, SplitError> {
        self.files
            .chunk_by(|a, b| a.part == b.part)
            .map(|c| c[0].part)
            .map(|p| match beside.get(&p) {
                Some(i) => Ok((p, *i)),
                None => Err(bad(
                    self.label.as_str(),
                    format!("part {p} of the kit! archive is missing"),
                )),
            })
            .collect()
    }

    /// Reads the effects of one part. Every other file costs its first 64 KB only.
    pub fn scan_part<R: Read + Seek + ?Sized>(
        &mut self,
        part: u32,
        reader: &mut R,
        len: u64,
        out: &mut ShaderCollector,
        max_blob_bytes: usize,
    ) -> Result<(), SplitError> {
        // Bound repeated reads per part. As in the ZIP scanner, allow at least one
        // full-size effect, but share that allowance across the entire archive.
        let mut stored = len.saturating_mul(NEST_DEPTH_LIMIT as u64);
        self.part_bytes = self.part_bytes.saturating_add(len);
        let limit = self
            .part_bytes
            .saturating_mul(NEST_DEPTH_LIMIT as u64)
            .max(max_blob_bytes as u64);
        for e in self.files.iter().filter(|e| e.part == part) {
            let over = || {
                bad(
                    &self.label,
                    format!("kit! part {part} exceeds its scan budget"),
                )
            };
            stored = stored.checked_sub(e.stored).ok_or_else(over)?;
            let mut prefix = 0;
            let effect = |d: &[u8]| {
                prefix = d.len();
                d.starts_with(&PHYRE_MAGIC) && memchr::memmem::find(d, EFFECT_CLASS).is_some()
            };
            let remaining = limit.saturating_sub(self.decoded_bytes);
            let data = read_kit_entry(
                reader,
                len,
                e,
                remaining.min(max_blob_bytes as u64) as usize,
                effect,
            )?;
            let cost = data.as_ref().map_or(prefix, Vec::len) as u64;
            if cost > remaining {
                return Err(over());
            }
            self.decoded_bytes += cost;
            if let Some(d) = data {
                out.extend(extract_phyre(
                    &d,
                    &format!("{}#KIT@{:08x}", self.label, e.name),
                ))?;
            }
        }
        Ok(())
    }
}
