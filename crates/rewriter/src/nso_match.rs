// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Function-matched cuts (`packer/nso_match.py`): a rule names a complete unwind function by its size and fingerprints (the SHA-256 of
//! its words with only relocation addresses normalized, and of its direct callees' bodies or imported names), and gives cuts relative to
//! its start. A rule applies only when exactly one function matches; a patch of several implementations only when exactly one of them does.
//! The fingerprint is computed exactly as the Python computes it (same normalization, same JSON), so the same rules match the same functions.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use crate::jumptab::with_dis;
use crate::patches::AppliedCut;

/// One function of a rule: its size, the fingerprints of its reviewed builds, and its cuts (offset in the function, original hex, new hex, reason).
#[derive(Debug, Clone)]
pub struct MatchFn {
    pub size: usize,
    pub fingerprints: Vec<String>,
    pub cuts: Vec<(usize, String, String, String)>,
}

/// A rule: one function, or several that must all match (applied whole or not at all).
#[derive(Debug, Clone)]
pub struct MatchRule {
    pub name: String,
    pub functions: Vec<MatchFn>,
    pub multi: bool,
}

/// `{module name: [rule, ...]}` as `packer/match_rules_json.py` writes it from a MATCH_CUTS table.
pub fn parse_rules_json(text: &str) -> Result<BTreeMap<String, Vec<MatchRule>>, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("match rules: {e}"))?;
    let obj = v.as_object().ok_or("match rules: not an object")?;
    let mut out = BTreeMap::new();
    for (module, rules) in obj {
        let mut list = Vec::new();
        for r in rules.as_array().ok_or("match rules: a module's rules are not a list")? {
            let name = r["name"].as_str().ok_or("match rule without a name")?.to_string();
            let one = |f: &serde_json::Value| -> Result<MatchFn, String> {
                let size = f["size"].as_u64().ok_or("rule size")? as usize;
                let fingerprints = f["fingerprints"].as_array().ok_or("rule fingerprints")?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                let mut cuts = Vec::new();
                for c in f["cuts"].as_array().ok_or("rule cuts")? {
                    let c = c.as_array().ok_or("rule cut")?;
                    cuts.push((
                        c[0].as_u64().ok_or("cut offset")? as usize,
                        c[1].as_str().ok_or("cut old")?.to_string(),
                        c[2].as_str().ok_or("cut new")?.to_string(),
                        c[3].as_str().ok_or("cut reason")?.to_string(),
                    ));
                }
                Ok(MatchFn { size, fingerprints, cuts })
            };
            let (functions, multi) = match r.get("functions") {
                Some(fs) => (fs.as_array().ok_or("rule functions")?.iter().map(one).collect::<Result<Vec<_>, _>>()?, true),
                None => (vec![one(r)?], false),
            };
            list.push(MatchRule { name, functions, multi });
        }
        out.insert(module.clone(), list);
    }
    Ok(out)
}

fn signed(n: i64, bits: u32) -> i64 {
    if n & (1 << (bits - 1)) != 0 { n - (1 << bits) } else { n }
}

/// `_relative(w)`: (immediate-bit mask, signed byte displacement) of a direct branch.
fn relative(w: u32) -> Option<(u32, i64)> {
    if w & 0x7c000000 == 0x14000000 {
        return Some((0x03ffffff, signed((w & 0x3ffffff) as i64, 26) * 4));
    }
    if w & 0xff000010 == 0x54000000 || w & 0x7e000000 == 0x34000000 {
        return Some((0x00ffffe0, signed(((w >> 5) & 0x7ffff) as i64, 19) * 4));
    }
    if w & 0x7e000000 == 0x36000000 {
        return Some((0x0007ffe0, signed(((w >> 5) & 0x3fff) as i64, 14) * 4));
    }
    None
}

fn u32_at(img: &[u8], at: usize) -> Option<u32> {
    img.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

#[derive(Debug, Clone)]
enum Callee {
    Import(String),
    Svc(u32),
    Function(usize, String),
}

/// A function body's digest and the branches that leave it, or why not.
type Body = Result<(String, Vec<(usize, i64)>), String>;

/// `nso_match.Image`
struct Image<'a> {
    image: &'a [u8],
    text_end: usize,
    functions: BTreeMap<usize, usize>,
    /// insertion order of `functions` (the FDE order), as the Python dict iterates it
    order: Vec<usize>,
    bodies: BTreeMap<usize, Body>,
    fingerprints: BTreeMap<usize, Result<String, String>>,
    imports: Option<BTreeMap<u64, String>>,
}

impl<'a> Image<'a> {
    fn new(image: &'a [u8], text_end: usize) -> Result<Self, String> {
        let mut functions = BTreeMap::new();
        let mut order = Vec::new();
        for (start, end) in crate::eh_frame::fde_ranges(image) {
            if !(start < end && end <= text_end.min(image.len())) || start % 4 != 0 || end % 4 != 0 {
                continue;
            }
            if let Some(&e) = functions.get(&start) {
                if e != end {
                    return Err(format!("conflicting function boundaries at {start:#x}"));
                }
                continue;
            }
            functions.insert(start, end);
            order.push(start);
        }
        Ok(Image { image, text_end, functions, order, bodies: BTreeMap::new(), fingerprints: BTreeMap::new(), imports: None })
    }

    /// `_body(start)`: (digest of the normalized words, [(offset in the function, target)] of the branches that leave it)
    fn body(&mut self, start: usize) -> Body {
        if let Some(b) = self.bodies.get(&start) {
            return b.clone();
        }
        let r = self.body_uncached(start);
        self.bodies.insert(start, r.clone());
        r
    }

    fn body_uncached(&self, start: usize) -> Body {
        let end = self.functions[&start];
        let n = (end - start) / 4;
        let words: Vec<u32> = (0..n).map(|i| u32_at(self.image, start + 4 * i).unwrap()).collect();
        let ins: Vec<_> = with_dis(|d| (0..n).map(|i| d.one(words[i], start + 4 * i)).collect::<Vec<_>>());
        // md.disasm stops at the first word Capstone cannot decode: the function must decode whole
        if let Some(k) = ins.iter().position(|x| x.is_none()) {
            let _ = k;
            return Err(format!("undecodable function at {start:#x}"));
        }
        let ins: Vec<_> = ins.into_iter().map(|x| x.unwrap()).collect();
        let mut normalized = words.clone();
        let mut branches = Vec::new();
        let (s, e) = (start as i64, end as i64);
        for i in 0..n {
            let w = words[i];
            let addr = (start + 4 * i) as i64;
            if let Some((mask, delta)) = relative(w) {
                let target = addr + delta;
                if !(s <= target && target < e) {
                    normalized[i] &= !mask;
                    branches.push((i * 4, target));
                }
            } else if w & 0x1f000000 == 0x10000000 {
                let delta = signed((((w >> 29) & 3) | (((w >> 5) & 0x7ffff) << 2)) as i64, 21);
                if w & 0x80000000 != 0 || !(s <= addr + delta && addr + delta < e) {
                    normalized[i] &= 0x9f00001f;
                }
            } else if w & 0x3b000000 == 0x18000000 {
                let target = addr + signed(((w >> 5) & 0x7ffff) as i64, 19) * 4;
                if !(s <= target && target < e) {
                    normalized[i] &= 0xff00001f;
                }
            }
            if w & 0x9f000000 != 0x90000000 {
                continue;
            }
            let rd = w & 31;
            let names = [format!("x{rd}"), format!("w{rd}"), match rd { 29 => "fp".into(), 30 => "lr".into(), _ => String::new() }];
            for j in i + 1..(i + 9).min(n) {
                let u = words[j];
                if (u & 0xffc00000 == 0x91000000 || u & 0x3b000000 == 0x39000000) && (u >> 5) & 31 == rd {
                    normalized[j] &= !0x3ffc00;
                    break;
                }
                if relative(u).is_some() || matches!(ins[j].mnemonic.as_str(), "br" | "blr" | "ret") {
                    break;
                }
                if ins[j].writes.iter().any(|w| names.iter().any(|x| Some(x.as_str()) == w.as_deref())) {
                    break;
                }
            }
        }
        let mut h = Sha256::new();
        for w in &normalized {
            h.update(w.to_le_bytes());
        }
        Ok((hex::encode(h.finalize()), branches))
    }

    /// `_import_slots()`: GOT slot → symbol name from DT_JMPREL; unknown formats cannot match.
    fn import_slots(&mut self) -> &BTreeMap<u64, String> {
        if self.imports.is_none() {
            self.imports = Some(self.read_imports().unwrap_or_default());
        }
        self.imports.as_ref().unwrap()
    }

    fn read_imports(&self) -> Option<BTreeMap<u64, String>> {
        let img = self.image;
        let i64_at = |p: usize| img.get(p..p + 8).map(|b| i64::from_le_bytes(b.try_into().unwrap()));
        let u64_at = |p: usize| img.get(p..p + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        let m = u32_at(img, 4)? as usize;
        let dyn_ = (m as i64 + u32_at(img, m + 4)? as i32 as i64) as usize;
        let mut tags: BTreeMap<i64, u64> = BTreeMap::new();
        let mut pos = dyn_;
        let lim = (img.len().saturating_sub(15)).min(dyn_ + 4096 * 16);
        while pos < lim {
            let tag = i64_at(pos)?;
            let value = u64_at(pos + 8)?;
            if tag == 0 {
                break;
            }
            tags.insert(tag, value);
            pos += 16;
        }
        let mut out = BTreeMap::new();
        if tags.get(&20) != Some(&7) {
            return Some(out);
        }
        let (jmprel, pltrelsz, symtab, strtab) = (*tags.get(&23)?, *tags.get(&2)?, *tags.get(&6)?, *tags.get(&5)?);
        let mut p = jmprel;
        while p < jmprel + pltrelsz {
            let slot = u64_at(p as usize)?;
            let info = u64_at(p as usize + 8)?;
            i64_at(p as usize + 16)?;
            p += 24;
            if info & 0xffffffff != 1026 {
                continue;
            }
            let name = u32_at(img, (symtab + (info >> 32) * 24) as usize)? as u64 + strtab;
            let name = name as usize;
            let end = img.get(name..)?.iter().position(|&b| b == 0)? + name;
            out.insert(slot, String::from_utf8(img[name..end].to_vec()).ok()?);
        }
        Some(out)
    }

    /// `_callee(target)`
    fn callee(&mut self, target: i64) -> Result<Callee, String> {
        let lim = self.text_end.min(self.image.len()) as i64 - 16;
        if 0 <= target && target <= lim {
            let t = target as usize;
            let (a, b, c, d) = (u32_at(self.image, t).unwrap(), u32_at(self.image, t + 4).unwrap(), u32_at(self.image, t + 8).unwrap(), u32_at(self.image, t + 12).unwrap());
            if a & 0x9f00001f == 0x90000010 && b & 0xffc003ff == 0xf9400211 && c & 0xffc003ff == 0x91000210 && d == 0xd61f0220 {
                let page = (target & !0xfff) + (signed((((a >> 29) & 3) | (((a >> 5) & 0x7ffff) << 2)) as i64, 21) << 12);
                let lo = (((b >> 10) & 0xfff) * 8) as i64;
                if ((c >> 10) & 0xfff) as i64 == lo {
                    if let Some(name) = self.import_slots().get(&((page + lo) as u64)) {
                        return Ok(Callee::Import(name.clone()));
                    }
                }
            }
            if a & 0xffe0001f == 0xd4000001 && b == 0xd65f03c0 && !self.functions.contains_key(&t) {
                return Ok(Callee::Svc((a >> 5) & 0xffff));
            }
        }
        if target < 0 || !self.functions.contains_key(&(target as usize)) {
            return Err(format!("callee has no verified boundary or import at {target:#x}"));
        }
        let t = target as usize;
        let size = self.functions[&t] - t;
        Ok(Callee::Function(size, self.body(t)?.0))
    }

    /// `fingerprint(start)`: SHA-256 of `json.dumps([body, refs], separators=(',', ':'))`
    fn fingerprint(&mut self, start: usize) -> Result<String, String> {
        if let Some(f) = self.fingerprints.get(&start) {
            return f.clone();
        }
        let r = (|| {
            let (body, branches) = self.body(start)?;
            let mut js = String::new();
            write!(js, "[{},[", json_str(&body)).unwrap();
            for (k, (off, target)) in branches.iter().enumerate() {
                if k > 0 {
                    js.push(',');
                }
                let c = match self.callee(*target)? {
                    Callee::Import(n) => format!("[\"import\",{}]", json_str(&n)),
                    Callee::Svc(n) => format!("[\"svc\",{n}]"),
                    Callee::Function(size, d) => format!("[\"function\",{size},{}]", json_str(&d)),
                };
                write!(js, "[{off},{c}]").unwrap();
            }
            js.push_str("]]");
            Ok(hex::encode(Sha256::digest(js.as_bytes())))
        })();
        self.fingerprints.insert(start, r.clone());
        r
    }

    /// `match(rule)` of one function
    fn match_fn(&mut self, f: &MatchFn, name: &str) -> Result<Vec<AppliedCut>, String> {
        let mut matches = Vec::new();
        for start in self.order.clone() {
            let end = self.functions[&start];
            if end - start != f.size {
                continue;
            }
            let Ok(d) = self.fingerprint(start) else { continue };
            if f.fingerprints.contains(&d) {
                matches.push(start);
            }
        }
        if matches.len() != 1 {
            return Err(format!("{} matching functions (need exactly one)", matches.len()));
        }
        let start = matches[0];
        let _ = name;
        let mut cuts = Vec::new();
        for (delta, old, new, reason) in &f.cuts {
            let off = start + delta;
            let ob = hex::decode(old).map_err(|e| e.to_string())?;
            if self.image.get(off..off + ob.len()) != Some(&ob[..]) {
                return Err(format!("original bytes differ at {off:#x}"));
            }
            cuts.push(AppliedCut { offset: off, orig_hex: old.clone(), new_hex: new.clone(), reason: format!("{reason} [function match]") });
        }
        Ok(cuts)
    }

    /// `match_patch(rule)`
    fn match_patch(&mut self, rule: &MatchRule) -> Result<Vec<AppliedCut>, String> {
        if !rule.multi {
            return self.match_fn(&rule.functions[0], &rule.name);
        }
        let n = rule.functions.len();
        let (mut cuts, mut starts, mut misses) = (Vec::new(), std::collections::BTreeSet::new(), Vec::new());
        for (i, f) in rule.functions.iter().enumerate() {
            let i = i + 1;
            match self.match_fn(f, &rule.name) {
                Err(e) => misses.push(format!("function {i} of {n} ({} bytes): {e}", f.size)),
                Ok(got) => {
                    let start = got[0].offset - f.cuts[0].0;
                    if !starts.insert(start) {
                        misses.push(format!("function {i} of {n} matched a function another one did"));
                    }
                    cuts.extend(got);
                }
            }
        }
        if !misses.is_empty() {
            let mut s = misses.join("; ");
            if misses.len() < n {
                write!(s, "; the other {} matched", n - misses.len()).unwrap();
            }
            return Err(s);
        }
        Ok(cuts)
    }
}

/// The fingerprint of every complete unwind function of a module, None where nso_match.py raises MatchError (a parity check against the Python).
pub fn fingerprints(image: &[u8], text_end: usize) -> Result<BTreeMap<usize, Option<String>>, String> {
    let mut m = Image::new(image, text_end)?;
    let mut out = BTreeMap::new();
    for s in m.order.clone() {
        out.insert(s, m.fingerprint(s).ok());
    }
    Ok(out)
}

/// `json.dumps(s)` (ensure_ascii): the string with its quotes.
fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    write!(o, "\\u{:04x}", u).unwrap();
                }
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// One patch's outcome for `<name>.match.tsv`: (patch name, cut offsets or None, implementation or why not).
pub type Outcome = (String, Option<Vec<usize>>, String);

/// The line `resolve` prints for an outcome; `red`: a patch that does not apply is a `[RED]` line.
pub fn outcome_line((name, offsets, why): &Outcome, red: bool) -> String {
    let quote = if name.contains('\'') && !name.contains('"') { '"' } else { '\'' };
    match offsets {
        Some(at) => {
            let at: Vec<String> = at.iter().map(|o| format!("{o:#x}")).collect();
            let one = if why.ends_with(" of 1") { String::new() } else { format!(" ({why})") };
            format!("function patch {quote}{name}{quote}: matched at {}{one}", at.join(", "))
        }
        None => format!("{}function patch {quote}{name}{quote} skipped: {why}", if red { "[RED] " } else { "" }),
    }
}

/// `resolve(image, text_end, rules, outcomes=...)`: the verified cuts (the image unchanged), each patch's outcome appended.
pub fn resolve(image: &[u8], text_end: usize, rules: &[MatchRule], outcomes: &mut Vec<Outcome>) -> Result<Vec<AppliedCut>, String> {
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let mut groups: Vec<(String, Vec<&MatchRule>)> = Vec::new();
    for r in rules {
        match groups.iter_mut().find(|(n, _)| *n == r.name) {
            Some((_, v)) => v.push(r),
            None => groups.push((r.name.clone(), vec![r])),
        }
    }
    let mut module = match Image::new(image, text_end) {
        Ok(m) => m,
        Err(e) => {
            for (name, _) in &groups {
                outcomes.push((name.clone(), None, e.clone()));
            }
            return Ok(Vec::new());
        }
    };
    let mut cuts: Vec<AppliedCut> = Vec::new();
    for (name, alternatives) in &groups {
        let (mut found, mut misses) = (Vec::new(), Vec::new());
        for (i, rule) in alternatives.iter().enumerate() {
            match module.match_patch(rule) {
                Ok(got) => found.push((i + 1, got)),
                Err(e) => misses.push(e),
            }
        }
        if found.len() != 1 {
            let why = if found.is_empty() { misses.join("; ") } else { format!("{} implementations match (need exactly one)", found.len()) };
            outcomes.push((name.clone(), None, why));
            continue;
        }
        let (i, got) = found.pop().unwrap();
        outcomes.push((name.clone(), Some(got.iter().map(|c| c.offset).collect()), format!("implementation {i} of {}", alternatives.len())));
        cuts.extend(got);
    }
    let mut occupied = std::collections::BTreeSet::new();
    for c in &cuts {
        let len = c.orig_hex.len() / 2;
        for b in c.offset..c.offset + len {
            if !occupied.insert(b) {
                return Err("function patches overlap".into());
            }
        }
    }
    Ok(cuts)
}

/// Built-in SDK-wide `MATCH_CUTS` rules matching `packer/sdk_patches.py`.
pub fn builtin_sdk_match_rules() -> BTreeMap<String, Vec<MatchRule>> {
    const NODE_AREA: &str = "AddressRegionManager node area 1 GB → 62 MB";
    const ALIGNMENT: &str = "AllocateAddressRegion: regions of 4 MB and more aligned to 2 MB, as SDK 20";

    let mov = |old: &str, value: u32| -> String {
        let b0 = u32::from_str_radix(&old[..2], 16).unwrap();
        let b3 = u32::from_str_radix(&old[6..8], 16).unwrap();
        let rd = b0 & 31;
        if b3 == 0x32 {
            format!("orr w{rd},wzr,#{value:#x}")
        } else {
            format!("mov w{rd},#{value:#x}")
        }
    };

    let node = |size: usize,
                fingerprints: &[&str],
                limit: usize,
                limit_old: &str,
                limit_new: &str,
                occupied: usize,
                occupied_old: &str,
                occupied_new: &str|
     -> MatchRule {
        MatchRule {
            name: NODE_AREA.to_string(),
            functions: vec![MatchFn {
                size,
                fingerprints: fingerprints.iter().map(|s| (*s).to_string()).collect(),
                cuts: vec![
                    (
                        limit,
                        limit_old.to_string(),
                        limit_new.to_string(),
                        format!(
                            "AddressRegionManager constructor: node area limit {} → {}",
                            mov(limit_old, 0x3fe0_0000),
                            mov(limit_new, 0x3e0_0000)
                        ),
                    ),
                    (
                        occupied,
                        occupied_old.to_string(),
                        occupied_new.to_string(),
                        format!(
                            "AddressRegionManager constructor: length of the node area registered as an occupied region {} → {}",
                            mov(occupied_old, 0x3fe0_0000),
                            mov(occupied_new, 0x3e0_0000)
                        ),
                    ),
                ],
            }],
            multi: false,
        }
    };

    let align = |size: usize, fingerprints: &[&str], old_32m: &str, old_1g: &str, old_4m: &str| -> MatchRule {
        MatchRule {
            name: ALIGNMENT.to_string(),
            functions: vec![MatchFn {
                size,
                fingerprints: fingerprints.iter().map(|s| (*s).to_string()).collect(),
                cuts: vec![
                    (
                        0x64,
                        old_32m.to_string(),
                        "0b04a052".to_string(),
                        format!(
                            "AllocateAddressRegion: alignment of regions from 32 MB to 1 GB {} → mov w11,#0x200000 (2 MB, as SDK 20)",
                            mov(old_32m, 0x200_0000)
                        ),
                    ),
                    (
                        0x6c,
                        old_1g.to_string(),
                        "0a04a052".to_string(),
                        format!(
                            "AllocateAddressRegion: alignment of regions of 1 GB and more {} → mov w10,#0x200000 (2 MB, as SDK 20)",
                            mov(old_1g, 0x4000_0000)
                        ),
                    ),
                    (
                        0x70,
                        old_4m.to_string(),
                        "0804a052".to_string(),
                        format!(
                            "AllocateAddressRegion: alignment of regions from 4 MB to 32 MB {} → mov w8,#0x200000 (2 MB, as SDK 20)",
                            mov(old_4m, 0x40_0000)
                        ),
                    ),
                ],
            }],
            multi: false,
        }
    };

    let sdk_rules = vec![
        node(
            276,
            &["5c81bb821d119d00ffcda6c3a4f1b827fc08c084fa53995e3a6262b5bf37cded"],
            0x10,
            "e9230b32",
            "097ca052",
            0xb0,
            "e9230b32",
            "097ca052",
        ),
        node(
            272,
            &["6fe2b1b95eced45e081611b786a8ff80b656bdcad6bd58082ee3264f5163ec44"],
            0x10,
            "e8230b32",
            "087ca052",
            0xac,
            "e9230b32",
            "097ca052",
        ),
        node(
            272,
            &[
                "3ab9bc1471da6658c861c809d8aa43b3be34fd78a65f7136cb346e442a52968b",
                "14660c33f9b064a429405d34d1ab0d1b8fd3867d5b335e2831afb59c2a399746",
            ],
            0x10,
            "08fca752",
            "087ca052",
            0xac,
            "09fca752",
            "097ca052",
        ),
        node(
            240,
            &[
                "cd7fb0efd387e5676d349376acf368b706116e089c30485f2d33970d9fb23145",
                "d16909674e7f982f2fe1c765f7cd366341c2aaa9eb56a28c52a48d3c1057a126",
                "3549234b3e27a013791bbd834b5ff7dd501a5826c4216c80961bd996eef556ea",
            ],
            0x10,
            "08fca752",
            "087ca052",
            0xa4,
            "09fca752",
            "097ca052",
        ),
        node(
            244,
            &["b02f0514e2cc25a65261ec23cefa9a1fe7b244b3db741f183deb334935541eee"],
            0x10,
            "08fca752",
            "087ca052",
            0x7c,
            "09fca752",
            "097ca052",
        ),
        node(
            276,
            &["8960fe237061c387226a3775daf750a646dd0ee12eccf3d1340248683a6a7d78"],
            0x10,
            "08fca752",
            "087ca052",
            0x7c,
            "09fca752",
            "097ca052",
        ),
        node(
            328,
            &["5f2f7a70fa5c25aeb7020f75dc785fd6ffe6c2f5c72d8fcb30e0ea9a0bb4bbc5"],
            0x18,
            "08fca752",
            "087ca052",
            0xa4,
            "09fca752",
            "097ca052",
        ),
        node(
            300,
            &["224e86858a769644c9ebfe39c77e214c7ac5f853c156118dd3136eba25ed64bf"],
            0x18,
            "08fca752",
            "087ca052",
            0xa4,
            "09fca752",
            "097ca052",
        ),
        node(
            332,
            &["6d2c1d5b09b45ecc467fb4a5d7a4c7c88015ba19798969418def4eaf83e6774d"],
            0x18,
            "08fca752",
            "087ca052",
            0xa4,
            "09fca752",
            "097ca052",
        ),
        align(
            352,
            &[
                "006abd214d94c93386735550cee4fe7708bc1f0d1812663123cfa3b9611f1533",
                "42167e4d3c710e11937e45a9e420fdd0ed9a410386c17da4d1d896b847d3b0d6",
            ],
            "eb030732",
            "ea030232",
            "e8030a32",
        ),
        align(
            360,
            &["b8c0853dcad6b42ca2d504945c9944dd913a991297499e700a97a85bcf5a77c2"],
            "0b40a052",
            "0a00a852",
            "0808a052",
        ),
        align(
            352,
            &[
                "4bec18d9a1f8c73408e95b54d971b2ae87ccb5451b185e3378c05801ad03fa39",
                "57ad718ebd4e8ebf49a3199c62e1ba2002867df5d124cfee6b4d30aeffee0b8d",
            ],
            "0b40a052",
            "0a00a852",
            "0808a052",
        ),
        align(
            388,
            &[
                "bb9debe722dc0807c947365b7acfb1aa84f82af125e981f31b1d02b44d8032c8",
                "58845d068f4e828c39e03f66fbe03487387404183b0bcc14068eb45b571d2c02",
            ],
            "0b40a052",
            "0a00a852",
            "0808a052",
        ),
    ];

    let mut out = BTreeMap::new();
    out.insert("sdk".to_string(), sdk_rules);
    out
}
