// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Content-hashed shader deduplication, compute facts, and variation/separable pair generation.
// Algorithms and semantics refactored from Peanuts Native's
// packer/shader_split.py (davdxpx, igawa6).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sha2::{Digest, Sha256};

use crate::error::SplitError;
use crate::extract::{ExtractedShader, ExtractedSpirv};
use crate::types::{
    nvn2_ctl, ps_inputs, record_problem, shader_sig, skey, u32_le, ShaderStage,
};

const SINGLE_STAGE_MARKERS: &[&str] = &[
    "#GLSLC@",
    "#VIPER",
    "#UE",
    "#MTSPK@",
    "#MGFX@",
    "#NLG",
    "#PGSO",
    "#NNDX",
    "#RAW@",
    "#TFXO@",
    "#NEEDLE@",
    "#SNOWDROP@",
    "#PHYRE@",
    "#SUMO@",
    "#NVNSH@",
    "#D3@",
    "#BIGANT@",
];

/// Configuration matching `GAME` profile rules in `packer/shader_split.py`.
#[derive(Debug, Clone, Default)]
pub struct SplitConfig {
    pub note: String,
    pub groups: Vec<(String, String)>,
    pub key_skip: (usize, usize),
    pub selected_keys: Option<BTreeSet<String>>,
}

impl SplitConfig {
    /// The split's settings from a game profile's `game.tsv`, read as `games/game.py` reads it (comment and blank lines skipped, the
    /// first row of a key, its values stripped and joined by tabs) and as `shader_split.py` takes them: `shader_groups` (`pattern=group`
    /// words, first match wins), `shader_note`, `shader_key_skip` (`<a>+<b>`, `0x` hex or decimal; `0+0` when absent).
    pub fn from_game_tsv(text: &str) -> Result<SplitConfig, String> {
        let mut first: BTreeMap<&str, String> = BTreeMap::new();
        for line in text.lines() {
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let mut cols = line.split('\t');
            let key = cols.next().unwrap_or("").trim();
            let value = cols.map(str::trim).collect::<Vec<_>>().join("\t");
            first.entry(key).or_insert(value);
        }
        let groups = first
            .get("shader_groups")
            .map(|v| v.split_whitespace().filter_map(|w| w.split_once('=')).map(|(k, g)| (k.to_string(), g.to_string())).collect())
            .unwrap_or_default();
        let int = |s: &str| -> Result<usize, String> {
            let s = s.trim();
            let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                Some(h) => usize::from_str_radix(h, 16),
                None => s.parse::<usize>(),
            };
            r.map_err(|_| format!("shader_key_skip: {s:?} is not a number"))
        };
        let skip = first.get("shader_key_skip").map(String::as_str).unwrap_or("0+0");
        let (a, b) = skip.split_once('+').ok_or_else(|| format!("shader_key_skip: {skip:?} is not <a>+<b>"))?;
        Ok(SplitConfig {
            note: first.get("shader_note").cloned().unwrap_or_default(),
            groups,
            key_skip: (int(a)?, int(b)?),
            selected_keys: None,
        })
    }

    /// Resolves source group (`group()` in `shader_split.py`).
    pub fn group(&self, source_label: &str) -> String {
        if source_label.starts_with("main") {
            return "main".to_string();
        }
        for (pat, grp) in &self.groups {
            if source_label.contains(pat.as_str()) {
                return grp.clone();
            }
        }
        "other".to_string()
    }
}

/// Deduplicated shader entry held by [`ShaderCollector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeduplicatedShader {
    pub source: String,
    pub stage: ShaderStage,
    pub ctl: Vec<u8>,
    pub code: Vec<u8>,
    pub sig: [u8; 32],
    pub record_problem: Option<String>,
    pub kept: bool,
}

/// Compute shader answer table entry (`{"local":[x,y,z],"shared":s}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputeFact {
    pub local: [u32; 3],
    pub shared: u32,
}

/// Whether a source is main's image itself, not `main/<other ExeFS file>`.
fn main_own(s: &str) -> bool {
    s == "main" || s.starts_with("main#") || s.starts_with("main@")
}

/// The hash of a control section at the length it states at +0x20.
fn ctl_sum(ctl: &[u8]) -> [u8; 32] {
    let n = u32_le(ctl, 0x20).map_or(ctl.len(), |n| n as usize);
    Sha256::digest(&ctl[..n.min(ctl.len())]).into()
}

/// Streaming content-hashed shader deduplicator matching `Shaders` + `split_tables` semantics.
///
/// Duplicate keys are verified against `shader_sig` and dropped immediately upon arrival
/// so multi-GB archives never accumulate duplicate control/code payloads in memory.
pub struct ShaderCollector {
    config: SplitConfig,
    uniq: BTreeMap<String, DeduplicatedShader>,
    seen: Vec<(String, [Option<String>; 2])>,
    bahs_vars: HashMap<String, String>,
    extra_pso_pairs: BTreeSet<(String, String)>,
    spirv: Vec<ExtractedSpirv>,
    seen_spirv: BTreeSet<String>,
    total_seen: usize,
    main_ctls: BTreeSet<[u8; 32]>,
}

impl ShaderCollector {
    pub fn new(config: SplitConfig) -> Self {
        Self {
            config,
            uniq: BTreeMap::new(),
            seen: Vec::new(),
            bahs_vars: HashMap::new(),
            extra_pso_pairs: BTreeSet::new(),
            spirv: Vec::new(),
            seen_spirv: BTreeSet::new(),
            total_seen: 0,
            main_ctls: BTreeSet::new(),
        }
    }

    /// A new main is read: `main_took` asks about this one only.
    pub(crate) fn start_main(&mut self) {
        self.main_ctls.clear();
    }

    /// Whether a shader taken from this main has this control section (`known` of `raw_shaders` in `shader_split.py`).
    pub(crate) fn main_took(&self, ctl: &[u8]) -> bool {
        self.main_ctls.contains(&ctl_sum(ctl))
    }

    pub fn config(&self) -> &SplitConfig {
        &self.config
    }

    pub fn unique_count(&self) -> usize {
        self.uniq.len()
    }

    pub fn seen_count(&self) -> usize {
        self.total_seen
    }

    pub fn unique_shaders(&self) -> &BTreeMap<String, DeduplicatedShader> {
        &self.uniq
    }

    /// Inserts one extracted shader, validating duplicate signatures and applying `selected_keys`.
    pub fn push(&mut self, item: ExtractedShader) -> Result<String, SplitError> {
        let key = skey(&item.ctl, &item.code, self.config.key_skip);
        let sig = shader_sig(&item.ctl, &item.code, self.config.key_skip);
        // Only vertex and pixel stages participate in the variation pairs below.
        if matches!(item.stage, ShaderStage::Vs | ShaderStage::Ps) {
            // Consecutive stages of a variation share one source label. A
            // repeated stage still replaces the previous key in source order.
            if self.seen.last().is_none_or(|(source, _)| *source != item.source) {
                self.seen.push((item.source.clone(), [None, None]));
            }
            self.seen.last_mut().unwrap().1[usize::from(item.stage == ShaderStage::Ps)] = Some(key.clone());
        }
        self.total_seen += 1;
        if main_own(&item.source) {
            self.main_ctls.insert(ctl_sum(&item.ctl));
        }

        if let Some(old) = self.uniq.get(&key) {
            if old.sig != sig {
                return Err(SplitError::KeyConflict {
                    key,
                    source_label: item.source,
                });
            }
            // Prefer non-DLC copy over `/aoc/` copy (`split_tables` in `shader_split.py`); among main's own copies the last one names
            // the shader (`last_entries`: main's results are a dict of the last copy of each key).
            if (old.source.starts_with("/aoc/") && !item.source.starts_with("/aoc/"))
                || (main_own(&old.source) && main_own(&item.source))
            {
                let kept = old.kept;
                let entry = Self::make_entry(item, sig, kept);
                self.uniq.insert(key.clone(), entry);
            }
            return Ok(key);
        }

        let kept = match &self.config.selected_keys {
            Some(sel) => {
                sel.contains(&key) || matches!(item.stage, ShaderStage::Ts | ShaderStage::Ms)
            }
            None => true,
        };
        let entry = Self::make_entry(item, sig, kept);
        self.uniq.insert(key.clone(), entry);
        Ok(key)
    }

    fn make_entry(item: ExtractedShader, sig: [u8; 32], kept: bool) -> DeduplicatedShader {
        let problem = record_problem(&item.ctl, &item.code).map(str::to_string);
        if !kept {
            let ctl_prefix = if item.stage == ShaderStage::Cs {
                0x760
            } else {
                0x80
            };
            let code_prefix = 0x80usize;
            DeduplicatedShader {
                source: item.source,
                stage: item.stage,
                ctl: item.ctl[..ctl_prefix.min(item.ctl.len())].to_vec(),
                code: item.code[..code_prefix.min(item.code.len())].to_vec(),
                sig,
                record_problem: problem,
                kept: false,
            }
        } else {
            DeduplicatedShader {
                source: item.source,
                stage: item.stage,
                ctl: item.ctl,
                code: item.code,
                sig,
                record_problem: problem,
                kept: true,
            }
        }
    }

    /// Merge an independent RomFS file in source order. Workers already computed the
    /// keys and signatures. Keep the first copy unless the base replaces a DLC copy.
    pub(crate) fn merge_romfs(&mut self, part: Self) -> Result<(), SplitError> {
        use std::collections::btree_map::Entry;
        debug_assert!(part.main_ctls.is_empty());
        for (key, value) in part.uniq {
            match self.uniq.entry(key) {
                Entry::Vacant(empty) => { empty.insert(value); }
                Entry::Occupied(mut filled) => {
                    let old = filled.get();
                    if old.sig != value.sig {
                        return Err(SplitError::KeyConflict {
                            key: filled.key().clone(),
                            source_label: value.source,
                        });
                    }
                    if old.source.starts_with("/aoc/") && !value.source.starts_with("/aoc/") {
                        filled.insert(value);
                    }
                }
            }
        }
        self.total_seen += part.total_seen;
        self.seen.extend(part.seen);
        self.bahs_vars.extend(part.bahs_vars);
        self.extra_pso_pairs.extend(part.extra_pso_pairs);
        for module in part.spirv {
            self.push_spirv(module);
        }
        Ok(())
    }

    pub fn extend<I: IntoIterator<Item = ExtractedShader>>(
        &mut self,
        items: I,
    ) -> Result<(), SplitError> {
        for item in items {
            self.push(item)?;
        }
        Ok(())
    }

    pub fn extend_bahs(
        &mut self,
        items: Vec<ExtractedShader>,
        vars: HashMap<String, String>,
    ) -> Result<(), SplitError> {
        self.bahs_vars.extend(vars);
        self.extend(items)
    }

    pub fn add_pso_pair(&mut self, vs_key: String, ps_key: String) {
        self.extra_pso_pairs.insert((vs_key, ps_key));
    }

    pub fn push_spirv(&mut self, item: ExtractedSpirv) {
        if self.seen_spirv.insert(item.sha16.clone()) {
            self.spirv.push(item);
        }
    }

    pub fn spirv_modules(&self) -> &[ExtractedSpirv] {
        &self.spirv
    }

    /// Finalizes deduplication into sorted rows, compute facts, variation pairs, and PSO pairs.
    pub fn finalize(self) -> Result<SplitOutput, SplitError> {
        // 1. Validate record problems and sort keys by (group(source), source, key).
        let mut order: Vec<String> = self.uniq.keys().cloned().collect();
        for key in &order {
            if let Some(prob) = &self.uniq[key].record_problem {
                return Err(SplitError::RecordProblem {
                    key: key.clone(),
                    problem: prob.clone(),
                });
            }
        }
        order.sort_by(|a, b| {
            let ea = &self.uniq[a];
            let eb = &self.uniq[b];
            let ga = self.config.group(&ea.source);
            let gb = self.config.group(&eb.source);
            (ga, &ea.source, a).cmp(&(gb, &eb.source, b))
        });

        let mut recs: HashMap<String, usize> = HashMap::new();
        let mut rows = Vec::with_capacity(order.len());
        let mut facts = BTreeMap::new();

        for key in &order {
            let e = &self.uniq[key];
            let grp = self.config.group(&e.source);
            let pkg_name = format!("{}_{grp}.bin", e.stage.short());
            let idx = *recs.get(&pkg_name).unwrap_or(&0);
            recs.insert(pkg_name.clone(), idx + 1);
            rows.push(ShaderMapRow {
                package: pkg_name,
                index: idx,
                stage: e.stage,
                key: key.clone(),
                source: e.source.clone(),
            });

            if e.stage == ShaderStage::Cs {
                let (tg_off, sh_off) = if nvn2_ctl(&e.ctl) {
                    (0x58usize, 0x64usize)
                } else {
                    (0x748usize, 0x754usize)
                };
                let x = u32_le(&e.ctl, tg_off).unwrap_or(0);
                let y = u32_le(&e.ctl, tg_off + 4).unwrap_or(0);
                let z = u32_le(&e.ctl, tg_off + 8).unwrap_or(0);
                let sh = u32_le(&e.ctl, sh_off).unwrap_or(0);
                if x.saturating_mul(y).saturating_mul(z) == 0 {
                    return Err(SplitError::ZeroThreadGroup {
                        key: key.clone(),
                        offset: tg_off,
                        source_label: e.source.clone(),
                    });
                }
                facts.insert(
                    key.clone(),
                    ComputeFact {
                        local: [x, y, z],
                        shared: sh.div_ceil(16) * 16,
                    },
                );
            }
        }

        // 2. Variation pairs (var_pairs + separable_pairs).
        // Resolve BAHS labels only after all files have been merged. Stable
        // sorting keeps the last VS and PS even for nonconsecutive copies,
        // without building a second tree containing every variation.
        let mut groups = self.seen;
        groups.retain_mut(|(source, _)| {
            if source.contains("#var") {
                true
            } else if let Some(group) = self.bahs_vars.get(source) {
                source.clone_from(group);
                true
            } else {
                false
            }
        });
        drop(self.bahs_vars);
        groups.sort_by(|a, b| a.0.cmp(&b.0));
        let mut pairs = BTreeSet::new();
        let mut pso_pairs = self.extra_pso_pairs;
        for group in groups.chunk_by_mut(|a, b| a.0 == b.0) {
            let mut stages = [None, None];
            for (_, keys) in group.iter_mut() {
                for (stage, key) in stages.iter_mut().zip(keys) {
                    if key.is_some() {
                        *stage = key.take();
                    }
                }
            }
            if let [Some(vs), Some(ps)] = stages {
                if group[0].0.contains("#BAHS#prog") {
                    pso_pairs.insert((vs, ps));
                } else {
                    pairs.insert((vs, ps));
                }
            }
        }
        drop(groups);
        // Remove pairs already in `pairs` from `pso_pairs` (`prog - pairs` in `shader_split.py`).
        for pair in &pairs {
            pso_pairs.remove(pair);
        }

        // Separable single-stage vertex shaders paired with pixel_input_cover.
        let single_vs: Vec<&String> = self
            .uniq
            .iter()
            .filter(|(_, e)| {
                e.stage == ShaderStage::Vs
                    && !e.source.contains("#var")
                    && SINGLE_STAGE_MARKERS.iter().any(|m| e.source.contains(m))
            })
            .map(|(k, _)| k)
            .collect();

        if !single_vs.is_empty() {
            let cover = pixel_input_cover(&self.uniq);
            for vs in single_vs {
                for ps in &cover {
                    pairs.insert((vs.clone(), ps.clone()));
                }
            }
        }

        Ok(SplitOutput {
            note: self.config.note,
            shaders: self.uniq,
            order,
            rows,
            facts,
            pairs,
            pso_pairs,
            spirv: self.spirv,
        })
    }
}

/// Deterministic greedy cover of generic pixel shader inputs (`pixel_input_cover`).
pub fn pixel_input_cover(uniq: &BTreeMap<String, DeduplicatedShader>) -> Vec<String> {
    let mut ins: BTreeMap<String, u32> = BTreeMap::new();
    let mut left = 0u32;
    for (k, e) in uniq {
        if e.stage == ShaderStage::Ps {
            let mask = ps_inputs(&e.code);
            left |= mask;
            ins.insert(k.clone(), mask);
        }
    }
    let mut cover = Vec::new();
    while left != 0 {
        let Some((best_k, best_mask)) = ins
            .iter()
            .min_by(|(ka, ma), (kb, mb)| {
                let ca = (*ma & left).count_ones();
                let cb = (*mb & left).count_ones();
                cb.cmp(&ca).then_with(|| ka.cmp(kb))
            })
            .map(|(k, &m)| (k.clone(), m))
        else {
            break;
        };
        if (best_mask & left) == 0 {
            break;
        }
        cover.push(best_k);
        left &= !best_mask;
    }
    cover
}

/// One row of `shader_map.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderMapRow {
    pub package: String,
    pub index: usize,
    pub stage: ShaderStage,
    pub key: String,
    pub source: String,
}

/// Complete finalized split output ready for streaming package + TSV emission.
#[derive(Debug, Clone)]
pub struct SplitOutput {
    pub note: String,
    pub shaders: BTreeMap<String, DeduplicatedShader>,
    pub order: Vec<String>,
    pub rows: Vec<ShaderMapRow>,
    pub facts: BTreeMap<String, ComputeFact>,
    pub pairs: BTreeSet<(String, String)>,
    pub pso_pairs: BTreeSet<(String, String)>,
    pub spirv: Vec<ExtractedSpirv>,
}
