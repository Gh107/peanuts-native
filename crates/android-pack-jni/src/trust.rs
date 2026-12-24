// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The app's `.pnk` trust: the bundled root keys and the root-signed `delegations.toml` / `revocations.toml`
//! (pnk-format `delegation.rs`), turned into a [`TrustPolicy`] for each kit and active feed signing keys.
//! Loaded through `nativeSetTrust`; without root keys every call keeps `TrustPolicy::default()` (signed kits stay tier 2).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use pnk::ops::{ProbeKitResult, probe_kit_bytes as pnk_probe_kit_bytes};
use pnk_format::{
    DelegationEntry, DelegationRole, MAX_ARCHIVE_BYTES, PnkError, TrustPolicy, check_date_window,
    check_serial_not_rolled_back, open_container, parse_and_verify_delegations,
    parse_and_verify_revocations, parse_kit_manifest, parse_root_keys_bytes,
};

/// Verified trust documents; a kit's policy is cut from them per title and per day ([`TrustStore::policy_for`]).
#[derive(Debug, Clone)]
pub struct TrustStore {
    root_keys: HashMap<String, [u8; 32]>,
    delegations: Vec<DelegationEntry>,
    delegations_signers: Vec<String>,
    revoked: HashSet<String>,
    pub delegations_serial: u64,
    pub revocations_serial: u64,
}

/// The lists [`TrustStore::update`] was given and did not take, with the reason.
#[derive(Debug, Default)]
pub struct Refused {
    pub delegations: Option<PnkError>,
    pub revocations: Option<PnkError>,
}

/// A revocation list's key IDs and serial, when it is signed by a root key not in `held_revoked` and its serial is not below `min`.
fn read_revocations(
    bytes: &[u8],
    root_keys: &HashMap<String, [u8; 32]>,
    held_revoked: &HashSet<String>,
    min: u64,
) -> Result<(HashSet<String>, u64), PnkError> {
    let d = parse_and_verify_revocations(bytes, root_keys, held_revoked)?;
    check_serial_not_rolled_back(d.serial, min, "revocations.toml")?;
    let revoked = d.key_id_set();
    // A list whose only signers it revokes cannot vouch for itself.
    // Note: with a single bundled root key this blocks self-revocation; if a second root key is added later,
    // tighten this check to require at least one unrevoked root signer.
    if d.signed_by_root_key_ids
        .iter()
        .all(|id| revoked.contains(id))
    {
        return Err(PnkError::new(
            "revoked",
            "revocations.toml is signed only by root keys it revokes",
        ));
    }
    Ok((revoked, d.serial))
}

impl TrustStore {
    /// The trust after the app was given these documents, over `held`, the trust so far. Each list is judged on its own:
    /// one signed by a root key, with a serial not below the highest accepted before, is taken; a refused or missing one
    /// leaves what `held` has of it, and [`Refused`] says why. With nothing held, a refused revocation list, or a missing
    /// one that was accepted before, is an error: which keys are revoked is then not known, and no key may be trusted.
    pub fn update(
        held: Option<&Self>,
        root_keys_toml: &[u8],
        delegations: Option<&[u8]>,
        revocations: Option<&[u8]>,
        min_delegations_serial: u64,
        min_revocations_serial: u64,
    ) -> Result<(Self, Refused), PnkError> {
        let root_keys = parse_root_keys_bytes(root_keys_toml)?;
        let mut refused = Refused::default();

        let min = min_revocations_serial.max(held.map_or(0, |h| h.revocations_serial));
        let held_revoked = held.map(|h| h.revoked.clone()).unwrap_or_default();
        let given = revocations.map(|b| read_revocations(b, &root_keys, &held_revoked, min));
        let (revoked, revocations_serial) = match (given, held) {
            (Some(Ok(new)), _) => new,
            (Some(Err(e)), None) => return Err(e),
            (None, None) => {
                check_serial_not_rolled_back(0, min, "revocations.toml")?;
                (held_revoked, 0)
            }
            (given, Some(h)) => {
                refused.revocations = given.and_then(Result::err);
                (held_revoked, h.revocations_serial)
            }
        };

        let min = min_delegations_serial.max(held.map_or(0, |h| h.delegations_serial));
        let given = delegations.map(|b| {
            let d = parse_and_verify_delegations(b, &root_keys, &revoked)?;
            check_serial_not_rolled_back(d.serial, min, "delegations.toml")?;
            Ok(d)
        });
        let (mut delegations, delegations_signers, delegations_serial) = match given {
            Some(Ok(d)) => (d.entries, d.signed_by_root_key_ids, d.serial),
            given => {
                refused.delegations = given.and_then(Result::err);
                held.map(|h| {
                    (
                        h.delegations.clone(),
                        h.delegations_signers.clone(),
                        h.delegations_serial,
                    )
                })
                .unwrap_or_default()
            }
        };
        // A held list whose root keys are all revoked by now delegates nothing.
        if delegations_signers.iter().all(|id| revoked.contains(id)) {
            delegations.clear();
        }

        let store = Self {
            root_keys,
            delegations,
            delegations_signers,
            revoked,
            delegations_serial,
            revocations_serial,
        };
        Ok((store, refused))
    }

    /// Root key IDs, sorted.
    pub fn root_key_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.root_keys.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Hex-encoded Ed25519 public keys authorized to sign the global kit feed on `today`:
    /// unrevoked root keys plus unrevoked, unexpired `official_catalog` / `trusted_ci` delegated keys
    /// (unscoped or global scope).
    pub fn feed_pubkeys_hex(&self, today: &str) -> Vec<String> {
        let mut keys = Vec::new();
        let mut root_ids: Vec<&String> = self.root_keys.keys().collect();
        root_ids.sort();
        for id in root_ids {
            if !self.revoked.contains(id) {
                keys.push(bytes_to_hex(&self.root_keys[id]));
            }
        }
        for e in &self.delegations {
            if !matches!(
                e.role,
                DelegationRole::OfficialCatalog | DelegationRole::TrustedCi
            ) {
                continue;
            }
            if !e.scope_title_ids.is_empty() {
                continue;
            }
            if self.revoked.contains(&e.key_id) {
                continue;
            }
            if check_date_window(
                e.valid_from.as_deref(),
                e.expires_at.as_deref(),
                Some(today),
                "delegation",
            )
            .is_err()
            {
                continue;
            }
            let hex = bytes_to_hex(&e.pubkey);
            if !keys.contains(&hex) {
                keys.push(hex);
            }
        }
        keys
    }

    /// The delegated keys that may sign `title_id` on `today` (unrevoked, in their date window, in their scope).
    /// TrustPolicy has no per-key scope, so a key outside its scope is left out and its kit stays tier 2.
    fn delegations_for<'a>(
        &'a self,
        title_id: &'a str,
        today: &'a str,
    ) -> impl Iterator<Item = &'a DelegationEntry> {
        self.delegations.iter().filter(move |e| {
            !self.revoked.contains(&e.key_id)
                && check_date_window(
                    e.valid_from.as_deref(),
                    e.expires_at.as_deref(),
                    Some(today),
                    "delegation",
                )
                .is_ok()
                && (e.scope_title_ids.is_empty()
                    || e.scope_title_ids
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(title_id)))
        })
    }

    /// The policy for one kit: official_catalog / trusted_ci keys as official, maintainer keys as trusted creators.
    pub fn policy_for(&self, title_id: &str, today: &str) -> TrustPolicy {
        let mut policy = TrustPolicy {
            root_keys: self.root_keys.clone(),
            revoked_key_ids: self.revoked.clone(),
            now_utc_date: Some(today.to_string()),
            ..TrustPolicy::default()
        };
        for e in self.delegations_for(title_id, today) {
            let keys = match e.role {
                DelegationRole::OfficialCatalog | DelegationRole::TrustedCi => {
                    &mut policy.official_keys
                }
                DelegationRole::Maintainer => &mut policy.trusted_creator_keys,
            };
            keys.insert(e.key_id.clone(), e.pubkey);
        }
        policy
    }

    /// Names the root and role behind a kit verified through `delegations.toml` (pnk-format names them only for `kit.cert`).
    fn annotate(&self, res: &mut ProbeKitResult, today: &str) {
        if res.delegated_by_root.is_some() {
            return;
        }
        let entry = self
            .delegations_for(&res.title_id, today)
            .find(|e| res.verified_key_ids.contains(&e.key_id));
        if let Some(e) = entry {
            res.delegated_by_root = self
                .delegations_signers
                .iter()
                .find(|id| !self.revoked.contains(*id))
                .cloned();
            res.delegation_role = Some(e.role.as_str().to_string());
        }
    }
}

fn bytes_to_hex(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

static ACTIVE: RwLock<Option<TrustStore>> = RwLock::new(None);

/// Updates the process-wide trust (`nativeSetTrust`) by [`TrustStore::update`]. Without root keys trust is cleared (every
/// kit tier 2). The answer names a list that was given and refused (`delegations_refused`, `revocations_refused`); the other
/// one is taken all the same. An error leaves the trust as it was.
pub fn set_trust(
    root_keys_toml: Option<&[u8]>,
    delegations: Option<&[u8]>,
    revocations: Option<&[u8]>,
    min_delegations_serial: u64,
    min_revocations_serial: u64,
) -> Result<String, PnkError> {
    let mut slot = ACTIVE.write().unwrap_or_else(PoisonError::into_inner);
    let (store, refused) = match root_keys_toml {
        Some(root) => {
            let (store, refused) = TrustStore::update(
                slot.as_ref(),
                root,
                delegations,
                revocations,
                min_delegations_serial,
                min_revocations_serial,
            )?;
            (Some(store), refused)
        }
        None => (None, Refused::default()),
    };
    let mut json = serde_json::json!({
        "ok": true,
        "root_key_ids": store.as_ref().map(TrustStore::root_key_ids).unwrap_or_default(),
        "delegations_serial": store.as_ref().map_or(0, |s| s.delegations_serial),
        "revocations_serial": store.as_ref().map_or(0, |s| s.revocations_serial),
    });
    if let Some(e) = refused.delegations {
        json["delegations_refused"] = e.message.into();
    }
    if let Some(e) = refused.revocations {
        json["revocations_refused"] = e.message.into();
    }
    *slot = store;
    Ok(json.to_string())
}

/// Active hex-encoded Ed25519 public keys authorized to verify the global kit feed right now.
pub fn active_feed_pubkeys_hex() -> Vec<String> {
    let guard = ACTIVE.read().unwrap_or_else(PoisonError::into_inner);
    let today = today_utc();
    guard
        .as_ref()
        .map(|s| s.feed_pubkeys_hex(&today))
        .unwrap_or_default()
}

/// Today's UTC date as `YYYY-MM-DD` from the device clock.
pub fn today_utc() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    civil_date(days as i64)
}

/// Days since 1970-01-01 to `YYYY-MM-DD` (proleptic Gregorian, civil_from_days).
fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn read_kit(path: &Path) -> Result<Vec<u8>, PnkError> {
    let io = |e: std::io::Error| PnkError::new("io", format!("read kit ({}): {e}", path.display()));
    if fs::metadata(path).map_err(io)?.len() > MAX_ARCHIVE_BYTES as u64 {
        return Err(PnkError::new(
            "size",
            format!("kit ({}) exceeds {MAX_ARCHIVE_BYTES} bytes", path.display()),
        ));
    }
    fs::read(path).map_err(io)
}

fn kit_title_id(bytes: &[u8]) -> String {
    open_container(bytes)
        .and_then(|c| parse_kit_manifest(c.kit_toml()))
        .map(|m| m.title_id)
        .unwrap_or_default()
}

/// The active policy for an in-memory kit (`TrustPolicy::default()` when no trust is loaded). A kit whose
/// manifest does not parse gets the unscoped keys only; loading it fails right after anyway.
pub fn policy_for_kit_bytes(bytes: &[u8]) -> TrustPolicy {
    let guard = ACTIVE.read().unwrap_or_else(PoisonError::into_inner);
    guard.as_ref().map_or_else(TrustPolicy::default, |s| {
        s.policy_for(&kit_title_id(bytes), &today_utc())
    })
}

/// [`policy_for_kit_bytes`] for a kit file.
// shortcut: install and diff read the file again after this, so a file swapped in between is verified with the
// first file's title scope; the kit is staged in app-private storage. Pass bytes once pnk::ops takes them.
pub fn policy_for_kit_file(path: &Path) -> Result<TrustPolicy, PnkError> {
    let guard = ACTIVE.read().unwrap_or_else(PoisonError::into_inner);
    let Some(store) = guard.as_ref() else {
        return Ok(TrustPolicy::default());
    };
    Ok(store.policy_for(&kit_title_id(&read_kit(path)?), &today_utc()))
}

/// `nativeProbeKit` under the active trust, naming the root behind a `delegations.toml` key.
pub fn probe_kit_file_trusted(path: &Path) -> Result<String, PnkError> {
    let bytes = read_kit(path)?;
    let guard = ACTIVE.read().unwrap_or_else(PoisonError::into_inner);
    let today = today_utc();
    let policy = guard.as_ref().map_or_else(TrustPolicy::default, |s| {
        s.policy_for(&kit_title_id(&bytes), &today)
    });
    let mut res = pnk_probe_kit_bytes(&bytes, &policy, Some(crate::app_baseline_window()))?;
    if let Some(s) = guard.as_ref() {
        s.annotate(&mut res, &today);
    }
    crate::probe_answer(&res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use ed25519_dalek::SigningKey;
    use pnk_format::{
        RevocationEntry, TrustTier, build_pnk_zip_with_cert, canonical_module_digest,
        format_delegations_toml, format_revocations_toml, key_id_hex, sign_kit_cert, sign_kit_toml,
        sign_signed_toml,
    };

    const TITLE: &str = "01000000000abc10"; // system-range IDs with letters: no game is named, case still tested
    const OTHER: &str = "01000000000abc20";
    const TODAY: &str = "2026-12-17";
    const ROOT: [u8; 32] = [0x11; 32];
    const OFFICIAL: [u8; 32] = [0x22; 32];
    const MAINTAINER: [u8; 32] = [0x33; 32];
    const SCOPED: [u8; 32] = [0x44; 32];
    const EXPIRED: [u8; 32] = [0x55; 32];

    fn pk(seed: &[u8; 32]) -> [u8; 32] {
        SigningKey::from_bytes(seed).verifying_key().to_bytes()
    }

    fn root_keys_toml() -> Vec<u8> {
        let pk = pk(&ROOT);
        format!(
            "[root_keys]\n{} = \"{}\"\n",
            key_id_hex(&pk),
            base64_std(&pk)
        )
        .into_bytes()
    }

    fn base64_std(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    fn entry(
        seed: &[u8; 32],
        role: DelegationRole,
        scope: &[&str],
        expires_at: Option<&str>,
    ) -> DelegationEntry {
        let pubkey = pk(seed);
        DelegationEntry {
            key_id: key_id_hex(&pubkey),
            pubkey,
            role,
            scope_title_ids: scope.iter().map(|s| s.to_string()).collect(),
            valid_from: None,
            expires_at: expires_at.map(str::to_string),
            note: None,
        }
    }

    fn delegations(serial: u64) -> Vec<u8> {
        let entries = [
            entry(&OFFICIAL, DelegationRole::OfficialCatalog, &[], None),
            entry(&MAINTAINER, DelegationRole::Maintainer, &[], None),
            entry(&SCOPED, DelegationRole::TrustedCi, &[TITLE], None),
            entry(
                &EXPIRED,
                DelegationRole::OfficialCatalog,
                &[],
                Some("2026-01-01"),
            ),
        ];
        sign_signed_toml(&ROOT, format_delegations_toml(serial, &entries).as_bytes()).unwrap()
    }

    fn revocations(serial: u64, seeds: &[&[u8; 32]]) -> Vec<u8> {
        let entries: Vec<RevocationEntry> = seeds
            .iter()
            .map(|s| RevocationEntry {
                key_id: key_id_hex(&pk(s)),
                revoked_on: None,
                reason: None,
            })
            .collect();
        sign_signed_toml(&ROOT, format_revocations_toml(serial, &entries).as_bytes()).unwrap()
    }

    /// A minimal kit for `title_id`, signed by `signer` (its public key listed in `signers`), with an optional kit.cert.
    fn kit(title_id: &str, signer: &[u8; 32], cert: Option<&[u8]>) -> Vec<u8> {
        let rt = b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = 1\n";
        let sha = canonical_module_digest(&[("profile/runtime.toml", rt)]);
        let kit_toml = format!(
            "format = \"pnk/1\"\nid = \"peanuts/{title_id}\"\ntitle_id = \"{title_id}\"\nname = \"Test\"\nversion = \"1.0.0\"\n\
             signers = [\"{}\"]\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\nprofile_schema = 8\nshader_chain = 2\nengine_baseline = 1\n\
             [game]\nprogram_id = \"{title_id}\"\nengine = \"custom\"\n[capabilities]\nruntime_tuning = true\n\
             [modules]\nprofile = {{ sha256 = \"{sha}\", impact = \"play\" }}\n",
            base64_std(&pk(signer))
        );
        let sig = sign_kit_toml(signer, kit_toml.as_bytes());
        build_pnk_zip_with_cert(
            kit_toml.as_bytes(),
            Some(&sig),
            cert,
            &[("profile/runtime.toml", rt, false)],
        )
        .unwrap()
    }

    fn tier(store: &TrustStore, kit: &[u8]) -> Result<TrustTier, PnkError> {
        let title = parse_kit_manifest(open_container(kit).unwrap().kit_toml())
            .unwrap()
            .title_id;
        pnk::load(kit, &store.policy_for(&title, TODAY)).map(|k| k.verification.tier)
    }

    /// The trust from nothing held, a refused list as its error
    fn load(
        root: &[u8],
        delegations: Option<&[u8]>,
        revocations: Option<&[u8]>,
        min_delegations: u64,
        min_revocations: u64,
    ) -> Result<TrustStore, PnkError> {
        let (store, refused) = TrustStore::update(
            None,
            root,
            delegations,
            revocations,
            min_delegations,
            min_revocations,
        )?;
        refused
            .delegations
            .or(refused.revocations)
            .map_or(Ok(store), Err)
    }

    fn store(revoked: &[&[u8; 32]]) -> TrustStore {
        load(
            &root_keys_toml(),
            Some(&delegations(2)),
            Some(&revocations(1, revoked)),
            0,
            0,
        )
        .unwrap()
    }

    #[test]
    fn delegated_keys_give_official_and_trusted_creator_tiers() {
        let s = store(&[]);
        assert_eq!(s.root_key_ids(), vec![key_id_hex(&pk(&ROOT))]);
        assert_eq!(
            tier(&s, &kit(TITLE, &OFFICIAL, None)).unwrap(),
            TrustTier::Official
        );
        assert_eq!(
            tier(&s, &kit(TITLE, &MAINTAINER, None)).unwrap(),
            TrustTier::TrustedCreator
        );
        assert_eq!(
            tier(&s, &kit(TITLE, &[0x66; 32], None)).unwrap(),
            TrustTier::LocalUnsigned
        );

        let mut res = pnk_probe_kit_bytes(
            &kit(TITLE, &OFFICIAL, None),
            &s.policy_for(TITLE, TODAY),
            None,
        )
        .unwrap();
        s.annotate(&mut res, TODAY);
        assert_eq!(
            res.delegated_by_root.as_deref(),
            Some(key_id_hex(&pk(&ROOT)).as_str())
        );
        assert_eq!(res.delegation_role.as_deref(), Some("official_catalog"));
    }

    #[test]
    fn the_apps_own_probe_says_what_a_kit_needs_more() {
        let needs = String::from_utf8(open_container(&kit(TITLE, &OFFICIAL, None)).unwrap().kit_toml().to_vec())
            .unwrap()
            .replace("[abi]\n", "[abi]\nneeds = [\"kit.options\", \"kit.next\"]\n");
        let rt = b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = 1\n";
        let file = std::env::temp_dir().join(format!("pn-needs-{}.pnk", std::process::id()));
        let zip = build_pnk_zip_with_cert(needs.as_bytes(), None, None, &[("profile/runtime.toml", rt, false)]).unwrap();
        fs::write(&file, zip).unwrap();
        let answer: serde_json::Value = serde_json::from_str(&probe_kit_file_trusted(&file).unwrap()).unwrap();
        fs::remove_file(&file).unwrap();
        assert_eq!(answer["missing"], serde_json::json!(["kit.next"]));
    }

    #[test]
    fn feed_pubkeys_include_root_and_unscoped_official_only() {
        let s = store(&[]);
        let keys = s.feed_pubkeys_hex(TODAY);
        assert!(keys.contains(&bytes_to_hex(&pk(&ROOT))));
        assert!(keys.contains(&bytes_to_hex(&pk(&OFFICIAL))));
        assert!(!keys.contains(&bytes_to_hex(&pk(&MAINTAINER))));
        assert!(!keys.contains(&bytes_to_hex(&pk(&SCOPED))));
        assert!(!keys.contains(&bytes_to_hex(&pk(&EXPIRED))));

        let revoked_store = store(&[&OFFICIAL]);
        let rkeys = revoked_store.feed_pubkeys_hex(TODAY);
        assert!(rkeys.contains(&bytes_to_hex(&pk(&ROOT))));
        assert!(!rkeys.contains(&bytes_to_hex(&pk(&OFFICIAL))));
    }

    #[test]
    fn a_delegation_scope_holds_and_an_expired_delegation_lapses() {
        let s = store(&[]);
        assert_eq!(
            tier(&s, &kit(TITLE, &SCOPED, None)).unwrap(),
            TrustTier::Official
        );
        assert_eq!(
            tier(&s, &kit(&TITLE.to_ascii_uppercase(), &SCOPED, None)).unwrap(),
            TrustTier::Official
        );
        assert_eq!(
            tier(&s, &kit(OTHER, &SCOPED, None)).unwrap(),
            TrustTier::LocalUnsigned
        );
        assert_eq!(
            tier(&s, &kit(TITLE, &EXPIRED, None)).unwrap(),
            TrustTier::LocalUnsigned
        );
        assert!(
            s.policy_for(TITLE, "2025-12-31")
                .official_keys
                .contains_key(&key_id_hex(&pk(&EXPIRED)))
        );
    }

    #[test]
    fn a_revoked_delegated_key_is_refused() {
        let s = store(&[&OFFICIAL]);
        assert_eq!(
            tier(&s, &kit(TITLE, &OFFICIAL, None)).unwrap_err().code,
            "revoked"
        );
        assert_eq!(
            tier(&s, &kit(TITLE, &MAINTAINER, None)).unwrap(),
            TrustTier::TrustedCreator
        );
    }

    #[test]
    fn kit_cert_scope_and_root_come_from_the_bundled_root() {
        let s = load(&root_keys_toml(), None, None, 0, 0).unwrap();
        let signer = [0x77; 32];
        let cert = sign_kit_cert(
            &ROOT,
            &pk(&signer),
            DelegationRole::Maintainer,
            &[TITLE],
            None,
            Some("2027-01-01"),
        )
        .unwrap();
        assert_eq!(
            tier(&s, &kit(TITLE, &signer, Some(&cert))).unwrap(),
            TrustTier::Official
        );
        assert_eq!(
            tier(&s, &kit(OTHER, &signer, Some(&cert)))
                .unwrap_err()
                .code,
            "scope"
        );
        // Without the trust files the same kit stays tier 2, as before.
        let kit = kit(TITLE, &signer, Some(&cert));
        assert_eq!(
            pnk::load(&kit, &TrustPolicy::default())
                .unwrap()
                .verification
                .tier,
            TrustTier::LocalUnsigned
        );
    }

    #[test]
    fn older_documents_and_foreign_signatures_are_refused() {
        let root = root_keys_toml();
        let d = delegations(2);
        let r = revocations(1, &[]);
        let s = load(&root, Some(&d), Some(&r), 2, 1).unwrap();
        assert_eq!((s.delegations_serial, s.revocations_serial), (2, 1));
        assert_eq!(
            load(&root, Some(&d), Some(&r), 3, 0).unwrap_err().code,
            "rollback"
        );
        assert_eq!(
            load(&root, Some(&d), Some(&r), 0, 2).unwrap_err().code,
            "rollback"
        );
        assert_eq!(
            load(&root, Some(&d), None, 0, 1).unwrap_err().code,
            "rollback"
        );

        let self_revoking = revocations(3, &[&ROOT]);
        assert_eq!(
            load(&root, None, Some(&self_revoking), 0, 0)
                .unwrap_err()
                .code,
            "revoked"
        );

        let foreign =
            sign_signed_toml(&[0x99; 32], format_delegations_toml(5, &[]).as_bytes()).unwrap();
        assert_eq!(
            load(&root, Some(&foreign), None, 0, 0).unwrap_err().code,
            "signature"
        );
        let mut tampered = d.clone();
        tampered[30] ^= 1;
        assert!(load(&root, Some(&tampered), None, 0, 0).is_err());
    }

    /// Every pair of what a sync can bring for the two lists, over a held trust with serial 2 of both.
    #[test]
    fn each_list_is_judged_on_its_own() {
        const NAMES: [&str; 6] = [
            "newer",
            "older",
            "bad signature",
            "broken",
            "absent",
            "same",
        ];
        let foreign = |doc: String| Some(sign_signed_toml(&[0x99; 32], doc.as_bytes()).unwrap());
        let broken = Some(b"not a list".to_vec());
        let dels = [
            Some(delegations(3)),
            Some(delegations(1)),
            foreign(format_delegations_toml(3, &[])),
            broken.clone(),
            None,
            Some(delegations(2)),
        ];
        let revs = [
            Some(revocations(3, &[&OFFICIAL])),
            Some(revocations(1, &[])),
            foreign(format_revocations_toml(3, &[])),
            broken,
            None,
            Some(revocations(2, &[])),
        ];
        let root = root_keys_toml();
        let held = load(
            &root,
            Some(&delegations(2)),
            Some(&revocations(2, &[])),
            0,
            0,
        )
        .unwrap();
        let official = bytes_to_hex(&pk(&OFFICIAL));
        let feed =
            r#"{"version":1,"channel":"stable","generated_at":"2026-12-20T12:00:00Z","kits":[]}"#;
        let sig: String =
            ed25519_dalek::Signer::sign(&SigningKey::from_bytes(&OFFICIAL), feed.as_bytes())
                .to_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();

        for (d, del) in dels.iter().enumerate() {
            for (r, rev) in revs.iter().enumerate() {
                let at = format!("delegations {}, revocations {}", NAMES[d], NAMES[r]);
                let (s, refused) =
                    TrustStore::update(Some(&held), &root, del.as_deref(), rev.as_deref(), 2, 2)
                        .unwrap();
                assert_eq!(s.delegations_serial, if d == 0 { 3 } else { 2 }, "{at}");
                assert_eq!(s.revocations_serial, if r == 0 { 3 } else { 2 }, "{at}");
                assert_eq!(s.delegations.len(), held.delegations.len(), "{at}");
                assert_eq!(refused.delegations.is_some(), (1..4).contains(&d), "{at}");
                assert_eq!(refused.revocations.is_some(), (1..4).contains(&r), "{at}");
                // The feed is signed by the key the newer revocation list revokes.
                let keys = s.feed_pubkeys_hex(TODAY);
                assert_eq!(keys.contains(&official), r != 0, "{at}");
                let answer = crate::feed::verify_and_filter_feed_with_keys(feed, &sig, &keys, "[]");
                assert_eq!(
                    answer.contains("\"signature_verified\":true"),
                    r != 0,
                    "{at}: {answer}"
                );
            }
        }
    }

    #[test]
    fn without_a_known_revocation_list_nothing_is_trusted() {
        let root = root_keys_toml();
        let (d, r) = (delegations(2), revocations(2, &[&OFFICIAL]));
        for rev in [None, Some(&b"broken"[..]), Some(&revocations(1, &[])[..])] {
            assert!(TrustStore::update(None, &root, Some(&d), rev, 2, 2).is_err());
        }
        // The delegations alone may be missing or refused: the root keys and what is revoked still hold.
        for del in [None, Some(&b"broken"[..]), Some(&delegations(1)[..])] {
            let (s, refused) = TrustStore::update(None, &root, del, Some(&r), 2, 2).unwrap();
            assert_eq!((s.delegations_serial, s.revocations_serial), (0, 2));
            assert_eq!(s.feed_pubkeys_hex(TODAY).len(), 1);
            assert_eq!(refused.delegations.is_some(), del.is_some());
        }
    }

    #[test]
    fn a_held_delegation_list_falls_with_its_root_key() {
        const ROOT_2: [u8; 32] = [0x12; 32];
        let mut root = root_keys_toml();
        let k2 = pk(&ROOT_2);
        root.extend(format!("{} = \"{}\"\n", key_id_hex(&k2), base64_std(&k2)).bytes());
        let held = load(&root, Some(&delegations(2)), None, 0, 0).unwrap();
        let entry = |seed: &[u8; 32]| RevocationEntry {
            key_id: key_id_hex(&pk(seed)),
            revoked_on: None,
            reason: None,
        };
        let by_2 = |serial, seeds: &[&[u8; 32]]| {
            let entries: Vec<_> = seeds.iter().map(|s| entry(s)).collect();
            sign_signed_toml(
                &ROOT_2,
                format_revocations_toml(serial, &entries).as_bytes(),
            )
            .unwrap()
        };
        let (s, _) =
            TrustStore::update(Some(&held), &root, None, Some(&by_2(1, &[&ROOT])), 0, 0).unwrap();
        assert_eq!(s.feed_pubkeys_hex(TODAY), vec![bytes_to_hex(&k2)]);
        // and the revoked root key can no longer sign a list that takes it back
        let (s, refused) =
            TrustStore::update(Some(&s), &root, None, Some(&revocations(9, &[])), 0, 0).unwrap();
        assert_eq!(s.revocations_serial, 1);
        assert_eq!(refused.revocations.unwrap().code, "revoked");
    }

    #[test]
    fn set_trust_preserves_valid_store_on_refusal_and_clears_when_none() {
        let json = set_trust(Some(&root_keys_toml()), Some(&delegations(2)), None, 0, 0).unwrap();
        assert!(json.contains("\"delegations_serial\":2"), "{json}");
        assert!(
            !policy_for_kit_bytes(&kit(TITLE, &OFFICIAL, None))
                .official_keys
                .is_empty()
        );
        let json = set_trust(
            Some(&root_keys_toml()),
            Some(&delegations(2)),
            Some(&revocations(1, &[&MAINTAINER])),
            3,
            0,
        )
        .unwrap();
        assert!(
            json.contains("\"delegations_refused\":\"delegations.toml serial 2 is older"),
            "{json}"
        );
        assert!(
            json.contains("\"revocations_serial\":1") && !json.contains("revocations_refused"),
            "{json}"
        );
        assert!(set_trust(Some(b"broken"), None, None, 0, 0).is_err());
        assert!(
            !policy_for_kit_bytes(&kit(TITLE, &OFFICIAL, None))
                .official_keys
                .is_empty()
        );
        set_trust(None, None, None, 0, 0).unwrap();
        assert!(
            policy_for_kit_bytes(&kit(TITLE, &OFFICIAL, None))
                .root_keys
                .is_empty()
        );
    }

    #[test]
    fn the_bundled_root_key_file_loads() {
        let bundled = include_bytes!("../../../app/src/main/assets/pnk-trust/root_keys.toml");
        let s = load(bundled, None, None, 0, 0).unwrap();
        assert_eq!(s.root_key_ids(), vec!["4a264e92aec74b19".to_string()]);
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
        assert_eq!(civil_date(19_723), "2024-01-01");
        assert_eq!(civil_date(20_804), "2026-12-17");
        assert_eq!(today_utc().len(), 10);
    }
}
