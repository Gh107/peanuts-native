// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Thin JNI bridge (`libpeanuts_pack.so`) exporting the 4 Phase-2 `.pnk` kit operations plus NSO rewrite:
//! - `nativeVersion`
//! - `nativeProbeKit`
//! - `nativeInstallKit`
//! - `nativeCompileProfile`
//! - `nativeDiffKitImpact`
//! - `nativeRewriteNso`

use std::fmt::Write as _;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jstring, JNI_TRUE};
use jni::JNIEnv;
use pnk_format::container::{is_valid_entry_path, MAX_ARCHIVE_BYTES, MAX_MANIFEST_BYTES};
use pnk_format::{
    diff_kits, load as load_pnk, parse_kit_manifest, validate_zero_game_data, ChangeKind, CompatConfidence,
    CompatStatus, SignatureState, TrustPolicy, TrustTier, UpdateImpact,
};
use pnk_profile::{
    compile_profile_bin, convert_game_tsv, parse_runtime_toml, verify_profile_bin,
};
use rewriter::{load_module, rewrite_module, RewriteOptions, RewriteTarget};
use sha2::{Digest, Sha256};

pub const PACK_ENGINE_VERSION: &str = "peanuts-pack-rust/0.2.1";
pub const MAX_PNK_FILE_BYTES: u64 = MAX_ARCHIVE_BYTES as u64; // 64 MiB
const MAX_NSO_FILE_BYTES: u64 = 512 * 1024 * 1024;
static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

/// Structured error for JSON conversion.
#[derive(Debug, Clone)]
pub struct PackOpError {
    pub code: &'static str,
    pub message: String,
}

impl PackOpError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn to_json(&self) -> String {
        format!(
            "{{\"ok\":false,\"code\":\"{}\",\"error\":\"{}\"}}",
            escape_json(self.code),
            escape_json(&self.message)
        )
    }
}

/// Pure-Rust implementation of `nativeVersion`.
pub fn pack_version() -> &'static str {
    PACK_ENGINE_VERSION
}

fn read_bounded_file(path: &Path, max_bytes: u64, context: &str) -> Result<Vec<u8>, PackOpError> {
    let meta = fs::metadata(path)
        .map_err(|e| PackOpError::new("io", format!("{context} ({}): {e}", path.display())))?;
    if !meta.is_file() {
        return Err(PackOpError::new("io", format!("{context} ({}): not a regular file", path.display())));
    }
    if meta.len() > max_bytes {
        return Err(PackOpError::new(
            "size",
            format!("{context} ({}) exceeds {max_bytes} byte limit ({} bytes)", path.display(), meta.len()),
        ));
    }
    fs::read(path).map_err(|e| PackOpError::new("io", format!("{context} ({}): {e}", path.display())))
}

struct StagingDirGuard(Option<PathBuf>);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn write_atomic_bytes(out_path: &Path, bytes: &[u8]) -> Result<(), PackOpError> {
    let parent = out_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| PackOpError::new("io", format!("create parent dir {}: {e}", parent.display())))?;
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".pnk-tmp-{}-{seq}", std::process::id()));
    if let Err(e) = fs::write(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(PackOpError::new("io", format!("write {}: {e}", tmp_path.display())));
    }
    if out_path.exists() {
        let _ = fs::remove_file(out_path);
    }
    if let Err(e) = fs::rename(&tmp_path, out_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(PackOpError::new("io", format!("rename to {}: {e}", out_path.display())));
    }
    Ok(())
}

fn tier_str_and_level(tier: TrustTier) -> (&'static str, u8) {
    match tier {
        TrustTier::Official => ("official", 0),
        TrustTier::TrustedCreator => ("trusted_creator", 1),
        TrustTier::LocalUnsigned => ("local_unsigned", 2),
    }
}

fn sig_state_str(s: SignatureState) -> &'static str {
    match s {
        SignatureState::Verified => "verified",
        SignatureState::Unsigned => "unsigned",
        SignatureState::UnknownKey => "unknown_key",
        SignatureState::Revoked => "revoked",
        SignatureState::Invalid => "invalid",
    }
}

fn compat_status_str(s: CompatStatus) -> &'static str {
    match s {
        CompatStatus::Perfect => "perfect",
        CompatStatus::Playable => "playable",
        CompatStatus::Ingame => "ingame",
        CompatStatus::Menus => "menus",
        CompatStatus::Boots => "boots",
        CompatStatus::Broken => "broken",
    }
}

fn compat_conf_str(c: CompatConfidence) -> &'static str {
    match c {
        CompatConfidence::DeviceVerified => "device-verified",
        CompatConfidence::CommunityTested => "community-tested",
        CompatConfidence::Experimental => "experimental",
    }
}

fn action_for_impact(impact: UpdateImpact) -> &'static str {
    match impact {
        UpdateImpact::None => "none",
        UpdateImpact::Meta => "meta_only",
        UpdateImpact::Play => "play_only",
        UpdateImpact::Content => "rebuild_content",
        UpdateImpact::Shaders => "rebuild_shaders",
        UpdateImpact::Code => "rebuild_code",
    }
}

fn json_opt_str(s: Option<&str>) -> String {
    match s {
        Some(v) => format!("\"{}\"", escape_json(v)),
        None => "null".to_string(),
    }
}

fn json_str_array<'a, I>(items: I) -> String
where
    I: IntoIterator<Item = &'a str>,
{
    let mut out = String::from("[");
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "\"{}\"", escape_json(item));
    }
    out.push(']');
    out
}

/// Pure-Rust implementation of `nativeProbeKit`: validates a `.pnk` v1 kit and returns full JSON for the 3-tier sheet.
pub fn probe_kit_bytes_with_policy(pnk_bytes: &[u8], policy: &TrustPolicy) -> Result<String, PackOpError> {
    let kit = load_pnk(pnk_bytes, policy).map_err(|e| PackOpError::new("probe", e.to_string()))?;
    let m = &kit.manifest;
    let (tier, tier_level) = tier_str_and_level(kit.verification.tier);
    let cap = &kit.capability_policy;

    let mut holds_json = String::from("[");
    for (idx, h) in m.abi.engine_holds.iter().enumerate() {
        if idx > 0 {
            holds_json.push(',');
        }
        let _ = write!(
            holds_json,
            "{{\"gate\":\"{}\",\"reason\":\"{}\"}}",
            escape_json(&h.gate),
            escape_json(&h.reason)
        );
    }
    holds_json.push(']');

    let mut modules_json = String::from("{");
    for (idx, (k, v)) in m.modules.iter().enumerate() {
        if idx > 0 {
            modules_json.push(',');
        }
        let _ = write!(
            modules_json,
            "\"{}\":{{\"sha256\":\"{}\",\"code_sha256\":{},\"impact\":\"{}\"}}",
            escape_json(k),
            escape_json(&v.sha256),
            json_opt_str(v.code_sha256.as_deref()),
            escape_json(v.impact.as_str())
        );
    }
    modules_json.push('}');

    let authors_json = json_str_array(m.authors.iter().map(String::as_str));
    let keys_json = json_str_array(kit.verification.verified_key_ids.iter().map(String::as_str));
    let has_runtime_profile = kit.container.get("profile/runtime.toml").is_some();
    let has_patches = kit.patches.is_some();
    let has_anchors = kit.container.get("profile/anchors.toml").is_some();

    Ok(format!(
        "{{\"ok\":true,\"id\":\"{}\",\"title_id\":\"{}\",\"name\":\"{}\",\"version\":\"{}\",\
        \"summary\":{},\"authors\":{},\"license\":{},\
        \"engine_baseline\":{},\"holds\":{},\"engine_holds\":{},\
        \"signature_state\":\"{}\",\"tier\":\"{}\",\"tier_level\":{},\"verified_key_ids\":{},\
        \"capabilities\":{{\"runtime_tuning\":\"{}\",\"typed_patches\":\"{}\",\"raw_code_cuts\":\"{}\",\
        \"content_recipes\":\"{}\",\"native_screen_fill\":\"{}\",\"custom_readers\":\"{}\",\"anchors\":\"{}\",\
        \"allow_raw_code_cuts\":{},\"raw_code_cuts_require_opt_in\":{},\"allow_wasm_readers\":{}}},\
        \"modules_count\":{},\"modules\":{},\
        \"compat_status\":{},\"compat_confidence\":{},\
        \"has_runtime_profile\":{},\"has_patches\":{},\"has_anchors\":{}}}",
        escape_json(&m.id),
        escape_json(&m.title_id),
        escape_json(&m.name),
        escape_json(&m.version),
        json_opt_str(m.summary.as_deref()),
        authors_json,
        json_opt_str(m.license.as_deref()),
        m.abi.engine_baseline,
        m.abi.engine_holds.len(),
        holds_json,
        sig_state_str(kit.verification.state),
        tier,
        tier_level,
        keys_json,
        cap.runtime_tuning.as_str(),
        cap.typed_patches.as_str(),
        cap.raw_code_cuts.as_str(),
        cap.content_recipes.as_str(),
        cap.native_screen_fill.as_str(),
        cap.custom_readers.as_str(),
        cap.anchors.as_str(),
        cap.allow_raw_code_cuts,
        cap.raw_code_cuts_require_opt_in,
        cap.allow_wasm_readers,
        m.modules.len(),
        modules_json,
        json_opt_str(kit.compat.as_ref().map(|c| compat_status_str(c.overall.status))),
        json_opt_str(kit.compat.as_ref().map(|c| compat_conf_str(c.overall.confidence))),
        has_runtime_profile,
        has_patches,
        has_anchors,
    ))
}

/// Convenience helper using default trust policy.
pub fn probe_kit_bytes(pnk_bytes: &[u8]) -> Result<String, String> {
    probe_kit_bytes_with_policy(pnk_bytes, &TrustPolicy::default()).map_err(|e| e.message)
}

/// Pure-Rust implementation of `nativeInstallKit`.
pub fn install_kit_file(
    pnk_path: &Path,
    dest_dir: &Path,
    policy: &TrustPolicy,
    allow_tier2: bool,
) -> Result<String, PackOpError> {
    let bytes = read_bounded_file(pnk_path, MAX_PNK_FILE_BYTES, "install_kit")?;
    let kit = load_pnk(&bytes, policy).map_err(|e| PackOpError::new("load", e.to_string()))?;
    let (tier, tier_level) = tier_str_and_level(kit.verification.tier);
    if kit.verification.tier == TrustTier::LocalUnsigned && !allow_tier2 {
        return Err(PackOpError::new(
            "tier_gate",
            "local/unsigned (.pnk Tier 2) kit requires explicit opt-in (allowTier2 = true)",
        ));
    }

    let profile_bin = if let Some(rt_bytes) = kit.container.get("profile/runtime.toml") {
        let rt = parse_runtime_toml(rt_bytes).map_err(|e| PackOpError::new("profile", e.to_string()))?;
        let compiled = compile_profile_bin(&rt, kit.manifest.abi.engine_baseline);
        verify_profile_bin(&compiled).map_err(|e| PackOpError::new("profile", e.to_string()))?;
        Some(compiled)
    } else if let Some(tsv_bytes) = kit.container.get("profile/game.tsv") {
        let conv = convert_game_tsv(&kit.manifest.title_id, tsv_bytes)
            .map_err(|e| PackOpError::new("profile", format!("convert legacy game.tsv: {e}")))?;
        let compiled = compile_profile_bin(&conv.runtime, kit.manifest.abi.engine_baseline);
        verify_profile_bin(&compiled).map_err(|e| PackOpError::new("profile", e.to_string()))?;
        Some(compiled)
    } else {
        None
    };

    let dest_parent = dest_dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dest_parent)
        .map_err(|e| PackOpError::new("io", format!("create parent {}: {e}", dest_parent.display())))?;
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = dest_parent.join(format!(".pnk-install-{}-{seq}", std::process::id()));
    fs::create_dir_all(&staging)
        .map_err(|e| PackOpError::new("io", format!("create staging {}: {e}", staging.display())))?;
    let mut guard = StagingDirGuard(Some(staging.clone()));

    let mut extracted_files = 0usize;
    for (rel, data) in &kit.container.entries {
        if !is_valid_entry_path(rel, false) {
            return Err(PackOpError::new("path", format!("unsafe archive entry path {rel:?}")));
        }
        validate_zero_game_data(rel).map_err(|e| PackOpError::new("forbidden", e.to_string()))?;
        let out = staging.join(rel);
        if let Some(p) = out.parent() {
            fs::create_dir_all(p).map_err(|e| PackOpError::new("io", format!("create {}: {e}", p.display())))?;
        }
        fs::write(&out, data).map_err(|e| PackOpError::new("io", format!("write {}: {e}", out.display())))?;
        extracted_files += 1;
    }

    let (profile_bin_path, profile_bin_bytes) = if let Some(ref bin) = profile_bin {
        let rel = "profile/profile.bin";
        let staged_bin = staging.join(rel);
        if let Some(p) = staged_bin.parent() {
            fs::create_dir_all(p).map_err(|e| PackOpError::new("io", format!("create {}: {e}", p.display())))?;
        }
        fs::write(&staged_bin, bin).map_err(|e| PackOpError::new("io", format!("write {}: {e}", staged_bin.display())))?;
        (Some(dest_dir.join(rel).display().to_string()), bin.len())
    } else {
        (None, 0)
    };

    if !dest_dir.exists() {
        fs::rename(&staging, dest_dir)
            .map_err(|e| PackOpError::new("io", format!("commit install dir {}: {e}", dest_dir.display())))?;
        guard.0 = None;
    } else {
        fs::create_dir_all(dest_dir)
            .map_err(|e| PackOpError::new("io", format!("create dest dir {}: {e}", dest_dir.display())))?;
        for (rel, data) in &kit.container.entries {
            write_atomic_bytes(&dest_dir.join(rel), data)?;
        }
        if let Some(ref bin) = profile_bin {
            write_atomic_bytes(&dest_dir.join("profile/profile.bin"), bin)?;
        }
    }

    Ok(format!(
        "{{\"ok\":true,\"id\":\"{}\",\"title_id\":\"{}\",\"version\":\"{}\",\"tier\":\"{}\",\"tier_level\":{},\
        \"extracted_files\":{},\"profile_bin_path\":{},\"profile_bin_bytes\":{},\"engine_baseline\":{}}}",
        escape_json(&kit.manifest.id),
        escape_json(&kit.manifest.title_id),
        escape_json(&kit.manifest.version),
        tier,
        tier_level,
        extracted_files,
        json_opt_str(profile_bin_path.as_deref()),
        profile_bin_bytes,
        kit.manifest.abi.engine_baseline,
    ))
}

/// Pure-Rust implementation of `nativeCompileProfile`.
pub fn compile_profile_file(runtime_toml_path: &Path, out_profile_bin_path: &Path) -> Result<String, PackOpError> {
    let bytes = read_bounded_file(runtime_toml_path, MAX_MANIFEST_BYTES as u64, "compile_profile")?;
    let runtime = parse_runtime_toml(&bytes).map_err(|e| PackOpError::new("profile", e.to_string()))?;
    let baseline = runtime.metadata.baseline;
    let bin = compile_profile_bin(&runtime, baseline);
    let hdr = verify_profile_bin(&bin).map_err(|e| PackOpError::new("profile", e.to_string()))?;
    write_atomic_bytes(out_profile_bin_path, &bin)?;
    Ok(format!(
        "{{\"ok\":true,\"title_id\":\"{}\",\"engine_preset\":\"{}\",\"engine_baseline\":{},\
        \"bytes_written\":{},\"rule_count\":{},\"option_count\":{}}}",
        escape_json(&hdr.title_id),
        escape_json(&hdr.engine_preset),
        hdr.engine_baseline,
        bin.len(),
        hdr.rule_count,
        hdr.option_count,
    ))
}

/// Pure-Rust implementation of `nativeDiffKitImpact`.
pub fn diff_kit_impact_files(
    pnk_path: &Path,
    current_pack_dir: &Path,
    policy: &TrustPolicy,
) -> Result<String, PackOpError> {
    let bytes = read_bounded_file(pnk_path, MAX_PNK_FILE_BYTES, "diff_kit_impact")?;
    let candidate = load_pnk(&bytes, policy).map_err(|e| PackOpError::new("load", e.to_string()))?;
    let installed_kit_toml = current_pack_dir.join("kit.toml");
    if !installed_kit_toml.exists() {
        return Ok(format!(
            "{{\"ok\":true,\"id\":\"{}\",\"title_id\":\"{}\",\"installed_version\":null,\
            \"candidate_version\":\"{}\",\"action\":\"fresh_install\",\"impact\":\"code\",\
            \"metadata_changed\":true,\"changes\":[]}}",
            escape_json(&candidate.manifest.id),
            escape_json(&candidate.manifest.title_id),
            escape_json(&candidate.manifest.version),
        ));
    }

    let old_bytes = read_bounded_file(&installed_kit_toml, MAX_MANIFEST_BYTES as u64, "installed kit.toml")?;
    let old_manifest = parse_kit_manifest(&old_bytes).map_err(|e| PackOpError::new("manifest", e.to_string()))?;
    let diff = diff_kits(&old_manifest, &candidate.manifest);

    let mut changes_json = String::from("[");
    for (idx, c) in diff.changes.iter().enumerate() {
        if idx > 0 {
            changes_json.push(',');
        }
        let kind = match c.kind {
            ChangeKind::Added => "added",
            ChangeKind::Removed => "removed",
            ChangeKind::Modified => "modified",
        };
        let _ = write!(
            changes_json,
            "{{\"module\":\"{}\",\"kind\":\"{}\",\"impact\":\"{}\"}}",
            escape_json(&c.module),
            kind,
            c.impact.as_str()
        );
    }
    changes_json.push(']');

    Ok(format!(
        "{{\"ok\":true,\"id\":\"{}\",\"title_id\":\"{}\",\"installed_version\":\"{}\",\
        \"candidate_version\":\"{}\",\"action\":\"{}\",\"impact\":\"{}\",\"metadata_changed\":{},\"changes\":{}}}",
        escape_json(&candidate.manifest.id),
        escape_json(&candidate.manifest.title_id),
        escape_json(&old_manifest.version),
        escape_json(&candidate.manifest.version),
        action_for_impact(diff.impact),
        diff.impact.as_str(),
        diff.metadata_changed,
        changes_json,
    ))
}

/// Pure-Rust implementation of `nativeRewriteNso`: rewrites an NSO/NRO file into `out_dir` and returns `patched.bin` SHA-256.
pub fn rewrite_nso_file(
    nso_path: &Path,
    out_dir: &Path,
    module_name: &str,
    target_str: &str,
) -> Result<String, String> {
    let target = match target_str {
        "apple" => RewriteTarget::Apple,
        "android" => RewriteTarget::Android,
        other => return Err(format!("unsupported target {other:?}; expected apple or android")),
    };
    let raw = read_bounded_file(nso_path, MAX_NSO_FILE_BYTES, "rewrite_nso").map_err(|e| e.message)?;
    let module = load_module(&raw, module_name).map_err(|e| e.to_string())?;
    let opts = RewriteOptions { module_name, target, ..Default::default() };
    let out = rewrite_module(&module, &opts).map_err(|e| e.to_string())?;
    out.write_to_dir(out_dir, module_name).map_err(|e| format!("write {}: {e}", out_dir.display()))?;
    Ok(hex::encode(Sha256::digest(&out.patched_bin)))
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn jstring_to_rust(env: &mut JNIEnv, s: &JString) -> Result<String, PackOpError> {
    env.get_string(s)
        .map(|js| js.into())
        .map_err(|e| PackOpError::new("jni", format!("JNI string error: {e}")))
}

fn make_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn run_json_op(mut panic_env: JNIEnv, f: impl FnOnce() -> Result<String, PackOpError>) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let mut ok_env = unsafe { panic_env.unsafe_clone() };
        match f() {
            Ok(json) => make_jstring(&mut ok_env, &json),
            Err(err) => make_jstring(&mut ok_env, &err.to_json()),
        }
    }))
    .unwrap_or_else(|_| {
        make_jstring(&mut panic_env, "{\"ok\":false,\"code\":\"panic\",\"error\":\"internal panic\"}")
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeVersion(mut env: JNIEnv, _cls: JClass) -> jstring {
    catch_unwind(AssertUnwindSafe(|| make_jstring(&mut env, pack_version()))).unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeProbeKit(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let path = jstring_to_rust(&mut env, &pnk_path)?;
        let bytes = read_bounded_file(Path::new(&path), MAX_PNK_FILE_BYTES, "probe_kit")?;
        probe_kit_bytes_with_policy(&bytes, &TrustPolicy::default())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeInstallKit(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
    dest_dir: JString,
    allow_tier2: jboolean,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let pnk = jstring_to_rust(&mut env, &pnk_path)?;
        let dest = jstring_to_rust(&mut env, &dest_dir)?;
        install_kit_file(Path::new(&pnk), Path::new(&dest), &TrustPolicy::default(), allow_tier2 == JNI_TRUE)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeCompileProfile(
    mut env: JNIEnv,
    _cls: JClass,
    runtime_toml_path: JString,
    out_profile_bin_path: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let rt = jstring_to_rust(&mut env, &runtime_toml_path)?;
        let out = jstring_to_rust(&mut env, &out_profile_bin_path)?;
        compile_profile_file(Path::new(&rt), Path::new(&out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeDiffKitImpact(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
    current_pack_dir: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let pnk = jstring_to_rust(&mut env, &pnk_path)?;
        let cur = jstring_to_rust(&mut env, &current_pack_dir)?;
        diff_kit_impact_files(Path::new(&pnk), Path::new(&cur), &TrustPolicy::default())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeRewriteNso(
    mut env: JNIEnv,
    _cls: JClass,
    nso_path: JString,
    out_dir: JString,
    module_name: JString,
    target: JString,
) -> jstring {
    let mut panic_env = unsafe { env.unsafe_clone() };
    catch_unwind(AssertUnwindSafe(|| {
        let result = (|| -> Result<String, String> {
            let nso = jstring_to_rust(&mut env, &nso_path).map_err(|e| e.message)?;
            let out = jstring_to_rust(&mut env, &out_dir).map_err(|e| e.message)?;
            let name = jstring_to_rust(&mut env, &module_name).map_err(|e| e.message)?;
            let tgt = jstring_to_rust(&mut env, &target).map_err(|e| e.message)?;
            let sha = rewrite_nso_file(Path::new(&nso), Path::new(&out), &name, &tgt)?;
            Ok(format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"))
        })();
        match result {
            Ok(json) => make_jstring(&mut env, &json),
            Err(err) => make_jstring(&mut env, &format!("{{\"ok\":false,\"error\":\"{}\"}}", escape_json(&err))),
        }
    }))
    .unwrap_or_else(|_| make_jstring(&mut panic_env, "{\"ok\":false,\"error\":\"internal panic\"}"))
}
