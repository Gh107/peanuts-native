//! Thin JNI bridge (`libpeanuts_pack.so`) exporting `nativeVersion`, `nativeProbeKit`, and `nativeRewriteNso`.

use std::path::Path;

use jni::objects::{JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;
use pnk_format::{load as load_pnk, TrustPolicy};
use rewriter::{load_module, rewrite_module, RewriteOptions, RewriteTarget};
use sha2::{Digest, Sha256};

pub const PACK_ENGINE_VERSION: &str = "peanuts-pack-rust/0.2.0-spike";

/// Pure-Rust implementation of `nativeVersion`.
pub fn pack_version() -> &'static str {
    PACK_ENGINE_VERSION
}

/// Pure-Rust implementation of `nativeProbeKit`: validates a `.pnk` v1 kit and returns a summary JSON string.
pub fn probe_kit_bytes(pnk_bytes: &[u8]) -> Result<String, String> {
    let kit = load_pnk(pnk_bytes, &TrustPolicy::default()).map_err(|e| e.to_string())?;
    let m = &kit.manifest;
    Ok(format!(
        "{{\"id\":\"{}\",\"title_id\":\"{}\",\"name\":\"{}\",\"version\":\"{}\",\"engine_baseline\":{},\"holds\":{},\"tier\":\"{:?}\",\"modules\":{}}}",
        escape_json(&m.id),
        escape_json(&m.title_id),
        escape_json(&m.name),
        escape_json(&m.version),
        m.abi.engine_baseline,
        m.abi.engine_holds.len(),
        kit.verification.tier,
        m.modules.len(),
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
    let raw = std::fs::read(nso_path).map_err(|e| format!("read {}: {e}", nso_path.display()))?;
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
            c => out.push(c),
        }
    }
    out
}

fn jstring_to_rust(env: &mut JNIEnv, s: &JString) -> Result<String, String> {
    env.get_string(s).map(|js| js.into()).map_err(|e| format!("JNI string error: {e}"))
}

fn make_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeVersion(
    mut env: JNIEnv,
    _cls: JClass,
) -> jstring {
    make_jstring(&mut env, pack_version())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_PackNative_nativeProbeKit(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let path = jstring_to_rust(&mut env, &pnk_path)?;
        let bytes = std::fs::read(&path).map_err(|e| format!("read {path}: {e}"))?;
        probe_kit_bytes(&bytes)
    })();
    match result {
        Ok(json) => make_jstring(&mut env, &json),
        Err(err) => make_jstring(&mut env, &format!("{{\"error\":\"{}\"}}", escape_json(&err))),
    }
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
    let result = (|| -> Result<String, String> {
        let nso = jstring_to_rust(&mut env, &nso_path)?;
        let out = jstring_to_rust(&mut env, &out_dir)?;
        let name = jstring_to_rust(&mut env, &module_name)?;
        let tgt = jstring_to_rust(&mut env, &target)?;
        let sha = rewrite_nso_file(Path::new(&nso), Path::new(&out), &name, &tgt)?;
        Ok(format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"))
    })();
    match result {
        Ok(json) => make_jstring(&mut env, &json),
        Err(err) => make_jstring(&mut env, &format!("{{\"ok\":false,\"error\":\"{}\"}}", escape_json(&err))),
    }
}
