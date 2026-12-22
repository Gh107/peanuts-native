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

use pnk::ops::{ProbeKitResult, probe_kit_bytes as pnk_probe_kit_bytes, to_json_string};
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
    delegations_root: String,
    revoked: HashSet<String>,
    pub delegations_serial: u64,
    pub revocations_serial: u64,
}

impl TrustStore {
    /// Verifies the documents against `root_keys_toml`. A document is refused (`rollback`) when its serial is below
    /// the highest one the app accepted before; a missing document counts as serial 0.
    pub fn load(
        root_keys_toml: &[u8],
        delegations: Option<&[u8]>,
        revocations: Option<&[u8]>,
        min_delegations_serial: u64,
        min_revocations_serial: u64,
    ) -> Result<Self, PnkError> {
        let root_keys = parse_root_keys_bytes(root_keys_toml)?;
        let revocations = revocations
            .map(|b| parse_and_verify_revocations(b, &root_keys, &HashSet::new()))
            .transpose()?;
        let revocations_serial = revocations.as_ref().map_or(0, |d| d.serial);
        check_serial_not_rolled_back(
            revocations_serial,
            min_revocations_serial,
            "revocations.toml",
        )?;
        let revoked = revocations
            .as_ref()
            .map(|d| d.key_id_set())
            .unwrap_or_default();
        // The list was checked against no revocations; a list whose only signers it revokes cannot vouch for itself.
        // Note: with a single bundled root key this blocks self-revocation; if a second root key is added later,
        // tighten this check to require at least one unrevoked root signer.
        if let Some(d) = &revocations
            && d.signed_by_root_key_ids
                .iter()
                .all(|id| revoked.contains(id))
        {
            return Err(PnkError::new(
                "revoked",
                "revocations.toml is signed only by root keys it revokes",
            ));
        }

        let delegations = delegations
            .map(|b| parse_and_verify_delegations(b, &root_keys, &revoked))
            .transpose()?;
        let delegations_serial = delegations.as_ref().map_or(0, |d| d.serial);
        check_serial_not_rolled_back(
            delegations_serial,
            min_delegations_serial,
            "delegations.toml",
        )?;
        let (delegations, delegations_root) = delegations
            .map(|d| {
                (
                    d.entries,
                    d.signed_by_root_key_ids
                        .into_iter()
                        .next()
                        .unwrap_or_default(),
                )
            })
            .unwrap_or_default();

        Ok(Self {
            root_keys,
            delegations,
            delegations_root,
            revoked,
            delegations_serial,
            revocations_serial,
        })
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
            res.delegated_by_root = Some(self.delegations_root.clone());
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

/// Installs the process-wide trust (`nativeSetTrust`). Without root keys trust is cleared (every kit tier 2).
/// A refused update leaves the previously accepted store untouched so a bad remote refresh cannot downgrade trust;
/// if no store was loaded yet, trust remains empty.
pub fn set_trust(
    root_keys_toml: Option<&[u8]>,
    delegations: Option<&[u8]>,
    revocations: Option<&[u8]>,
    min_delegations_serial: u64,
    min_revocations_serial: u64,
) -> Result<String, PnkError> {
    let loaded = root_keys_toml
        .map(|r| {
            TrustStore::load(
                r,
                delegations,
                revocations,
                min_delegations_serial,
                min_revocations_serial,
            )
        })
        .transpose();
    let mut slot = ACTIVE.write().unwrap_or_else(PoisonError::into_inner);
    match loaded {
        Ok(store) => {
            let json = serde_json::json!({
                "ok": true,
                "root_key_ids": store.as_ref().map(TrustStore::root_key_ids).unwrap_or_default(),
                "delegations_serial": store.as_ref().map_or(0, |s| s.delegations_serial),
                "revocations_serial": store.as_ref().map_or(0, |s| s.revocations_serial),
            });
            *slot = store;
            Ok(json.to_string())
        }
        Err(e) => Err(e),
    }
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
    to_json_string(&res).map(crate::wrap_ok_json)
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

    fn store(revoked: &[&[u8; 32]]) -> TrustStore {
        TrustStore::load(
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
        let s = TrustStore::load(&root_keys_toml(), None, None, 0, 0).unwrap();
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
        let s = TrustStore::load(&root, Some(&d), Some(&r), 2, 1).unwrap();
        assert_eq!((s.delegations_serial, s.revocations_serial), (2, 1));
        assert_eq!(
            TrustStore::load(&root, Some(&d), Some(&r), 3, 0)
                .unwrap_err()
                .code,
            "rollback"
        );
        assert_eq!(
            TrustStore::load(&root, Some(&d), Some(&r), 0, 2)
                .unwrap_err()
                .code,
            "rollback"
        );
        assert_eq!(
            TrustStore::load(&root, None, Some(&r), 1, 0)
                .unwrap_err()
                .code,
            "rollback"
        );

        let self_revoking = revocations(3, &[&ROOT]);
        assert_eq!(
            TrustStore::load(&root, None, Some(&self_revoking), 0, 0)
                .unwrap_err()
                .code,
            "revoked"
        );

        let foreign =
            sign_signed_toml(&[0x99; 32], format_delegations_toml(5, &[]).as_bytes()).unwrap();
        assert_eq!(
            TrustStore::load(&root, Some(&foreign), None, 0, 0)
                .unwrap_err()
                .code,
            "signature"
        );
        let mut tampered = d.clone();
        tampered[30] ^= 1;
        assert!(TrustStore::load(&root, Some(&tampered), None, 0, 0).is_err());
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
        assert!(set_trust(Some(&root_keys_toml()), Some(&delegations(2)), None, 3, 0).is_err());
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
        let s = TrustStore::load(bundled, None, None, 0, 0).unwrap();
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
