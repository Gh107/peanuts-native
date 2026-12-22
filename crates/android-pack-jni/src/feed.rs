// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Re-exports the canonical signed `.pnk` feed verifier and epoch-window diff engine from `pnk`, and checks a feed
//! against the app's trusted keys (`trust.rs`).

pub use pnk::feed::*;

use crate::trust;
use rt_config::{PN_EPOCH_CURRENT, PN_EPOCH_FLOOR};

/// Verifies and diffs a feed JSON against either an explicit `pubkey_hex` or (when empty) all active
/// trusted feed signing keys loaded via `nativeSetTrust`.
pub fn verify_and_filter_feed_trusted(
    feed_json: &str,
    sig_hex: &str,
    pubkey_hex: &str,
    installed_json: &str,
) -> String {
    let trimmed = pubkey_hex.trim();
    if !trimmed.is_empty() {
        return verify_and_filter_feed_json(
            feed_json,
            sig_hex,
            trimmed,
            installed_json,
            PN_EPOCH_FLOOR,
            PN_EPOCH_CURRENT,
        );
    }
    let keys = trust::active_feed_pubkeys_hex();
    verify_and_filter_feed_with_keys(feed_json, sig_hex, &keys, installed_json)
}

pub(crate) fn verify_and_filter_feed_with_keys(
    feed_json: &str,
    sig_hex: &str,
    keys: &[String],
    installed_json: &str,
) -> String {
    if keys.is_empty() {
        return serde_json::json!({
            "ok": false,
            "error": "no trusted feed signing keys are loaded",
            "signature_verified": false,
            "channel": "",
            "generated_at": "",
            "entries": []
        })
        .to_string();
    }
    let mut last_err = "feed signature did not verify against any active trusted key".to_string();
    for key in keys {
        let res = verify_and_filter_feed(
            feed_json,
            sig_hex,
            key,
            installed_json,
            PN_EPOCH_FLOOR,
            PN_EPOCH_CURRENT,
        );
        if res.signature_verified {
            return serde_json::to_string(&res).unwrap_or_else(|e| {
                serde_json::json!({
                    "ok": false,
                    "error": format!("serialization failed: {e}"),
                    "signature_verified": false,
                    "channel": "",
                    "generated_at": "",
                    "entries": []
                })
                .to_string()
            });
        }
        if let Some(err) = res.error {
            last_err = err;
        }
    }
    serde_json::json!({
        "ok": false,
        "error": last_err,
        "signature_verified": false,
        "channel": "",
        "generated_at": "",
        "entries": []
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_and_filter_feed_trusted_enforces_active_keys_and_accepts_fixes_size() {
        use base64::Engine;
        use ed25519_dalek::{Signer, SigningKey};
        use pnk_format::{
            DelegationEntry, DelegationRole, RevocationEntry, format_delegations_toml,
            format_revocations_toml, key_id_hex, sign_signed_toml,
        };

        fn pk(seed: &[u8; 32]) -> [u8; 32] {
            SigningKey::from_bytes(seed).verifying_key().to_bytes()
        }
        fn b64(b: &[u8]) -> String {
            base64::engine::general_purpose::STANDARD.encode(b)
        }
        fn hex_bytes(b: &[u8]) -> String {
            let mut s = String::with_capacity(b.len() * 2);
            for x in b {
                use std::fmt::Write;
                let _ = write!(&mut s, "{x:02x}");
            }
            s
        }
        fn sig_hex(seed: &[u8; 32], msg: &[u8]) -> String {
            let sig = SigningKey::from_bytes(seed).sign(msg);
            hex_bytes(&sig.to_bytes())
        }
        fn del_entry(
            seed: &[u8; 32],
            role: DelegationRole,
            scope: &[&str],
            expires_at: Option<&str>,
        ) -> DelegationEntry {
            let p = pk(seed);
            DelegationEntry {
                key_id: key_id_hex(&p),
                pubkey: p,
                role,
                scope_title_ids: scope.iter().map(|s| s.to_string()).collect(),
                valid_from: None,
                expires_at: expires_at.map(str::to_string),
                note: None,
            }
        }

        let root_seed = [0x11u8; 32];
        let official_seed = [0x22u8; 32];
        let ci_seed = [0x33u8; 32];
        let maint_seed = [0x44u8; 32];
        let scoped_seed = [0x55u8; 32];
        let expired_seed = [0x66u8; 32];
        let revoked_seed = [0x77u8; 32];

        let root_pk = pk(&root_seed);
        let root_toml = format!(
            "[root_keys]\n{} = \"{}\"\n",
            key_id_hex(&root_pk),
            b64(&root_pk)
        );
        let del_entries = [
            del_entry(&official_seed, DelegationRole::OfficialCatalog, &[], None),
            del_entry(&ci_seed, DelegationRole::TrustedCi, &[], None),
            del_entry(&maint_seed, DelegationRole::Maintainer, &[], None),
            del_entry(
                &scoped_seed,
                DelegationRole::OfficialCatalog,
                &["01000000000abc10"],
                None,
            ),
            del_entry(
                &expired_seed,
                DelegationRole::OfficialCatalog,
                &[],
                Some("2020-01-01"),
            ),
            del_entry(&revoked_seed, DelegationRole::OfficialCatalog, &[], None),
        ];
        let del_toml = sign_signed_toml(
            &root_seed,
            format_delegations_toml(1, &del_entries).as_bytes(),
        )
        .unwrap();
        let rev_toml = sign_signed_toml(
            &root_seed,
            format_revocations_toml(
                1,
                &[RevocationEntry {
                    key_id: key_id_hex(&pk(&revoked_seed)),
                    revoked_on: None,
                    reason: None,
                }],
            )
            .as_bytes(),
        )
        .unwrap();

        let store = trust::TrustStore::update(
            None,
            root_toml.as_bytes(),
            Some(&del_toml),
            Some(&rev_toml),
            0,
            0,
        )
        .unwrap()
        .0;
        let active_keys = store.feed_pubkeys_hex("2026-12-20");

        let feed = serde_json::json!({
            "version": 1,
            "channel": "stable",
            "generated_at": "2026-12-20T12:00:00Z",
            "kits": [
                {
                    "title_id": "fixes",
                    "name": "Fixes",
                    "kit_version": "1.0.0",
                    "tier": "official",
                    "engine_baseline": 1,
                    "core_api": 2,
                    "sha256": "a".repeat(64),
                    "download_url": "https://example.com/fixes.pnk",
                    "size": 12345
                }
            ]
        })
        .to_string();

        // Authorized signers: root, unscoped official_catalog, unscoped trusted_ci.
        for seed in [&root_seed, &official_seed, &ci_seed] {
            let out = verify_and_filter_feed_with_keys(
                &feed,
                &sig_hex(seed, feed.as_bytes()),
                &active_keys,
                "[]",
            );
            let v: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(v["ok"], true, "expected ok: {out}");
            assert_eq!(v["signature_verified"], true, "expected verified: {out}");
            assert_eq!(v["entries"][0]["title_id"], "fixes");
            assert_eq!(v["entries"][0]["size"], 12345);
        }

        // Rejected signers: maintainer, title-scoped, expired, revoked.
        for seed in [&maint_seed, &scoped_seed, &expired_seed, &revoked_seed] {
            let out = verify_and_filter_feed_with_keys(
                &feed,
                &sig_hex(seed, feed.as_bytes()),
                &active_keys,
                "[]",
            );
            let v: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(v["ok"], false, "expected rejection: {out}");
            assert_eq!(v["signature_verified"], false, "expected unverified: {out}");
        }

        // Empty active key list fails closed.
        let out_empty = verify_and_filter_feed_with_keys(
            &feed,
            &sig_hex(&root_seed, feed.as_bytes()),
            &[],
            "[]",
        );
        let v_empty: serde_json::Value = serde_json::from_str(&out_empty).unwrap();
        assert_eq!(v_empty["ok"], false);
        assert_eq!(v_empty["signature_verified"], false);
    }
}
