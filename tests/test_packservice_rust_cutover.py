# Peanuts Native — PackService Rust Shader-Split Cutover Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit, JVM, and live Cargo contract tests for RustPackCutover, PackService wiring, and conformance-apk.yml."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PNK_NATIVE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"
RUST_PACK_BRIDGE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/RustPackBridge.java"
RUST_PACK_CUTOVER_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/RustPackCutover.java"
PACK_SERVICE_JAVA = ROOT / "app/src/ondevice/java/dev/peanuts/app/PackService.java"
CONFORMANCE_WORKFLOW_YML = ROOT / ".github/workflows/conformance-apk.yml"
CORE_WORKFLOW_YML = ROOT / ".github/workflows/rust-core.yml"

# Reuse minimal pure-Java org.json stubs matching tests/test_rust_pack_bridge.py
from tests.test_rust_pack_bridge import (  # noqa: E402
    ORG_JSON_ARRAY_JAVA,
    ORG_JSON_EXCEPTION,
    ORG_JSON_OBJECT_JAVA,
    ORG_JSON_PARSER,
)

JVM_CUTOVER_TEST_JAVA = r"""package dev.peanuts.build;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class RustPackCutoverJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    public static void main(String[] args) throws Exception {
        Path tmp = Path.of(args[0]);
        String liveCliJson = Files.readString(tmp.resolve("live_cli.json"), StandardCharsets.UTF_8);
        String splitErrJson = Files.readString(tmp.resolve("ops/split_err.json"), StandardCharsets.UTF_8);
        Path liveOutDir = tmp.resolve("live_out");
        Path romfsFile = tmp.resolve("ops/fixture.romfs");

        // Create dummy files/dirs for eligibility matrix
        Path dirIn = tmp.resolve("dump_dir");
        Files.createDirectories(dirIn);
        Path nupFile = tmp.resolve("game.nup");
        Files.writeString(nupFile, "NUP1", StandardCharsets.UTF_8);
        Path pfsFile = tmp.resolve("game.pfs0");
        Files.writeString(pfsFile, "PFS0", StandardCharsets.UTF_8);
        Path nspFile = tmp.resolve("game.nsp");
        Files.writeString(nspFile, "PFS0", StandardCharsets.UTF_8);
        Path xciFile = tmp.resolve("game.xci");
        Files.writeString(xciFile, "HEAD", StandardCharsets.UTF_8);

        // 1. Eligibility checks
        check(RustPackCutover.decideSplit(dirIn.toFile(), null, false).eligible, "dir should be eligible");
        RustPackCutover.Decision directDec = RustPackCutover.decideSplit(dirIn.toFile(), "nspdirect", null, false);
        check(directDec.eligible && "nspdirect".equals(directDec.mode), "a direct NSP folder should be eligible in mode nspdirect");
        check(!RustPackCutover.decideSplit(nupFile.toFile(), "nspdirect", null, false).eligible, "nspdirect needs a folder");
        check(RustPackCutover.decideSplit(nupFile.toFile(), "nup:update/65536", null, false).eligible, ".nup should be eligible");
        var captures = java.util.Map.of("DM_GLSLC_CAPTURE", tmp.toString());
        check(RustPackCutover.decideSplit(nupFile.toFile(), "nup:update/65536", captures, false).eligible, "full update captures");
        check(!RustPackCutover.decideSplit(nupFile.toFile(), "nup:romfs", captures, false).eligible, "no partial captures");
        check(!RustPackCutover.decideSplit(dirIn.toFile(), "directory", captures, false).eligible, "directory captures stay in Python");
        check(RustPackCutover.decideSplit(romfsFile.toFile(), null, false).eligible, ".romfs should be eligible");
        check(RustPackCutover.decideSplit(pfsFile.toFile(), null, false).eligible, ".pfs0 should be eligible");
        check(RustPackCutover.decideSplit(nspFile.toFile(), null, false).eligible, ".nsp should be eligible");

        check(!RustPackCutover.decideSplit(null, null, false).eligible, "null input must be ineligible");
        check(!RustPackCutover.decideSplit(tmp.resolve("missing.romfs").toFile(), null, false).eligible, "missing input must be ineligible");
        check(!RustPackCutover.decideSplit(xciFile.toFile(), null, false).eligible, ".xci must be ineligible");
        check(!RustPackCutover.decideSplit(romfsFile.toFile(), null, true).eligible, "extra addons must be ineligible");
        check(!RustPackCutover.decideSplit(romfsFile.toFile(), "auto", null, false, true, false).eligible, "simulated must be ineligible");

        // PN_RUST_SPLIT=0 opt-out
        Map<String, String> optOutEnv = new LinkedHashMap<>();
        optOutEnv.put("PN_RUST_SPLIT", "0");
        RustPackCutover.Decision optOutDecision = RustPackCutover.decideSplit(romfsFile.toFile(), optOutEnv, false);
        check(!optOutDecision.eligible && optOutDecision.reason.contains("PN_RUST_SPLIT=0"), "PN_RUST_SPLIT=0 must disable");

        // The descriptor must belong to this exact input.
        Map<String, String> fdEnv = new LinkedHashMap<>();
        fdEnv.put("DM_NUP_FD", "42:/data/user/0/game.nup");
        check(!RustPackCutover.decideSplit(nupFile.toFile(), fdEnv, false).eligible, "mismatched descriptor");
        String stand = tmp.resolve("picked.nup").toAbsolutePath().toString();
        fdEnv.put("DM_NUP_FD", "../bad:" + stand);
        check(!RustPackCutover.decideSplit(new File(stand), fdEnv, false).eligible, "malformed descriptor");
        Path proc = Path.of("/proc/self/fd");
        if (Files.isDirectory(proc)) {
            try (var held = Files.newInputStream(nupFile); var descriptors = Files.list(proc)) {
                Path fd = descriptors.filter(p -> {
                    try { return Files.isSameFile(p, nupFile); }
                    catch (java.io.IOException ignored) { return false; }
                }).findFirst().orElseThrow();
                fdEnv.put("DM_NUP_FD", fd.getFileName() + ":" + stand);
                check(RustPackCutover.decideSplit(new File(stand), fdEnv, false).eligible, "picked split");
                check((fd + "#base").equals(RustPackCutover.rustNupSpec(stand + "#base", fdEnv)), "picked selector");
                check(RustPackCutover.rustNupSpec(stand + ".nup", fdEnv) == null, "prefix collision");
                check(held.read() >= 0, "original descriptor still readable");
            }
        }

        // 2. Fallback when native libpeanuts_pack.so is unavailable (PnkNative)
        List<String> unavailLogs = new ArrayList<>();
        Path unavailOut = tmp.resolve("unavail_out");
        Files.createDirectories(unavailOut);
        RustPackCutover.Outcome unavailOutc = RustPackCutover.trySplit(
                romfsFile.toFile(), unavailOut.toFile(), "romfs", null, unavailLogs::add);
        check(!unavailOutc.usedRust && unavailOutc.fellBack, "native_unavailable must fall back");
        check("native_unavailable".equals(unavailOutc.errorCode), "expected native_unavailable, got " + unavailOutc.errorCode);
        check(unavailLogs.stream().anyMatch(l -> l.contains("[rust-pack] fallback (native_unavailable)")), "missing native_unavailable log");

        // 3. Fallback when PN_RUST_SPLIT=0 (must not invoke backend)
        final boolean[] called = {false};
        RustPackBridge guardBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { called[0] = true; return liveCliJson; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> optOutLogs = new ArrayList<>();
        RustPackCutover.Outcome optOutOutcome = RustPackCutover.trySplit(
                guardBridge, romfsFile.toFile(), liveOutDir.toFile(), "romfs", optOutEnv, optOutLogs::add);
        check(!called[0], "backend must not be called when PN_RUST_SPLIT=0");
        check(!optOutOutcome.usedRust && optOutOutcome.fellBack, "PN_RUST_SPLIT=0 must fall back");
        check(optOutLogs.stream().anyMatch(l -> l.contains("[rust-pack] fallback:")), "missing opt-out log");

        // 4. Fallback when Rust returns !ok (must clean partial outputs cleanly)
        Path errOut = tmp.resolve("err_out");
        Files.createDirectories(errOut);
        Files.writeString(errOut.resolve("shader_map.tsv"), "corrupt-partial", StandardCharsets.UTF_8);
        RustPackBridge errBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return splitErrJson; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> errLogs = new ArrayList<>();
        RustPackCutover.Outcome errOutcome = RustPackCutover.trySplit(
                errBridge, romfsFile.toFile(), errOut.toFile(), "romfs", null, errLogs::add);
        check(!errOutcome.usedRust && errOutcome.fellBack, "Rust !ok must fall back");
        check("split_arg".equals(errOutcome.errorCode), "expected split_arg, got " + errOutcome.errorCode);
        check(!Files.exists(errOut.resolve("shader_map.tsv")), "partial shader_map.tsv must be cleaned on fallback");
        check(errLogs.stream().anyMatch(l -> l.contains("[rust-pack] fallback (split_arg)")), "missing split_arg log");

        // 5. Fallback when Rust returns 0 shaders
        RustPackBridge emptyBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) {
                return "{\"ok\":true,\"mode\":\"romfs\",\"shader_count\":0,\"unique_count\":0,\"map_path\":\""
                        + errOut.resolve("shader_map.tsv").toString().replace("\\", "\\\\")
                        + "\",\"elapsed_ms\":1}";
            }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        RustPackCutover.Outcome emptyOutcome = RustPackCutover.trySplit(
                emptyBridge, romfsFile.toFile(), errOut.toFile(), "romfs", null, null);
        check(!emptyOutcome.usedRust && emptyOutcome.fellBack, "0 shaders must fall back");
        check("empty_split".equals(emptyOutcome.errorCode), "expected empty_split, got " + emptyOutcome.errorCode);

        // 6. Live peanuts-pack split-shaders JSON + real shader_map.tsv output validation
        RustPackBridge liveBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return liveCliJson; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> okLogs = new ArrayList<>();
        RustPackCutover.Outcome okOutcome = RustPackCutover.trySplit(
                liveBridge, romfsFile.toFile(), liveOutDir.toFile(), "romfs", null, okLogs::add);
        check(okOutcome.usedRust && !okOutcome.fellBack, "live split must succeed: " + okOutcome.reason);
        check(okOutcome.result != null && okOutcome.result.uniqueCount == 2, "expected uniqueCount=2");
        check(RustPackCutover.isValidShaderMap(liveOutDir.resolve("shader_map.tsv").toFile()), "shader_map.tsv must be valid");
        check(okLogs.stream().anyMatch(l -> l.contains("[rust-pack] shader-split ok:")), "missing ok summary log");

        // 7. rewritePack decision & cleanup checks
        Path gameDir = tmp.resolve("ops/fixture_game");
        Path packNup = tmp.resolve("ops/fixture_pack.nup");
        check(RustPackCutover.decideRewritePack(
                packNup.toString() + "#update/65536", gameDir.toFile(), "", "", null, false, false, false).eligible,
                ".nup#selector rewritePack must be eligible");
        Map<String, String> rewriteOptOut = new LinkedHashMap<>();
        rewriteOptOut.put("PN_RUST_REWRITE", "0");
        check(!RustPackCutover.decideRewritePack(
                packNup.toString(), gameDir.toFile(), "", "", rewriteOptOut, false, false, false).eligible,
                "PN_RUST_REWRITE=0 must disable rewritePack");

        Path packErrOut = tmp.resolve("pack_err_out");
        Files.createDirectories(packErrOut);
        Files.writeString(packErrOut.resolve("main.patched.bin"), "corrupt", StandardCharsets.UTF_8);
        Files.writeString(packErrOut.resolve("sdk.android.key"), "stale", StandardCharsets.UTF_8);
        RustPackBridge packErrBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { return ""; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String rewritePack(String d, String o, String g, String s, String m, String v) {
                return "{\"ok\":false,\"code\":\"patches\",\"error\":\"bad patch\"}";
            }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        RustPackCutover.Outcome packErrOutcome = RustPackCutover.tryRewritePack(
                packErrBridge, packNup.toString() + "#update/65536", packErrOut.toFile(), gameDir.toFile(),
                null, "main,sdk", "", null, false, false, false, null);
        check(!packErrOutcome.usedRust && packErrOutcome.fellBack, "rewritePack !ok must fall back");
        check("patches".equals(packErrOutcome.errorCode), "expected patches code");
        check(!Files.exists(packErrOut.resolve("main.patched.bin")), "partial main.patched.bin must be cleaned");
        check(!Files.exists(packErrOut.resolve("sdk.android.key")), "stale sdk.android.key must be cleaned");

        // 8. Profile-aware fast-skip for unsupported containers (#UE3@, .arc#, #SNVN@, .cpk@, .ttarch, .xnb, runtime, empty)
        Path repoRoot = Path.of(args[1]);
        Path batmanMap = repoRoot.resolve("games/0100E870163CA000/shader_map.tsv");
        if (!Files.isRegularFile(batmanMap)) {
            batmanMap = tmp.resolve("batman_ue3_shader_map.tsv");
            Files.writeString(batmanMap,
                    "package\tindex\tstage\tdm_ctl_sha16\tsource\n"
                    + "ps_bmgame.bin\t0\tpixel\tf89398e0ee66a7e2\t/BmGame/CookedSwitch/Admin.xxx#UE3@242689\n",
                    StandardCharsets.UTF_8);
        }
        RustPackCutover.Decision batmanDec = RustPackCutover.decideSplit(
                nupFile.toFile(), "nup", null, false, false, false, batmanMap.toFile());
        check(!batmanDec.eligible && batmanDec.reason.contains("#UE3@"),
                "Batman UE3 profile must fast-skip Rust split: " + batmanDec.reason);
        final boolean[] fastSkipCalled = {false};
        RustPackBridge fastSkipBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String splitShaders(String i, String o, String m) { fastSkipCalled[0] = true; return liveCliJson; }
            @Override public String extractArchive(String a, String o, String f) { return ""; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return ""; }
            @Override public String compileProfile(String r, String o) { return ""; }
        });
        List<String> batmanLogs = new ArrayList<>();
        RustPackCutover.Outcome batmanOutcome = RustPackCutover.trySplit(
                fastSkipBridge, nupFile.toFile(), errOut.toFile(), "nup", null, false, false, false,
                batmanMap.toFile(), batmanLogs::add);
        check(!fastSkipCalled[0], "bridge must not be invoked when profile shader_map.tsv fast-skips");
        check(!batmanOutcome.usedRust && batmanOutcome.fellBack, "fast-skip must fall back");
        check(batmanLogs.stream().anyMatch(l -> l.contains("[rust-pack] fallback:") && l.contains("#UE3@")),
                "missing fast-skip diagnostic log");
        check(RustPackCutover.decideSplit(
                nupFile.toFile(), "nup", null, false, false, true, batmanMap.toFile()).eligible,
                "tryAnyway=true must override profile fast-skip");

        // Supported game profiles (e.g. Pokemon Legends Z-A 0100F43008C44000 / BNSH) stay eligible
        Path zaMap = repoRoot.resolve("games/0100F43008C44000/shader_map.tsv");
        if (Files.isRegularFile(zaMap)) {
            check(RustPackCutover.decideSplit(
                    nupFile.toFile(), "nup", null, false, false, false, zaMap.toFile()).eligible,
                    "supported profile shader_map.tsv must remain eligible");
        }

        Path cmp = tmp.resolve("cmp.tsv");
        Files.writeString(cmp, RustPackCutover.EXPECTED_MAP_HEADER
                + "\npkg.bin\t0\tvertex\t0123456789abcdef\t/HAL/test.cmp#BNSH@0x10#var0\n",
                StandardCharsets.UTF_8);
        check(RustPackCutover.decideSplit(nupFile.toFile(), "nup", null, false, false, false,
                cmp.toFile()).eligible, "size-prefixed .cmp profiles should reach the Rust decoder");

        // Synthetic marker matrix + empty map
        String[] badSources = {
            "/romfs/a.arc#1@0x10",
            "main@0x10#SNVN@0x20",
            "/CPKs/data.cpk@0x10",
            "/data/game.ttarch2@0x10",
            "/Content/a.xnb",
            "/FFX_Data.vbf/a.fx.phyre#PHYRE@0x10",
            "runtime"
        };
        for (int idx = 0; idx < badSources.length; idx++) {
            Path synth = tmp.resolve("synth_bad_" + idx + ".tsv");
            Files.writeString(synth,
                    "# synthetic\n" + RustPackCutover.EXPECTED_MAP_HEADER + "\npkg.bin\t0\tvertex\t0123456789abcdef\t" + badSources[idx] + "\n",
                    StandardCharsets.UTF_8);
            check(RustPackCutover.unsupportedProfileSplitReason(synth.toFile()) != null,
                    "must reject unsupported source: " + badSources[idx]);
        }
        Path kitMap = tmp.resolve("synth_kit.tsv");
        Files.writeString(kitMap, RustPackCutover.EXPECTED_MAP_HEADER
                + "\npkg.bin\t0\tvertex\t0123456789abcdef\t/a/Data.kit#KIT@00000001#PHYRE@0x10\n", StandardCharsets.UTF_8);
        check(RustPackCutover.unsupportedProfileSplitReason(kitMap.toFile()) == null,
                "Phyre effects of a kit! archive are the Rust split's");
        Path emptyMap = tmp.resolve("synth_empty.tsv");
        Files.writeString(emptyMap, "# runtime only\n" + RustPackCutover.EXPECTED_MAP_HEADER + "\n", StandardCharsets.UTF_8);
        check(RustPackCutover.unsupportedProfileSplitReason(emptyMap.toFile()) != null,
                "empty shader_map.tsv must fast-skip");

        // All checked-in games/*/shader_map.tsv must parse without errors; UE3/ARC/SNVN/CPK/TTARCH/XNB denied
        try (var stream = Files.list(repoRoot.resolve("games"))) {
            for (Path gdir : stream.toList()) {
                Path sm = gdir.resolve("shader_map.tsv");
                if (!Files.isRegularFile(sm)) continue;
                String deny = RustPackCutover.unsupportedProfileSplitReason(sm.toFile());
                String head = Files.readString(sm, StandardCharsets.UTF_8);
                if (head.contains("#UE3@") || head.contains("#SNVN@") || head.contains(".cpk@")) {
                    check(deny != null, "expected deny for game " + gdir.getFileName());
                }
            }
        }

        // tryCanBuild contract: success, null input, and error fallback
        List<String> cbLogs = new ArrayList<>();
        RustPackBridge cbOkBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String canBuild(String in, String prof, String env) {
                return "{\"mode\":\"native\",\"input_kind\":\"dir\",\"reasons\":[],\"missing_formats\":[],\"needs_oodle\":false,\"needs_runtime_capture\":false,\"native_import_available\":true}";
            }
            @Override public String splitShaders(String in, String out, String mode) { return "{}"; }
            @Override public String extractArchive(String a, String o, String f) { return "{}"; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return "{}"; }
            @Override public String compileProfile(String r, String o) { return "{}"; }
        });
        RustPackBridge.CanBuildResult cbRes = RustPackCutover.tryCanBuild(cbOkBridge, dirIn.toFile(), null, null, cbLogs::add);
        check(cbRes != null && cbRes.isNative() && "dir".equals(cbRes.inputKind), "tryCanBuild should return native result");
        check(RustPackCutover.tryCanBuild(cbOkBridge, null, null, null, cbLogs::add) == null, "tryCanBuild null input must return null");
        RustPackBridge cbErrBridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String canBuild(String in, String prof, String env) {
                return "{\"ok\":false,\"code\":\"native_unavailable\",\"error\":\"missing\"}";
            }
            @Override public String splitShaders(String in, String out, String mode) { return "{}"; }
            @Override public String extractArchive(String a, String o, String f) { return "{}"; }
            @Override public String rewriteNso(String n, String o, String m, String t) { return "{}"; }
            @Override public String compileProfile(String r, String o) { return "{}"; }
        });
        check(RustPackCutover.tryCanBuild(cbErrBridge, dirIn.toFile(), null, null, cbLogs::add) == null, "tryCanBuild error must return null");
        check(cbLogs.stream().anyMatch(l -> l.contains("can-build fallback")), "tryCanBuild fallback must log");

        System.out.println("cutover_ok");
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


class PackServiceRustCutoverTests(unittest.TestCase):
    def test_cutover_java_is_pure_java_with_locked_header(self) -> None:
        src = RUST_PACK_CUTOVER_JAVA.read_text(encoding="utf-8")
        self.assertIn("// Peanuts Native — PackService Rust Shader-Split Cutover", src)
        self.assertIn("// SPDX-License-Identifier: GPL-3.0-only", src)
        self.assertIn("// Copyright (C) 2026 davdxpx", src)
        self.assertNotIn("import android.", src)
        self.assertNotIn("import dalvik.", src)
        self.assertIn("decideSplit(", src)
        self.assertIn("trySplit(", src)
        self.assertIn("PN_RUST_SPLIT", src)
        self.assertIn("[rust-pack]", src)

    def test_packservice_wires_rust_cutover_and_fallback(self) -> None:
        src = PACK_SERVICE_JAVA.read_text(encoding="utf-8")
        self.assertIn("// SPDX-License-Identifier: GPL-3.0-only", src)
        self.assertIn("import dev.peanuts.build.RustPackCutover;", src)
        self.assertIn("import dev.peanuts.build.RustPackBridge;", src)
        self.assertIn("runSplitWithRustCutover(", src)
        self.assertIn("splitOutputMatchesProfile(", src)
        self.assertIn("RustPackCutover.trySplit(", src)
        self.assertIn("runRewriteWithRustCutover(", src)
        self.assertIn("RustPackCutover.tryRewritePack(", src)
        self.assertIn("hasNrrFilesInNup(", src)
        self.assertIn("writeRustRewriteKeys(", src)
        self.assertIn('engine.run(tool, argv, log.getPath())', src)
        self.assertIn("j.tryAnyway()", src)
        self.assertIn("falling back to CPython shader_split.py", src)

    def test_conformance_apk_workflow_security_triggers_and_artifact(self) -> None:
        wf = CONFORMANCE_WORKFLOW_YML.read_text(encoding="utf-8")
        core_wf = CORE_WORKFLOW_YML.read_text(encoding="utf-8")

        # Least privilege
        self.assertRegex(wf, r"(?m)^permissions:\s*\n\s+contents:\s*read\s*$")
        # Triggers: workflow_dispatch + push/PR on dev and the core branch with scoped paths
        self.assertIn("workflow_dispatch:", wf)
        self.assertIn("branches: [dev, core-v2]", wf)
        self.assertIn("pull_request:", wf)
        for required_path in (
            "engine/gfx/vk_android/vka_hal.*",
            "engine/gfx/vk_android/vka_shadow.c",
            "engine/gfx/vk_android/vka_framegen.c",
            "engine/gfx/vk_android/lsfg/**",
            "app/src/conformance/**",
            "app/src/main/java/dev/peanuts/app/ConformanceActivity.java",
            "crates/**",
            "engine/include/**",
            "app/host/**",
            "app/build.gradle",
            ".github/workflows/conformance-apk.yml",
        ):
            self.assertIn(required_path, wf)

        # Toolchain & pinned action SHAs
        self.assertIn("aarch64-linux-android", wf)
        self.assertIn("cbindgen", wf)
        self.assertIn("-PnxApp=conformance", wf)
        self.assertIn("-PnxGenericHost=true", wf)
        self.assertIn("-PnxPackEngine=fake", wf)
        self.assertIn('-PnxLabel="Peanuts Conformance"', wf)
        self.assertIn("-PnxVersion=", wf)
        self.assertIn("scripts/check-apk-holes.py", wf)
        self.assertIn("app/out/peanuts-native-conformance.apk", wf)
        self.assertIn("actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9", wf)
        for pinned_line in (
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "actions/setup-python@6d4fd22b20465ccc0f7354476588e8df7c9ca0e0",
        ):
            self.assertIn(pinned_line, core_wf)
            self.assertIn(pinned_line, wf)
        self.assertNotIn("persist-credentials: true", wf)

    def test_live_rust_cutover_on_jdk17(self) -> None:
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

            live_out = d / "live_out"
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
                    "split-shaders",
                    str(ops_dir / "fixture.romfs"),
                    str(live_out),
                    "--mode",
                    "romfs",
                    "--json",
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(cli_res.returncode, 0, cli_res.stdout + cli_res.stderr)
            payload = json.loads(cli_res.stdout)
            self.assertTrue(payload["ok"])
            (d / "live_cli.json").write_text(cli_res.stdout, encoding="utf-8", newline="\n")

            json_pkg = d / "src/org/json"
            json_pkg.mkdir(parents=True)
            (json_pkg / "JSONException.java").write_text(ORG_JSON_EXCEPTION, encoding="utf-8")
            (json_pkg / "JsonParser.java").write_text(ORG_JSON_PARSER, encoding="utf-8")
            (json_pkg / "JSONObject.java").write_text(ORG_JSON_OBJECT_JAVA, encoding="utf-8")
            (json_pkg / "JSONArray.java").write_text(ORG_JSON_ARRAY_JAVA, encoding="utf-8")
            test_file = d / "RustPackCutoverJvmTest.java"
            test_file.write_text(JVM_CUTOVER_TEST_JAVA, encoding="utf-8")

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
                [java, "-cp", str(cls_dir), "dev.peanuts.build.RustPackCutoverJvmTest", str(d), str(ROOT)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(java_res.returncode, 0, java_res.stdout + java_res.stderr)
            self.assertEqual(java_res.stdout.strip(), "cutover_ok")


if __name__ == "__main__":
    unittest.main()
