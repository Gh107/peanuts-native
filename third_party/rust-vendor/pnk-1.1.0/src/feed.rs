// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Signed `.pnk` community/official feed verification and epoch-window diffing.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use ed25519_dalek::{Signature, VerifyingKey};
use pnk_format::{BuildStatus, KitManifest};
use serde::{Deserialize, Serialize};

/// Top-level JSON manifest describing available `.pnk` kits on a feed channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawManifest")]
#[non_exhaustive]
pub struct PnkFeedManifest {
    pub version: u32,
    pub channel: String,
    pub generated_at: String,
    /// Grows with every feed, so a reader can refuse one older than it has seen. 0 in a feed from before the field.
    #[serde(skip_serializing_if = "is_zero")]
    pub serial: u64,
    pub kits: Vec<PnkFeedEntry>,
    /// Entries that could not be read. They are not part of the file.
    #[serde(skip_serializing)]
    pub skipped: Vec<SkippedKit>,
}

/// A feed entry this library cannot use, and why. The others are not affected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SkippedKit {
    /// The entry's title ID as the feed has it, empty when it has none.
    pub title_id: String,
    pub reason: String,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Deserialize)]
struct RawManifest {
    version: u32,
    channel: String,
    generated_at: String,
    #[serde(default)]
    serial: u64,
    kits: Vec<serde_json::Value>,
}

impl PnkFeedManifest {
    /// A feed to write.
    pub fn new(
        channel: impl Into<String>,
        generated_at: impl Into<String>,
        serial: u64,
        kits: Vec<PnkFeedEntry>,
    ) -> Self {
        Self {
            version: 1,
            channel: channel.into(),
            generated_at: generated_at.into(),
            serial,
            kits,
            skipped: Vec::new(),
        }
    }
}

impl From<RawManifest> for PnkFeedManifest {
    fn from(raw: RawManifest) -> Self {
        let (mut kits, mut skipped) = (Vec::with_capacity(raw.kits.len()), Vec::new());
        for v in raw.kits {
            let title_id = v.get("title_id").and_then(|t| t.as_str()).unwrap_or("").to_string();
            match serde_json::from_value(v) {
                Ok(kit) => kits.push(kit),
                Err(e) => skipped.push(SkippedKit {
                    title_id,
                    reason: e.to_string(),
                }),
            }
        }
        Self {
            version: raw.version,
            channel: raw.channel,
            generated_at: raw.generated_at,
            serial: raw.serial,
            kits,
            skipped,
        }
    }
}

/// Well-known cross-game fix kit ID accepted in signed feeds alongside 16-hex title IDs.
pub const FIXES_KIT_ID: &str = "fixes";

/// Single kit advertisement inside a [`PnkFeedManifest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PnkFeedEntry {
    pub title_id: String,
    pub name: String,
    pub kit_version: String,
    pub tier: String,
    pub engine_baseline: u32,
    pub core_api: u32,
    pub sha256: String,
    pub download_url: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// App features this version does not work without. Absent in a feed from before the field: `min_app_version` decides then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Vec<String>>,
    /// How far each game version of the kit was played ([`KitBuild`]). Absent in a feed from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<Vec<KitBuild>>,
    /// Earlier versions: for apps that cannot use this one, and for a player who wants one back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub older: Vec<OlderKit>,
    /// What this version and the ones before it changed, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<KitChanges>,
}

/// An earlier version of a kit that can still be had.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OlderKit {
    pub kit_version: String,
    pub engine_baseline: u32,
    pub core_api: u32,
    pub sha256: String,
    pub download_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Vec<String>>,
    /// How far each game version of the kit was played ([`KitBuild`]). Absent in a feed from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<Vec<KitBuild>>,
}

/// One game version a kit builds and how far it was played with that kit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct KitBuild {
    pub version: String,
    /// In a feed, a status this library does not know counts as untested.
    #[serde(with = "build_status")]
    pub status: BuildStatus,
    /// The same by GPU and driver, as far as anyone tried.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<KitGpu>,
}

/// How far one game version was played on one GPU with one kind of driver.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct KitGpu {
    /// The model as [`crate::gpu_name`] writes it.
    pub gpu: String,
    /// One of [`crate::GPU_GROUPS`], or a later one.
    pub group: String,
    /// One of [`crate::DRIVER_KINDS`], or a later one.
    pub driver: String,
    #[serde(with = "build_status")]
    pub status: BuildStatus,
    /// The day and the app of the run that decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tested_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
}

impl KitBuild {
    pub fn new(version: impl Into<String>, status: BuildStatus) -> Self {
        Self {
            version: version.into(),
            status,
            gpus: Vec::new(),
        }
    }

    /// The game versions of a kit, in `kit.toml`'s order.
    pub fn of(m: &KitManifest) -> Vec<Self> {
        m.build_order
            .iter()
            .filter_map(|v| m.builds.get(v))
            .map(|b| Self::new(b.version.clone(), b.status))
            .collect()
    }
}

mod build_status {
    use pnk_format::BuildStatus;
    use serde::{Deserialize as _, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(s: &BuildStatus, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(s.as_str())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BuildStatus, D::Error> {
        let s = String::deserialize(d)?;
        Ok(BuildStatus::parse(&s).unwrap_or(BuildStatus::Untested))
    }
}

/// One version's lines for players.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct KitChanges {
    pub version: String,
    pub date: String,
    pub lines: Vec<ChangeLine>,
}

/// One change: its kind (`new`, `fixed`, `changed`, ...), what players get, and the GitHub logins of who made it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ChangeLine {
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
}

/// What the running app supports. With `features`, an entry's `needs` decide and its `min_app_version` is only words for
/// players; an entry without `needs`, or an app that gives no features, falls back to `version`.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct AppSupport<'a> {
    pub epoch_floor: u32,
    pub epoch_current: u32,
    pub features: Option<&'a [&'a str]>,
    pub version: Option<&'a str>,
}

impl<'a> AppSupport<'a> {
    /// An app with these epochs and features; its version stays unsaid.
    pub fn new(epoch_floor: u32, epoch_current: u32, features: &'a [&'a str]) -> Self {
        Self {
            epoch_floor,
            epoch_current,
            features: Some(features),
            version: None,
        }
    }
}

/// Local installed kit state supplied by the launcher or CLI for feed diffing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InstalledKitState {
    pub title_id: String,
    pub kit_version: String,
    pub sha256: String,
    pub engine_baseline: u32,
}

impl InstalledKitState {
    pub fn new(
        title_id: impl Into<String>,
        kit_version: impl Into<String>,
        sha256: impl Into<String>,
        engine_baseline: u32,
    ) -> Self {
        Self {
            title_id: title_id.into(),
            kit_version: kit_version.into(),
            sha256: sha256.into(),
            engine_baseline,
        }
    }
}

/// Classification of a feed entry relative to local installed state and engine epoch bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FeedActionKind {
    Install,
    Update,
    UpToDate,
    IncompatibleEpoch,
    RequiresNewerApp,
    DowngradeBlocked,
}

/// Evaluated action record for a single feed kit entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FeedAction {
    pub title_id: String,
    pub name: String,
    pub kit_version: String,
    pub tier: String,
    pub engine_baseline: u32,
    pub core_api: u32,
    pub sha256: String,
    pub download_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub action: FeedActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How far each game version of the kit was played ([`KitBuild`]). Absent in a feed from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<Vec<KitBuild>>,
    /// Every version the feed has, newest first. The entry itself is the first of them this app can use, or the newest when it
    /// can use none.
    #[serde(default)]
    pub versions: Vec<KitVersion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<KitChanges>,
}

/// One version of a kit, as the running app sees it. One it cannot use yet can be fetched ahead, for the app that will.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct KitVersion {
    pub kit_version: String,
    pub engine_baseline: u32,
    pub sha256: String,
    pub download_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    pub usable: bool,
    /// The features this app lacks; empty when something else stands in the way (`reason`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How far each game version of the kit was played ([`KitBuild`]). Absent in a feed from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<Vec<KitBuild>>,
}

/// Pure evaluation report produced by [`filter_and_diff_feed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FeedEvaluationReport {
    pub channel: String,
    pub generated_at: String,
    #[serde(default)]
    pub serial: u64,
    pub entries: Vec<FeedAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedKit>,
}

/// Full JSON response payload returned by [`verify_and_filter_feed`] and JNI/CLI wrappers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FeedVerificationResult {
    pub ok: bool,
    pub error: Option<String>,
    pub signature_verified: bool,
    pub channel: String,
    pub generated_at: String,
    #[serde(default)]
    pub serial: u64,
    pub entries: Vec<FeedAction>,
    /// Entries of the feed left out because they cannot be read or used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedKit>,
}

fn is_exact_hex(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_feed_kit_id(s: &str) -> bool {
    is_exact_hex(s, 16) || s.eq_ignore_ascii_case(FIXES_KIT_ID)
}

fn normalize_feed_kit_id(s: &str) -> String {
    if s.eq_ignore_ascii_case(FIXES_KIT_ID) {
        FIXES_KIT_ID.to_string()
    } else {
        s.to_ascii_uppercase()
    }
}

/// A number of a version as its digits without leading zeros: ordered by length, then as text. No size limit.
type Digits = (usize, String);

fn digits(s: &str) -> Option<Digits> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| {
        let d = s.trim_start_matches('0');
        (d.len(), d.to_string())
    })
}

/// One dot-separated part of a pre-release: a number is below a word.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PrePart {
    Number(Digits),
    Word(String),
}

/// A version's place in the order of SemVer: its numbers (any count, missing ones are 0), then a pre-release below the release
/// itself. A build part (`+...`) does not count.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct VersionKey {
    numbers: Vec<Digits>,
    release: bool,
    pre: Vec<PrePart>,
}

impl VersionKey {
    fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim();
        let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
        let t = t.split_once('+').map_or(t, |(v, _build)| v);
        let (core, pre) = match t.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (t, None),
        };
        let mut numbers = core.split('.').map(digits).collect::<Option<Vec<_>>>()?;
        while numbers.last().is_some_and(|d| d.0 == 0) {
            numbers.pop();
        }
        let part = |p: &str| match digits(p) {
            Some(d) => Some(PrePart::Number(d)),
            None if p.is_empty() => None,
            None => Some(PrePart::Word(p.to_string())),
        };
        Some(Self {
            numbers,
            release: pre.is_none(),
            pre: pre.map_or(Some(Vec::new()), |p| p.split('.').map(part).collect())?,
        })
    }
}

/// Orders two versions as SemVer does, with any count of numbers. What is no version comes before every version.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    VersionKey::parse(a).cmp(&VersionKey::parse(b))
}

fn is_valid_rfc3339_timestamp(raw: &str) -> bool {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() < 20 {
        return false;
    }
    let digit_at = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let parse_two = |i: usize| -> Option<u32> {
        if digit_at(i) && digit_at(i + 1) {
            Some(u32::from(b[i] - b'0') * 10 + u32::from(b[i + 1] - b'0'))
        } else {
            None
        }
    };
    if !(0..4).all(digit_at)
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return false;
    }
    let Some(month) = parse_two(5) else {
        return false;
    };
    let Some(day) = parse_two(8) else {
        return false;
    };
    let Some(hour) = parse_two(11) else {
        return false;
    };
    let Some(min) = parse_two(14) else {
        return false;
    };
    let Some(sec) = parse_two(17) else {
        return false;
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return false;
    }
    let mut i = 19usize;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if i == b.len() - 1 && matches!(b[i], b'Z' | b'z') {
        return true;
    }
    if i + 6 == b.len() && matches!(b[i], b'+' | b'-') && b[i + 3] == b':' {
        if let (Some(oh), Some(om)) = (parse_two(i + 1), parse_two(i + 4)) {
            return oh <= 23 && om <= 59;
        }
    }
    false
}

fn decode_fixed_hex<const N: usize>(raw_hex: &str, label: &str) -> Result<[u8; N], String> {
    let trimmed = raw_hex.trim();
    let decoded = hex::decode(trimmed).map_err(|e| format!("invalid {label} hex: {e}"))?;
    if decoded.len() != N {
        return Err(format!(
            "invalid {label} length: expected {N} bytes ({} hex chars), got {} bytes",
            N * 2,
            decoded.len()
        ));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&decoded);
    Ok(out)
}

/// Verifies a raw feed payload against an Ed25519 hex signature and public key using strict verification.
pub fn verify_feed_signature(feed_bytes: &[u8], sig_hex: &str, pubkey_hex: &str) -> Result<(), String> {
    let sig_bytes = decode_fixed_hex::<64>(sig_hex, "signature")?;
    let pk_bytes = decode_fixed_hex::<32>(pubkey_hex, "public key")?;
    let verifying_key = VerifyingKey::from_bytes(&pk_bytes).map_err(|e| format!("invalid Ed25519 public key: {e}"))?;
    let signature = Signature::from_bytes(&sig_bytes);
    verifying_key
        .verify_strict(feed_bytes, &signature)
        .map_err(|e| format!("feed signature verification failed: {e}"))
}

/// Validates a parsed feed manifest and classifies each entry against `installed` and `[epoch_floor..=epoch_current]`.
pub fn filter_and_diff_feed(
    manifest: &PnkFeedManifest,
    installed: &[InstalledKitState],
    epoch_floor: u32,
    epoch_current: u32,
) -> Result<FeedEvaluationReport, String> {
    filter_and_diff_feed_for_app(manifest, installed, epoch_floor, epoch_current, None)
}

/// As [`filter_and_diff_feed`], with the running `app_version` checked against each entry's `min_app_version`.
pub fn filter_and_diff_feed_for_app(
    manifest: &PnkFeedManifest,
    installed: &[InstalledKitState],
    epoch_floor: u32,
    epoch_current: u32,
    app_version: Option<&str>,
) -> Result<FeedEvaluationReport, String> {
    let app = AppSupport {
        epoch_floor,
        epoch_current,
        version: app_version,
        ..AppSupport::default()
    };
    evaluate_feed(manifest, installed, &app)
}

/// Why an app cannot use a kit version.
struct Blocked {
    action: FeedActionKind,
    missing: Vec<String>,
    reason: String,
}

fn blocked(
    baseline: u32,
    needs: Option<&[String]>,
    min_app_version: Option<&str>,
    app: &AppSupport<'_>,
) -> Option<Blocked> {
    let no = |action, missing, reason| {
        Some(Blocked {
            action,
            missing,
            reason,
        })
    };
    if baseline < app.epoch_floor {
        let why = format!("engine_baseline {baseline} is below floor {}", app.epoch_floor);
        return no(FeedActionKind::IncompatibleEpoch, Vec::new(), why);
    }
    if baseline > app.epoch_current {
        let why = format!("engine_baseline {baseline} is above current {}", app.epoch_current);
        return no(FeedActionKind::IncompatibleEpoch, Vec::new(), why);
    }
    if let (Some(needs), Some(have)) = (needs, app.features) {
        let missing: Vec<String> = needs.iter().filter(|n| !have.contains(&n.as_str())).cloned().collect();
        if missing.is_empty() {
            return None;
        }
        let why = format!("the app lacks {}", missing.join(", "));
        return no(FeedActionKind::RequiresNewerApp, missing, why);
    }
    let (Some(cur), Some(min)) = (app.version, min_app_version) else {
        return None;
    };
    if min.trim().is_empty() {
        return None;
    }
    let why = match (VersionKey::parse(cur), VersionKey::parse(min)) {
        (Some(c), Some(m)) if c >= m => return None,
        (Some(_), Some(_)) => format!("requires app version {min} (running {cur})"),
        _ => format!("cannot compare min_app_version {min:?} against running {cur:?}"),
    };
    no(FeedActionKind::RequiresNewerApp, Vec::new(), why)
}

fn check_release(version: &str, sha256: &str, url: &str, needs: Option<&[String]>) -> Result<(), String> {
    if version.trim().is_empty() {
        return Err("empty kit_version".into());
    }
    if !is_exact_hex(sha256, 64) {
        return Err(format!("sha256 {sha256:?} is not 64 hex characters"));
    }
    let rest = url.trim().strip_prefix("https://").unwrap_or("");
    if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return Err(format!("download_url {url:?} is not an https:// address"));
    }
    pnk_format::check_needs(needs.unwrap_or_default())
}

fn check_entry(kit: &PnkFeedEntry) -> Result<(), String> {
    if !is_valid_feed_kit_id(&kit.title_id) {
        return Err(format!("title_id is neither 16 hex characters nor {FIXES_KIT_ID:?}"));
    }
    if kit.tier.trim().is_empty() {
        return Err("empty tier".into());
    }
    check_release(&kit.kit_version, &kit.sha256, &kit.download_url, kit.needs.as_deref())
}

/// Says for each kit of a feed what this app can do with it: the newest version it can use, against what is installed, and the
/// newest of all when that is another. An entry with a mistake is left out and named in `skipped`; the feed itself is refused only
/// for a version, channel or date this library cannot read.
pub fn evaluate_feed(
    manifest: &PnkFeedManifest,
    installed: &[InstalledKitState],
    app: &AppSupport<'_>,
) -> Result<FeedEvaluationReport, String> {
    let (epoch_floor, epoch_current) = (app.epoch_floor, app.epoch_current);
    if manifest.version != 1 {
        return Err(format!(
            "unsupported feed manifest version {}; expected 1",
            manifest.version
        ));
    }
    if manifest.channel.trim().is_empty() {
        return Err("empty feed manifest channel".to_string());
    }
    if !is_valid_rfc3339_timestamp(&manifest.generated_at) {
        return Err(format!(
            "invalid feed generated_at timestamp {:?}",
            manifest.generated_at
        ));
    }
    if epoch_floor > epoch_current {
        return Err(format!("invalid epoch window [{epoch_floor}..={epoch_current}]"));
    }

    let mut installed_by_title: HashMap<String, &InstalledKitState> = HashMap::with_capacity(installed.len());
    for item in installed {
        // One this library does not know has no feed entry to compare with.
        installed_by_title.insert(normalize_feed_kit_id(&item.title_id), item);
    }

    let mut skipped = manifest.skipped.clone();
    let mut seen_titles: HashSet<String> = HashSet::with_capacity(manifest.kits.len());
    let mut entries = Vec::with_capacity(manifest.kits.len());
    for kit in &manifest.kits {
        let mut skip = |reason: String| {
            skipped.push(SkippedKit {
                title_id: kit.title_id.clone(),
                reason,
            });
        };
        if let Err(why) = check_entry(kit) {
            skip(why);
            continue;
        }
        let tid_key = normalize_feed_kit_id(&kit.title_id);
        if !seen_titles.insert(tid_key.clone()) {
            skip("the feed has this title_id twice, the first one counts".into());
            continue;
        }
        let tier_trimmed = kit.tier.trim();
        let mut all: Vec<OlderKit> = Vec::with_capacity(kit.older.len() + 1);
        for o in &kit.older {
            match check_release(&o.kit_version, &o.sha256, &o.download_url, o.needs.as_deref()) {
                Ok(()) => all.push(o.clone()),
                Err(why) => skip(format!("its earlier version {:?}: {why}", o.kit_version)),
            }
        }
        all.push(OlderKit {
            kit_version: kit.kit_version.clone(),
            engine_baseline: kit.engine_baseline,
            core_api: kit.core_api,
            sha256: kit.sha256.clone(),
            download_url: kit.download_url.clone(),
            min_app_version: kit.min_app_version.clone(),
            size: kit.size,
            needs: kit.needs.clone(),
            builds: kit.builds.clone(),
        });
        all.sort_by_cached_key(|v| std::cmp::Reverse(VersionKey::parse(&v.kit_version)));
        let mut stops: Vec<Option<Blocked>> = all
            .iter()
            .map(|v| blocked(v.engine_baseline, v.needs.as_deref(), v.min_app_version.as_deref(), app))
            .collect();
        let versions = all
            .iter()
            .zip(&stops)
            .map(|(v, stop)| KitVersion {
                kit_version: v.kit_version.clone(),
                engine_baseline: v.engine_baseline,
                sha256: v.sha256.clone(),
                download_url: v.download_url.clone(),
                size: v.size,
                min_app_version: v.min_app_version.clone(),
                usable: stop.is_none(),
                missing: stop.as_ref().map(|b| b.missing.clone()).unwrap_or_default(),
                reason: stop.as_ref().map(|b| b.reason.clone()),
                builds: v.builds.clone(),
            })
            .collect();
        let at = stops.iter().position(Option::is_none).unwrap_or(0);
        let (pick, stop) = (all.swap_remove(at), stops.swap_remove(at));

        let existing = installed_by_title.get(&tid_key).copied();
        let installed_version = existing.map(|i| i.kit_version.clone());
        let (action, reason) = if let Some(b) = stop {
            (b.action, Some(b.reason))
        } else if let Some(inst) = existing {
            if inst.kit_version == pick.kit_version && inst.sha256.eq_ignore_ascii_case(&pick.sha256) {
                (FeedActionKind::UpToDate, None)
            } else if pick.engine_baseline < inst.engine_baseline {
                (
                    FeedActionKind::DowngradeBlocked,
                    Some(format!(
                        "engine_baseline {} is lower than installed {}",
                        pick.engine_baseline, inst.engine_baseline
                    )),
                )
            } else if compare_versions(&pick.kit_version, &inst.kit_version) == Ordering::Less {
                (
                    FeedActionKind::DowngradeBlocked,
                    Some(format!(
                        "kit_version {} is older than installed {}",
                        pick.kit_version, inst.kit_version
                    )),
                )
            } else {
                (FeedActionKind::Update, None)
            }
        } else {
            (FeedActionKind::Install, None)
        };

        entries.push(FeedAction {
            title_id: kit.title_id.clone(),
            name: kit.name.clone(),
            kit_version: pick.kit_version,
            tier: tier_trimmed.to_string(),
            engine_baseline: pick.engine_baseline,
            core_api: pick.core_api,
            sha256: pick.sha256,
            download_url: pick.download_url,
            min_app_version: pick.min_app_version,
            size: pick.size,
            notes: kit.notes.clone(),
            action,
            installed_version,
            reason,
            builds: pick.builds,
            versions,
            changes: kit.changes.clone(),
        });
    }

    Ok(FeedEvaluationReport {
        channel: manifest.channel.clone(),
        generated_at: manifest.generated_at.clone(),
        serial: manifest.serial,
        entries,
        skipped,
    })
}

/// Verifies the Ed25519 signature, parses feed + installed JSON, and computes the diff report.
pub fn verify_and_filter_feed(
    feed_json: &str,
    sig_hex: &str,
    pubkey_hex: &str,
    installed_json: &str,
    epoch_floor: u32,
    epoch_current: u32,
) -> FeedVerificationResult {
    verify_and_filter_feed_for_app(
        feed_json,
        sig_hex,
        pubkey_hex,
        installed_json,
        epoch_floor,
        epoch_current,
        None,
    )
}

/// Verifies the Ed25519 signature, parses feed + installed JSON, and computes the diff report with an optional
/// running `app_version` check against each entry's `min_app_version`.
pub fn verify_and_filter_feed_for_app(
    feed_json: &str,
    sig_hex: &str,
    pubkey_hex: &str,
    installed_json: &str,
    epoch_floor: u32,
    epoch_current: u32,
    app_version: Option<&str>,
) -> FeedVerificationResult {
    let app = AppSupport {
        epoch_floor,
        epoch_current,
        version: app_version,
        ..AppSupport::default()
    };
    verify_and_evaluate_feed(feed_json, sig_hex, pubkey_hex, installed_json, &app)
}

/// Verifies the feed's Ed25519 signature, parses it and the installed kits, and evaluates it for `app` ([`evaluate_feed`]).
pub fn verify_and_evaluate_feed(
    feed_json: &str,
    sig_hex: &str,
    pubkey_hex: &str,
    installed_json: &str,
    app: &AppSupport<'_>,
) -> FeedVerificationResult {
    let fail = |error: String| FeedVerificationResult {
        error: Some(error),
        ..FeedVerificationResult::default()
    };
    if let Err(err) = verify_feed_signature(feed_json.as_bytes(), sig_hex, pubkey_hex) {
        return fail(err);
    }
    let fail = |error: String| FeedVerificationResult {
        signature_verified: true,
        ..fail(error)
    };
    let manifest: PnkFeedManifest = match serde_json::from_str(feed_json) {
        Ok(m) => m,
        Err(e) => return fail(format!("invalid feed JSON: {e}")),
    };
    let fail = |error: String| FeedVerificationResult {
        channel: manifest.channel.clone(),
        generated_at: manifest.generated_at.clone(),
        serial: manifest.serial,
        ..fail(error)
    };
    let installed: Vec<InstalledKitState> = match installed_json.trim() {
        "" => Vec::new(),
        text => match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return fail(format!("invalid installed kits JSON: {e}")),
        },
    };
    match evaluate_feed(&manifest, &installed, app) {
        Ok(report) => FeedVerificationResult {
            ok: true,
            error: None,
            signature_verified: true,
            channel: report.channel,
            generated_at: report.generated_at,
            serial: report.serial,
            entries: report.entries,
            skipped: report.skipped,
        },
        Err(err) => fail(err),
    }
}

/// JSON wrapper around [`verify_and_filter_feed`] suitable for JNI and CLI callers.
pub fn verify_and_filter_feed_json(
    feed_json: &str,
    sig_hex: &str,
    pubkey_hex: &str,
    installed_json: &str,
    epoch_floor: u32,
    epoch_current: u32,
) -> String {
    let res = verify_and_filter_feed(
        feed_json,
        sig_hex,
        pubkey_hex,
        installed_json,
        epoch_floor,
        epoch_current,
    );
    serde_json::to_string(&res).unwrap_or_else(|e| {
        format!(
            "{{\"ok\":false,\"error\":{},\"signature_verified\":false,\"channel\":\"\",\"generated_at\":\"\",\"entries\":[]}}",
            serde_json::to_string(&format!("serialization failed: {e}")).unwrap_or_else(|_| "\"error\"".to_string())
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn sample_manifest_json(version: u32) -> String {
        serde_json::json!({
            "version": version,
            "channel": "stable",
            "generated_at": "2026-12-14T00:00:00Z",
            "kits": [
                {
                    "title_id": "0100000000010000",
                    "name": "Odyssey",
                    "kit_version": "1.2.0",
                    "tier": "official",
                    "engine_baseline": 4,
                    "core_api": 2,
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "download_url": "https://kits.example/0100000000010000-1.2.0.pnk",
                    "min_app_version": "0.3.0"
                },
                {
                    "title_id": "0100000000020000",
                    "name": "Prime",
                    "kit_version": "2.0.0",
                    "tier": "trusted",
                    "engine_baseline": 3,
                    "core_api": 2,
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "download_url": "https://kits.example/0100000000020000-2.0.0.pnk"
                },
                {
                    "title_id": "0100000000030000",
                    "name": "Fresh",
                    "kit_version": "1.0.0",
                    "tier": "unsigned",
                    "engine_baseline": 2,
                    "core_api": 2,
                    "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                    "download_url": "https://kits.example/0100000000030000-1.0.0.pnk"
                },
                {
                    "title_id": "0100000000040000",
                    "name": "TooOld",
                    "kit_version": "0.9.0",
                    "tier": "official",
                    "engine_baseline": 1,
                    "core_api": 2,
                    "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                    "download_url": "https://kits.example/0100000000040000-0.9.0.pnk"
                },
                {
                    "title_id": "0100000000050000",
                    "name": "TooNew",
                    "kit_version": "3.0.0",
                    "tier": "official",
                    "engine_baseline": 99,
                    "core_api": 2,
                    "sha256": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                    "download_url": "https://kits.example/0100000000050000-3.0.0.pnk"
                }
            ]
        })
        .to_string()
    }

    /// The one reason a feed's evaluation leaves something out for.
    fn only_skip(m: &PnkFeedManifest) -> String {
        let report = filter_and_diff_feed(m, &[], 0, 4).unwrap();
        assert_eq!(report.skipped.len(), 1, "{:?}", report.skipped);
        report.skipped[0].reason.clone()
    }

    fn sign_feed(seed: &[u8; 32], payload: &[u8]) -> (String, String) {
        let sk = SigningKey::from_bytes(seed);
        let sig = sk.sign(payload);
        (hex::encode(sig.to_bytes()), hex::encode(sk.verifying_key().to_bytes()))
    }

    #[test]
    fn valid_signature_and_diff_actions_classify_correctly() {
        let feed_json = sample_manifest_json(1);
        let (sig_hex, pubkey_hex) = sign_feed(&[7u8; 32], feed_json.as_bytes());
        let installed_json = serde_json::json!([
            {
                "title_id": "0100000000010000",
                "kit_version": "1.2.0",
                "sha256": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "engine_baseline": 4
            },
            {
                "title_id": "0100000000020000",
                "kit_version": "1.9.0",
                "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
                "engine_baseline": 3
            }
        ])
        .to_string();

        let out_json = verify_and_filter_feed_json(&feed_json, &sig_hex, &pubkey_hex, &installed_json, 2, 4);
        let v: serde_json::Value = serde_json::from_str(&out_json).unwrap();
        assert_eq!(v["ok"], true);
        assert!(v["error"].is_null());
        assert_eq!(v["signature_verified"], true);
        assert_eq!(v["channel"], "stable");
        assert_eq!(v["generated_at"], "2026-12-14T00:00:00Z");

        let entries = v["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0]["action"], "up_to_date");
        assert_eq!(entries[0]["installed_version"], "1.2.0");
        assert_eq!(entries[1]["action"], "update");
        assert_eq!(entries[1]["installed_version"], "1.9.0");
        assert_eq!(entries[2]["action"], "install");
        assert!(entries[2].get("installed_version").is_none());
        assert_eq!(entries[3]["action"], "incompatible_epoch");
        assert!(entries[3]["reason"].as_str().unwrap().contains("below floor"));
        assert_eq!(entries[4]["action"], "incompatible_epoch");
        assert!(entries[4]["reason"].as_str().unwrap().contains("above current"));
    }

    #[test]
    fn tampered_feed_byte_and_wrong_pubkey_fail_signature() {
        let feed_json = sample_manifest_json(1);
        let (sig_hex, pubkey_hex) = sign_feed(&[9u8; 32], feed_json.as_bytes());

        let tampered = feed_json.replacen("Odyssey", "Odyssei", 1);
        let err_tampered = verify_feed_signature(tampered.as_bytes(), &sig_hex, &pubkey_hex).unwrap_err();
        assert!(err_tampered.contains("verification failed"));

        let (_, wrong_pubkey) = sign_feed(&[10u8; 32], b"other");
        let err_wrong_pk = verify_feed_signature(feed_json.as_bytes(), &sig_hex, &wrong_pubkey).unwrap_err();
        assert!(err_wrong_pk.contains("verification failed"));

        let res = verify_and_filter_feed(&tampered, &sig_hex, &pubkey_hex, "[]", 2, 4);
        assert!(!res.ok);
        assert!(!res.signature_verified);
        assert!(res.entries.is_empty());
        assert!(res.error.is_some());
    }

    #[test]
    fn invalid_hex_lengths_and_manifest_validation_errors() {
        assert!(
            verify_feed_signature(b"{}", "abcd", &"00".repeat(32))
                .unwrap_err()
                .contains("signature length")
        );
        assert!(
            verify_feed_signature(b"{}", &"00".repeat(64), "abcd")
                .unwrap_err()
                .contains("public key length")
        );
        assert!(
            verify_feed_signature(b"{}", "zzzz", &"00".repeat(32))
                .unwrap_err()
                .contains("invalid signature hex")
        );

        let v2_json = sample_manifest_json(2);
        let (sig_hex, pubkey_hex) = sign_feed(&[11u8; 32], v2_json.as_bytes());
        let res = verify_and_filter_feed(&v2_json, &sig_hex, &pubkey_hex, "", 2, 4);
        assert!(!res.ok);
        assert!(res.signature_verified);
        assert!(res.error.as_deref().unwrap().contains("version 2"));

        let mut bad_tid: PnkFeedManifest = serde_json::from_str(&sample_manifest_json(1)).unwrap();
        bad_tid.kits[0].title_id = "not_hex".to_string();
        assert!(only_skip(&bad_tid).contains("title_id"));

        let mut bad_sha: PnkFeedManifest = serde_json::from_str(&sample_manifest_json(1)).unwrap();
        bad_sha.kits[0].sha256 = "abcd".to_string();
        assert!(only_skip(&bad_sha).contains("sha256"));
    }

    #[test]
    fn same_version_different_sha256_triggers_update() {
        let feed_json = sample_manifest_json(1);
        let manifest: PnkFeedManifest = serde_json::from_str(&feed_json).unwrap();
        let installed = vec![InstalledKitState {
            title_id: "0100000000010000".to_string(),
            kit_version: "1.2.0".to_string(),
            sha256: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".to_string(),
            engine_baseline: 4,
        }];
        let report = filter_and_diff_feed(&manifest, &installed, 2, 4).unwrap();
        assert_eq!(report.entries[0].action, FeedActionKind::Update);
    }

    #[test]
    fn downgrade_rollback_is_blocked_and_manifest_validation_enforced() {
        let mut manifest: PnkFeedManifest = serde_json::from_str(&sample_manifest_json(1)).unwrap();

        let installed = vec![
            InstalledKitState {
                title_id: "0100000000010000".to_string(),
                kit_version: "2.0.0".to_string(),
                sha256: "1111111111111111111111111111111111111111111111111111111111111111".to_string(),
                engine_baseline: 4,
            },
            InstalledKitState {
                title_id: "0100000000020000".to_string(),
                kit_version: "1.0.0".to_string(),
                sha256: "2222222222222222222222222222222222222222222222222222222222222222".to_string(),
                engine_baseline: 4,
            },
        ];
        let report = filter_and_diff_feed(&manifest, &installed, 2, 4).unwrap();
        assert_eq!(report.entries[0].action, FeedActionKind::DowngradeBlocked);
        assert!(
            report.entries[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("older than installed")
        );
        assert_eq!(report.entries[1].action, FeedActionKind::DowngradeBlocked);
        assert!(
            report.entries[1]
                .reason
                .as_deref()
                .unwrap()
                .contains("lower than installed")
        );

        let mut dup = manifest.clone();
        dup.kits.push(manifest.kits[0].clone());
        assert!(only_skip(&dup).contains("twice"));

        let mut bad_url = manifest.clone();
        bad_url.kits[0].download_url = "file:///data/local/tmp/evil.pnk".to_string();
        assert!(only_skip(&bad_url).contains("https://"));

        manifest.generated_at = "not-a-timestamp".to_string();
        assert!(
            filter_and_diff_feed(&manifest, &[], 2, 4)
                .unwrap_err()
                .contains("generated_at")
        );
    }

    #[test]
    fn fixes_kit_id_size_notes_and_min_app_version_work() {
        let feed_json = serde_json::json!({
            "version": 1,
            "channel": "stable",
            "generated_at": "2026-12-20T00:00:00Z",
            "kits": [
                {
                    "title_id": "fixes",
                    "name": "Cross-game fixes",
                    "kit_version": "1.1.0",
                    "tier": "official",
                    "engine_baseline": 0,
                    "core_api": 2,
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "download_url": "https://kits.example/fixes-1.1.0.pnk",
                    "min_app_version": "0.3.0",
                    "size": 4096,
                    "notes": "Updated driver compat rows"
                },
                {
                    "title_id": "0100000000010000",
                    "name": "Odyssey",
                    "kit_version": "1.0.0",
                    "tier": "official",
                    "engine_baseline": 0,
                    "core_api": 2,
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "download_url": "https://kits.example/odyssey-1.0.0.pnk"
                }
            ]
        })
        .to_string();
        let manifest: PnkFeedManifest = serde_json::from_str(&feed_json).unwrap();
        assert_eq!(manifest.kits[0].size, Some(4096));
        assert_eq!(manifest.kits[0].notes.as_deref(), Some("Updated driver compat rows"));
        assert!(manifest.kits[1].size.is_none());
        assert!(manifest.kits[1].notes.is_none());

        let blocked = filter_and_diff_feed_for_app(&manifest, &[], 0, 2, Some("0.2.2")).unwrap();
        assert_eq!(blocked.entries[0].action, FeedActionKind::RequiresNewerApp);
        assert!(blocked.entries[0].reason.as_deref().unwrap().contains("0.3.0"));
        assert_eq!(blocked.entries[0].size, Some(4096));
        assert_eq!(blocked.entries[1].action, FeedActionKind::Install);

        let installed = vec![InstalledKitState {
            title_id: "fixes".to_string(),
            kit_version: "1.0.0".to_string(),
            sha256: "1111111111111111111111111111111111111111111111111111111111111111".to_string(),
            engine_baseline: 0,
        }];
        let ok = filter_and_diff_feed_for_app(&manifest, &installed, 0, 2, Some("0.3.0")).unwrap();
        assert_eq!(ok.entries[0].action, FeedActionKind::Update);
        assert_eq!(ok.entries[0].installed_version.as_deref(), Some("1.0.0"));
        assert_eq!(ok.entries[0].notes.as_deref(), Some("Updated driver compat rows"));

        let mut dup = manifest.clone();
        dup.kits.push(manifest.kits[0].clone());
        assert!(only_skip(&dup).contains("twice"));

        let (sig_hex, pubkey_hex) = sign_feed(&[13u8; 32], feed_json.as_bytes());
        let res = verify_and_filter_feed_for_app(&feed_json, &sig_hex, &pubkey_hex, "[]", 0, 2, Some("0.2.1"));
        assert!(res.ok);
        assert_eq!(res.entries[0].action, FeedActionKind::RequiresNewerApp);

        let mut hotfix = manifest.clone();
        hotfix.kits[0].min_app_version = Some("0.3.0.2".to_string());
        let hf_old = filter_and_diff_feed_for_app(&hotfix, &[], 0, 2, Some("0.3.0.1")).unwrap();
        assert_eq!(hf_old.entries[0].action, FeedActionKind::RequiresNewerApp);
        let hf_ok = filter_and_diff_feed_for_app(&hotfix, &[], 0, 2, Some("0.3.0.2")).unwrap();
        assert_eq!(hf_ok.entries[0].action, FeedActionKind::Install);
    }

    fn kit_with(needs: Option<&[&str]>, older: serde_json::Value) -> PnkFeedManifest {
        let mut kit = serde_json::json!({
            "title_id": "0100000000010000", "name": "Odyssey", "kit_version": "1.2.0", "tier": "official",
            "engine_baseline": 0, "core_api": 2, "sha256": "a".repeat(64),
            "download_url": "https://kits.example/odyssey-1.2.0.pnk", "min_app_version": "0.2.4", "older": older
        });
        if let Some(n) = needs {
            kit["needs"] = serde_json::json!(n);
        }
        let doc = serde_json::json!({
            "version": 1, "channel": "stable", "generated_at": "2026-12-23T00:00:00Z", "kits": [kit]
        });
        serde_json::from_value(doc).unwrap()
    }

    fn older(version: &str, needs: &[&str], sha: char) -> serde_json::Value {
        serde_json::json!({
            "kit_version": version, "engine_baseline": 0, "core_api": 2, "sha256": sha.to_string().repeat(64),
            "download_url": format!("https://kits.example/odyssey-{version}.pnk"), "min_app_version": "0.2.3", "needs": needs
        })
    }

    fn app<'a>(features: &'a [&'a str], version: &'a str) -> AppSupport<'a> {
        AppSupport {
            epoch_floor: 0,
            epoch_current: 3,
            features: Some(features),
            version: Some(version),
        }
    }

    #[test]
    fn features_decide_and_the_version_name_does_not() {
        let m = kit_with(Some(&["kit.options"]), serde_json::json!([]));
        // A build from source calls itself 0.1-bringup and has the feature.
        let dev = evaluate_feed(&m, &[], &app(&["kit.options", "kit.recommend"], "0.1-bringup")).unwrap();
        assert_eq!(dev.entries[0].action, FeedActionKind::Install);
        assert!(dev.entries[0].versions[0].usable);
        // A release with a high enough number and without the feature does not get the kit.
        let lacks = evaluate_feed(&m, &[], &app(&["kit.recommend"], "0.9.0")).unwrap();
        assert_eq!(lacks.entries[0].action, FeedActionKind::RequiresNewerApp);
        assert_eq!(lacks.entries[0].versions[0].missing, ["kit.options"]);
        // A feed from before the field: the version decides, as it did.
        let before = kit_with(None, serde_json::json!([]));
        let old = evaluate_feed(&before, &[], &app(&["kit.options"], "0.2.3")).unwrap();
        assert_eq!(old.entries[0].action, FeedActionKind::RequiresNewerApp);
        assert!(!old.entries[0].versions[0].usable && old.entries[0].versions[0].missing.is_empty());
    }

    #[test]
    fn an_app_without_the_feature_gets_the_newest_version_it_can_use() {
        let list = serde_json::json!([older("1.0.0", &[], 'b'), older("1.1.0", &["kit.recommend"], 'c')]);
        let m = kit_with(Some(&["kit.options"]), list);
        let app = app(&["kit.recommend"], "0.2.3");
        let e = &evaluate_feed(&m, &[], &app).unwrap().entries[0];
        assert_eq!((e.kit_version.as_str(), e.action), ("1.1.0", FeedActionKind::Install));
        assert!(e.download_url.ends_with("odyssey-1.1.0.pnk") && e.sha256.starts_with('c'));
        let seen: Vec<_> = e.versions.iter().map(|v| (v.kit_version.as_str(), v.usable)).collect();
        assert_eq!(seen, [("1.2.0", false), ("1.1.0", true), ("1.0.0", true)]);
        assert!(e.versions[0].download_url.ends_with("odyssey-1.2.0.pnk") && e.versions[0].sha256.starts_with('a'));
        assert_eq!(e.versions[0].min_app_version.as_deref(), Some("0.2.4"));

        let have = |version: &str, sha: char| {
            [InstalledKitState {
                title_id: "0100000000010000".into(),
                kit_version: version.into(),
                sha256: sha.to_string().repeat(64),
                engine_baseline: 0,
            }]
        };
        let same = &evaluate_feed(&m, &have("1.1.0", 'c'), &app).unwrap().entries[0];
        assert_eq!(same.action, FeedActionKind::UpToDate);
        assert!(
            !same.versions[0].usable,
            "the player still learns that 1.2.0 waits for a newer app"
        );
        // The newest kit is installed and the app went back: nothing older is pushed over it.
        let ahead = &evaluate_feed(&m, &have("1.2.0", 'a'), &app).unwrap().entries[0];
        assert_eq!(ahead.action, FeedActionKind::DowngradeBlocked);
    }

    #[test]
    fn each_version_says_how_far_its_game_versions_were_played() {
        let app = app(&["kit.recommend"], "0.2.3");
        let mut o = older("1.1.0", &["kit.recommend"], 'c');
        o["builds"] = serde_json::json!([{"version": "1.4.1", "status": "experimental"}]);
        let mut m = kit_with(Some(&["kit.options"]), serde_json::json!([o, older("1.0.0", &[], 'b')]));
        // The order is the feed's, and a status from a later library does not cost the player the kit.
        let list = r#"[{"version":"1.4.1","status":"verified"},{"version":"1.3.0","status":"gold"}]"#;
        m.kits[0].builds = serde_json::from_str(list).unwrap();
        let build = |version: &str, status| KitBuild::new(version, status);
        let e = &evaluate_feed(&m, &[], &app).unwrap().entries[0];
        assert_eq!(e.kit_version, "1.1.0");
        assert_eq!(e.builds, Some(vec![build("1.4.1", BuildStatus::Experimental)]));
        let newest = Some(vec![
            build("1.4.1", BuildStatus::Verified),
            build("1.3.0", BuildStatus::Untested),
        ]);
        assert_eq!(e.versions[0].builds, newest);
        assert_eq!(e.versions[1].builds, e.builds);
        assert_eq!(e.versions[2].builds, None);
        let json = serde_json::to_value(e).unwrap();
        assert_eq!(json["builds"][0]["status"], "experimental");
        assert_eq!(json["versions"][0]["builds"][0]["version"], "1.4.1");

        // By GPU and driver, with a group and a driver from later kept as they are.
        let list = r#"[{"version":"1.4.1","status":"supported","gpus":[
            {"gpu":"Adreno 740","group":"adreno-7xx","driver":"qualcomm","status":"broken","tested_on":"2026-12-24"},
            {"gpu":"Adreno 960","group":"adreno-9xx","driver":"new","status":"gold","later":1}]}]"#;
        m.kits[0].older[0].builds = serde_json::from_str(list).unwrap();
        let e = &evaluate_feed(&m, &[], &app).unwrap().entries[0];
        let gpus = &e.builds.as_ref().unwrap()[0].gpus;
        assert_eq!(
            (gpus[0].status, gpus[1].status),
            (BuildStatus::Broken, BuildStatus::Untested)
        );
        assert_eq!((gpus[1].group.as_str(), gpus[1].driver.as_str()), ("adreno-9xx", "new"));
        let json = serde_json::to_value(e).unwrap();
        assert_eq!(json["versions"][1]["builds"][0]["gpus"][0]["tested_on"], "2026-12-24");

        // A feed from before the field says nothing, and neither does the answer.
        let before = kit_with(None, serde_json::json!([]));
        assert_eq!(before.kits[0].builds, None);
        let text = serde_json::to_string(&before).unwrap();
        assert!(!text.contains("builds"), "{text}");
        let e = &evaluate_feed(&before, &[], &app).unwrap().entries[0];
        assert!(!serde_json::to_string(e).unwrap().contains("builds"));
    }

    #[test]
    fn one_unreadable_entry_does_not_hide_the_other_kits() {
        let entry = |id: &str| {
            serde_json::json!({
                "title_id": id, "name": "N", "kit_version": "1.0.0", "tier": "official", "engine_baseline": 0, "core_api": 2,
                "sha256": "a".repeat(64), "download_url": "https://kits.example/a.pnk", "later": { "a": 1 }
            })
        };
        let mut no_sha = entry("0100000000020000");
        no_sha.as_object_mut().unwrap().remove("sha256");
        let mut ftp = entry("0100000000030000");
        ftp["download_url"] = "ipfs://x".into();
        let kits = [
            entry("0100000000010000"),
            no_sha,
            ftp,
            entry("themes"),
            serde_json::json!(7),
        ];
        let feed = serde_json::json!({
            "version": 1, "channel": "stable", "generated_at": "2026-12-24T00:00:00Z", "serial": 9, "kits": kits
        })
        .to_string();
        let (sig, key) = sign_feed(&[13u8; 32], feed.as_bytes());
        let installed = r#"[{"title_id":"odd","kit_version":"1","sha256":"","engine_baseline":0}]"#;
        let res = verify_and_evaluate_feed(&feed, &sig, &key, installed, &app(&[], "0.2.3"));
        assert!(res.ok && res.serial == 9, "{:?}", res.error);
        assert_eq!(res.entries.len(), 1);
        let mut left_out: Vec<_> = res.skipped.iter().map(|s| s.title_id.as_str()).collect();
        left_out.sort_unstable();
        assert_eq!(left_out, ["", "0100000000020000", "0100000000030000", "themes"]);
        // A feed to write says its serial, and nothing of what was left out.
        let written =
            serde_json::to_string(&PnkFeedManifest::new("stable", "2026-12-24T00:00:00Z", 9, vec![])).unwrap();
        assert!(
            written.contains("\"serial\":9") && !written.contains("skipped"),
            "{written}"
        );
    }

    #[test]
    fn versions_order_as_semver_does() {
        let up = [
            "no version",
            "0.9.9",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.0.2",
            "1.0.10",
            "2026.12.24",
            "99999999999999999999999.0.0",
        ];
        for w in up.windows(2) {
            assert_eq!(compare_versions(w[0], w[1]), Ordering::Less, "{w:?}");
            assert_eq!(compare_versions(w[1], w[0]), Ordering::Greater, "{w:?}");
        }
        for (a, b) in [
            ("1.2.0+fix", "1.2.0"),
            ("v1.2", "1.2.0.0"),
            ("1.0.0-01", "1.0.0-1"),
            ("x", "1..2"),
        ] {
            assert_eq!(compare_versions(a, b), Ordering::Equal, "{a} {b}");
        }
    }

    #[test]
    fn versions_in_any_order_and_shape_sort_without_a_panic() {
        let shapes = [
            "1.0.0+a",
            "x",
            "",
            "3.1.0-rc.2",
            "3.1.0",
            "2.0",
            "1.0.0+b",
            "10.0.0",
            "3.1.0-rc.10",
        ];
        let list: Vec<_> = (0..200)
            .map(|i| older(shapes[i * 7 % shapes.len()], &[], 'b'))
            .collect();
        let m = kit_with(Some(&[]), list.into());
        let e = &evaluate_feed(&m, &[], &app(&[], "0.2.3")).unwrap().entries[0];
        let seen: Vec<_> = e.versions.iter().map(|v| v.kit_version.as_str()).collect();
        assert!(seen.windows(2).all(|w| compare_versions(w[0], w[1]) != Ordering::Less));
        assert_eq!((seen[0], *seen.last().unwrap()), ("10.0.0", "x"));
    }

    #[test]
    fn an_entry_with_bad_needs_or_a_bad_older_kit_says_so() {
        let app = app(&[], "0.2.3");
        let bad = kit_with(Some(&["Kit Options"]), serde_json::json!([]));
        assert!(only_skip(&bad).contains("not a feature name"));
        assert!(evaluate_feed(&bad, &[], &app).unwrap().entries.is_empty());
        let mut o = older("1.0.0", &[], 'b');
        o["download_url"] = "http://kits.example/x.pnk".into();
        let bad = kit_with(Some(&[]), serde_json::json!([o]));
        let report = evaluate_feed(&bad, &[], &app).unwrap();
        assert!(report.skipped[0].reason.contains("https://") && report.skipped[0].reason.contains("1.0.0"));
        assert_eq!(report.entries[0].versions.len(), 1, "the kit itself is still there");
    }
}
