// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Ed25519 signature verification (`kit.sig`) and 3-tier capability trust evaluation (`pnk-1.md` section 8).

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::container::sha256_bytes;
use crate::delegation::{KitCert, check_date_window, inspect_kit_cert, is_valid_utc_date};
use crate::error::PnkError;
use crate::manifest::{Capabilities, decode_strict_utf8_lf};

pub(crate) const SIG_PREFIX: &str = "# mncf-signature: ";

/// Signature verification status for `kit.sig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignatureState {
    Verified,
    Unsigned,
    UnknownKey,
    Revoked,
    Invalid,
}

/// 3-tier trust classification for a `.pnk` kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TrustTier {
    Official,
    TrustedCreator,
    LocalUnsigned,
}

impl SignatureState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unsigned => "unsigned",
            Self::UnknownKey => "unknown_key",
            Self::Revoked => "revoked",
            Self::Invalid => "invalid",
        }
    }
}

impl TrustTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::TrustedCreator => "trusted_creator",
            Self::LocalUnsigned => "local_unsigned",
        }
    }

    /// 0 for the most trust.
    pub fn level(self) -> u8 {
        match self {
            Self::Official => 0,
            Self::TrustedCreator => 1,
            Self::LocalUnsigned => 2,
        }
    }
}

/// Configured trust keys and revocations (`mncf-keys/1` equivalent).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct TrustPolicy {
    pub official_keys: HashMap<String, [u8; 32]>,
    pub trusted_creator_keys: HashMap<String, [u8; 32]>,
    pub root_keys: HashMap<String, [u8; 32]>,
    pub revoked_key_ids: HashSet<String>,
    pub now_utc_date: Option<String>,
}

/// Verification outcome for a `.pnk` manifest + `kit.sig` (+ optional `kit.cert`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KitVerification {
    pub state: SignatureState,
    pub tier: TrustTier,
    pub verified_key_ids: Vec<String>,
    pub delegated_by_root: Option<String>,
    pub delegation_role: Option<String>,
}

/// Canonical capability gate states matching `02-trust-and-patch-ops.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CapabilityGateState {
    NotRequested,
    AutoAllowed,
    NoticeRequired,
    OptInOffByDefault,
}

impl CapabilityGateState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRequested => "not_requested",
            Self::AutoAllowed => "auto_allowed",
            Self::NoticeRequired => "notice_required",
            Self::OptInOffByDefault => "opt_in_off_by_default",
        }
    }
}

/// Effective runtime capability policy derived from `TrustTier` and declared `[capabilities]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CapabilityDecision {
    pub runtime_tuning: CapabilityGateState,
    pub typed_patches: CapabilityGateState,
    pub raw_code_cuts: CapabilityGateState,
    pub content_recipes: CapabilityGateState,
    pub native_screen_fill: CapabilityGateState,
    pub custom_readers: CapabilityGateState,
    pub anchors: CapabilityGateState,
    pub allow_runtime_tuning: bool,
    pub allow_typed_patches: bool,
    pub allow_raw_code_cuts: bool,
    pub raw_code_cuts_require_opt_in: bool,
    pub allow_content_recipes: bool,
    pub allow_native_screen_fill: bool,
    pub allow_custom_readers: bool,
    pub allow_wasm_readers: bool,
    pub allow_anchors: bool,
}

/// Computes the 16-hex-digit key ID (first 8 bytes of SHA-256(public_key)) matching `mncf/1`.
pub fn key_id_hex(pubkey: &[u8; 32]) -> String {
    let digest = sha256_bytes(pubkey);
    hex::encode(&digest[..8])
}

/// Formats one `# mncf-signature: ed25519 <key_id> <base64_sig>` line.
pub fn format_signature_line(pubkey: &[u8; 32], sig_bytes: &[u8; 64]) -> String {
    format!(
        "{SIG_PREFIX}ed25519 {} {}\n",
        key_id_hex(pubkey),
        STANDARD.encode(sig_bytes)
    )
}

/// Computes the canonical SHA-256 digest of `kit.toml` bytes used as the signing payload for `kit.sig`.
pub fn kit_toml_digest(kit_toml: &[u8]) -> [u8; 32] {
    sha256_bytes(kit_toml)
}

/// Signs `SHA-256(kit.toml)` with an Ed25519 secret seed and returns canonical `kit.sig` bytes.
pub fn sign_kit_toml(seed: &[u8; 32], kit_toml: &[u8]) -> Vec<u8> {
    let signing_key = SigningKey::from_bytes(seed);
    let digest = kit_toml_digest(kit_toml);
    let sig: Signature = signing_key.sign(&digest);
    format_signature_line(&signing_key.verifying_key().to_bytes(), &sig.to_bytes()).into_bytes()
}

pub(crate) struct SigLineOutcome {
    pub verified_ids: Vec<String>,
    pub any_revoked: bool,
}

pub(crate) fn verify_sig_lines(
    lines: &[&str],
    digest: &[u8; 32],
    lookup_key: impl Fn(&str) -> Option<[u8; 32]>,
    revoked_key_ids: &HashSet<String>,
) -> Result<SigLineOutcome, PnkError> {
    let mut any_revoked = false;
    let mut verified_ids = Vec::new();

    for &line in lines {
        let Some(rest) = line.strip_prefix(SIG_PREFIX) else {
            return Err(PnkError::new(
                "signature",
                format!("malformed signature line: {line:?}"),
            ));
        };
        let parts: Vec<&str> = rest.split(' ').collect();
        if parts.len() != 3 || parts[0].is_empty() || parts[2].is_empty() {
            return Err(PnkError::new(
                "signature",
                format!("invalid signature header: {line:?}"),
            ));
        }
        let is_lower_hex16 = parts[1].len() == 16
            && parts[1]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !is_lower_hex16 {
            return Err(PnkError::new(
                "signature",
                format!("key_id must be 16 lower-case hex digits: {line:?}"),
            ));
        }
        let key_id = parts[1].to_string();
        if revoked_key_ids.contains(&key_id) {
            any_revoked = true;
        }
        if parts[0] != "ed25519" {
            // Unknown future signature algorithm; cannot verify with Ed25519 -> resolves to UnknownKey unless another line verifies.
            continue;
        }
        let raw_sig = STANDARD
            .decode(parts[2])
            .ok()
            .and_then(|v| <[u8; 64]>::try_from(v).ok())
            .ok_or_else(|| PnkError::new("signature", "invalid base64 Ed25519 signature"))?;

        if let Some(pk) = lookup_key(&key_id) {
            let vk = VerifyingKey::from_bytes(&pk)
                .map_err(|e| PnkError::new("signature", format!("invalid Ed25519 public key {key_id}: {e}")))?;
            let sig = Signature::from_bytes(&raw_sig);
            vk.verify_strict(digest, &sig).map_err(|_| {
                PnkError::new(
                    "signature",
                    format!("Ed25519 signature verification failed for key {key_id}"),
                )
            })?;
            verified_ids.push(key_id);
        }
    }

    Ok(SigLineOutcome {
        verified_ids,
        any_revoked,
    })
}

/// The certificate when it may vouch for a kit of `title_id` today; `None` when no root key of the policy signed it, or its role
/// is one this library does not know.
fn usable_cert(cert_bytes: &[u8], title_id: &str, policy: &TrustPolicy) -> Result<Option<KitCert>, PnkError> {
    let (cert, root_trusted) = match inspect_kit_cert(cert_bytes, &policy.root_keys, &policy.revoked_key_ids) {
        Err(e) if e.code == "schema:cert.role" && e.is_unknown_word() => return Ok(None),
        r => r?,
    };
    if !root_trusted {
        return Ok(None);
    }
    let scope = &cert.scope_title_ids;
    if !scope.is_empty() && !scope.iter().any(|t| t.eq_ignore_ascii_case(title_id)) {
        return Err(PnkError::new(
            "scope",
            format!("kit.cert does not authorize title_id {title_id:?}"),
        ));
    }
    check_date_window(
        cert.valid_from.as_deref(),
        cert.expires_at.as_deref(),
        policy.now_utc_date.as_deref(),
        "kit.cert",
    )?;
    Ok(Some(cert))
}

/// Verifies `kit.sig` (and optional inline `kit.cert`) over `SHA-256(kit.toml)` against `manifest_signers` and `policy`.
pub fn verify_kit_signature_with_cert(
    kit_toml: &[u8],
    kit_sig: Option<&[u8]>,
    kit_cert: Option<&[u8]>,
    title_id: &str,
    manifest_signers: &[[u8; 32]],
    policy: &TrustPolicy,
) -> Result<KitVerification, PnkError> {
    if let Some(now) = policy.now_utc_date.as_deref()
        && !is_valid_utc_date(now)
    {
        return Err(PnkError::new(
            "date",
            format!("invalid policy.now_utc_date {now:?}; expected YYYY-MM-DD"),
        ));
    }

    let Some(sig_bytes) = kit_sig else {
        if kit_cert.is_some() {
            return Err(PnkError::new("signature", "kit.cert cannot appear without kit.sig"));
        }
        return Ok(KitVerification {
            state: SignatureState::Unsigned,
            tier: TrustTier::LocalUnsigned,
            verified_key_ids: Vec::new(),
            delegated_by_root: None,
            delegation_role: None,
        });
    };

    // A certificate only adds trust. One that cannot be used decides nothing for a kit whose key the policy knows anyway.
    let (authorized_cert, cert_problem) = match kit_cert.map(|c| usable_cert(c, title_id, policy)).transpose() {
        Ok(cert) => (cert.flatten(), None),
        Err(e) => (None, Some(e)),
    };

    let text = decode_strict_utf8_lf(sig_bytes, "kit.sig")?;
    let mut lines = Vec::new();
    for line in text.lines() {
        if !line.is_empty() {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Err(PnkError::new("signature", "kit.sig is empty"));
    }

    let mut signer_map: HashMap<String, [u8; 32]> = HashMap::new();
    for k in manifest_signers {
        signer_map.insert(key_id_hex(k), *k);
    }

    let digest = sha256_bytes(kit_toml);
    let outcome = verify_sig_lines(
        &lines,
        &digest,
        |key_id| {
            policy
                .official_keys
                .get(key_id)
                .copied()
                .or_else(|| policy.trusted_creator_keys.get(key_id).copied())
                .or_else(|| {
                    authorized_cert
                        .as_ref()
                        .filter(|c| c.delegated_key_id == key_id)
                        .map(|c| c.delegated_pubkey)
                })
                .or_else(|| signer_map.get(key_id).copied())
        },
        &policy.revoked_key_ids,
    )?;

    if outcome.any_revoked {
        return Err(PnkError::new("revoked", "kit.sig references a revoked signing key"));
    }

    let known = |keys: &HashMap<String, [u8; 32]>| outcome.verified_ids.iter().any(|id| keys.contains_key(id));
    let (any_official, any_creator) = (known(&policy.official_keys), known(&policy.trusted_creator_keys));
    if let Some(e) = cert_problem
        && !any_official
        && !any_creator
    {
        return Err(e);
    }
    let cert = authorized_cert.filter(|c| outcome.verified_ids.contains(&c.delegated_key_id));
    let cert_tier = cert.as_ref().map(|c| c.role.tier());

    let tier = if any_official || cert_tier == Some(TrustTier::Official) {
        TrustTier::Official
    } else if any_creator || cert_tier == Some(TrustTier::TrustedCreator) {
        TrustTier::TrustedCreator
    } else {
        TrustTier::LocalUnsigned
    };
    Ok(KitVerification {
        state: if tier == TrustTier::LocalUnsigned {
            SignatureState::UnknownKey
        } else {
            SignatureState::Verified
        },
        tier,
        verified_key_ids: outcome.verified_ids,
        delegated_by_root: cert.as_ref().map(|c| c.signed_by_root_key_id.clone()),
        delegation_role: cert.map(|c| c.role.as_str().to_string()),
    })
}

/// Verifies `kit.sig` over `SHA-256(kit.toml)` against `signers` and `policy`.
pub fn verify_kit_signature(
    kit_toml: &[u8],
    kit_sig: Option<&[u8]>,
    manifest_signers: &[[u8; 32]],
    policy: &TrustPolicy,
) -> Result<KitVerification, PnkError> {
    verify_kit_signature_with_cert(kit_toml, kit_sig, None, "", manifest_signers, policy)
}

fn gate_if(requested: bool, when_true: CapabilityGateState) -> CapabilityGateState {
    if requested {
        when_true
    } else {
        CapabilityGateState::NotRequested
    }
}

/// Evaluates runtime capability permissions for a verified trust tier.
pub fn evaluate_capabilities(tier: TrustTier, caps: &Capabilities) -> CapabilityDecision {
    match tier {
        TrustTier::Official => CapabilityDecision {
            runtime_tuning: gate_if(caps.runtime_tuning, CapabilityGateState::AutoAllowed),
            typed_patches: gate_if(caps.typed_patches, CapabilityGateState::AutoAllowed),
            raw_code_cuts: gate_if(caps.raw_code_cuts, CapabilityGateState::AutoAllowed),
            content_recipes: gate_if(caps.content_recipes, CapabilityGateState::AutoAllowed),
            native_screen_fill: gate_if(caps.native_screen_fill, CapabilityGateState::AutoAllowed),
            custom_readers: gate_if(caps.custom_readers, CapabilityGateState::AutoAllowed),
            anchors: gate_if(caps.anchors, CapabilityGateState::AutoAllowed),
            allow_runtime_tuning: caps.runtime_tuning,
            allow_typed_patches: caps.typed_patches,
            allow_raw_code_cuts: caps.raw_code_cuts,
            raw_code_cuts_require_opt_in: false,
            allow_content_recipes: caps.content_recipes,
            allow_native_screen_fill: caps.native_screen_fill,
            allow_custom_readers: caps.custom_readers,
            allow_wasm_readers: caps.custom_readers,
            allow_anchors: caps.anchors,
        },
        TrustTier::TrustedCreator => CapabilityDecision {
            runtime_tuning: gate_if(caps.runtime_tuning, CapabilityGateState::AutoAllowed),
            typed_patches: gate_if(caps.typed_patches, CapabilityGateState::AutoAllowed),
            raw_code_cuts: gate_if(caps.raw_code_cuts, CapabilityGateState::NoticeRequired),
            content_recipes: gate_if(caps.content_recipes, CapabilityGateState::AutoAllowed),
            native_screen_fill: gate_if(caps.native_screen_fill, CapabilityGateState::AutoAllowed),
            custom_readers: gate_if(caps.custom_readers, CapabilityGateState::NoticeRequired),
            anchors: gate_if(caps.anchors, CapabilityGateState::AutoAllowed),
            allow_runtime_tuning: caps.runtime_tuning,
            allow_typed_patches: caps.typed_patches,
            allow_raw_code_cuts: caps.raw_code_cuts,
            raw_code_cuts_require_opt_in: false,
            allow_content_recipes: caps.content_recipes,
            allow_native_screen_fill: caps.native_screen_fill,
            allow_custom_readers: caps.custom_readers,
            allow_wasm_readers: false,
            allow_anchors: caps.anchors,
        },
        TrustTier::LocalUnsigned => CapabilityDecision {
            runtime_tuning: gate_if(caps.runtime_tuning, CapabilityGateState::NoticeRequired),
            typed_patches: gate_if(caps.typed_patches, CapabilityGateState::NoticeRequired),
            raw_code_cuts: gate_if(caps.raw_code_cuts, CapabilityGateState::OptInOffByDefault),
            content_recipes: gate_if(caps.content_recipes, CapabilityGateState::AutoAllowed),
            native_screen_fill: gate_if(caps.native_screen_fill, CapabilityGateState::AutoAllowed),
            custom_readers: gate_if(caps.custom_readers, CapabilityGateState::OptInOffByDefault),
            anchors: gate_if(caps.anchors, CapabilityGateState::NoticeRequired),
            allow_runtime_tuning: caps.runtime_tuning,
            allow_typed_patches: caps.typed_patches,
            allow_raw_code_cuts: false,
            raw_code_cuts_require_opt_in: caps.raw_code_cuts,
            allow_content_recipes: caps.content_recipes,
            allow_native_screen_fill: caps.native_screen_fill,
            allow_custom_readers: false,
            allow_wasm_readers: false,
            allow_anchors: caps.anchors,
        },
    }
}
