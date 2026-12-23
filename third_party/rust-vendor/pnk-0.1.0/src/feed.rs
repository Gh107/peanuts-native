// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Signed `.pnk` community/official feed verification and epoch-window diffing.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Top-level JSON manifest describing available `.pnk` kits on a feed channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnkFeedManifest {
    pub version: u32,
    pub channel: String,
    pub generated_at: String,
    pub kits: Vec<PnkFeedEntry>,
}

/// Well-known cross-game fix kit ID accepted in signed feeds alongside 16-hex title IDs.
pub const FIXES_KIT_ID: &str = "fixes";

/// Single kit advertisement inside a [`PnkFeedManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Earlier versions: for apps that cannot use this one, and for a player who wants one back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub older: Vec<OlderKit>,
    /// What this version and the ones before it changed, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<KitChanges>,
}

/// An earlier version of a kit that can still be had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// One version's lines for players.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitChanges {
    pub version: String,
    pub date: String,
    pub lines: Vec<ChangeLine>,
}

/// One change: its kind (`new`, `fixed`, `changed`, ...), what players get, and the GitHub logins of who made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeLine {
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
}

/// What the running app supports. With `features`, an entry's `needs` decide and its `min_app_version` is only words for
/// players; an entry without `needs`, or an app that gives no features, falls back to `version`.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppSupport<'a> {
    pub epoch_floor: u32,
    pub epoch_current: u32,
    pub features: Option<&'a [&'a str]>,
    pub version: Option<&'a str>,
}

/// Local installed kit state supplied by the launcher or CLI for feed diffing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledKitState {
    pub title_id: String,
    pub kit_version: String,
    pub sha256: String,
    pub engine_baseline: u32,
}

/// Classification of a feed entry relative to local installed state and engine epoch bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
    /// Every version the feed has, newest first. The entry itself is the first of them this app can use, or the newest when it
    /// can use none.
    #[serde(default)]
    pub versions: Vec<KitVersion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<KitChanges>,
}

/// One version of a kit, as the running app sees it. One it cannot use yet can be fetched ahead, for the app that will.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// Pure evaluation report produced by [`filter_and_diff_feed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedEvaluationReport {
    pub channel: String,
    pub generated_at: String,
    pub entries: Vec<FeedAction>,
}

/// Full JSON response payload returned by [`verify_and_filter_feed`] and JNI/CLI wrappers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedVerificationResult {
    pub ok: bool,
    pub error: Option<String>,
    pub signature_verified: bool,
    pub channel: String,
    pub generated_at: String,
    pub entries: Vec<FeedAction>,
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

fn parse_semver_quad(raw: &str) -> Option<(u64, u64, u64, u64, bool)> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if stripped.is_empty() {
        return None;
    }
    let (core, is_release) = match stripped.split_once('-') {
        Some((c, _pre)) => (c, false),
        None => (stripped, true),
    };
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    let patch: u64 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    let hotfix: u64 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, hotfix, is_release))
}

fn compare_semver(lhs: &str, rhs: &str) -> Option<Ordering> {
    let a = parse_semver_quad(lhs)?;
    let b = parse_semver_quad(rhs)?;
    Some(a.cmp(&b))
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
    let why = match compare_semver(cur, min) {
        Some(Ordering::Less) => format!("requires app version {min} (running {cur})"),
        None => format!("cannot compare min_app_version {min:?} against running {cur:?}"),
        Some(_) => return None,
    };
    no(FeedActionKind::RequiresNewerApp, Vec::new(), why)
}

fn check_release(title: &str, version: &str, sha256: &str, url: &str, needs: Option<&[String]>) -> Result<(), String> {
    if version.trim().is_empty() {
        return Err(format!("empty kit_version for feed entry {title}"));
    }
    if !is_exact_hex(sha256, 64) {
        return Err(format!(
            "invalid feed entry sha256 {sha256:?} for {title}: expected 64 hex characters"
        ));
    }
    let rest = url.trim().strip_prefix("https://").unwrap_or("");
    if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return Err(format!(
            "invalid download_url {url:?} for feed entry {title}: expected https:// URL"
        ));
    }
    pnk_format::check_needs(needs.unwrap_or_default()).map_err(|e| format!("feed entry {title}: {e}"))
}

/// Validates a parsed feed manifest and says for each kit what this app can do with it: the newest version it can use,
/// against what is installed, and the newest of all when that is another.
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
        if !is_valid_feed_kit_id(&item.title_id) {
            return Err(format!(
                "invalid installed title_id {:?}: expected 16 hex characters or {:?}",
                item.title_id, FIXES_KIT_ID
            ));
        }
        installed_by_title.insert(normalize_feed_kit_id(&item.title_id), item);
    }

    let mut seen_titles: HashSet<String> = HashSet::with_capacity(manifest.kits.len());
    let mut entries = Vec::with_capacity(manifest.kits.len());
    for kit in &manifest.kits {
        if !is_valid_feed_kit_id(&kit.title_id) {
            return Err(format!(
                "invalid feed entry title_id {:?}: expected 16 hex characters or {:?}",
                kit.title_id, FIXES_KIT_ID
            ));
        }
        let tid_key = normalize_feed_kit_id(&kit.title_id);
        if !seen_titles.insert(tid_key.clone()) {
            return Err(format!("duplicate feed entry title_id {}", kit.title_id));
        }
        check_release(
            &kit.title_id,
            &kit.kit_version,
            &kit.sha256,
            &kit.download_url,
            kit.needs.as_deref(),
        )?;
        for o in &kit.older {
            check_release(
                &kit.title_id,
                &o.kit_version,
                &o.sha256,
                &o.download_url,
                o.needs.as_deref(),
            )?;
        }
        let tier_trimmed = kit.tier.trim();
        if tier_trimmed.is_empty() {
            return Err(format!("empty tier for feed entry {}", kit.title_id));
        }
        let mut all: Vec<OlderKit> = kit.older.clone();
        all.push(OlderKit {
            kit_version: kit.kit_version.clone(),
            engine_baseline: kit.engine_baseline,
            core_api: kit.core_api,
            sha256: kit.sha256.clone(),
            download_url: kit.download_url.clone(),
            min_app_version: kit.min_app_version.clone(),
            size: kit.size,
            needs: kit.needs.clone(),
        });
        all.sort_by(|a, b| compare_semver(&b.kit_version, &a.kit_version).unwrap_or(Ordering::Equal));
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
            } else if compare_semver(&pick.kit_version, &inst.kit_version) == Some(Ordering::Less) {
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
            versions,
            changes: kit.changes.clone(),
        });
    }

    Ok(FeedEvaluationReport {
        channel: manifest.channel.clone(),
        generated_at: manifest.generated_at.clone(),
        entries,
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
    if let Err(err) = verify_feed_signature(feed_json.as_bytes(), sig_hex, pubkey_hex) {
        return FeedVerificationResult {
            ok: false,
            error: Some(err),
            signature_verified: false,
            channel: String::new(),
            generated_at: String::new(),
            entries: Vec::new(),
        };
    }

    let manifest: PnkFeedManifest = match serde_json::from_str(feed_json) {
        Ok(m) => m,
        Err(e) => {
            return FeedVerificationResult {
                ok: false,
                error: Some(format!("invalid feed JSON: {e}")),
                signature_verified: true,
                channel: String::new(),
                generated_at: String::new(),
                entries: Vec::new(),
            };
        }
    };

    let installed: Vec<InstalledKitState> = if installed_json.trim().is_empty() {
        Vec::new()
    } else {
        match serde_json::from_str(installed_json) {
            Ok(v) => v,
            Err(e) => {
                return FeedVerificationResult {
                    ok: false,
                    error: Some(format!("invalid installed kits JSON: {e}")),
                    signature_verified: true,
                    channel: manifest.channel,
                    generated_at: manifest.generated_at,
                    entries: Vec::new(),
                };
            }
        }
    };

    match evaluate_feed(&manifest, &installed, app) {
        Ok(report) => FeedVerificationResult {
            ok: true,
            error: None,
            signature_verified: true,
            channel: report.channel,
            generated_at: report.generated_at,
            entries: report.entries,
        },
        Err(err) => FeedVerificationResult {
            ok: false,
            error: Some(err),
            signature_verified: true,
            channel: manifest.channel,
            generated_at: manifest.generated_at,
            entries: Vec::new(),
        },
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
        assert!(
            filter_and_diff_feed(&bad_tid, &[], 2, 4)
                .unwrap_err()
                .contains("title_id")
        );

        let mut bad_sha: PnkFeedManifest = serde_json::from_str(&sample_manifest_json(1)).unwrap();
        bad_sha.kits[0].sha256 = "abcd".to_string();
        assert!(
            filter_and_diff_feed(&bad_sha, &[], 2, 4)
                .unwrap_err()
                .contains("sha256")
        );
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
        assert!(filter_and_diff_feed(&dup, &[], 2, 4).unwrap_err().contains("duplicate"));

        let mut bad_url = manifest.clone();
        bad_url.kits[0].download_url = "file:///data/local/tmp/evil.pnk".to_string();
        assert!(
            filter_and_diff_feed(&bad_url, &[], 2, 4)
                .unwrap_err()
                .contains("https://")
        );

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
        assert!(filter_and_diff_feed(&dup, &[], 0, 2).unwrap_err().contains("duplicate"));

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
    fn a_feed_with_bad_needs_or_a_bad_older_kit_is_refused() {
        let app = app(&[], "0.2.3");
        let bad = kit_with(Some(&["Kit Options"]), serde_json::json!([]));
        assert!(
            evaluate_feed(&bad, &[], &app)
                .unwrap_err()
                .contains("not a feature name")
        );
        let mut o = older("1.0.0", &[], 'b');
        o["download_url"] = "http://kits.example/x.pnk".into();
        let bad = kit_with(Some(&[]), serde_json::json!([o]));
        assert!(evaluate_feed(&bad, &[], &app).unwrap_err().contains("https://"));
    }
}
