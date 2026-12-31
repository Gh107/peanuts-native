// Peanuts Native — Android Pack JNI Bridge
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

//! Thin JNI bridge (`libpeanuts_pack.so`) delegating all pack, rewrite, shader-split,
//! archive, SPIR-V, and `.pnk` kit operations to `pack-pipeline`, plus the importer
//! behind `dev.peanuts.importer.Native` (`importer.rs`) and the on-screen controls of
//! the layout editor's Try (`touch_try.rs`).

mod importer;
mod iostore;
mod jvm;
mod shader_save;
mod touch_try;
#[cfg(test)]
mod worker_cpu;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use jni_sys::{jboolean, jbyteArray, jclass, jint, jlong, jstring, JNIEnv, JNI_TRUE};
use pnk::ops::error_json;
use pnk_format::PnkError;

pub use pack_pipeline::{
    app_baseline_window, can_build, compile_profile_file, diff_kit_impact_files,
    extract_archive_to_dir, feed, inspect_container_json, inspect_container_json_safe,
    inspect_uepak_json, inspect_unityfs_json, install_kit_file, nsp_direct, oldkit, pack_version,
    parse_spv_pass_spec, probe_kit_bytes, probe_kit_bytes_with_policy, probe_kit_file,
    rewrite_nso_file, rewrite_nso_file_with, rewrite_nso_file_with_variant, rewrite_pack_modules,
    split_shaders_to_dir, split_shaders_to_dir_with_profile, spv_passes_run, spv_passes_run_bytes,
    streaming_overlay, trust, CapabilityMode, CapabilityReport, FEATURES, PACK_ENGINE_VERSION,
    RewritePackModuleSummary, RewritePackResult, SpvPassRunSummary,
};
pub use spv_passes::ffi::{
    spvn_abi, spvn_call, spvn_copy, spvn_data, spvn_free, spvn_new, spvn_res, spvn_source,
    spvn_why,
};

/// The allocator of everything this crate and the CLI that links it allocate on Android. scudo, bionic's malloc, takes a lock
/// and atomics per allocation shared by a few threads; the rewriter's parallel passes make millions of small allocations, so
/// most of a large module's time went there (Thor: Smash main 36.1 s, 9.3 s with mimalloc 3; same bytes out). mimalloc 2 (the v2 feature):
/// mimalloc 3 tears down its main thread heap when the thread that loaded the library ends, and a new thread that the system gives the same thread
/// pointer then takes that dead heap for its own (an RG406V: SIGSEGV at 0x18 in mi_thread_init on the first allocation of a new Java thread). mimalloc 2 never frees its static main heap.
#[cfg(target_os = "android")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const MAX_TRUST_FILE_BYTES: usize = 4 << 20;

// The pack service stays alive for translation. Its split thread can retain
// freed pages after the last Rust allocation, with no later allocation to
// trigger mimalloc's normal deferred purge. Collect after the split drops all
// buffers, on both success and fallback, before starting the translator.
#[cfg(target_os = "android")]
struct ReleaseSplitPages;

#[cfg(target_os = "android")]
impl Drop for ReleaseSplitPages {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn mi_collect(force: bool);
        }
        // SAFETY: Android links mimalloc v2 as GLOBAL. This collects only
        // unused pages on the calling heap and does not invalidate live data.
        unsafe { mi_collect(true) };
    }
}

// `env` below is always the JVM's for the export that passes it on (the exports' only callers are the JVM's native calls)
fn jstring_to_rust(env: *mut JNIEnv, s: jstring) -> Result<String, PnkError> {
    unsafe { jvm::string(env, s) }.map_err(|e| PnkError::new("jni", format!("JNI string error: {e}")))
}

fn opt_jstring_to_rust(env: *mut JNIEnv, s: jstring) -> Result<String, PnkError> {
    if s.is_null() {
        return Ok(String::new());
    }
    jstring_to_rust(env, s)
}

fn make_jstring(env: *mut JNIEnv, s: &str) -> jstring {
    unsafe { jvm::new_string(env, s) }
}

fn run_json_op(env: *mut JNIEnv, f: impl FnOnce() -> Result<String, PnkError>) -> jstring {
    catch_unwind(AssertUnwindSafe(|| match f() {
        Ok(json) => make_jstring(env, &json),
        Err(err) => make_jstring(env, &error_json(&err)),
    }))
    .unwrap_or_else(|_| make_jstring(env, "{\"ok\":false,\"code\":\"panic\",\"error\":\"internal panic\"}"))
}

fn opt_byte_array(env: *mut JNIEnv, arr: jbyteArray) -> Result<Option<Vec<u8>>, PnkError> {
    unsafe { jvm::bytes(env, arr, MAX_TRUST_FILE_BYTES) }
        .map_err(|e| PnkError::new("jni", format!("read byte[]: {e}")))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeVersion(env: *mut JNIEnv, _cls: jclass) -> jstring {
    catch_unwind(AssertUnwindSafe(|| make_jstring(env, pack_version()))).unwrap_or(std::ptr::null_mut())
}

/// Evaluates build capability for `input_path`, optional `profile_dir`, and optional JSON
/// object `env_json`, returning the exact JSON schema emitted by `peanuts-pack can-build --json`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeCanBuild(
    env: *mut JNIEnv,
    _cls: jclass,
    input_path: jstring,
    profile_dir: jstring,
    env_json: jstring,
) -> jstring {
    run_json_op(env, || {
        let input = jstring_to_rust(env, input_path)?;
        let prof = opt_jstring_to_rust(env, profile_dir)?;
        let env_raw = opt_jstring_to_rust(env, env_json)?;
        let prof_opt = (!prof.trim().is_empty()).then(|| Path::new(prof.trim()));
        let env_map: std::collections::BTreeMap<String, String> = if env_raw.trim().is_empty() {
            std::collections::BTreeMap::new()
        } else {
            serde_json::from_str(&env_raw)
                .map_err(|e| PnkError::new("json", format!("invalid env_json: {e}")))?
        };
        let report = can_build(Path::new(&input), prof_opt, &env_map);
        serde_json::to_string(&report).map_err(|e| PnkError::new("json", e.to_string()))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeProbeKit(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
) -> jstring {
    run_json_op(env, || {
        let path = jstring_to_rust(env, pnk_path)?;
        trust::probe_kit_file_trusted(Path::new(&path))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeInstallKit(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
    dest_dir: jstring,
    allow_tier2: jboolean,
) -> jstring {
    run_json_op(env, || {
        let pnk = jstring_to_rust(env, pnk_path)?;
        let dest = jstring_to_rust(env, dest_dir)?;
        install_kit_file(
            Path::new(&pnk),
            Path::new(&dest),
            &trust::policy_for_kit_file(Path::new(&pnk))?,
            allow_tier2 == JNI_TRUE,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeCompileProfile(
    env: *mut JNIEnv,
    _cls: jclass,
    runtime_toml_path: jstring,
    out_profile_bin_path: jstring,
) -> jstring {
    run_json_op(env, || {
        let rt = jstring_to_rust(env, runtime_toml_path)?;
        let out = jstring_to_rust(env, out_profile_bin_path)?;
        compile_profile_file(Path::new(&rt), Path::new(&out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeDiffKitImpact(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
    current_pack_dir: jstring,
) -> jstring {
    run_json_op(env, || {
        let pnk = jstring_to_rust(env, pnk_path)?;
        let cur = jstring_to_rust(env, current_pack_dir)?;
        diff_kit_impact_files(
            Path::new(&pnk),
            Path::new(&cur),
            &trust::policy_for_kit_file(Path::new(&pnk))?,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeGpu(
    env: *mut JNIEnv,
    _cls: jclass,
    name: jstring,
    driver_id: jint,
    driver: jstring,
) -> jstring {
    run_json_op(env, || {
        let name = jstring_to_rust(env, name)?;
        let driver = jstring_to_rust(env, driver)?;
        Ok(pack_pipeline::wrap_ok_json(pack_pipeline::gpu_json(
            &name,
            u32::try_from(driver_id).unwrap_or(0),
            &driver,
        )))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativePnkFromFolder(
    env: *mut JNIEnv,
    _cls: jclass,
    dir: jstring,
    out: jstring,
) -> jstring {
    run_json_op(env, || {
        let dir = jstring_to_rust(env, dir)?;
        let out = jstring_to_rust(env, out)?;
        oldkit::pnk_from_folder(Path::new(&dir), Path::new(&out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeRewriteNso(
    env: *mut JNIEnv,
    _cls: jclass,
    nso_path: jstring,
    out_dir: jstring,
    module_name: jstring,
    target: jstring,
) -> jstring {
    run_json_op(env, || {
        let nso = jstring_to_rust(env, nso_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let name = jstring_to_rust(env, module_name)?;
        let tgt = jstring_to_rust(env, target)?;
        let sha = rewrite_nso_file(Path::new(&nso), Path::new(&out), &name, &tgt)?;
        Ok(format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeNupHasNrr(
    env: *mut JNIEnv,
    _cls: jclass,
    input: jstring,
    selector: jstring,
) -> jboolean {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let path = jstring_to_rust(env, input)?;
        let selector = jstring_to_rust(env, selector)?;
        pack_pipeline::nup_has_nrr(Path::new(&path), &selector)
    }));
    (!matches!(result, Ok(Ok(false)))) as jboolean
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeRewritePack(
    env: *mut JNIEnv,
    _cls: jclass,
    dump_path: jstring,
    out_pack_dir: jstring,
    game_dir: jstring,
    sdk_patches_tsv_path: jstring,
    modules_csv: jstring,
    variant: jstring,
) -> jstring {
    run_json_op(env, || {
        let dump = jstring_to_rust(env, dump_path)?;
        let out = jstring_to_rust(env, out_pack_dir)?;
        let game = jstring_to_rust(env, game_dir)?;
        let sdk_tsv = jstring_to_rust(env, sdk_patches_tsv_path)?;
        let mods = jstring_to_rust(env, modules_csv)?;
        let var = jstring_to_rust(env, variant)?;
        let sdk_opt = (!sdk_tsv.trim().is_empty()).then(|| Path::new(sdk_tsv.trim()));
        let var_opt = (!var.trim().is_empty()).then_some(var.trim());
        rewrite_pack_modules(&dump, Path::new(&out), Path::new(&game), sdk_opt, &mods, var_opt)
    })
}

/// What a finished pack's module lacks that this version's rewriter does: a rule's name, "" for nothing, null when it cannot be told.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativePackLacks(
    env: *mut JNIEnv,
    _cls: jclass,
    pack_dir: jstring,
    module_name: jstring,
) -> jstring {
    let lacks = catch_unwind(AssertUnwindSafe(|| {
        let pack = jstring_to_rust(env, pack_dir)?;
        let name = jstring_to_rust(env, module_name)?;
        pack_pipeline::pack_lacks(Path::new(&pack), &name)
    }));
    match lacks {
        Ok(Ok(rule)) => make_jstring(env, rule.unwrap_or("")),
        _ => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSplitShaders(
    env: *mut JNIEnv,
    _cls: jclass,
    input_path: jstring,
    out_dir: jstring,
    mode_str: jstring,
) -> jstring {
    run_json_op(env, || {
        #[cfg(target_os = "android")]
        let _release = ReleaseSplitPages;
        let input = jstring_to_rust(env, input_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let mode = jstring_to_rust(env, mode_str)?;
        split_shaders_to_dir(Path::new(&input), Path::new(&out), &mode)
    })
}

/// `nativeSplitShaders` with the game profile's `game.tsv` (its split settings); an empty path = no profile
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSplitShadersProfile(
    env: *mut JNIEnv,
    _cls: jclass,
    input_path: jstring,
    out_dir: jstring,
    mode_str: jstring,
    game_tsv: jstring,
) -> jstring {
    run_json_op(env, || {
        #[cfg(target_os = "android")]
        let _release = ReleaseSplitPages;
        let input = jstring_to_rust(env, input_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let mode = jstring_to_rust(env, mode_str)?;
        let game = jstring_to_rust(env, game_tsv)?;
        let game = game.trim();
        split_shaders_to_dir_with_profile(
            Path::new(&input),
            Path::new(&out),
            &mode,
            (!game.is_empty()).then(|| Path::new(game)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeExtractArchive(
    env: *mut JNIEnv,
    _cls: jclass,
    archive_path: jstring,
    out_dir: jstring,
    filter: jstring,
) -> jstring {
    run_json_op(env, || {
        let arch = jstring_to_rust(env, archive_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let flt = jstring_to_rust(env, filter)?;
        extract_archive_to_dir(Path::new(&arch), Path::new(&out), &flt)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSpvPassesRun(
    env: *mut JNIEnv,
    _cls: jclass,
    in_path: jstring,
    out_path: jstring,
    pass_spec: jstring,
) -> jstring {
    run_json_op(env, || {
        let src = jstring_to_rust(env, in_path)?;
        let dst = jstring_to_rust(env, out_path)?;
        let spec = jstring_to_rust(env, pass_spec)?;
        let passes = parse_spv_pass_spec(&spec)?;
        let out_opt = (!dst.trim().is_empty()).then(|| Path::new(&dst));
        spv_passes_run(Path::new(&src), out_opt, &passes)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeInspectContainer(
    env: *mut JNIEnv,
    _cls: jclass,
    container_path: jstring,
) -> jstring {
    run_json_op(env, || {
        let p = jstring_to_rust(env, container_path)?;
        inspect_container_json(Path::new(&p))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeVerifyAndFilterFeed(
    env: *mut JNIEnv,
    _cls: jclass,
    feed_json: jstring,
    sig_hex: jstring,
    pubkey_hex: jstring,
    installed_json: jstring,
) -> jstring {
    run_json_op(env, || {
        let feed = jstring_to_rust(env, feed_json)?;
        let sig = jstring_to_rust(env, sig_hex)?;
        let pubkey = jstring_to_rust(env, pubkey_hex)?;
        let installed = jstring_to_rust(env, installed_json)?;
        Ok(feed::verify_and_filter_feed_trusted(&feed, &sig, &pubkey, &installed))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativePlanStreamingOverlay(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
    input_path: jstring,
    spec_json: jstring,
) -> jstring {
    run_json_op(env, || {
        let pnk = jstring_to_rust(env, pnk_path)?;
        let input = jstring_to_rust(env, input_path)?;
        let spec = jstring_to_rust(env, spec_json)?;
        Ok(streaming_overlay::plan_streaming_overlay_json(&pnk, &input, &spec))
    })
}

/// Loads the app's bundled `.pnk` trust files (`root_keys.toml`, optional `delegations.toml` / `revocations.toml`)
/// for every later kit call in this process; see [`trust::set_trust`].
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSetTrust(
    env: *mut JNIEnv,
    _cls: jclass,
    root_keys: jbyteArray,
    delegations: jbyteArray,
    revocations: jbyteArray,
    min_delegations_serial: jlong,
    min_revocations_serial: jlong,
) -> jstring {
    run_json_op(env, || {
        let root = opt_byte_array(env, root_keys)?;
        let del = opt_byte_array(env, delegations)?;
        let rev = opt_byte_array(env, revocations)?;
        trust::set_trust(
            root.as_deref(),
            del.as_deref(),
            rev.as_deref(),
            min_delegations_serial.max(0) as u64,
            min_revocations_serial.max(0) as u64,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpu_and_its_driver_go_by_the_reports_names() {
        for (name, id, text, json) in [
            ("Adreno (TM) 740", 18, "Mr. Purple T30", r#"{"driver":"turnip","gpu":"Adreno 740","group":"adreno-7xx"}"#),
            ("Adreno (TM) 740", 0, "Adreno (TM) 740", r#"{"driver":"qualcomm","gpu":"Adreno 740","group":"adreno-7xx"}"#),
            ("Mali-G57 MC4", 0, "PanVK_faux123_universal", r#"{"driver":"panvk","gpu":"Mali-G57","group":"mali"}"#),
        ] {
            assert_eq!(pack_pipeline::gpu_json(name, id, text), json);
        }
    }

    #[test]
    fn features_are_names_and_a_kit_learns_what_is_missing() {
        let own: Vec<String> = FEATURES.iter().map(|f| f.to_string()).collect();
        pnk_format::check_needs(&own).unwrap();
        assert!(pack_pipeline::missing_features(&own).is_empty());
        assert_eq!(
            pack_pipeline::missing_features(&["kit.options".into(), "kit.next".into()]),
            ["kit.next"]
        );
    }
}
