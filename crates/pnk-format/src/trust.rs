//! Ed25519 signature verification (`kit.sig`) and 3-tier capability trust evaluation (`pnk-1.md` section 8).

use std::collections::{HashMap, HashSet};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};

use crate::container::sha256_bytes;
use crate::error::PnkError;
use crate::manifest::{decode_strict_utf8_lf, Capabilities};

const SIG_PREFIX: &str = "# mncf-signature: ";

/// Signature verification status for `kit.sig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureState {
    Verified,
    Unsigned,
    UnknownKey,
    Revoked,
    Invalid,
}

/// 3-tier trust classification for a `.pnk` kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustTier {
    Official,
    TrustedCreator,
    LocalUnsigned,
}

/// Configured trust keys and revocations (`mncf-keys/1` equivalent).
#[derive(Debug, Clone, Default)]
pub struct TrustPolicy {
    pub official_keys: HashMap<String, [u8; 32]>,
    pub trusted_creator_keys: HashMap<String, [u8; 32]>,
    pub revoked_key_ids: HashSet<String>,
}

/// Verification outcome for a `.pnk` manifest + `kit.sig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitVerification {
    pub state: SignatureState,
    pub tier: TrustTier,
    pub verified_key_ids: Vec<String>,
}

/// Canonical capability gate states matching `02-trust-and-patch-ops.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    format!("{SIG_PREFIX}ed25519 {} {}\n", key_id_hex(pubkey), STANDARD.encode(sig_bytes))
}

/// Verifies `kit.sig` over `SHA-256(kit.toml)` against `signers` and `policy`.
pub fn verify_kit_signature(
    kit_toml: &[u8],
    kit_sig: Option<&[u8]>,
    manifest_signers: &[[u8; 32]],
    policy: &TrustPolicy,
) -> Result<KitVerification, PnkError> {
    let Some(sig_bytes) = kit_sig else {
        return Ok(KitVerification {
            state: SignatureState::Unsigned,
            tier: TrustTier::LocalUnsigned,
            verified_key_ids: Vec::new(),
        });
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
    let mut any_revoked = false;
    let mut any_official = false;
    let mut any_creator = false;
    let mut verified_ids = Vec::new();

    for line in lines {
        let Some(rest) = line.strip_prefix(SIG_PREFIX) else {
            return Err(PnkError::new("signature", format!("malformed signature line: {line:?}")));
        };
        let parts: Vec<&str> = rest.split(' ').collect();
        if parts.len() != 3 || parts[0].is_empty() {
            return Err(PnkError::new("signature", format!("invalid signature header: {line:?}")));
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
        if policy.revoked_key_ids.contains(&key_id) {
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

        let key_opt = policy
            .official_keys
            .get(&key_id)
            .or_else(|| policy.trusted_creator_keys.get(&key_id))
            .or_else(|| signer_map.get(&key_id));

        if let Some(pk) = key_opt {
            let vk = VerifyingKey::from_bytes(pk)
                .map_err(|e| PnkError::new("signature", format!("invalid Ed25519 public key {key_id}: {e}")))?;
            let sig = Signature::from_bytes(&raw_sig);
            vk.verify_strict(&digest, &sig)
                .map_err(|_| PnkError::new("signature", format!("Ed25519 signature verification failed for key {key_id}")))?;
            verified_ids.push(key_id.clone());
            if policy.official_keys.contains_key(&key_id) {
                any_official = true;
            } else if policy.trusted_creator_keys.contains_key(&key_id) {
                any_creator = true;
            }
        }
    }

    if any_revoked {
        return Err(PnkError::new("revoked", "kit.sig references a revoked signing key"));
    }

    if any_official {
        Ok(KitVerification {
            state: SignatureState::Verified,
            tier: TrustTier::Official,
            verified_key_ids: verified_ids,
        })
    } else if any_creator {
        Ok(KitVerification {
            state: SignatureState::Verified,
            tier: TrustTier::TrustedCreator,
            verified_key_ids: verified_ids,
        })
    } else {
        Ok(KitVerification {
            state: SignatureState::UnknownKey,
            tier: TrustTier::LocalUnsigned,
            verified_key_ids: verified_ids,
        })
    }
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
