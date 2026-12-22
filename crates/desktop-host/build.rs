// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if (target_os == "linux" && (target_arch == "x86_64" || target_arch == "aarch64"))
        || (target_os == "macos" && target_arch == "aarch64")
    {
        #[cfg(all(
            feature = "native-replay",
            any(
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                ),
                all(target_os = "macos", target_arch = "aarch64")
            )
        ))]
        native::native_build();
        #[cfg(all(
            feature = "native-replay",
            not(any(
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                ),
                all(target_os = "macos", target_arch = "aarch64")
            ))
        ))]
        panic!("desktop-host can only be built on an x86_64 or aarch64 Linux host or an arm64 Mac");
    }
}

// Everything below needs the cc build-dependency, which Cargo.toml gives only to these hosts.
#[cfg(all(
    feature = "native-replay",
    any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    )
))]
mod native {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const PROFILE_DIR: &str = "engine/peanuts/profile";

    fn write_if_changed(path: &Path, text: &str) {
        if let Ok(old) = fs::read_to_string(path) {
            if old == text {
                return;
            }
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create generated-header directory");
        }
        fs::write(path, text).expect("write generated file");
    }

    fn python() -> String {
        if let Some(p) = env::var_os("PYTHON") {
            let p = PathBuf::from(p);
            if p.is_file() {
                return p.to_string_lossy().into_owned();
            }
        }
        "python3".to_string()
    }

    fn python_candidates() -> Vec<String> {
        let first = python();
        if first == "python3" {
            vec!["python3".to_string(), "python".to_string()]
        } else {
            vec![first]
        }
    }

    fn run_python(py: &str, args: &[&std::ffi::OsStr], root: &Path) -> Result<Vec<u8>, String> {
        let res = Command::new(py)
            .args(args)
            .current_dir(root)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .map_err(|err| format!("{py}: {err}"))?;
        if res.status.success() {
            Ok(res.stdout)
        } else {
            Err(format!(
                "{py} exited {}: {}",
                res.status,
                String::from_utf8_lossy(&res.stderr).trim()
            ))
        }
    }

    fn copy_generic_profile(root: &Path, gen_dir: &Path) {
        let profile_dir = root.join(PROFILE_DIR);
        for (src, dst) in [
            ("game_profile_generic.h", "game_profile.h"),
            ("vk_prewarm_seed_generic.h", "vk_prewarm_seed.h"),
        ] {
            let from = profile_dir.join(src);
            let to = gen_dir.join(dst);
            let bytes = fs::read(&from).unwrap_or_else(|e| panic!("read {}: {e}", from.display()));
            if fs::read(&to).ok().as_deref() != Some(bytes.as_slice()) {
                fs::write(&to, &bytes).unwrap_or_else(|e| panic!("write {}: {e}", to.display()));
            }
        }
    }

    // The generic conformance profile is what the conformance APK compiles (-PnxGenericHost=true):
    // game_profile_generic.h defines every DM_GAME_* macro as a field of g_profile, zeroed until a
    // profile.bin is loaded, and profile_rt.c provides g_profile and the loader. schema_stamp.h
    // comes from gen_runtime_profile.py; on Python older than 3.12 games/game.py cannot be imported,
    // so fall back to the script's schema hash with the layout size taken from dm_game_profile_t.
    fn generate_schema_stamp(root: &Path, gen_dir: &Path) {
        let out = gen_dir.join("schema_stamp.h");
        let tmp = gen_dir.join("schema_stamp.h.tmp");
        let profile_dir = root.join(PROFILE_DIR);
        let script = profile_dir.join("gen_runtime_profile.py");
        let candidates = python_candidates();
        let mut errors = Vec::new();
        for py in &candidates {
            let args = [
                script.as_os_str(),
                std::ffi::OsStr::new("schema-stamp"),
                tmp.as_os_str(),
            ];
            match run_python(py, &args, root) {
                Ok(_) => {
                    let text = fs::read_to_string(&tmp)
                        .unwrap_or_else(|e| panic!("read {}: {e}", tmp.display()));
                    write_if_changed(&out, &text);
                    let _ = fs::remove_file(&tmp);
                    return;
                }
                Err(err) => errors.push(err),
            }
        }
        let shim = "import sys, types; sys.modules['game'] = types.ModuleType('game'); sys.path.insert(0, sys.argv[1]); import gen_runtime_profile as g; print(g.schema_version())";
        for py in &candidates {
            let args = [
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new(shim),
                profile_dir.as_os_str(),
            ];
            match run_python(py, &args, root) {
                Ok(stdout) => {
                    let schema = String::from_utf8_lossy(&stdout).trim().to_string();
                    if schema.parse::<u32>().is_ok() {
                        let text = format!(
                            "// Generated by desktop-host build.rs from {PROFILE_DIR}/gen_runtime_profile.py; do not edit.\n\
                             #pragma once\n\
                             #define DM_PROFILE_SCHEMA_VERSION {schema}u\n\
                             #define DM_PROFILE_LAYOUT_SIZE sizeof(dm_game_profile_t)\n"
                        );
                        write_if_changed(&out, &text);
                        return;
                    }
                    errors.push(format!("{py}: unexpected schema version output {schema:?}"));
                }
                Err(err) => errors.push(err),
            }
        }
        panic!(
            "desktop-host: cannot generate schema_stamp.h from {} (Python 3.8+ or PYTHON): {}",
            script.display(),
            errors.join("; ")
        );
    }

    fn generate_nvn_tables(root: &Path, out_dir: &Path) {
        let thunks = root.join("engine/gfx/nvn/nvn_thunks.S");
        let count_h = root.join("engine/gfx/nvn/nvn_count.h");
        let count_text = fs::read_to_string(&count_h).expect("read nvn_count.h");
        let nfunc: usize = count_text
            .lines()
            .find_map(|line| {
                line.strip_prefix("#define NVN_NFUNC ")
                    .and_then(|n| n.trim().parse().ok())
            })
            .expect("NVN_NFUNC in nvn_count.h");
        let asm = fs::read_to_string(&thunks).expect("read nvn_thunks.S");
        let mut names = Vec::new();
        for line in asm.lines() {
            let t = line.trim_start();
            if !t.starts_with("Ln") {
                continue;
            }
            if let Some(i) = t.find(".asciz \"") {
                let rest = &t[i + 8..];
                let end = rest.find('"').expect("closed nvn name");
                names.push(rest[..end].to_string());
            }
        }
        assert_eq!(
            names.len(),
            nfunc,
            "nvn_thunks.S has {} names, nvn_count.h says {nfunc}",
            names.len()
        );
        let mut text = String::from(
            "// Generated by build.rs from engine/gfx/nvn/nvn_thunks.S and nvn_count.h; do not edit.\n",
        );
        text.push_str(&format!("pub const NVN_NFUNC: usize = {nfunc};\n"));
        text.push_str(&format!(
            "#[unsafe(no_mangle)]\npub static mut nvn_names: [*const c_char; {nfunc}] = [\n"
        ));
        for name in &names {
            assert!(!name.contains('\0') && !name.contains('\\'));
            text.push_str(&format!("    c\"{name}\".as_ptr(),\n"));
        }
        text.push_str("];\n");
        write_if_changed(&out_dir.join("nvn_tables.rs"), &text);
    }

    fn collect_c(dir: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "c"))
            .collect();
        files.sort();
        files
    }

    /// Every function the runtime crates export to C, from their cbindgen headers: engine/include/pn_*.h with the marker
    /// "Generated by cbindgen from crates/" in their first 10 lines, the rule of scripts/check_no_new_c_subsystems.py (ABI_HEADER_RE,
    /// GENERATED_MARKER); a hand-written pn_*.h is left out. src/lib.rs references each one, so the linker keeps it for the C replay.
    fn generate_rt_keep(root: &Path, out_dir: &Path) {
        let mut names = Vec::new();
        let mut headers: Vec<PathBuf> = fs::read_dir(root.join("engine/include"))
            .expect("read engine/include")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("pn_") && n.ends_with(".h"))
            })
            .collect();
        headers.sort();
        for header in headers {
            println!("cargo:rerun-if-changed={}", header.display());
            let text = fs::read_to_string(&header).expect("read header");
            if !text
                .lines()
                .take(10)
                .any(|l| l.contains("Generated by cbindgen from crates/"))
            {
                continue;
            }
            for line in text.lines() {
                // a declaration starts in column 0 with its return type: `int32_t pn_x(`, never a comment or a function pointer
                if !line.starts_with(|c: char| c.is_ascii_alphabetic())
                    || line.starts_with("typedef")
                {
                    continue;
                }
                let Some(open) = line.find('(') else { continue };
                let head = &line[..open];
                let name = head
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or("");
                if name.starts_with("pn_") && !names.iter().any(|n| n == name) {
                    names.push(name.to_string());
                }
            }
        }
        assert!(
            !names.is_empty(),
            "no runtime exports found in engine/include/pn_*.h"
        );
        let mut text = String::from(
            "// Generated by build.rs from engine/include/pn_*.h; do not edit.\nunsafe extern \"C\" {\n",
        );
        for n in &names {
            text.push_str(&format!("    fn {n}();\n"));
        }
        text.push_str(&format!(
            "}}\npub static KEEP: [unsafe extern \"C\" fn(); {}] = [\n",
            names.len()
        ));
        for n in &names {
            text.push_str(&format!("    {n},\n"));
        }
        text.push_str("];\n");
        write_if_changed(&out_dir.join("rt_keep.rs"), &text);
    }

    pub(super) fn native_build() {
        let manifest_dir =
            PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        let root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("crate under crates/ in the repository")
            .to_path_buf();
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        let gen_dir = out_dir.join("gen");
        fs::create_dir_all(&gen_dir).expect("create OUT_DIR/gen");

        copy_generic_profile(&root, &gen_dir);
        generate_schema_stamp(&root, &gen_dir);
        generate_nvn_tables(&root, &out_dir);
        generate_rt_keep(&root, &out_dir);

        let profile_dir = root.join(PROFILE_DIR);
        let include_dir = manifest_dir.join("include");
        // Only list real inputs. The generated headers in OUT_DIR stay out of
        // rerun-if-changed: gen_runtime_profile.py rewrites schema_stamp.h on every
        // invocation, which would rerun this script and recompile all C units on
        // every unchanged build.
        for header in [
            profile_dir.join("profile_rt.h").as_path(),
            profile_dir.join("profile_rt.c").as_path(),
            profile_dir.join("gen_runtime_profile.py").as_path(),
            profile_dir.join("game_profile_generic.h").as_path(),
            profile_dir.join("vk_prewarm_seed_generic.h").as_path(),
        ] {
            println!("cargo:rerun-if-changed={}", header.display());
        }
        println!(
            "cargo:rerun-if-changed={}",
            root.join("games/game.py").display()
        );
        println!(
            "cargo:rerun-if-changed={}",
            root.join("engine/gfx/nvn/nvn_thunks.S").display()
        );
        println!(
            "cargo:rerun-if-changed={}",
            root.join("engine/gfx/nvn/nvn_count.h").display()
        );
        for dir in [
            "engine/gfx/vk_android",
            "engine/gfx/nvn",
            "engine/gfx/tex",
            "engine/include",
            "engine/gfx/nvn/include",
            "engine/host",
            "third_party/vulkan-headers/include",
        ] {
            println!("cargo:rerun-if-changed={}", root.join(dir).display());
        }
        for header in [
            "desktop_compat.h",
            "desktop_compat_apple.h",
            "desktop_stub_note.h",
            "android/api-level.h",
            "android/hardware_buffer.h",
            "android/native_window.h",
            "sys/system_properties.h",
            "vulkan/vulkan_android.h",
            "zlib.h",
        ] {
            println!(
                "cargo:rerun-if-changed={}",
                include_dir.join(header).display()
            );
        }

        let vk_dir = root.join("engine/gfx/vk_android");
        let mut sources = collect_c(&vk_dir);
        sources.retain(|p| p.file_name().is_some_and(|n| n != "vka_gl.c"));
        sources.extend(collect_c(&root.join("engine/gfx/nvn")));
        sources.extend(collect_c(&root.join("engine/gfx/tex")));
        sources.push(root.join("engine/host/hle_coop.c"));
        sources.push(profile_dir.join("profile_rt.c"));
        for src in &sources {
            println!("cargo:rerun-if-changed={}", src.display());
        }

        let mut build = cc::Build::new();
        build
            .files(&sources)
            .include(&include_dir)
            .include(&gen_dir)
            .include(&profile_dir)
            .include(root.join("engine/include"))
            .include(root.join("engine/gfx/nvn/include"))
            .include(root.join("third_party/vulkan-headers/include"))
            .include(root.join("engine/host"))
            .define("__ANDROID__", "1")
            .define("_GNU_SOURCE", None)
            .define("DM_NUP_ZSTD", None)
            .define("PN_HAS_RT_CONFIG", "1")
            .define("PN_HAS_RT_GPU_HAL", "1")
            .define("PN_HAS_RT_MEMORY", "1")
            .define("PN_HAS_RT_SCHEDULER", "1")
            // Only the replay's C units call dlopen; keep the libvulkan.so -> libvulkan.so.1
            // fallback out of the process-wide dynamic symbol table (libLLVM, libxml2, ICU).
            .define("dlopen", "dm_desktop_dlopen")
            .flag("-std=gnu11")
            .flag("-funsigned-char")
            // Keep the replay's C symbols, including the mmap/mprotect pass-throughs,
            // out of the dynamic symbol table of the final binary.
            .flag("-fvisibility=hidden")
            .flag("-include")
            .flag("stdbool.h")
            .flag("-include")
            .flag(include_dir.join("desktop_compat.h"))
            .flag("-Werror=implicit-function-declaration")
            .flag("-Werror=incompatible-pointer-types")
            .flag("-Wno-missing-field-initializers")
            .flag("-Wno-misleading-indentation")
            .flag("-Wno-enum-compare")
            .flag("-Wno-unused-parameter")
            .flag("-Wno-unused-function")
            .flag("-Wno-type-limits")
            .flag("-Wno-sign-compare")
            .flag("-Wno-format")
            .opt_level(2)
            .pic(true);
        if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
            // macOS (MoltenVK): linux/futex.h's stand-in, and clang's name for the discarded-qualifiers warning
            build
                .include(manifest_dir.join("include-macos"))
                .flag("-Wno-incompatible-pointer-types-discards-qualifiers");
        } else {
            build.flag("-Wno-discarded-qualifiers");
        }
        build.compile("desktop_host_c");

        let zstd = root.join("third_party/zstd/zstddeclib.c");
        println!("cargo:rerun-if-changed={}", zstd.display());
        let mut zstd_build = cc::Build::new();
        zstd_build
            .file(&zstd)
            .define("_GNU_SOURCE", None)
            .flag("-std=gnu11")
            .opt_level(2)
            .warnings(false)
            .pic(true);
        zstd_build.compile("desktop_host_zstd");

        if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
            // The replay's weak references to functions this build leaves out (the game host's
            // frame pacing and overlay, the co-op module): an ELF link leaves them null; ld64
            // must be told each one may stay undefined. A new one fails the link by name.
            for sym in [
                "dm_coop_node_made",
                "dm_fps_cap_get",
                "dm_fps_hold60",
                "dm_thread_native_wait",
                "nxhost_fps_limit_get",
                "nxhost_peanuts_rt_state",
                "peanuts_frame_polls",
                "peanuts_gpu_floor_beat",
                "peanuts_ovl_corner",
                "peanuts_tick",
            ] {
                println!("cargo:rustc-link-arg=-Wl,-U,_{sym}");
            }
        }
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=dl");
        println!("cargo:rustc-link-lib=pthread");
    }
}
