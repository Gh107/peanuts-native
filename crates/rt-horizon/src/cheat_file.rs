// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_cheats.c.
//! The cheat files: a build's `.txt` as cheat sites share it, and the meta file `scripts/cheat_anchor.py` writes beside a compiled
//! one, read into the list of cheats (`host_os/cheats/files.rs` finds and opens the files, and keeps the states and the values).
//!
//! - `[Name]` starts a cheat and `{Name}` a master; the hex digits after it are its words, eight each, with spaces anywhere between
//!   words. A header right after a whole word on the same line starts a cheat too (a sloppy site file).
//! - Prose is ignored, but a line that mixes it with words, or holds digits that are no whole words, turns its cheat off: a dropped
//!   token may have been the instruction that kept the rest from running every frame.
//! - An entry without words is a label: a credits line, or EdiZon's `[--SectionStart:Name--]` / `[--SectionEnd:Name--]`.
//! - The meta file (`<build>.meta.tsv`) has a row per entry: its section, type, note, on / off pair, the value a player may set, and
//!   what the host does itself (`never-decrease`). It never makes a word settable that is no value of an instruction.
//! - `X - on` / `X - off` are the two halves of one switch, without a meta file too.
//!
//! What a Switch does with the same file: `peanuts-docs/reference/cheats.md`, "The file".

use std::ffi::{CString, c_char};

use crate::cheat_vm::{PnCheatFault, runnable, value_word};
use crate::rows::c_bytes;

/// The most cheats of a file, as Atmosphère's own order of size.
pub const PN_CHEAT_MAX: usize = 256;
/// The most words of one cheat.
pub const PN_CHEAT_WORDS: usize = 0x2000;
/// The bytes of a name, its 0 included.
pub const PN_CHEAT_NAME: usize = 128;
/// The most words that hold one settable value (a min / max has it twice, an 8-byte value is two words).
pub const PN_CHEAT_VALUE_WORDS: usize = 8;
/// The most cheats listed that the compiler left out.
pub const PN_CHEAT_LEFT_OUT: usize = 64;

/// The fields a meta file's row is split into.
const META_FIELDS: usize = 24;

/// What a label marks.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnCheatMark {
    #[default]
    None,
    SectionStart,
    SectionEnd,
}

/// One entry of a file. Every text ends in a 0.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCheatEntry {
    pub name: [c_char; PN_CHEAT_NAME],
    /// The section it lies in, "" outside any.
    pub section: [c_char; PN_CHEAT_NAME],
    /// Why it is broken, as the menu shows it after the name.
    pub why: [c_char; 80],
    /// How the meta file's anchors were resolved, and its note.
    pub note: [c_char; 200],
    /// `u8` ... `u64`, `s8` ... `s64`, `f32`, `f64`, "" unknown.
    pub value_type: [c_char; 8],
    /// `nwords` words, until the file is closed.
    pub words: *const u32,
    pub nwords: u32,
    /// `{Name}`: always on, if it has words.
    pub master: bool,
    /// It never runs.
    pub broken: bool,
    /// No words, and nothing the host does for it.
    pub label: bool,
    pub mark: PnCheatMark,
    /// One pass, then it turns itself off.
    pub once: bool,
    /// An anchor of it was resolved weakly.
    pub weak: bool,
    /// The off half of a pair.
    pub pair_off: bool,
    /// The other half, -1 for none.
    pub pair: i32,
    /// How many entries before it have its name.
    pub dup: u32,
    /// The player may set the value in `value_words`.
    pub ask: bool,
    pub has_min: bool,
    pub has_max: bool,
    pub min: f64,
    pub max: f64,
    pub value_words: [u32; PN_CHEAT_VALUE_WORDS],
    pub nvalue_words: u32,
    /// The host keeps the highest value of region `never_region` (0 main, 1 heap) + `never_off`.
    pub never_decrease: bool,
    pub never_region: u8,
    pub never_off: u64,
}

/// What a file holds beside its entries.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCheatFileInfo {
    pub entries: u32,
    /// The lines of prose, and the first of them.
    pub prose: u32,
    pub prose_line: u32,
    /// The headers split off a line of words.
    pub glued: u32,
    /// The cheats the compiler left out.
    pub left_out: u32,
    /// The display version the meta file has for the build, "" for none.
    pub version: [c_char; 24],
}

/// A cheat the compiler left out.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCheatLeftOut {
    pub name: [c_char; PN_CHEAT_NAME],
    pub why: [c_char; 160],
}

/// The comment lines a meta file starts with.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCheatMetaHead {
    /// The source it was compiled from, "" for none.
    pub source: [c_char; 256],
    /// The display version of the build asked for, "" for none.
    pub version: [c_char; 24],
}

// ---------- text ----------

/// `s` in a C array, cut to fit.
fn text<const N: usize>(s: &[u8]) -> [c_char; N] {
    let mut out = [0; N];
    for (to, &b) in out[..N - 1].iter_mut().zip(s) {
        *to = b as c_char;
    }
    out
}

/// What a C array of `n` bytes keeps of `s`.
fn cut(s: &[u8], n: usize) -> &[u8] {
    &s[..s.len().min(n - 1)]
}

/// The first `n` bytes at most, without a part of a UTF-8 character at the end.
fn cut_utf8(s: &[u8], n: usize) -> &[u8] {
    let Some(mut n) = (s.len() > n).then_some(n) else {
        return s;
    };
    while n > 0 && s[n] & 0xc0 == 0x80 {
        n -= 1;
    }
    &s[..n]
}

/// Up to the first of `stops`.
fn until<'a>(s: &'a [u8], stops: &[u8]) -> &'a [u8] {
    &s[..s.iter().position(|b| stops.contains(b)).unwrap_or(s.len())]
}

fn skip<'a>(s: &'a [u8], blanks: &[u8]) -> &'a [u8] {
    &s[s.iter().take_while(|b| blanks.contains(b)).count()..]
}

fn find(s: &[u8], what: &[u8]) -> Option<usize> {
    s.windows(what.len()).position(|w| w == what)
}

/// C's isspace.
fn is_space(b: u8) -> bool {
    b == 0x0b || b.is_ascii_whitespace()
}

/// The whole number `s` starts with and what follows it, as strtol reads it: blanks and a sign before it, in base 10, or with
/// `any_base` in base 16 after `0x` and base 8 after `0`.
fn number(s: &[u8], any_base: bool) -> Option<(i128, &[u8])> {
    let s = &s[s.iter().take_while(|&&b| is_space(b)).count()..];
    let (negative, digits) = match s {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, s),
    };
    let (base, digits) = match digits {
        [b'0', b'x' | b'X', rest @ ..]
            if any_base && rest.first().is_some_and(u8::is_ascii_hexdigit) =>
        {
            (16, rest)
        }
        [b'0', ..] if any_base => (8, digits),
        _ => (10, digits),
    };
    let mut v = 0i128;
    let mut n = 0;
    while let Some(d) = digits.get(n).and_then(|&b| (b as char).to_digit(base)) {
        v = (v * i128::from(base) + i128::from(d)).min(u64::MAX.into());
        n += 1;
    }
    (n > 0).then(|| (if negative { -v } else { v }, &digits[n..]))
}

/// The decimal number `s` starts with, or whole hex number after `0x`, else 0.
fn real(s: &[u8]) -> f64 {
    let s = &s[s.iter().take_while(|&&b| is_space(b)).count()..];
    let sign = usize::from(matches!(s.first(), Some(b'-' | b'+')));
    let body = &s[sign..];
    if let [b'0', b'x' | b'X', b, ..] = body
        && b.is_ascii_hexdigit()
    {
        let v = number(body, true).map_or(0, |(v, _)| v) as f64;
        return if s[0] == b'-' { -v } else { v };
    }
    if let Some(word @ (b"inf" | b"nan")) = body.get(..3).map(<[u8]>::to_ascii_lowercase).as_deref()
    {
        let v = if word == b"inf" {
            f64::INFINITY
        } else {
            f64::NAN
        };
        return if s[0] == b'-' { -v } else { v };
    }
    let digits = |at: usize| {
        body[at.min(body.len())..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut n = digits(0);
    if body.get(n) == Some(&b'.') {
        n += 1 + digits(n + 1);
    }
    if matches!(body.get(n), Some(b'e' | b'E')) {
        let signed = usize::from(matches!(body.get(n + 1), Some(b'-' | b'+')));
        let exponent = digits(n + 1 + signed);
        if exponent > 0 {
            n += 1 + signed + exponent;
        }
    }
    std::str::from_utf8(&s[..sign + n])
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0.0)
}

// ---------- the .txt ----------

/// Bytes 1, 2, 4 or 8 of a value type, 0 for a name that is none.
pub(crate) fn type_width(value_type: &[u8]) -> usize {
    match number(value_type.get(1..).unwrap_or(&[]), false) {
        Some((bits @ (8 | 16 | 32 | 64), _)) => bits as usize / 8,
        _ => 0,
    }
}

/// Width of a compiled cheat's eight-byte metadata field, also used by the live editor.
///
/// # Safety
/// The type must be a NUL-terminated string in the host cheat record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_width(value_type: *const c_char) -> u32 {
    // SAFETY: the host copies the field with snprintf into its cheat record.
    let name = unsafe { std::ffi::CStr::from_ptr(value_type) };
    type_width(name.to_bytes()) as u32
}

/// Live flags from a loaded cheat. A failed access is not a dead program.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct PnCheatFlags {
    pub master: bool,
    pub on: bool,
    pub broken: bool,
    pub dead: bool,
    pub label: bool,
    pub once: bool,
    pub restore_once: bool,
}

#[repr(C)]
pub struct PnCheatPolicy {
    /// Masters run first (0), followed by enabled plain entries (1). Skip -1.
    pub half: i8,
    pub toggle: bool,
    pub consume: bool,
    pub save: bool,
}

/// A pending restore runs once like a set action. Neither is persisted.
/// Safe mode defers masters until the player makes a choice.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_policy(flags: PnCheatFlags, safe: bool) -> PnCheatPolicy {
    let valid = !flags.label && !flags.broken && !flags.dead;
    let transient = flags.once || flags.restore_once;
    let half = match (valid, flags.master) {
        (true, true) if !safe => 0,
        (true, false) if flags.on => 1,
        _ => -1,
    };
    PnCheatPolicy {
        half,
        toggle: valid && !flags.master,
        consume: half == 1 && transient,
        save: flags.on && !flags.master && !flags.label && !transient,
    }
}

/// A never-decrease cheat writes its previous maximum back only on a strict
/// decrease. In particular neither a new nor a remembered NaN triggers a write.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_less(kind: u8, width: u32, current: u64, previous: u64) -> bool {
    match (kind, width) {
        (b'f', 4) => f32::from_bits(current as u32) < f32::from_bits(previous as u32),
        (b'f', 8) => f64::from_bits(current) < f64::from_bits(previous),
        (b's', 1 | 2 | 4 | 8) => {
            let shift = 64 - 8 * width;
            let signed = |n: u64| ((n << shift) as i64) >> shift;
            signed(current) < signed(previous)
        }
        _ => current < previous,
    }
}

#[derive(Default)]
struct Cheat {
    name: Vec<u8>,
    section: Vec<u8>,
    words: Vec<u32>,
    master: bool,
    /// Why it never runs.
    broken: Option<String>,
    label: bool,
    mark: PnCheatMark,
    dup: u32,
    /// The first line of prose under it.
    prose_line: Option<u32>,
    value_type: Vec<u8>,
    note: Vec<u8>,
    once: bool,
    weak: bool,
    pair_name: Vec<u8>,
    pair_off: bool,
    pair: Option<usize>,
    ask: bool,
    min: Option<f64>,
    max: Option<f64>,
    value_words: Vec<u32>,
    never_decrease: Option<(u8, u64)>,
}

impl Cheat {
    /// A master runs whatever its toggle says, so it is no half of a switch.
    fn may_pair(&self) -> bool {
        self.pair.is_none() && !self.master && !self.label && self.never_decrease.is_none()
    }

    fn entry(&self) -> PnCheatEntry {
        let mut value_words = [0; PN_CHEAT_VALUE_WORDS];
        value_words[..self.value_words.len()].copy_from_slice(&self.value_words);
        let (never_region, never_off) = self.never_decrease.unwrap_or_default();
        PnCheatEntry {
            name: text(&self.name),
            section: text(&self.section),
            why: text(self.broken.as_deref().unwrap_or_default().as_bytes()),
            note: text(&self.note),
            value_type: text(&self.value_type),
            words: self.words.as_ptr(),
            nwords: self.words.len() as u32,
            master: self.master,
            broken: self.broken.is_some(),
            label: self.label,
            mark: self.mark,
            once: self.once,
            weak: self.weak,
            pair_off: self.pair_off,
            pair: self.pair.map_or(-1, |i| i as i32),
            dup: self.dup,
            ask: self.ask,
            has_min: self.min.is_some(),
            has_max: self.max.is_some(),
            min: self.min.unwrap_or_default(),
            max: self.max.unwrap_or_default(),
            value_words,
            nvalue_words: self.value_words.len() as u32,
            never_decrease: self.never_decrease.is_some(),
            never_region,
            never_off,
        }
    }
}

/// A cheat file and its meta file, read.
#[derive(Default)]
pub struct PnCheatFile {
    cheats: Vec<Cheat>,
    left_out: Vec<PnCheatLeftOut>,
    prose: u32,
    prose_line: u32,
    glued: u32,
    version: Vec<u8>,
    log: Vec<CString>,
}

/// The pieces of a file with their line numbers: its lines, and a line cut before each header that follows a whole word. A vertical
/// tab ends a piece but no line.
fn pieces(s: &[u8], glued: &mut u32) -> Vec<(u32, Vec<u8>)> {
    let mut out = Vec::new();
    let (mut start, mut line) = (0, 1);
    for (i, &b) in s.iter().enumerate() {
        match b {
            b'\n' | 0x0b => {
                out.push((line, s[start..i].to_vec()));
                start = i + 1;
                line += u32::from(b == b'\n');
            }
            b'[' | b'{'
                if i >= 8
                    && s[i - 8..i].iter().all(u8::is_ascii_hexdigit)
                    && (i == 8 || b" \t\n\r".contains(&s[i - 9])) =>
            {
                out.push((line, s[start..i].to_vec()));
                start = i;
                *glued += 1;
            }
            _ => {}
        }
    }
    out.push((line, s[start..].to_vec()));
    out
}

/// EdiZon's section markers, with the section's name.
fn section_mark(name: &[u8]) -> (PnCheatMark, &[u8]) {
    let marks = [
        (PnCheatMark::SectionStart, &b"--SectionStart:"[..]),
        (PnCheatMark::SectionEnd, b"--SectionEnd:"),
    ];
    for (mark, prefix) in marks {
        if let Some(section) = name
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(b"--"))
        {
            return (mark, section);
        }
    }
    (PnCheatMark::None, &[])
}

/// The words of a line, and the token that is none.
#[derive(Default)]
struct Line {
    words: Vec<u32>,
    prose: bool,
    /// Hex digits that are no whole words.
    odd: bool,
    bad: Vec<u8>,
    /// Tokens with words past [`PN_CHEAT_WORDS`].
    over: u32,
}

/// Every token is looked at before the verdict, so a word after prose is still a word.
fn words(s: &[u8]) -> Line {
    let mut line = Line::default();
    for token in s
        .split(|b| b" \t\r".contains(b))
        .filter(|token| !token.is_empty())
    {
        if !token.iter().all(u8::is_ascii_hexdigit) {
            line.prose = true;
            if line.bad.is_empty() {
                line.bad = token.to_vec();
            }
            continue;
        }
        if token.len() % 8 != 0 {
            line.odd = true;
            line.bad = token.to_vec();
            continue;
        }
        for word in token.chunks_exact(8) {
            if line.words.len() == PN_CHEAT_WORDS {
                line.over += 1;
                break;
            }
            let digit = |v, &b: &u8| v << 4 | (b as char).to_digit(16).unwrap_or(0);
            line.words.push(word.iter().fold(0, digit));
        }
    }
    line
}

impl PnCheatFile {
    /// A cheat file, called `path` in the log, and its meta file for `build`, main's first 16 hex digits.
    pub(crate) fn read(s: &[u8], path: &[u8], meta: Option<&[u8]>, build: &[u8]) -> Self {
        let mut f = Self::default();
        f.read_text(s, path);
        f.read_meta(meta.unwrap_or_default(), build);
        f.link_pairs();
        f
    }

    pub fn entries(&self) -> impl Iterator<Item = (PnCheatEntry, &[u32])> {
        self.cheats.iter().map(|c| (c.entry(), &c.words[..]))
    }

    /// What was wrong with the file, for the log.
    pub fn lines(&self) -> &[CString] {
        &self.log
    }

    fn say(&mut self, parts: &[&[u8]]) {
        self.log
            .push(CString::new(parts.concat()).unwrap_or_default());
    }

    /// The whole `.txt`; `path` names it in the log.
    fn read_text(&mut self, s: &[u8], path: &[u8]) {
        let mut glued = 0;
        let mut section = Vec::new();
        let mut warned = false;
        let mut open = false; // the last header started a cheat
        for (n, piece) in pieces(until(s, b"\0"), &mut glued) {
            let mut p = skip(&piece, b" \t");
            if let Some(&(mut end)) = p.first().filter(|b| b"[{".contains(b)) {
                end = if end == b'[' { b']' } else { b'}' };
                let name = p.iter().position(|&b| b == end).map(|q| &p[1..q]);
                let full = self.cheats.len() >= PN_CHEAT_MAX;
                if full && !warned {
                    warned = true;
                    let what = format!("[RED] cheats: more than {PN_CHEAT_MAX} cheats in ");
                    self.say(&[what.as_bytes(), path, b", the rest is skipped"]);
                }
                let Some(name) = name.filter(|name| !name.is_empty() && !full) else {
                    open = false;
                    continue;
                };
                open = true;
                self.start(name, end == b'}', &mut section);
                // code words may follow on the header's line
                p = skip(&p[name.len() + 2..], b" \t\r");
            }
            if open {
                self.read_line(n, p, path, &mut warned);
            }
        }
        self.glued = glued;
        for cheat in &mut self.cheats {
            if cheat.broken.is_none() {
                cheat.judge();
            }
        }
    }

    fn start(&mut self, name: &[u8], master: bool, section: &mut Vec<u8>) {
        let name = cut_utf8(name, PN_CHEAT_NAME - 1).to_vec();
        let (mark, marked) = section_mark(&name);
        if mark == PnCheatMark::SectionStart {
            *section = marked.to_vec();
        }
        self.cheats.push(Cheat {
            section: section.clone(),
            master,
            mark,
            dup: self.cheats.iter().filter(|c| c.name == name).count() as u32,
            name,
            ..Cheat::default()
        });
        if mark == PnCheatMark::SectionEnd {
            section.clear();
        }
    }

    fn read_line(&mut self, n: u32, s: &[u8], path: &[u8], warned: &mut bool) {
        let line = words(s);
        let Some(cheat) = self.cheats.last_mut() else {
            return;
        };
        let name = cheat.name.clone();
        let mut said: Vec<Vec<u8>> = Vec::new();
        for _ in 0..line.over {
            let what = format!(
                "\": line {n} has more than {PN_CHEAT_WORDS} code words, the rest of the line is ignored"
            );
            said.push([&b"[RED] cheat \""[..], &name, what.as_bytes()].concat());
        }
        if line.prose && line.words.is_empty() && !line.odd {
            cheat.prose_line.get_or_insert(n);
            self.prose += 1;
            if self.prose == 1 {
                self.prose_line = n;
            }
            if !*warned {
                *warned = true;
                let what = format!(" line {n} is not code words and is ignored");
                said.push([b"[RED] cheats: ", path, what.as_bytes()].concat());
            }
        } else if line.prose || line.odd {
            if cheat.broken.is_none() {
                cheat.broken = Some(format!(" (malformed line {n})"));
                let what = format!(
                    "\" line {n} {} \"",
                    if line.odd {
                        "holds hex digits that are not whole words:"
                    } else {
                        "mixes code words with"
                    }
                );
                let end = b"\", the cheat stays off";
                said.push(
                    [
                        b"[RED] cheats: ",
                        path,
                        b": \"",
                        &name,
                        what.as_bytes(),
                        &line.bad,
                        end,
                    ]
                    .concat(),
                );
            }
        } else if cheat.words.len() + line.words.len() > PN_CHEAT_WORDS {
            let what = format!("\": over {PN_CHEAT_WORDS} code words, skipped");
            said.push([&b"[RED] cheat \""[..], &name, what.as_bytes()].concat());
        } else {
            cheat.words.extend(line.words);
        }
        for s in said {
            self.say(&[&s]);
        }
    }

    // ---------- the meta file ----------

    /// Its rows go to the entries of their name in file order; a row without one after the row before is ignored.
    fn read_meta(&mut self, s: &[u8], build: &[u8]) {
        let mut columns: Option<Vec<&[u8]>> = None;
        let mut next = 0;
        for line in lines(s) {
            if line.first() == Some(&b'#') {
                if self.version.is_empty() {
                    self.version = version(line, build).unwrap_or_default().to_vec();
                }
                continue;
            }
            let mut fields: Vec<&[u8]> = line.splitn(META_FIELDS, |&b| b == b'\t').collect();
            if let Some(last) = fields.last_mut() {
                *last = until(last, b"\r");
            }
            let Some(columns) = &columns else {
                if !fields.contains(&&b"name"[..]) {
                    return;
                }
                columns = Some(fields);
                continue;
            };
            let column = |name: &[u8]| {
                let at = columns.iter().rposition(|c| *c == name);
                at.and_then(|at| fields.get(at).copied()).unwrap_or(&[])
            };
            let name = column(b"name");
            if column(b"kind") == b"unresolved" {
                if self.left_out.len() < PN_CHEAT_LEFT_OUT {
                    self.left_out.push(PnCheatLeftOut {
                        name: text(name),
                        why: text(column(b"note")),
                    });
                }
                continue;
            }
            if let Some(i) = self.cheats[next..].iter().position(|c| c.name == name) {
                next += i + 1;
                self.cheats[next - 1].describe(column);
            }
        }
    }

    // ---------- pairs ----------

    /// The meta file's pairs first, then the names' own for a file without one.
    fn link_pairs(&mut self) {
        for i in 0..self.cheats.len() {
            let c = &self.cheats[i];
            if c.pair_name.is_empty() || !c.may_pair() || c.broken.is_some() {
                continue;
            }
            let other = self.cheats.iter().enumerate().position(|(j, o)| {
                j != i && o.may_pair() && o.broken.is_none() && o.name == c.pair_name
            });
            if let Some(j) = other {
                self.cheats[i].pair = Some(j);
                self.cheats[j].pair = Some(i);
            }
        }
        for i in 0..self.cheats.len() {
            let Some((base, off)) = self.cheats[i].half() else {
                continue;
            };
            let other = self.cheats[i + 1..].iter().position(|o| {
                o.half()
                    .is_some_and(|(b, o)| o != off && b.eq_ignore_ascii_case(base))
            });
            if let Some(j) = other.map(|j| i + 1 + j) {
                self.cheats[i].pair = Some(j);
                self.cheats[i].pair_off = off;
                self.cheats[j].pair = Some(i);
                self.cheats[j].pair_off = !off;
            }
        }
    }
}

impl Cheat {
    /// The verdict once all its lines are read.
    fn judge(&mut self) {
        if self.words.is_empty() {
            match self.prose_line {
                // a typo, no label
                Some(n) => {
                    self.broken = Some(format!(" (no code words: line {n} is not code)"));
                }
                None => self.label = true,
            }
            return;
        }
        let mut fault = PnCheatFault {
            word: 0,
            why: [0; 32],
        };
        if !runnable(&self.words, &mut fault) {
            let why = fault.why.iter().map(|&c| c as u8).take_while(|&c| c != 0);
            self.broken = Some(format!(" ({})", why.map(char::from).collect::<String>()));
        }
    }

    /// What its row of the meta file says.
    fn describe<'a>(&mut self, column: impl Fn(&[u8]) -> &'a [u8]) {
        if self.section.is_empty() {
            self.section = cut(column(b"section"), PN_CHEAT_NAME).to_vec();
        }
        self.value_type = cut(column(b"type"), 8).to_vec();
        self.once = column(b"once") == b"1";
        self.pair_off = column(b"kind") == b"patch-off";
        self.pair_name = cut(column(b"pair"), PN_CHEAT_NAME).to_vec();
        let (resolved, note) = (column(b"resolved"), column(b"note"));
        self.weak = find(resolved, b"weak").is_some();
        let between: &[u8] = if resolved.is_empty() || note.is_empty() {
            b""
        } else {
            b"; "
        };
        self.note = [resolved, between, note].concat();
        let ask = column(b"ask");
        if !ask.is_empty() {
            self.read_ask(ask, column(b"value_words"));
        }
        if column(b"action") == b"never-decrease" && self.words.is_empty() {
            self.read_never_decrease(column(b"address"));
        }
    }

    /// `min..max`, either side may be empty, and the words that hold the value.
    fn read_ask(&mut self, bounds: &[u8], mut at: &[u8]) {
        if let Some(dots) = find(bounds, b"..") {
            let (min, max) = (&bounds[..dots], &bounds[dots + 2..]);
            self.min = (!min.is_empty()).then(|| real(min));
            self.max = (!max.is_empty()).then(|| real(max));
        }
        while self.value_words.len() < PN_CHEAT_VALUE_WORDS {
            let Some((k, rest)) = number(at, false) else {
                break;
            };
            if (0..self.words.len() as i128).contains(&k) {
                self.value_words.push(k as u32);
            }
            at = rest.get(1..).unwrap_or(&[]);
        }
        let per = match type_width(&self.value_type) {
            0 => return,
            8 => 2,
            _ => 1,
        };
        // a value set may never rewrite an opcode behind the verdict
        self.ask = !self.value_words.is_empty()
            && self.value_words.len() % per == 0
            && self.broken.is_none()
            && self
                .value_words
                .iter()
                .all(|&k| value_word(&self.words, k as usize));
    }

    /// `region:0xOFFSET` of a typed address.
    fn read_never_decrease(&mut self, address: &[u8]) {
        let Some(colon) = address.iter().position(|&b| b == b':') else {
            return;
        };
        let region = number(address, false).map_or(0, |(v, _)| v);
        if type_width(&self.value_type) != 0 && (0..=1).contains(&region) {
            let off = number(&address[colon + 1..], true).map_or(0, |(v, _)| v);
            self.never_decrease = Some((region as u8, off as u64));
            self.label = false;
        }
    }

    /// The name both halves of a switch share, and whether this is the off half: "X - on", "X off", "X: off", "X (off)" and so on.
    fn half(&self) -> Option<(&[u8], bool)> {
        if !self.may_pair() {
            return None;
        }
        let mut s = &self.name[..];
        while let [rest @ .., b] = s
            && is_space(*b)
        {
            s = rest;
        }
        if let [rest @ .., b')' | b']'] = s {
            s = rest;
        }
        let ends = |word: &[u8]| {
            let at = s.len().checked_sub(word.len())?;
            s[at..].eq_ignore_ascii_case(word).then_some(&s[..at])
        };
        let (before, off) = match (ends(b"off"), ends(b"on")) {
            (Some(before), _) => (before, true),
            (None, Some(before)) => (before, false),
            (None, None) => return None,
        };
        let mut base = before;
        while let [rest @ .., b] = base
            && b" -:_([".contains(b)
        {
            base = rest;
        }
        (base.len() < before.len() && !base.is_empty()).then_some((base, off))
    }
}

/// The lines of a meta file, each up to a 0 byte.
fn lines(s: &[u8]) -> impl Iterator<Item = &[u8]> {
    s.strip_suffix(b"\n")
        .unwrap_or(s)
        .split(|&b| b == b'\n')
        .filter(move |_| !s.is_empty())
        .map(|line| until(line, b"\0"))
}

/// The version of `# build <build> <version>`.
fn version<'a>(line: &'a [u8], build: &[u8]) -> Option<&'a [u8]> {
    let rest = line.strip_prefix(b"# build ")?;
    let (id, rest) = rest.split_at_checked(16)?;
    let version = rest.strip_prefix(b" ")?;
    id.eq_ignore_ascii_case(build)
        .then(|| until(version, b"\r"))
}

pub(crate) fn meta_head(s: &[u8], build: &[u8]) -> PnCheatMetaHead {
    let source = lines(s).next().and_then(|line| {
        let rest = line.strip_prefix(b"# cheat_anchor.py: compiled from ")?;
        // the blank before "for" may be the one the prefix ends with
        let end = find(&line[line.len() - rest.len() - 1..], b" for build ")?;
        rest.get(..end.saturating_sub(1))
    });
    let version = lines(s)
        .take_while(|line| line.first() == Some(&b'#'))
        .filter_map(|line| version(line, build))
        .last();
    PnCheatMetaHead {
        source: text(source.unwrap_or_default()),
        version: text(version.unwrap_or_default()),
    }
}

// ---------- the C side ----------

/// The `n` bytes at `s`; none for NULL.
///
/// # Safety
/// `s` is NULL or `n` readable bytes that stay unchanged as long as the result.
unsafe fn bytes<'a>(s: *const c_char, n: usize) -> &'a [u8] {
    if s.is_null() {
        return &[];
    }
    // SAFETY: the caller's.
    unsafe { std::slice::from_raw_parts(s.cast(), n) }
}

/// Reads a cheat file of `n` bytes, called `path` in the log, and its meta file of `meta_n` bytes (NULL: it has none) for `build`,
/// main's first 16 hex digits. The result goes back to [`pn_hz_cheat_file_close`].
///
/// # Safety
/// `s` and `meta` are NULL or have their bytes, `path` and `build` are C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_file_open(
    s: *const c_char,
    n: usize,
    path: *const c_char,
    meta: *const c_char,
    meta_n: usize,
    build: *const c_char,
    info: &mut PnCheatFileInfo,
) -> *mut PnCheatFile {
    // SAFETY: the caller's.
    let (s, path, meta, build) = unsafe {
        (
            bytes(s, n),
            c_bytes(path),
            bytes(meta, meta_n),
            c_bytes(build),
        )
    };
    let f = Box::new(PnCheatFile::read(s, path, Some(meta), build));
    *info = PnCheatFileInfo {
        entries: f.cheats.len() as u32,
        prose: f.prose,
        prose_line: f.prose_line,
        glued: f.glued,
        left_out: f.left_out.len() as u32,
        version: text(&f.version),
    };
    Box::into_raw(f)
}

/// Entry `i`, below the file's `entries`. Its words live until the file is closed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_file_entry(f: &PnCheatFile, i: u32, out: &mut PnCheatEntry) {
    *out = f.cheats[i as usize].entry();
}

/// Cheat `i` of those the compiler left out, below the file's `left_out`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_file_left_out(f: &PnCheatFile, i: u32, out: &mut PnCheatLeftOut) {
    *out = f.left_out[i as usize];
}

/// Line `i` for the log about what was wrong with the file, NULL after the last. It lives until the file is closed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_file_log(f: &PnCheatFile, i: u32) -> *const c_char {
    f.log
        .get(i as usize)
        .map_or(std::ptr::null(), |line| line.as_ptr())
}

/// # Safety
/// `f` comes from [`pn_hz_cheat_file_open`] and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_file_close(f: *mut PnCheatFile) {
    // SAFETY: the caller's.
    drop(unsafe { Box::from_raw(f) });
}

/// What the meta file of `n` bytes (NULL: there is none) says it was compiled from, and the version of `build`.
///
/// # Safety
/// `s` is NULL or has its bytes, `build` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_meta_head(
    s: *const c_char,
    n: usize,
    build: *const c_char,
    out: &mut PnCheatMetaHead,
) {
    // SAFETY: the caller's.
    *out = unsafe { meta_head(bytes(s, n), c_bytes(build)) };
}

#[repr(C)]
#[derive(Debug, PartialEq)]
pub enum PnCheatBuild {
    Invalid,
    Other,
    Current,
}

/// Atmosphere names a file by the first sixteen hex digits of the build.
/// A longer stem still contributes to the other-build list, but cannot
/// select a cheat file for the running game.
///
/// # Safety
/// Both pointers are valid nul-terminated strings during the scan.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_build(
    name: *const c_char,
    build: *const c_char,
) -> PnCheatBuild {
    // SAFETY: the caller's.
    build_of(unsafe { c_bytes(name) }, unsafe { c_bytes(build) })
}

pub(crate) fn build_of(name: &[u8], build: &[u8]) -> PnCheatBuild {
    let Some(prefix) = name
        .get(..16)
        .filter(|s| s.iter().all(u8::is_ascii_hexdigit))
    else {
        return PnCheatBuild::Invalid;
    };
    if matches!(name.get(16), None | Some(b'.'))
        && build
            .get(..16)
            .is_some_and(|id| prefix.eq_ignore_ascii_case(id))
    {
        PnCheatBuild::Current
    } else {
        PnCheatBuild::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_order_and_transient_switches() {
        let enabled = PnCheatFlags {
            on: true,
            ..Default::default()
        };
        let master = PnCheatFlags {
            master: true,
            ..Default::default()
        };
        let first = pn_hz_cheat_policy(master, false);
        assert_eq!(first.half, 0);
        assert!(!first.toggle && !first.consume && !first.save);
        assert_eq!(pn_hz_cheat_policy(master, true).half, -1);
        let plain = pn_hz_cheat_policy(enabled, false);
        assert_eq!(plain.half, 1);
        assert!(plain.toggle && plain.save && !plain.consume);
        let off = pn_hz_cheat_policy(Default::default(), false);
        assert!(off.toggle && !off.save && off.half == -1);
        for flags in [
            PnCheatFlags {
                once: true,
                ..enabled
            },
            PnCheatFlags {
                restore_once: true,
                ..enabled
            },
        ] {
            let p = pn_hz_cheat_policy(flags, false);
            assert!(p.consume && !p.save && p.half == 1);
        }
        for flags in [
            PnCheatFlags {
                broken: true,
                ..enabled
            },
            PnCheatFlags {
                dead: true,
                ..enabled
            },
            PnCheatFlags {
                label: true,
                ..enabled
            },
        ] {
            let p = pn_hz_cheat_policy(flags, false);
            assert!(!p.toggle && !p.consume && p.half == -1);
        }
    }

    #[test]
    fn file_build_prefix_and_stem_are_distinct() {
        use PnCheatBuild::*;
        for (name, expected) in [
            (c"readme.txt", Invalid),
            (c"0123456789abcde", Invalid),
            (c"0123456789abcdeg.txt", Invalid),
            (c"0123456789abcdef", Current),
            (c"0123456789abCdEf.txt", Current),
            (c"0123456789abcdef0.txt", Other),
            (c"0123456789abcdee.txt", Other),
        ] {
            // SAFETY: both strings are static and nul-terminated.
            assert_eq!(
                unsafe { pn_hz_cheat_build(name.as_ptr(), c"0123456789ABCDEF".as_ptr()) },
                expected
            );
        }
    }

    const BUILD: &[u8] = b"1111111111111111";

    fn read(txt: &str, meta: &str) -> PnCheatFile {
        let mut f = PnCheatFile::default();
        f.read_text(txt.as_bytes(), b"a.txt");
        f.read_meta(meta.as_bytes(), BUILD);
        f.link_pairs();
        f
    }

    fn why(c: &Cheat) -> &str {
        c.broken.as_deref().unwrap_or("")
    }

    fn names(f: &PnCheatFile) -> Vec<&str> {
        f.cheats
            .iter()
            .map(|c| std::str::from_utf8(&c.name).unwrap())
            .collect()
    }

    #[test]
    fn headers_start_cheats_and_masters() {
        let f = read(
            "20000000\n[a] 20000000\r\n{m}\n 20000000\t2000000020000000\n[]\n20000000\n[open\n20000000\n",
            "",
        );
        assert_eq!(names(&f), ["a", "m"]);
        assert_eq!(f.cheats[0].words, [0x2000_0000]);
        assert_eq!(f.cheats[1].words.len(), 3);
        assert!(!f.cheats[0].master && f.cheats[1].master);
    }

    #[test]
    fn a_header_after_a_whole_word_is_split_off() {
        let f = read("[a]\n20000000[b]\n20000000\n[Max 999[c]\n20000000", "");
        assert_eq!(names(&f), ["a", "b", "Max 999[c"]);
        assert_eq!(f.glued, 1);
        assert!(f.cheats.iter().all(|c| c.words.len() == 1));
    }

    #[test]
    fn a_line_with_a_token_that_is_no_word_turns_its_cheat_off() {
        let f = read(
            "[odd]\n20000000 2000000\n[mixed]\n20000000 x 20000000\n[prose]\nby me\n[ok]\nby me\n20000000\n",
            "",
        );
        let whys: Vec<_> = f.cheats.iter().map(why).collect();
        assert_eq!(
            whys,
            [
                " (malformed line 2)",
                " (malformed line 4)",
                " (no code words: line 6 is not code)",
                ""
            ]
        );
        assert_eq!((f.prose, f.prose_line), (2, 6));
        let log: Vec<_> = f.log.iter().map(|l| l.to_str().unwrap()).collect();
        assert_eq!(
            log,
            [
                "[RED] cheats: a.txt: \"odd\" line 2 holds hex digits that are not whole words: \"2000000\", the cheat stays off",
                "[RED] cheats: a.txt: \"mixed\" line 4 mixes code words with \"x\", the cheat stays off",
                "[RED] cheats: a.txt line 6 is not code words and is ignored",
            ]
        );
    }

    #[test]
    fn a_program_that_cannot_run_is_broken() {
        let f = read("[a]\nFFF00000\n[b]\n04000000 00000000\n", "");
        assert_eq!(why(&f.cheats[0]), " (unsupported opcode FFF)");
        assert_eq!(why(&f.cheats[1]), " (truncated)");
    }

    #[test]
    fn labels_and_sections() {
        let f = read(
            "[by me]\n[--SectionStart:S--]\n[a]\n20000000\n[--SectionEnd:S--]\n[a]\n20000000\n",
            "",
        );
        let labels: Vec<_> = f.cheats.iter().map(|c| c.label).collect();
        assert_eq!(labels, [true, true, false, true, false]);
        let sections: Vec<_> = f.cheats.iter().map(|c| &c.section[..]).collect();
        assert_eq!(sections, [&b""[..], b"S", b"S", b"S", b""]);
        assert_eq!(f.cheats[1].mark, PnCheatMark::SectionStart);
        assert_eq!(f.cheats[3].mark, PnCheatMark::SectionEnd);
        assert_eq!((f.cheats[2].dup, f.cheats[4].dup), (0, 1));
    }

    #[test]
    fn a_name_is_cut_between_characters() {
        let f = read(&format!("[{}\u{e9}]", "x".repeat(126)), "");
        assert_eq!(f.cheats[0].name.len(), 126);
        let f = read(&format!("[{}\u{e9}]", "x".repeat(125)), "");
        assert_eq!(f.cheats[0].name.len(), 127);
    }

    #[test]
    fn a_file_has_no_more_than_the_most_cheats_and_words() {
        let f = read(&"[a]\n".repeat(PN_CHEAT_MAX + 2), "");
        assert_eq!((f.cheats.len(), f.log.len()), (PN_CHEAT_MAX, 1));
        let f = read(
            &format!("[a]\n{}\n20000000\n", "20000000".repeat(PN_CHEAT_WORDS + 1)),
            "",
        );
        assert_eq!((f.cheats[0].words.len(), f.log.len()), (PN_CHEAT_WORDS, 2));
    }

    #[test]
    fn a_meta_row_describes_its_entry() {
        let f = read(
            "[Gold]\n04000000 00004090 000001F4\n[Gold]\n04000000 00004090 000001F4\n[HP]\n",
            "# cheat_anchor.py: compiled from g.toml for build 1111111111111111\n# build 1111111111111111 1.2\r\n\
             name\tkind\ttype\taction\task\tvalue_words\tonce\tresolved\tnote\taddress\tsection\n\
             Lost\tunresolved\t\t\t\t\t\t\tgone\n\
             Gold\tdata\tu32\tset\t0..9999\t2\t1\tweak x\tn\t0:0x4090\tItems\r\n\
             Gold\tdata\tu32\tset\t0..9999\t1\t0\n\
             HP\tdata\ts16\tnever-decrease\t\t\t\t\t\t1:0x40\n",
        );
        let [gold, second, hp] = &f.cheats[..] else {
            panic!()
        };
        assert_eq!(f.version, b"1.2");
        assert_eq!(f.left_out.len(), 1);
        assert_eq!(gold.section, b"Items");
        assert_eq!(gold.note, b"weak x; n");
        assert!(gold.ask && gold.once && gold.weak);
        assert_eq!((gold.min, gold.max), (Some(0.0), Some(9999.0)));
        assert_eq!(gold.value_words, [2]);
        assert!(!second.ask, "word 1 is the address");
        assert_eq!(hp.never_decrease, Some((1, 0x40)));
        assert!(!hp.label);
    }

    #[test]
    fn halves_of_a_switch_are_paired() {
        let on = "\n20000000\n";
        let f = read(
            &format!(
                "[Y - on]{on}[y: OFF]{on}[Z (on)]{on}[Moon]{on}[Z (off)]{on}{{W on}}{on}[W off]{on}"
            ),
            "",
        );
        let pairs: Vec<_> = f.cheats.iter().map(|c| c.pair).collect();
        assert_eq!(
            pairs,
            [Some(1), Some(0), Some(4), None, Some(2), None, None]
        );
        assert!(f.cheats[1].pair_off && !f.cheats[0].pair_off);
        let f = read(
            &format!("[a]{on}[b]{on}"),
            "name\tkind\tpair\na\tpatch\tb\nb\tpatch-off\ta\n",
        );
        assert_eq!((f.cheats[0].pair, f.cheats[1].pair), (Some(1), Some(0)));
        assert!(f.cheats[1].pair_off);
    }

    #[test]
    fn live_editor_uses_the_compiler_width() {
        for (name, expected) in [
            ("s8", 1),
            ("u16", 2),
            ("f32", 4),
            ("f64", 8),
            ("u24", 0),
            ("", 0),
        ] {
            let mut field = [0u8; 8];
            field[..name.len()].copy_from_slice(name.as_bytes());
            // SAFETY: every test name leaves room for the trailing NUL.
            let width = unsafe { pn_hz_cheat_width(field.as_ptr().cast()) };
            assert_eq!(width, expected, "{name}");
        }
    }

    #[test]
    fn never_decrease_compares_typed_values() {
        for width in [1, 2, 4, 8] {
            let sign = 1 << (8 * width - 1);
            assert!(pn_hz_cheat_less(b's', width, sign, 0));
            assert!(!pn_hz_cheat_less(b'u', width, sign, 0));
            assert!(!pn_hz_cheat_less(b's', width, sign, sign));
        }
        assert!(pn_hz_cheat_less(b'f', 4, (-1f32).to_bits().into(), 0));
        assert!(!pn_hz_cheat_less(b'f', 4, 0, f32::NAN.to_bits().into()));
        assert!(pn_hz_cheat_less(
            b'f',
            8,
            (-2f64).to_bits(),
            (-1f64).to_bits()
        ));
        assert!(!pn_hz_cheat_less(b'f', 8, f64::NAN.to_bits(), 0));
        assert!(!pn_hz_cheat_less(b'f', 8, (-0f64).to_bits(), 0));
    }

    #[test]
    fn numbers_end_where_c_ends_them() {
        assert_eq!(number(b" -12,3", false), Some((-12, &b",3"[..])));
        assert_eq!(number(b"0x1Fz", true), Some((0x1f, &b"z"[..])));
        assert_eq!(number(b"0x1F", false), Some((0, &b"x1F"[..])));
        assert_eq!(number(b"017", true), Some((0o17, &b""[..])));
        assert_eq!(number(b"x", true), None);
        for (s, v) in [
            (&b"0..5"[..], 0.0),
            (b"-1.5e2x", -150.0),
            (b"1e", 1.0),
            (b".5", 0.5),
            (b"0xFF", 255.0),
            (b"x", 0.0),
            (b"-inf", f64::NEG_INFINITY),
        ] {
            assert_eq!(real(s), v);
        }
    }

    #[test]
    fn the_head_of_a_meta_file() {
        let head = |s: &str| {
            let h = meta_head(s.as_bytes(), BUILD);
            let text = |s: &[c_char]| -> String {
                s.iter()
                    .take_while(|&&c| c != 0)
                    .map(|&c| c as u8 as char)
                    .collect()
            };
            (text(&h.source), text(&h.version))
        };
        let first = "# cheat_anchor.py: compiled from a b.toml for build 1\n";
        assert_eq!(
            head(&format!(
                "{first}# build 2222222222222222 2\n# build 1111111111111111 1.0\nname\n# build 1111111111111111 9\n"
            )),
            ("a b.toml".into(), "1.0".into())
        );
        assert_eq!(head(""), (String::new(), String::new()));
    }
}
