# Peanuts Native Core v2 — WP-20 Companion Host API & PackService Rewrite Cutover Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
"""Verification tests for WP-20: crates/rt-companion FFI & header, peanuts.c/peanuts_services.c
wiring, NDK clang syntax checks (+/- PN_HAS_RT_COMPANION), and JDK 17 live RustPackCutover
rewrite-nso parity & fallback behavior."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATE_DIR = ROOT / "crates" / "rt-companion"
HEADER_PATH = ROOT / "engine" / "include" / "pn_core_host_api.h"
PEANUTS_C = ROOT / "engine" / "peanuts" / "peanuts.c"
PEANUTS_SERVICES_C = ROOT / "engine" / "peanuts" / "peanuts_services.c"
BUILD_GRADLE = ROOT / "app" / "build.gradle"
HOST_CMAKE = ROOT / "app" / "host" / "CMakeLists.txt"
PNK_NATIVE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"
RUST_PACK_BRIDGE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/RustPackBridge.java"
RUST_PACK_CUTOVER_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/RustPackCutover.java"
PACK_SERVICE_JAVA = ROOT / "app/src/ondevice/java/dev/peanuts/app/PackService.java"

NDK_CLANG = Path(
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358"
    r"\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android33-clang.cmd"
)

from tests.test_rust_pack_bridge import (  # noqa: E402
    ORG_JSON_ARRAY_JAVA,
    ORG_JSON_EXCEPTION,
    ORG_JSON_OBJECT_JAVA,
    ORG_JSON_PARSER,
)

JVM_REWRITE_CUTOVER_TEST_JAVA = r"""package dev.peanuts.build;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class Wp20RewriteCutoverJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    public static void main(String[] args) throws Exception {
        Path tmp = Path.of(args[0]);
        Path nsoFile = tmp.resolve("ops/main.nso");
        Path cliOutDir = tmp.resolve("cli_out");
        String cliJson = Files.readString(tmp.resolve("cli_rewrite.json"), StandardCharsets.UTF_8);

        // 1. Eligibility matrix
        check(RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "android", null, false, false, false).eligible,
                "single-module android rewrite should be eligible");
        check(RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "apple", null, false, false, false).eligible,
                "single-module apple rewrite should be eligible");
        check(!RustPackCutover.decideRewrite(null, "main", "android", null, false, false, false).eligible,
                "null nsoFile must be ineligible");
        check(!RustPackCutover.decideRewrite(tmp.resolve("missing.nso").toFile(), "main", "android", null, false, false, false).eligible,
                "missing nsoFile must be ineligible");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "android", null, false, true, false).eligible,
                "simulated must be ineligible");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "android", null, true, false, false).eligible,
                "mod overlays must be ineligible");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "android", null, false, false, true).eligible,
                "multi-module/profile cuts must be ineligible");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "main,sdk", "android", null, false, false, false).eligible,
                "comma-separated multi-module name must be ineligible");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "../evil", "android", null, false, false, false).eligible,
                "path-like module name must be ineligible");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "ios", null, false, false, false).eligible,
                "unsupported target must be ineligible");

        Map<String, String> optOutEnv = new LinkedHashMap<>();
        optOutEnv.put("PN_RUST_REWRITE", "0");
        RustPackCutover.Decision optOutDecision = RustPackCutover.decideRewrite(
                nsoFile.toFile(), "main", "android", optOutEnv, false, false, false);
        check(!optOutDecision.eligible && optOutDecision.reason.contains("PN_RUST_REWRITE=0"),
                "PN_RUST_REWRITE=0 must disable");

        Map<String, String> nupFdEnv = new LinkedHashMap<>();
        nupFdEnv.put("DM_NUP_FD", "17:/data/game.nup");
        check(!RustPackCutover.decideRewrite(nsoFile.toFile(), "main", "android", nupFdEnv, false, false, false).eligible,
                "DM_NUP_FD must fall back");

        // 2. Fallback when native libpeanuts_pack.so is unavailable (PnkNative)
        List<String> unavailLogs = new ArrayList<>();
        Path unavailOut = tmp.resolve("unavail_out");
        Files.createDirectories(unavailOut);
        RustPackCutover.Outcome unavailOutc = RustPackCutover.tryRewrite(
                nsoFile.toFile(), unavailOut.toFile(), "main", "android", null, unavailLogs::add);
        check(!unavailOutc.usedRust && unavailOutc.fellBack, "native_unavailable must fall back");
        check("native_unavailable".equals(unavailOutc.errorCode), "expected native_unavailable, got " + unavailOutc.errorCode);
        check(unavailLogs.stream().anyMatch(l -> l.contains("[rust-pack] fallback (native_unavailable)")),
                "missing native_unavailable log");

        // 3. Fallback when PN_RUST_REWRITE=0 (backend must not be called)
        final boolean[] called = {false};
        RustPackBridge guardBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { called[0] = true; return cliJson; }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> optOutLogs = new ArrayList<>();
        RustPackCutover.Outcome optOutOutc = RustPackCutover.tryRewrite(
                guardBridge, nsoFile.toFile(), tmp.resolve("noop_out").toFile(), "main", "android", optOutEnv, optOutLogs::add);
        check(!called[0], "backend must not be called when PN_RUST_REWRITE=0");
        check(!optOutOutc.usedRust && optOutOutc.fellBack, "PN_RUST_REWRITE=0 must fall back");

        // 4. Fallback on Rust error cleans partial outputs
        Path errOut = tmp.resolve("err_out");
        Files.createDirectories(errOut);
        Files.writeString(errOut.resolve("main.patched.bin"), "corrupt", StandardCharsets.UTF_8);
        Files.writeString(errOut.resolve("main.android.key"), "stale", StandardCharsets.UTF_8);
        RustPackBridge errBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) {
                return "{\"ok\":false,\"code\":\"nso\",\"error\":\"invalid NSO magic\"}";
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> errLogs = new ArrayList<>();
        RustPackCutover.Outcome errOutc = RustPackCutover.tryRewrite(
                errBridge, nsoFile.toFile(), errOut.toFile(), "main", "android", null, errLogs::add);
        check(!errOutc.usedRust && errOutc.fellBack, "Rust error must fall back");
        check("nso".equals(errOutc.errorCode), "expected nso error code");
        check(!Files.exists(errOut.resolve("main.patched.bin")), "partial .patched.bin must be cleaned");
        check(!Files.exists(errOut.resolve("main.android.key")), "partial .android.key must be cleaned");
        check(errLogs.stream().anyMatch(l -> l.contains("[rust-pack] fallback (nso)")), "missing nso fallback log");

        // 5. Fallback on SHA-256 mismatch cleans partial outputs
        Path badShaOut = tmp.resolve("bad_sha_out");
        Files.createDirectories(badShaOut);
        RustPackBridge badShaBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) {
                try {
                    Files.write(badShaOut.resolve("main.patched.bin"), new byte[] {1, 2, 3, 4});
                } catch (Exception ex) {
                    throw new RuntimeException(ex);
                }
                return "{\"ok\":true,\"patched_sha256\":\"0000000000000000000000000000000000000000000000000000000000000000\"}";
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        RustPackCutover.Outcome badShaOutc = RustPackCutover.tryRewrite(
                badShaBridge, nsoFile.toFile(), badShaOut.toFile(), "main", "android", null, null);
        check(!badShaOutc.usedRust && badShaOutc.fellBack, "SHA mismatch must fall back");
        check("invalid_output".equals(badShaOutc.errorCode), "expected invalid_output on SHA mismatch");
        check(!Files.exists(badShaOut.resolve("main.patched.bin")), "mismatched .patched.bin must be cleaned");

        // 6. Live peanuts-pack rewrite-nso parity + SHA-256 verification
        Path liveJavaOut = tmp.resolve("live_java_out");
        Files.createDirectories(liveJavaOut);
        RustPackBridge liveBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) {
                try {
                    for (File f : cliOutDir.toFile().listFiles()) {
                        Files.copy(f.toPath(), liveJavaOut.resolve(f.getName()), StandardCopyOption.REPLACE_EXISTING);
                    }
                } catch (Exception ex) {
                    throw new RuntimeException(ex);
                }
                return cliJson;
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> okLogs = new ArrayList<>();
        RustPackCutover.Outcome okOutc = RustPackCutover.tryRewrite(
                liveBridge, nsoFile.toFile(), liveJavaOut.toFile(), "main", "android", null, okLogs::add);
        check(okOutc.usedRust && !okOutc.fellBack, "live rewrite must succeed: " + okOutc.reason);
        check(okOutc.rewriteResult != null && okOutc.rewriteResult.patchedSha256.length() == 64,
                "expected 64-hex patchedSha256");
        check(okLogs.stream().anyMatch(l -> l.contains("[rust-pack] rewriteNso start:")), "missing start log");
        check(okLogs.stream().anyMatch(l -> l.contains("[rust-pack] rewriteNso ok:")), "missing ok log");

        // 7. Multi-module .nup + patches.tsv + sdk_patches.tsv rewritePack cutover checks
        Path packNup = tmp.resolve("ops/fixture_pack.nup");
        Path gameDir = tmp.resolve("ops/fixture_game");
        Path sdkTsv = tmp.resolve("ops/fixture_sdk_patches.tsv");
        Path packCliOut = tmp.resolve("ops/rewrite_pack_out");
        String packCliJson = Files.readString(tmp.resolve("ops/rewrite_pack_ok.json"), StandardCharsets.UTF_8);

        check(RustPackCutover.decideRewritePack(
                packNup.toString() + "#update/65536", gameDir.toFile(), "", "", null, false, false, false).eligible,
                ".nup#update/65536 must be eligible");
        check(RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "main,sdk", "", null, false, false, false).eligible,
                ".nup default selector must be eligible");
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "", "", optOutEnv, false, false, false).eligible,
                "PN_RUST_REWRITE=0 must disable rewritePack");
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "", "", nupFdEnv, false, false, false).eligible,
                "DM_NUP_FD must disable rewritePack");
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "", "", null, true, false, false).eligible,
                "mod overlays must disable rewritePack");
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "", "", null, false, true, false).eligible,
                "simulated must disable rewritePack");
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "", "", null, false, false, true).eligible,
                "requiresPython must disable rewritePack");

        Path pyGameDir = tmp.resolve("py_game");
        Files.createDirectories(pyGameDir);
        Files.writeString(pyGameDir.resolve("game.tsv"), "modules\tmain\n", StandardCharsets.UTF_8);
        Files.writeString(pyGameDir.resolve("patches.py"), "CUTS = {}\n", StandardCharsets.UTF_8);
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), pyGameDir.toFile(), "", "", null, false, false, false).eligible,
                "patches.py must disable rewritePack");

        // Opt-out must not call backend
        final boolean[] packCalled = {false};
        RustPackBridge packGuardBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String rewritePack(String d, String o, String g, String s, String m, String v) {
                packCalled[0] = true;
                return packCliJson;
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        RustPackCutover.Outcome packOptOut = RustPackCutover.tryRewritePack(
                packGuardBridge, packNup.toString(), tmp.resolve("noop_pack").toFile(), gameDir.toFile(),
                sdkTsv.toFile(), "", "", optOutEnv, false, false, false, null);
        check(!packCalled[0] && !packOptOut.usedRust && packOptOut.fellBack, "opt-out must not call backend");

        // Fallback on SHA mismatch cleans all modules
        Path badPackOut = tmp.resolve("bad_pack_out");
        Files.createDirectories(badPackOut);
        Files.writeString(badPackOut.resolve("main.android.key"), "stale-main-key", StandardCharsets.UTF_8);
        Files.writeString(badPackOut.resolve("sdk.android.key"), "stale-sdk-key", StandardCharsets.UTF_8);
        RustPackBridge badPackBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String rewritePack(String d, String o, String g, String s, String m, String v) {
                try {
                    for (File f : packCliOut.toFile().listFiles()) {
                        if (f.isFile()) {
                            Files.copy(f.toPath(), badPackOut.resolve(f.getName()), StandardCopyOption.REPLACE_EXISTING);
                        }
                    }
                    Files.write(badPackOut.resolve("sdk.patched.bin"), new byte[] {1, 2, 3, 4});
                } catch (Exception ex) {
                    throw new RuntimeException(ex);
                }
                return packCliJson;
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        RustPackCutover.Outcome badPackOutcome = RustPackCutover.tryRewritePack(
                badPackBridge, packNup.toString() + "#update/65536", badPackOut.toFile(), gameDir.toFile(),
                sdkTsv.toFile(), "", "", null, false, false, false, null);
        check(!badPackOutcome.usedRust && badPackOutcome.fellBack, "SHA mismatch must fall back");
        check("invalid_output".equals(badPackOutcome.errorCode), "expected invalid_output on SHA mismatch");
        check(!Files.exists(badPackOut.resolve("main.patched.bin")), "main.patched.bin must be cleaned");
        check(!Files.exists(badPackOut.resolve("sdk.patched.bin")), "sdk.patched.bin must be cleaned");
        check(!Files.exists(badPackOut.resolve("main.android.key")), "main.android.key must be cleaned");
        check(!Files.exists(badPackOut.resolve("sdk.android.key")), "sdk.android.key must be cleaned");

        // Live multi-module rewritePack succeeds and passes output validation
        Path okPackOut = tmp.resolve("ok_pack_out");
        Files.createDirectories(okPackOut);
        RustPackBridge okPackBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String rewritePack(String d, String o, String g, String s, String m, String v) {
                try {
                    for (File f : packCliOut.toFile().listFiles()) {
                        if (f.isFile()) {
                            Files.copy(f.toPath(), okPackOut.resolve(f.getName()), StandardCopyOption.REPLACE_EXISTING);
                        }
                    }
                } catch (Exception ex) {
                    throw new RuntimeException(ex);
                }
                return packCliJson;
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> packLogs = new ArrayList<>();
        RustPackCutover.Outcome okPackOutcome = RustPackCutover.tryRewritePack(
                okPackBridge, packNup.toString() + "#update/65536", okPackOut.toFile(), gameDir.toFile(),
                sdkTsv.toFile(), "", "", null, false, false, false, packLogs::add);
        check(okPackOutcome.usedRust && !okPackOutcome.fellBack, "live rewritePack must succeed: " + okPackOutcome.reason);
        check(okPackOutcome.rewritePackResult != null && okPackOutcome.rewritePackResult.modulesCount == 2,
                "expected 2 modules in rewritePackResult");
        check(packLogs.stream().anyMatch(l -> l.contains("[rust-pack] rewritePack start:")), "missing start log");
        check(packLogs.stream().anyMatch(l -> l.contains("[rust-pack] rewritePack ok:")), "missing ok log");

        System.out.println("wp20_rewrite_ok");
    }
}
"""


def _find_jdk_tool(name: str) -> str | None:
    found = shutil.which(name)
    if found:
        return found
    for d in (
        Path(r"D:\David\Development\OpenSource\devenv\jdk17\bin"),
        Path(os.environ.get("JAVA_HOME", "")) / "bin",
    ):
        for ext in (".exe", ""):
            cand = d / f"{name}{ext}"
            if cand.is_file():
                return str(cand)
    return None


class Wp20CompanionAndRewriteTests(unittest.TestCase):
    def test_rt_companion_crate_header_gradle_and_cmake_wiring(self) -> None:
        cargo_toml = (ROOT / "crates" / "Cargo.toml").read_text(encoding="utf-8")
        self.assertIn('"rt-companion"', cargo_toml)

        comp_toml = (CRATE_DIR / "Cargo.toml").read_text(encoding="utf-8")
        self.assertIn('license = "GPL-3.0-only"', comp_toml)

        for rs_file in sorted((CRATE_DIR / "src").glob("*.rs")):
            src = rs_file.read_text(encoding="utf-8")
            self.assertIn("// SPDX-License-Identifier: GPL-3.0-only", src, str(rs_file))
            self.assertIn("// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors", src, str(rs_file))

        header = HEADER_PATH.read_text(encoding="utf-8")
        for sym in (
            "PN_CORE_HOST_API_H",
            "PN_CORE_HOST_API_VERSION_1",
            "PnCoreHostApi",
            "PnRuntimeExtension",
            "pn_core_host_api_v1",
            "pn_companion_init",
            "pn_companion_reset",
            "pn_companion_register_extension",
            "pn_companion_extension_count",
            "pn_companion_is_active",
            "pn_companion_tick_zero_idle",
        ):
            self.assertIn(sym, header)

        gradle = BUILD_GRADLE.read_text(encoding="utf-8")
        self.assertIn("librt_companion.a", gradle)
        self.assertIn("PN_RT_COMPANION_LIB", gradle)
        self.assertIn("'-p', 'rt-companion'", gradle)

        cmake = HOST_CMAKE.read_text(encoding="utf-8")
        self.assertIn("PN_RT_COMPANION_LIB", cmake)
        self.assertGreaterEqual(cmake.count("PN_HAS_RT_COMPANION=1"), 2)

    def test_peanuts_c_and_services_c_wire_companion_abi(self) -> None:
        peanuts_c = PEANUTS_C.read_text(encoding="utf-8")
        services_c = PEANUTS_SERVICES_C.read_text(encoding="utf-8")

        for text, label in ((peanuts_c, "peanuts.c"), (services_c, "peanuts_services.c")):
            self.assertIn("// SPDX-License-Identifier: GPL-3.0-only", text, label)
            self.assertIn("#if defined(PN_HAS_RT_COMPANION) && PN_HAS_RT_COMPANION", text, label)
            self.assertIn("pn_core_host_api.h", text, label)
            self.assertIn("pn_companion_is_active()", text, label)

        for sym in (
            "pn_core_host_api_v1()",
            "pn_companion_init(",
            "pn_companion_register_extension(",
            "pn_companion_tick_zero_idle(",
        ):
            self.assertIn(sym, peanuts_c)
        self.assertIn("pn_companion_bind_services_api(", services_c)

        res = subprocess.run(
            [sys.executable, str(ROOT / "scripts" / "check_no_new_c_subsystems.py")],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    @unittest.skipUnless(NDK_CLANG.is_file(), "Android NDK clang required")
    def test_ndk_syntax_only_peanuts_with_companion_on_and_off(self) -> None:
        with tempfile.TemporaryDirectory(prefix="wp20-peanuts-inc-") as td:
            gen_inc = Path(td)
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/game_profile_generic.h",
                gen_inc / "game_profile.h",
            )
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h",
                gen_inc / "vk_prewarm_seed.h",
            )
            includes = [
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/include'}",
                f"-I{ROOT / 'engine/peanuts'}",
                f"-I{ROOT / 'engine/host'}",
                f"-I{ROOT / 'engine/peanuts/rt'}",
            ]
            c_files = [str(PEANUTS_C), str(PEANUTS_SERVICES_C)]
            for label, flag in (
                ("companion_on", "-DPN_HAS_RT_COMPANION=1"),
                ("companion_off", "-DPN_HAS_RT_COMPANION=0"),
            ):
                with self.subTest(variant=label):
                    cmd = [
                        str(NDK_CLANG),
                        "-fsyntax-only",
                        "-Wall",
                        "-Wextra",
                        "-Wno-missing-field-initializers",
                        "-Wno-unused-function",
                        "-Wno-format",
                        "-Werror=implicit-function-declaration",
                        "-std=gnu11",
                        "-D__ANDROID__",
                        "-D_GNU_SOURCE",
                        flag,
                        *includes,
                        *c_files,
                    ]
                    res = subprocess.run(cmd, capture_output=True, text=True)
                    self.assertEqual(
                        res.returncode,
                        0,
                        f"{label} failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}",
                    )

    def test_packservice_wires_rewrite_cutover_pure_java(self) -> None:
        cutover_src = RUST_PACK_CUTOVER_JAVA.read_text(encoding="utf-8")
        self.assertNotIn("import android.", cutover_src)
        self.assertNotIn("import dalvik.", cutover_src)
        for token in (
            'ENV_RUST_REWRITE = "PN_RUST_REWRITE"',
            "decideRewrite(",
            "tryRewrite(",
            "decideRewritePack(",
            "tryRewritePack(",
            "cleanRewriteOutputs(",
            "cleanRewritePackOutputs(",
            "[rust-pack] rewriteNso",
            "[rust-pack] rewritePack",
        ):
            self.assertIn(token, cutover_src)

        pack_src = PACK_SERVICE_JAVA.read_text(encoding="utf-8")
        for token in (
            'else if (s.equals("rewrite"))',
            "runRewriteWithRustCutover(",
            "RustPackCutover.tryRewritePack(",
            "hasNrrFilesInNup(",
            "writeRustRewriteKeys(",
            "writeAtomicKeyFile(",
            "falling back to CPython pack_android.py",
        ):
            self.assertIn(token, pack_src)
        self.assertNotIn("Class.forName(", pack_src)

    def test_live_rewrite_cutover_and_peanuts_pack_parity_on_jdk17(self) -> None:
        javac = _find_jdk_tool("javac")
        java = _find_jdk_tool("java")
        cargo = shutil.which("cargo")
        if not (javac and java and cargo):
            self.skipTest("JDK 17 and Cargo required")

        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            ops_dir = d / "ops"
            ops_res = subprocess.run(
                [
                    cargo,
                    "run",
                    "--manifest-path",
                    str(ROOT / "crates/Cargo.toml"),
                    "-p",
                    "android-pack-jni",
                    "--example",
                    "pnk_ops_json",
                    "--locked",
                    "--offline",
                    "--",
                    str(ops_dir),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(ops_res.returncode, 0, ops_res.stdout + ops_res.stderr)

            cli_out = d / "cli_out"
            cli_res = subprocess.run(
                [
                    cargo,
                    "run",
                    "--manifest-path",
                    str(ROOT / "crates/Cargo.toml"),
                    "-p",
                    "peanuts-pack",
                    "--locked",
                    "--offline",
                    "--",
                    "rewrite-nso",
                    str(ops_dir / "main.nso"),
                    str(cli_out),
                    "--module",
                    "main",
                    "--target",
                    "android",
                    "--json",
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(cli_res.returncode, 0, cli_res.stdout + cli_res.stderr)
            cli_payload = json.loads(cli_res.stdout)
            ops_payload = json.loads((ops_dir / "rewrite_ok.json").read_text(encoding="utf-8"))
            self.assertTrue(cli_payload["ok"])
            self.assertEqual(cli_payload["patched_sha256"], ops_payload["patched_sha256"])

            cli_bin = (cli_out / "main.patched.bin").read_bytes()
            ops_bin = (ops_dir / "rewrite_out" / "main.patched.bin").read_bytes()
            self.assertEqual(cli_bin, ops_bin)
            self.assertEqual(hashlib.sha256(cli_bin).hexdigest(), cli_payload["patched_sha256"])
            (d / "cli_rewrite.json").write_text(cli_res.stdout, encoding="utf-8", newline="\n")

            json_pkg = d / "src/org/json"
            json_pkg.mkdir(parents=True)
            (json_pkg / "JSONException.java").write_text(ORG_JSON_EXCEPTION, encoding="utf-8")
            (json_pkg / "JsonParser.java").write_text(ORG_JSON_PARSER, encoding="utf-8")
            (json_pkg / "JSONObject.java").write_text(ORG_JSON_OBJECT_JAVA, encoding="utf-8")
            (json_pkg / "JSONArray.java").write_text(ORG_JSON_ARRAY_JAVA, encoding="utf-8")
            test_file = d / "Wp20RewriteCutoverJvmTest.java"
            test_file.write_text(JVM_REWRITE_CUTOVER_TEST_JAVA, encoding="utf-8")

            cls_dir = d / "cls"
            cls_dir.mkdir()
            srcs = [
                json_pkg / "JSONException.java",
                json_pkg / "JsonParser.java",
                json_pkg / "JSONObject.java",
                json_pkg / "JSONArray.java",
                PNK_NATIVE_JAVA,
                RUST_PACK_BRIDGE_JAVA,
                RUST_PACK_CUTOVER_JAVA,
                test_file,
            ]
            javac_res = subprocess.run(
                [javac, "-Xlint:all,-try", "-Werror", "-encoding", "UTF-8", "-d", str(cls_dir), *map(str, srcs)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(javac_res.returncode, 0, javac_res.stdout + javac_res.stderr)

            java_res = subprocess.run(
                [java, "-cp", str(cls_dir), "dev.peanuts.build.Wp20RewriteCutoverJvmTest", str(d)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(java_res.returncode, 0, java_res.stdout + java_res.stderr)
            self.assertEqual(java_res.stdout.strip(), "wp20_rewrite_ok")


if __name__ == "__main__":
    unittest.main()
