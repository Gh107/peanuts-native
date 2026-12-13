// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Thin JNI bridge (`libpeanuts_pack.so`) exporting the Phase-2 `.pnk` kit operations plus NSO rewrite:
//! - `nativeVersion`
//! - `nativeProbeKit`
//! - `nativeInstallKit`
//! - `nativeCompileProfile`
//! - `nativeDiffKitImpact`
//! - `nativeRewriteNso`
//!
//! All `.pnk` parsing, verification, capability policy, staging, profile compilation, and diffing
//! delegate directly to `pnk::ops` (`davdxpx/pnk-crates`).

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jstring, JNI_TRUE};
use jni::JNIEnv;
use pnk::ops::{
    compile_profile_file as pnk_compile_profile_file, diff_kit_impact_files as pnk_diff_kit_impact_files, error_json,
    install_kit_file as pnk_install_kit_file, probe_kit_bytes as pnk_probe_kit_bytes,
    probe_kit_file as pnk_probe_kit_file, to_json_string,
};
use pnk_format::{BaselineWindow, PnkError, TrustPolicy};
use rewriter::{load_module, rewrite_module, RewriteOptions, RewriteTarget};
use sha2::{Digest, Sha256};

pub const PACK_ENGINE_VERSION: &str = "peanuts-pack-rust/0.2.1";
const MAX_NSO_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// Pure-Rust implementation of `nativeVersion`.
pub fn pack_version() -> &'static str {
    PACK_ENGINE_VERSION
}

/// Active Core v2 baseline epoch window `[F .. E]` from `rt-config`.
pub fn app_baseline_window() -> BaselineWindow {
    BaselineWindow {
        floor: rt_config::PN_EPOCH_FLOOR,
        current: rt_config::PN_EPOCH_CURRENT,
    }
}

fn wrap_ok_json(json: String) -> String {
    if let Some(rest) = json.strip_prefix('{') {
        if rest == "}" {
            "{\"ok\":true}".to_string()
        } else {
            format!("{{\"ok\":true,{rest}")
        }
    } else {
        json
    }
}

/// Pure-Rust implementation of `nativeProbeKit` on an in-memory `.pnk` archive with explicit `TrustPolicy`.
pub fn probe_kit_bytes_with_policy(pnk_bytes: &[u8], policy: &TrustPolicy) -> Result<String, PnkError> {
    let res = pnk_probe_kit_bytes(pnk_bytes, policy, Some(app_baseline_window()))?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Convenience helper using [`TrustPolicy::default`].
pub fn probe_kit_bytes(pnk_bytes: &[u8]) -> Result<String, PnkError> {
    probe_kit_bytes_with_policy(pnk_bytes, &TrustPolicy::default())
}

/// Pure-Rust implementation of `nativeProbeKit` on a `.pnk` file path.
pub fn probe_kit_file(pnk_path: &Path, policy: &TrustPolicy) -> Result<String, PnkError> {
    let res = pnk_probe_kit_file(pnk_path, policy, Some(app_baseline_window()))?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeInstallKit`.
pub fn install_kit_file(
    pnk_path: &Path,
    dest_dir: &Path,
    policy: &TrustPolicy,
    allow_tier2: bool,
) -> Result<String, PnkError> {
    let res = pnk_install_kit_file(pnk_path, dest_dir, policy, allow_tier2)?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeCompileProfile`.
pub fn compile_profile_file(runtime_toml_path: &Path, out_profile_bin_path: &Path) -> Result<String, PnkError> {
    let res = pnk_compile_profile_file(runtime_toml_path, out_profile_bin_path, None)?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeDiffKitImpact`.
pub fn diff_kit_impact_files(
    pnk_path: &Path,
    current_pack_dir: &Path,
    policy: &TrustPolicy,
) -> Result<String, PnkError> {
    let res = pnk_diff_kit_impact_files(pnk_path, current_pack_dir, policy)?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeRewriteNso`: rewrites an NSO/NRO file into `out_dir` and returns `patched.bin` SHA-256.
pub fn rewrite_nso_file(
    nso_path: &Path,
    out_dir: &Path,
    module_name: &str,
    target_str: &str,
) -> Result<String, PnkError> {
    let target = match target_str {
        "apple" => RewriteTarget::Apple,
        "android" => RewriteTarget::Android,
        other => {
            return Err(PnkError::new(
                "rewrite_arg",
                format!("unsupported target {other:?}; expected apple or android"),
            ));
        }
    };
    let meta = fs::metadata(nso_path)
        .map_err(|e| PnkError::new("io", format!("rewrite_nso ({}): {e}", nso_path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("rewrite_nso ({}): not a regular file", nso_path.display()),
        ));
    }
    if meta.len() > MAX_NSO_FILE_BYTES {
        return Err(PnkError::new(
            "size",
            format!(
                "rewrite_nso ({}) exceeds {MAX_NSO_FILE_BYTES} byte limit ({} bytes)",
                nso_path.display(),
                meta.len()
            ),
        ));
    }
    let raw = fs::read(nso_path)
        .map_err(|e| PnkError::new("io", format!("rewrite_nso ({}): {e}", nso_path.display())))?;
    let module = load_module(&raw, module_name).map_err(|e| PnkError::new("nso", e.to_string()))?;
    let opts = RewriteOptions {
        module_name,
        target,
        ..Default::default()
    };
    let out = rewrite_module(&module, &opts).map_err(|e| PnkError::new("rewrite", e.to_string()))?;
    out.write_to_dir(out_dir, module_name)
        .map_err(|e| PnkError::new("io", format!("write {}: {e}", out_dir.display())))?;
    Ok(hex::encode(Sha256::digest(&out.patched_bin)))
}

fn jstring_to_rust(env: &mut JNIEnv, s: &JString) -> Result<String, PnkError> {
    env.get_string(s)
        .map(|js| js.into())
        .map_err(|e| PnkError::new("jni", format!("JNI string error: {e}")))
}

fn make_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn run_json_op(mut panic_env: JNIEnv, f: impl FnOnce() -> Result<String, PnkError>) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let mut ok_env = unsafe { panic_env.unsafe_clone() };
        match f() {
            Ok(json) => make_jstring(&mut ok_env, &json),
            Err(err) => make_jstring(&mut ok_env, &error_json(&err)),
        }
    }))
    .unwrap_or_else(|_| {
        make_jstring(
            &mut panic_env,
            "{\"ok\":false,\"code\":\"panic\",\"error\":\"internal panic\"}",
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeVersion(mut env: JNIEnv, _cls: JClass) -> jstring {
    catch_unwind(AssertUnwindSafe(|| make_jstring(&mut env, pack_version()))).unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeProbeKit(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let path = jstring_to_rust(&mut env, &pnk_path)?;
        probe_kit_file(Path::new(&path), &TrustPolicy::default())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeInstallKit(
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
        install_kit_file(
            Path::new(&pnk),
            Path::new(&dest),
            &TrustPolicy::default(),
            allow_tier2 == JNI_TRUE,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeCompileProfile(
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
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeDiffKitImpact(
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
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeRewriteNso(
    mut env: JNIEnv,
    _cls: JClass,
    nso_path: JString,
    out_dir: JString,
    module_name: JString,
    target: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let nso = jstring_to_rust(&mut env, &nso_path)?;
        let out = jstring_to_rust(&mut env, &out_dir)?;
        let name = jstring_to_rust(&mut env, &module_name)?;
        let tgt = jstring_to_rust(&mut env, &target)?;
        let sha = rewrite_nso_file(Path::new(&nso), Path::new(&out), &name, &tgt)?;
        Ok(format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"))
    })
}
