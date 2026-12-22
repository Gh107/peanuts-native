// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The fix table: what is known not to work on a driver, as data. A signed kit may carry a `compat.tsv` (a game's kit
//! for fixes of that game, the `fixes` kit for fixes across games); each row names the devices and drivers it is for
//! (`match`), one effect the core already has (`effect`, `value`), its proof (`evidence`) and the date by which it must
//! be proved again (`review`). A row past that date is still applied, with a log line, for 90 days; then it is not.
//! Nothing here names a game or a driver: the rows do. `scripts/check_compat.py` checks the tables with the same rules.
//!
//! Columns, tab-separated, after a header line (`#` lines are comments):
//! `id match effect value evidence added review why`.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};

/// The header line's columns.
pub const COLUMNS: [&str; 8] = [
    "id", "match", "effect", "value", "evidence", "added", "review", "why",
];
/// Days a row past its review date is still applied.
pub const PN_COMPAT_GRACE_DAYS: i64 = 90;
/// Effects the design names that have no consumer in the core yet: a row with one is refused.
pub const NOT_YET: [&str; 2] = ["pipeline_variant", "hal_fact"];
const SWITCHES: &str = include_str!("../compat_switches.txt");
/// Match keys and what their value must be.
const MATCH_KEYS: [(&str, &str); 8] = [
    ("vendor", "hex"),
    ("device", "hex"),
    ("driver_id", "decimal"),
    ("driver", "hex or a hex range lo..hi with lo <= hi"),
    ("driver_tag", "a tag or -"),
    ("title", "16 hex digits, not all 0"),
    ("shader", "16 hex digits"),
    ("spv_hash", "64 hex digits"),
];

/// The devices a row is for: every given part must hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Match {
    pub vendor: Option<u32>,
    pub device: Option<u32>,
    pub driver_id: Option<u32>,
    /// `driverVersion` range, both ends inclusive.
    pub driver: Option<(u32, u32)>,
    /// A custom driver's tag; `-` = the system driver.
    pub driver_tag: Option<String>,
    pub title: Option<u64>,
    /// `spv_replace` only: the shader key (informative) and the SHA-256 of the original module's bytes, which is what the
    /// replay matches when it unpacks a module.
    pub shader: Option<u64>,
    pub spv_hash: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A `DM_*` switch from `compat_switches.txt` and its value.
    Switch(String, String),
    /// A SPIR-V file of the kit in place of the module.
    SpvReplace(String),
    /// Draws with this pixel shader key are skipped.
    DrawSkip(u64),
}

impl Effect {
    pub fn name(&self) -> &'static str {
        match self {
            Effect::Switch(..) => "switch",
            Effect::SpvReplace(_) => "spv_replace",
            Effect::DrawSkip(_) => "draw_skip",
        }
    }
}

/// One fix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatRow {
    /// Line in its file, from 1.
    pub line: usize,
    pub id: String,
    pub when: Match,
    pub effect: Effect,
    /// The value column as written.
    pub value: String,
    pub evidence: String,
    pub added: (u16, u8, u8),
    pub review: (u16, u8, u8),
    pub why: String,
}

/// The running device, as the guard sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub vendor: u32,
    pub device: u32,
    pub driver_id: u32,
    pub driver_version: u32,
    /// A custom driver's tag; none for the system driver.
    pub driver_tag: Option<String>,
    pub title: Option<u64>,
}

impl Match {
    /// Whether the device parts hold for `f` (`shader` and `spv_hash` are matched when the module is made).
    pub fn holds(&self, f: &Facts) -> bool {
        self.vendor.is_none_or(|v| v == f.vendor)
            && self.device.is_none_or(|d| d == f.device)
            && self.driver_id.is_none_or(|d| d == f.driver_id)
            && self
                .driver
                .is_none_or(|(lo, hi)| (lo..=hi).contains(&f.driver_version))
            && self.driver_tag.as_deref().is_none_or(|t| match t {
                "-" => f.driver_tag.is_none(),
                t => f.driver_tag.as_deref() == Some(t),
            })
            && self.title.is_none_or(|t| f.title == Some(t))
    }
}

fn hex_digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 1 to 8 hex digits, `0x` allowed.
fn hex32(s: &str) -> Option<u32> {
    let d = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    let ok = (1..=8).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_hexdigit());
    ok.then(|| u32::from_str_radix(d, 16).ok()).flatten()
}

fn key64(s: &str) -> Option<u64> {
    hex_digits(s, 16)
        .then(|| u64::from_str_radix(s, 16).ok())
        .flatten()
}

/// 1 to 10 digits that fit a u32.
fn decimal(s: &str) -> Option<u32> {
    ((1..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn date(s: &str) -> Option<(u16, u8, u8)> {
    let b = s.as_bytes();
    let shape = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    if !shape {
        return None;
    }
    let (y, m, d) = (
        s[..4].parse().ok()?,
        s[5..7].parse().ok()?,
        s[8..].parse().ok()?,
    );
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let dim = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (y >= 1 && (1..=12).contains(&m) && d >= 1 && d <= dim).then_some((y, m, d))
}

/// Days since 1970-01-01.
fn days((y, m, d): (u16, u8, u8)) -> i64 {
    let (y, m, d) = (y as i64 - (m <= 2) as i64, m as i64, d as i64);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Today's date (UTC).
pub fn today() -> (u16, u8, u8) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((yoe + era * 400 + (m <= 2) as i64) as u16, m as u8, d as u8)
}

fn ymd((y, m, d): (u16, u8, u8)) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

fn switch_allowed(name: &str) -> bool {
    SWITCHES
        .lines()
        .any(|l| l.split('#').next().unwrap_or("").trim() == name)
}

fn parse_match(text: &str) -> Result<Match, String> {
    let mut m = Match::default();
    let mut seen: Vec<&str> = Vec::new();
    for part in text.split(';').filter(|_| !text.is_empty()) {
        let Some((k, v)) = part.split_once('=') else {
            return Err(format!("match part '{part}' is not key=value"));
        };
        let Some(&(_, what)) = MATCH_KEYS.iter().find(|w| w.0 == k) else {
            return Err(format!("unknown match key '{k}'"));
        };
        if seen.contains(&k) {
            return Err(format!("match key '{k}' given twice"));
        }
        seen.push(k);
        let ok = match k {
            "vendor" => {
                m.vendor = hex32(v);
                m.vendor.is_some()
            }
            "device" => {
                m.device = hex32(v);
                m.device.is_some()
            }
            "driver_id" => {
                m.driver_id = decimal(v);
                m.driver_id.is_some()
            }
            "driver" => {
                let (lo, hi) = v.split_once("..").unwrap_or((v, v));
                m.driver = hex32(lo).zip(hex32(hi)).filter(|(lo, hi)| lo <= hi);
                m.driver.is_some()
            }
            "driver_tag" => {
                m.driver_tag = Some(v.to_string());
                !v.is_empty()
            }
            "title" => {
                m.title = key64(v).filter(|&t| t != 0);
                m.title.is_some()
            }
            "shader" => {
                m.shader = key64(v);
                m.shader.is_some()
            }
            _ => {
                m.spv_hash = hex_digits(v, 64).then(|| {
                    std::array::from_fn(|i| {
                        u8::from_str_radix(&v[i * 2..i * 2 + 2], 16).unwrap_or(0)
                    })
                });
                m.spv_hash.is_some()
            }
        };
        if !ok {
            return Err(format!("match {k}={v} is not {what}"));
        }
    }
    Ok(m)
}

fn parse_effect(effect: &str, v: &str, m: &Match) -> Result<Effect, String> {
    let e = match effect {
        "switch" => {
            let (name, val) = v.split_once('=').unwrap_or(("", ""));
            let named = name.len() > 3
                && name.starts_with("DM_")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            if !named || val.is_empty() {
                return Err(format!("switch value '{v}' is not DM_NAME=value"));
            }
            if !switch_allowed(name) {
                return Err(format!("switch {name} is not in compat_switches.txt"));
            }
            Effect::Switch(name.to_string(), val.to_string())
        }
        "spv_replace" => {
            let stem = v.strip_suffix(".spv").unwrap_or("");
            let ok = !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            if !ok {
                return Err(format!("spv_replace value '{v}' is not a .spv file name"));
            }
            if m.spv_hash.is_none() {
                return Err("spv_replace needs spv_hash in match".to_string());
            }
            return Ok(Effect::SpvReplace(v.to_string()));
        }
        "draw_skip" => key64(v)
            .map(Effect::DrawSkip)
            .ok_or_else(|| format!("draw_skip value '{v}' is not 16 hex digits"))?,
        e if NOT_YET.contains(&e) => return Err(format!("effect {e} is not available yet")),
        _ => return Err(format!("unknown effect '{effect}'")),
    };
    // The module's keys say which module a replacement is for; nothing else is matched per module.
    for (k, given) in [
        ("shader", m.shader.is_some()),
        ("spv_hash", m.spv_hash.is_some()),
    ] {
        if given {
            return Err(format!("match key '{k}' is only for spv_replace"));
        }
    }
    Ok(e)
}

fn parse_row(
    line: usize,
    cols: &[&str],
    ids: &HashMap<String, usize>,
) -> Result<CompatRow, String> {
    if cols.len() != COLUMNS.len() {
        return Err(format!(
            "{} columns, {} expected",
            cols.len(),
            COLUMNS.len()
        ));
    }
    let [id, when, effect, value, evidence, added, review, why] =
        std::array::from_fn(|i| cols[i].trim());
    let id_ok = !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !id_ok {
        return Err(format!("id '{id}' is not [a-z0-9-]+"));
    }
    if let Some(at) = ids.get(id) {
        return Err(format!("id '{id}' already used on line {at}"));
    }
    let when = parse_match(when)?;
    let effect = parse_effect(effect, value, &when)?;
    if evidence.is_empty() {
        return Err("evidence is empty".to_string());
    }
    let added_d = date(added).ok_or(format!("added '{added}' is not a date YYYY-MM-DD"))?;
    let review_d = date(review).ok_or(format!("review '{review}' is not a date YYYY-MM-DD"))?;
    if days(review_d) <= days(added_d) {
        return Err(format!("review {review} is not after added {added}"));
    }
    if why.is_empty() {
        return Err("why is empty".to_string());
    }
    Ok(CompatRow {
        line,
        id: id.to_string(),
        when,
        effect,
        value: value.to_string(),
        evidence: evidence.to_string(),
        added: added_d,
        review: review_d,
        why: why.to_string(),
    })
}

/// Reads a `compat.tsv`: its rows, and one problem per line it skipped ("line N: ..."). Lines end in LF or CRLF; a
/// carriage return elsewhere or a NUL byte skips the line (through the C ABI a NUL ends the text instead). A wrong
/// header skips the file.
pub fn parse(text: &str) -> (Vec<CompatRow>, Vec<String>) {
    let mut rows = Vec::new();
    let mut problems = Vec::new();
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut header = false;
    for (i, raw) in text.split('\n').enumerate() {
        let n = i + 1;
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if raw.contains('\r') {
            problems.push(format!("line {n}: carriage return without a line feed"));
            continue;
        }
        if raw.contains('\0') {
            problems.push(format!("line {n}: NUL byte"));
            continue;
        }
        if raw.trim().is_empty() || raw.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = raw.split('\t').collect();
        if !header {
            if cols.iter().map(|c| c.trim()).ne(COLUMNS) {
                problems.push(format!(
                    "line {n}: the header must be: {}",
                    COLUMNS.join(", ")
                ));
                return (Vec::new(), problems);
            }
            header = true;
            continue;
        }
        match parse_row(n, &cols, &ids) {
            Ok(r) => {
                ids.insert(r.id.clone(), n);
                rows.push(r);
            }
            Err(p) => problems.push(format!("line {n}: {p}")),
        }
    }
    (rows, problems)
}

/// Days `today` is past the row's review date (0 or less: not past it).
pub fn days_overdue(r: &CompatRow, today: (u16, u8, u8)) -> i64 {
    days(today) - days(r.review)
}

/// Rows whose device parts hold for `f`, not in `skip` and not past review by more than `PN_COMPAT_GRACE_DAYS`.
pub fn applicable<'a>(
    rows: &'a [CompatRow],
    f: &Facts,
    today: (u16, u8, u8),
    skip: &[&str],
) -> Vec<&'a CompatRow> {
    rows.iter().filter(|r| applies(r, f, today, skip)).collect()
}

fn applies(r: &CompatRow, f: &Facts, today: (u16, u8, u8), skip: &[&str]) -> bool {
    r.when.holds(f)
        && !skip.contains(&r.id.as_str())
        && days_overdue(r, today) <= PN_COMPAT_GRACE_DAYS
}

/// The log line of a row from the kit `from` that matches the device (`shader` rows: when such a module is made).
pub fn log_line(r: &CompatRow, from: &str, today: (u16, u8, u8)) -> String {
    let late = if days_overdue(r, today) > 0 {
        format!("; review overdue since {}", ymd(r.review))
    } else {
        String::new()
    };
    format!(
        "compat {} matches: {} {} ({from}; evidence {}){late}",
        r.id,
        r.effect.name(),
        r.value,
        r.evidence
    )
}

struct Entry {
    row: CompatRow,
    from: String,
    /// `spv_replace`: the file's path in its kit folder; none without a folder.
    path: Option<String>,
    /// `spv_replace`: the file's bytes once read (inner none: it could not be read, or is not whole SPIR-V words).
    data: Option<Option<Vec<u8>>>,
    logged: bool,
    /// Its line about `DM_COMPAT_SKIP` was handed out.
    skip_said: bool,
}

#[derive(Default)]
struct State {
    /// Never removed from.
    rows: Vec<Entry>,
    /// The kits loaded, by `from`.
    loaded: Vec<String>,
    /// Each id's first row.
    ids: HashMap<String, usize>,
    facts: Option<Facts>,
    off: bool,
    skip: Vec<String>,
    /// Indices into `rows` of the rows applied now, and those of them not logged yet.
    applied: Vec<usize>,
    unlogged: VecDeque<usize>,
    /// Lines not yet handed out: skipped lines and files.
    pending: VecDeque<String>,
    /// Skip ids no row has that were logged.
    unknown_said: Vec<String>,
    /// `DM_VK_SPV_OVERRIDE`: each pair's original and patched bytes, none where a file was not read.
    overrides: Vec<Option<(Vec<u8>, Vec<u8>)>>,
    /// Switches `pn_compat_apply_switches` set or left to the player.
    decided: Vec<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
/// The applied `draw_skip` keys, sorted: a draw takes only a read lock, and nothing without any.
static DRAW: RwLock<Vec<u64>> = RwLock::new(Vec::new());
static ANY_DRAW: AtomicBool = AtomicBool::new(false);
/// A `DM_VK_SPV_OVERRIDE` pair or an applied `spv_replace` row with a folder: `pn_compat_spirv` looks at modules only then.
static ANY_SPV: AtomicBool = AtomicBool::new(false);
/// Replacements logged (the first 8 of each kind).
static OVERRIDE_LOGS: AtomicU32 = AtomicU32::new(0);
static REPLACE_LOGS: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" {
    fn malloc(n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn refresh(s: &mut State) {
    s.applied = match (s.off, s.facts.as_ref()) {
        (false, Some(f)) => {
            let skip: Vec<&str> = s.skip.iter().map(String::as_str).collect();
            let day = today();
            (0..s.rows.len())
                .filter(|&i| applies(&s.rows[i].row, f, day, &skip))
                .collect()
        }
        _ => Vec::new(),
    };
    s.unlogged = s
        .applied
        .iter()
        .copied()
        .filter(|&i| !s.rows[i].logged)
        .collect();
    let mut keys: Vec<u64> = s
        .applied
        .iter()
        .filter_map(|&i| match s.rows[i].row.effect {
            Effect::DrawSkip(k) => Some(k),
            _ => None,
        })
        .collect();
    keys.sort_unstable();
    ANY_DRAW.store(!keys.is_empty(), Ordering::Release);
    *DRAW.write().unwrap_or_else(|e| e.into_inner()) = keys;
    spv_flag(s);
}

fn spv_flag(s: &State) {
    let rows = s.applied.iter().any(|&i| {
        matches!(s.rows[i].row.effect, Effect::SpvReplace(_)) && s.rows[i].path.is_some()
    });
    let pairs = s.overrides.iter().any(Option::is_some);
    ANY_SPV.store(rows || pairs, Ordering::Release);
}

/// The next line about `DM_COMPAT_SKIP`: a row it turns off (one that matches the device), or an id no row has.
fn skip_line(s: &mut State) -> Option<String> {
    let f = s.facts.clone().filter(|_| !s.off)?;
    for id in s.skip.clone() {
        let mut any = false;
        for e in s.rows.iter_mut().filter(|e| e.row.id == id) {
            any = true;
            if !e.skip_said && e.row.when.holds(&f) {
                e.skip_said = true;
                return Some(format!(
                    "compat {id}: turned off by DM_COMPAT_SKIP ({})",
                    e.from
                ));
            }
        }
        if !any && !s.unknown_said.contains(&id) {
            s.unknown_said.push(id.clone());
            return Some(format!(
                "compat: DM_COMPAT_SKIP names {id}, which no loaded row has"
            ));
        }
    }
    None
}

/// Null or empty: none.
///
/// # Safety
/// `p` must be null or NUL-terminated.
unsafe fn cstr(p: *const c_char) -> Option<String> {
    // SAFETY: NUL-terminated per contract.
    (!p.is_null())
        .then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

/// Copies `t` NUL-terminated into `out` (cut at a character boundary to fit `n`); returns the bytes written.
///
/// # Safety
/// `out` must be writable for `n` bytes, `n` >= 1.
unsafe fn put(t: &str, out: *mut c_char, n: usize) -> usize {
    let mut len = t.len().min(n - 1);
    while !t.is_char_boundary(len) {
        len -= 1;
    }
    // SAFETY: `len` + 1 <= `n` bytes, writable per contract; `t` does not overlap `out`.
    unsafe {
        std::ptr::copy_nonoverlapping(t.as_ptr(), out.cast::<u8>(), len);
        *out.add(len) = 0;
    }
    len
}

/// Adds a `compat.tsv`'s rows: `from` names its kit in the log, `dir` is the kit's folder (null: none, and its
/// `spv_replace` rows replace nothing). Each skipped line, a second load of the same `from` and an id another kit has
/// too become log lines (`pn_compat_line`). The text ends at its first NUL. Returns the rows kept.
///
/// # Safety
/// `text`, `from` and `dir` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_load(
    text: *const c_char,
    from: *const c_char,
    dir: *const c_char,
) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if text.is_null() {
            return 0;
        }
        // SAFETY: null or NUL-terminated per contract.
        let (from, dir) = unsafe { (cstr(from), cstr(dir)) };
        let from = from.unwrap_or_else(|| "?".to_string());
        let mut s = state();
        if s.loaded.contains(&from) {
            s.pending
                .push_back(format!("compat {from}: already loaded; skipped"));
            return 0;
        }
        // SAFETY: non-null and NUL-terminated per contract.
        let t = match unsafe { CStr::from_ptr(text) }.to_str() {
            Ok(t) => t,
            Err(e) => {
                let at = e.valid_up_to();
                s.pending
                    .push_back(format!("compat {from}: not UTF-8 (byte {at}); skipped"));
                return 0;
            }
        };
        s.loaded.push(from.clone());
        let (rows, problems) = parse(t);
        s.pending.extend(
            problems
                .into_iter()
                .map(|p| format!("compat {from}: {p}; skipped")),
        );
        let kept = rows.len() as u32;
        for row in rows {
            let i = s.rows.len();
            if let Some(&first) = s.ids.get(&row.id) {
                let other = s.rows[first].from.clone();
                s.pending.push_back(format!(
                    "compat {from}: line {}: id '{}' is also in {other}",
                    row.line, row.id
                ));
            } else {
                s.ids.insert(row.id.clone(), i);
            }
            let path = match (&row.effect, &dir) {
                (Effect::SpvReplace(file), Some(d)) => {
                    Some(format!("{}/{file}", d.trim_end_matches('/')))
                }
                _ => None,
            };
            s.rows.push(Entry {
                row,
                from: from.clone(),
                path,
                data: None,
                logged: false,
                skip_said: false,
            });
        }
        refresh(&mut s);
        kept
    }))
    .unwrap_or(0)
}

/// The launcher's variable naming the signed kits' tables, which the core hands to [`pn_compat_load_kits`].
pub const PN_COMPAT_KITS_ENV: &str = "DM_COMPAT_KITS";
/// The largest `compat.tsv` [`pn_compat_load_kits`] reads: a fix table is a few lines.
const KIT_TABLE_MAX: u64 = 4 << 20;

/// Loads the tables the launcher names in `DM_COMPAT_KITS` (`PnkStore.compat`: only signed kits', the game's kit first, then the
/// `fixes` kit): `<from>=<folder>` entries separated by `;`, each folder a kit's `compat/` with its `compat.tsv` and the `.spv` files
/// its rows name. Each goes to [`pn_compat_load`] with its `from` and folder; an entry that is not `<from>=<folder>` and a table that
/// cannot be read become log lines (`pn_compat_line`). The core calls it once with `DM_COMPAT_KITS`, before `pn_compat_enable`,
/// `pn_compat_facts` and any device. Returns the rows kept.
///
/// # Safety
/// `spec` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_load_kits(spec: *const c_char) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null or NUL-terminated per contract.
        let Some(spec) = (unsafe { cstr(spec) }) else {
            return 0;
        };
        let mut kept = 0;
        for entry in spec.split(';').filter(|e| !e.is_empty()) {
            let Some((from, dir)) = entry
                .split_once('=')
                .filter(|(f, d)| !f.is_empty() && !d.is_empty())
            else {
                state().pending.push_back(format!(
                    "compat: DM_COMPAT_KITS entry '{entry}' is not <from>=<folder>; skipped"
                ));
                continue;
            };
            let path = std::path::Path::new(dir).join("compat.tsv");
            let text = std::fs::metadata(&path)
                .map_err(|e| e.to_string())
                .and_then(|m| {
                    if m.len() > KIT_TABLE_MAX {
                        Err(format!("larger than {} MiB", KIT_TABLE_MAX >> 20))
                    } else {
                        std::fs::read(&path).map_err(|e| e.to_string())
                    }
                });
            let made =
                text.and_then(|t| CString::new(t).map_err(|_| "holds a NUL byte".to_string()));
            let (Ok(text), Ok(from_c), Ok(dir_c)) = (made, CString::new(from), CString::new(dir))
            else {
                state().pending.push_back(format!(
                    "compat {from}: {} cannot be read; skipped",
                    path.display()
                ));
                continue;
            };
            // SAFETY: three NUL-terminated strings that live through the call.
            kept += unsafe { pn_compat_load(text.as_ptr(), from_c.as_ptr(), dir_c.as_ptr()) };
        }
        kept
    }))
    .unwrap_or(0)
}

/// The running device; `tag` null or empty = the system driver, `title` 0 = none. Rows apply from this call on.
///
/// # Safety
/// `tag` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_facts(
    vendor: u32,
    device: u32,
    driver_id: u32,
    driver_version: u32,
    tag: *const c_char,
    title: u64,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let f = Facts {
            vendor,
            device,
            driver_id,
            driver_version,
            // SAFETY: null or NUL-terminated per contract.
            driver_tag: unsafe { cstr(tag) },
            title: (title != 0).then_some(title),
        };
        let mut s = state();
        s.facts = Some(f);
        refresh(&mut s);
    }));
}

/// `on` = `DM_COMPAT` (false: no row applies); `skip` = `DM_COMPAT_SKIP`, row ids separated by commas, or null.
///
/// # Safety
/// `skip` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_enable(on: bool, skip: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null or NUL-terminated per contract.
        let skip = unsafe { cstr(skip) }.unwrap_or_default();
        let mut s = state();
        s.off = !on;
        s.skip = skip
            .split(',')
            .map(|i| i.trim().to_string())
            .filter(|i| !i.is_empty())
            .collect();
        refresh(&mut s);
    }));
}

/// The value an applied row sets for the switch `name` (the first such row, in the order loaded), NUL-terminated in
/// `out`; false when none sets it or it does not fit in `n` bytes. The config layer applies it only when the player did
/// not set the switch.
///
/// # Safety
/// `name` must be null or NUL-terminated; `out` null or writable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_switch(name: *const c_char, out: *mut c_char, n: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null or NUL-terminated per contract.
        let Some(name) = (unsafe { cstr(name) }) else {
            return false;
        };
        if out.is_null() {
            return false;
        }
        let s = state();
        let found = s.applied.iter().find_map(|&i| match &s.rows[i].row.effect {
            Effect::Switch(k, v) if *k == name => Some(v.clone()),
            _ => None,
        });
        match found {
            // SAFETY: `out` is non-null and writable for `n` bytes per contract; `n` > the value's length.
            Some(v) if v.len() < n => unsafe { put(&v, out, n) == v.len() },
            _ => false,
        }
    }))
    .unwrap_or(false)
}

/// `DM_VK_SPV_OVERRIDE`: `<original.spv>:<patched.spv>[,...]`, up to 4 pairs (null, empty or 2048 bytes and more: none).
/// Both files are read now; from then on a module whose bytes are the original file's is replaced by the patched one
/// (`pn_compat_spirv`). A second call replaces the pairs.
///
/// # Safety
/// `spec` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_overrides(spec: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null or NUL-terminated per contract.
        let spec = unsafe { cstr(spec) }
            .filter(|s| s.len() < 2048)
            .unwrap_or_default();
        let mut pairs = Vec::new();
        let tokens = spec.split(',').filter_map(|t| t.split_once(':'));
        for (n, (orig, patched)) in tokens.take(4).enumerate() {
            let read = |p: &str| std::fs::read(p).ok().filter(|b| !b.is_empty());
            let (o, p) = (read(orig), read(patched));
            let (no, np) = (
                o.as_ref().map_or(0, Vec::len),
                p.as_ref().map_or(0, Vec::len),
            );
            let pair = o.zip(p);
            if pair.is_some() {
                eprintln!("[dm] spv override {n}: on (original {no} bytes, patched {np} bytes)");
            } else {
                eprintln!(
                    "[dm] [RED] spv override {n}: files not read (original {no} bytes, patched {np} bytes)"
                );
            }
            pairs.push(pair);
        }
        let mut s = state();
        s.overrides = pairs;
        spv_flag(&s);
    }));
}

/// What [`pn_compat_spirv`] would put in the place of a module's `bytes`; `None` leaves the module.
pub fn spirv_replacement(bytes: &[u8]) -> Option<Vec<u8>> {
    if !ANY_SPV.load(Ordering::Acquire) {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| replacement(bytes)))
        .ok()
        .flatten()
}

/// The SPIR-V to use for a module the replay unpacked: `w` itself (`*nbytes` bytes, from `malloc`), or a new `malloc`
/// buffer (`w` freed, `*nbytes` its size) with the patched file of a `DM_VK_SPV_OVERRIDE` pair whose original is these
/// bytes, else with the file of an applied `spv_replace` row whose `spv_hash` is these bytes' SHA-256 (read from its kit
/// once). Without pairs and such rows: one atomic load, no hashing.
///
/// # Safety
/// `w` must be null or a `malloc` buffer of `*nbytes` bytes; `nbytes` null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_spirv(w: *mut u32, nbytes: *mut usize) -> *mut u32 {
    if !ANY_SPV.load(Ordering::Acquire) || w.is_null() || nbytes.is_null() {
        return w;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `w` holds `*nbytes` bytes per contract.
        let bytes = unsafe { std::slice::from_raw_parts(w.cast::<u8>(), *nbytes) };
        let Some(new) = replacement(bytes) else {
            return w;
        };
        // SAFETY: plain allocation; on failure the module stays as it was.
        let o = unsafe { malloc(new.len()) }.cast::<u8>();
        if o.is_null() {
            return w;
        }
        // SAFETY: `o` holds `new.len()` bytes; `w` is the caller's `malloc` buffer, not used after this.
        unsafe {
            std::ptr::copy_nonoverlapping(new.as_ptr(), o, new.len());
            free(w.cast());
            *nbytes = new.len();
        }
        o.cast()
    }))
    .unwrap_or(w)
}

/// The bytes to use in place of `bytes`, if any (see `pn_compat_spirv`).
fn replacement(bytes: &[u8]) -> Option<Vec<u8>> {
    let rows = {
        let s = state();
        let pair = s.overrides.iter().enumerate().find_map(|(i, p)| {
            p.as_ref()
                .filter(|(o, _)| o.as_slice() == bytes)
                .map(|(o, p)| (i, o.len(), p.clone()))
        });
        if let Some((i, no, p)) = pair {
            if OVERRIDE_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
                eprintln!(
                    "[dm] spv override: a module replaced by patched file {i} ({no} -> {} bytes)",
                    p.len()
                );
            }
            return Some(p);
        }
        s.applied
            .iter()
            .any(|&i| matches!(s.rows[i].row.effect, Effect::SpvReplace(_)))
    };
    if !rows {
        return None;
    }
    // Hashed without the lock: modules are unpacked on several threads at once.
    let hash: [u8; 32] = Sha256::digest(bytes).into();
    let mut s = state();
    let i = s.applied.iter().copied().find(|&i| {
        let e = &s.rows[i];
        matches!(e.row.effect, Effect::SpvReplace(_))
            && e.path.is_some()
            && e.row.when.spv_hash == Some(hash)
    })?;
    let e = &mut s.rows[i];
    let path = e.path.clone().unwrap_or_default();
    let data = e.data.get_or_insert_with(|| {
        let d = std::fs::read(&path)
            .ok()
            .filter(|d| !d.is_empty() && d.len() % 4 == 0);
        if d.is_none() {
            eprintln!(
                "[dm] [RED] compat {}: {path} not read or not SPIR-V words; the module is kept",
                e.row.id
            );
        }
        d
    });
    let new = data.clone()?;
    if REPLACE_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
        eprintln!(
            "[dm] compat {}: a module replaced by {path} ({} -> {} bytes)",
            e.row.id,
            bytes.len(),
            new.len()
        );
    }
    Some(new)
}

/// rt-config's `pn_rt_env_get`: a switch's value, or null when it is not set.
pub type PnCompatGetFn = Option<unsafe extern "C" fn(*const c_char) -> *const c_char>;
/// rt-config's `pn_rt_env_set_override` (or a C function that calls it).
pub type PnCompatSetFn = Option<unsafe extern "C" fn(*const c_char, *const c_char)>;

/// Sets each switch an applied row sets (the first such row of a switch, in the order loaded) through `set` (rt-config's
/// `pn_rt_env_set_override`), unless `get` (`pn_rt_env_get`) finds it set: the player's setting wins, with a log line.
/// Returns the switches set; the config is then read again by the caller.
///
/// # Safety
/// `get` and `set` must be null or take and return NUL-terminated strings (or null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_apply_switches(get: PnCompatGetFn, set: PnCompatSetFn) -> u32 {
    let (Some(get), Some(set)) = (get, set) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let mut s = state();
        let mut seen: Vec<String> = Vec::new();
        let mut todo = Vec::new();
        for &i in &s.applied {
            if let Effect::Switch(k, v) = &s.rows[i].row.effect
                && !seen.contains(k)
            {
                seen.push(k.clone());
                todo.push((s.rows[i].row.id.clone(), k.clone(), v.clone()));
            }
        }
        let mut n = 0;
        for (id, k, v) in todo {
            let (Ok(ck), Ok(cv)) = (CString::new(k.as_str()), CString::new(v)) else {
                continue;
            };
            if s.decided.contains(&k) {
                continue;
            }
            // SAFETY: NUL-terminated strings per contract of `get` and `set`.
            // an empty value is unset for rt-config too
            let held = unsafe { get(ck.as_ptr()) };
            // SAFETY: a NUL-terminated string or null per contract of `get`.
            if held.is_null() || unsafe { *held } == 0 {
                // SAFETY: as above.
                unsafe { set(ck.as_ptr(), cv.as_ptr()) };
                n += 1;
            } else {
                s.pending
                    .push_back(format!("compat {id}: {k} left as the player set it"));
            }
            s.decided.push(k);
        }
        n
    }))
    .unwrap_or(0)
}

/// Whether draws with the pixel shader key `key` are skipped. A load when no applied row skips draws, else a read lock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compat_draw_skip(key: u64) -> bool {
    if !ANY_DRAW.load(Ordering::Acquire) {
        return false;
    }
    catch_unwind(|| {
        DRAW.read()
            .unwrap_or_else(|e| e.into_inner())
            .binary_search(&key)
            .is_ok()
    })
    .unwrap_or(false)
}

/// The next log line, NUL-terminated in `out` (cut to fit `n`): first the skipped lines and files, then each applied
/// row once (in the order loaded), then the rows `DM_COMPAT_SKIP` turns off and the ids it names that no row has.
/// Returns its bytes; 0 when none is left (or `out` is null or `n` < 2).
///
/// # Safety
/// `out` must be null or writable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compat_line(out: *mut c_char, n: usize) -> usize {
    if out.is_null() || n < 2 {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut s = state();
        let line = if let Some(l) = s.pending.pop_front() {
            l
        } else if let Some(i) = s.unlogged.pop_front() {
            s.rows[i].logged = true;
            log_line(&s.rows[i].row, &s.rows[i].from, today())
        } else {
            let Some(l) = skip_line(&mut s) else {
                return 0;
            };
            l
        };
        // SAFETY: `out` is non-null and writable for `n` >= 2 bytes per contract.
        unsafe { put(&line, out, n) }
    }))
    .unwrap_or(0)
}
