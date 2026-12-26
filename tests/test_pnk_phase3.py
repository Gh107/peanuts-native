# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Verification tests for Phase 3 .pnk feed verification and streaming overlay planning."""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PNK_NATIVE = ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"
PNK_FEED = ROOT / "app/src/main/java/dev/peanuts/build/PnkFeed.java"
PNK_STORE = ROOT / "app/src/main/java/dev/peanuts/build/PnkStore.java"


class PnkPhase3Tests(unittest.TestCase):
    def test_jni_and_rust_phase3_suites_pass(self) -> None:
        env = dict(os.environ, PYTHONUTF8="1")
        cmd = [
            "cargo",
            "test",
            "--manifest-path",
            str(ROOT / "crates/Cargo.toml"),
            "--locked",
            "--offline",
            "-p",
            "android-pack-jni",
            "-p",
            "peanuts-pack",
        ]
        res = subprocess.run(cmd, cwd=str(ROOT), env=env, capture_output=True, text=True)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_pnk_feed_java_facade_compiles_and_executes(self) -> None:
        driver_src = """
package dev.peanuts.build;

import java.io.File;
import java.nio.file.Files;
import java.util.List;

public final class PnkFeedJvmTest {
    public static void main(String[] args) throws Exception {
        File tmp = Files.createTempDirectory("pnk-feed-test").toFile();
        File cache = new File(tmp, "sub/feed.v1.json");
        String feedJson = "{\\"version\\":1,\\"channel\\":\\"official\\",\\"generated_at\\":\\"2026-12-15T00:00:00Z\\",\\"kits\\":[]}";
        PnkFeed.writeCachedFeed(cache, feedJson);
        String loaded = PnkFeed.readCachedFeed(cache);
        if (!feedJson.equals(loaded)) throw new AssertionError("cache mismatch");

        final String[] captured = new String[4];
        PnkFeed.Backend fake = new PnkFeed.Backend() {
            @Override
            public String verifyAndFilterFeed(String f, String s, String p, String inst) {
                captured[0] = f;
                captured[1] = inst;
                return "{\\"ok\\":true,\\"signature_verified\\":true}";
            }
            @Override
            public String planStreamingOverlay(String pnk, String in, String spec) {
                captured[2] = in;
                captured[3] = spec;
                return "{\\"ok\\":true,\\"planned_files\\":[]}";
            }
        };

        String r1 = PnkFeed.verifyAndFilterFeed(
                fake,
                feedJson,
                "00",
                "11",
                List.of(new PnkFeed.InstalledKitEntry("0123456789ABCDEF", "1.0.0", "abcd", 4)));
        if (!r1.contains("\\"signature_verified\\":true")) throw new AssertionError(r1);
        if (!captured[1].contains("0123456789ABCDEF") || !captured[1].contains("\\"engine_baseline\\":4")) {
            throw new AssertionError("installed json invalid: " + captured[1]);
        }

        String r2 = PnkFeed.planStreamingOverlay(
                fake,
                "/tmp/kit.pnk",
                "/tmp/game.nup",
                1048576L,
                List.of(new PnkFeed.OverlayTargetSpec("romfs/ui/msg.msbt", "replace", 4096L, 512L)));
        if (!r2.contains("\\"ok\\":true")) throw new AssertionError(r2);
        if (!captured[3].contains("romfs/ui/msg.msbt") || !captured[3].contains("\\"max_entry_bytes\\":1048576")) {
            throw new AssertionError("spec json invalid: " + captured[3]);
        }
        System.out.println("ok pnk_feed");
    }
}
"""
        with tempfile.TemporaryDirectory(prefix="pnk-phase3-jvm-") as td:
            td_path = Path(td)
            classes = td_path / "classes"
            classes.mkdir()
            driver = td_path / "PnkFeedJvmTest.java"
            driver.write_text(driver_src, encoding="utf-8", newline="\n")

            comp = subprocess.run(
                ["javac", "-Xlint:all", "-Werror", "-d", str(classes), str(PNK_NATIVE), str(PNK_FEED), str(driver)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(comp.returncode, 0, comp.stdout + comp.stderr)

            run = subprocess.run(
                ["java", "-cp", str(classes), "dev.peanuts.build.PnkFeedJvmTest"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn("ok pnk_feed", run.stdout)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_runtime_toml_env_bridge_and_allowlist(self) -> None:
        from tests import test_pnk_importer as imp

        driver_src = """
package dev.peanuts.build;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

public final class RuntimeEnvBridgeJvmTest {
    private static void check(boolean ok, String msg) {
        if (!ok) throw new AssertionError(msg);
    }

    public static void main(String[] args) throws Exception {
        String toml = ""
            + "[shader_hints]\\n"
            + "fs_nan_zero = [\\n"
            + "  \\"0\\",\\n"
            + "  \\"1\\",\\n"
            + "  \\"dead\\",\\n"
            + "  \\"0xDEADBeef00001111\\", # inline comment\\n"
            + "  \\"0123456789ABCDEF\\",\\n"
            + "  \\"not-hex\\",\\n"
            + "]\\n"
            + "mesh_occlusion = [\\"AABBCCDD00112233\\", \\"0x445566778899AABB\\"]\\n"
            + "\\n"
            + "[policies.gpu]\\n"
            + "tex_mip_writeback = true\\n"
            + "\\n"
            + "[policies.host]\\n"
            + "ram_saver = \\"on\\"\\n"
            + "\\n"
            + "[legacy_env]\\n"
            + "DM_VK_OCCLUSION = \\"1\\"\\n"
            + "DM_VK_RC_GPU = \\"1\\"\\n"
            + "DM_VK_RAWLOAD = \\"1\\"\\n"
            + "DM_VK_PROFILE_EDITS = \\"1\\"\\n"
            + "DM_VK_MESH_PAYLOAD_DIRECT = \\"1\\"\\n"
            + "DM_VK_IMG_PARK = \\"1\\"\\n"
            + "DM_VK_UNPLACE_ASYNC = \\"1\\"\\n"
            + "DM_VK_PREWARM = \\"2\\"\\n"
            + "DM_VK_PSO_SLOTS = \\"4096\\"\\n"
            + "DM_VK_PRESENT_SCALE = \\"1.25\\"\\n"
            + "DM_QOS_MAP = \\"1\\"\\n"
            + "DM_OOT_CHEAT = \\"1\\"\\n"
            + "DM_OOT_FOO = \\"bar\\"\\n"
            + "DM_SAVE = \\"/tmp/bad\\"\\n"
            + "UNLISTED_KEY = \\"nope\\"\\n";

        List<String> lines = PnkStore.parseRuntimeEnvLines(toml, Collections.emptySet());
        check(lines.contains("DM_VK_FS_NAN_ZERO=deadbeef00001111,0123456789abcdef"), "fs_nan_zero: " + lines);
        check(lines.contains("DM_VK_TEX_MIP_WRITEBACK=1"), "tex_mip_writeback: " + lines);
        check(lines.contains("DM_MEM_FILEBACK=1"), "ram_saver fileback: " + lines);
        check(lines.contains("DM_VK_IMG_DEAD=1"), "ram_saver img_dead: " + lines);
        check(lines.contains("DM_VK_RAWLOAD=1"), "legacy rawload: " + lines);
        check(lines.contains("DM_VK_PRESENT_SCALE=1.25"), "legacy present_scale: " + lines);
        check(lines.contains("DM_QOS_MAP=1"), "legacy qos_map: " + lines);
        for (String l : lines) {
            check(!l.startsWith("DM_VK_MESH_OCCLUSION="), "must not emit DM_VK_MESH_OCCLUSION: " + l);
            check(!l.startsWith("DM_OOT_"), "rejected DM_OOT_*: " + l);
            check(!l.startsWith("DM_SAVE="), "rejected DM_SAVE: " + l);
            check(!l.startsWith("UNLISTED_KEY="), "rejected UNLISTED_KEY: " + l);
        }

        // Enforce 32-key cap and reject short hex entries (< 8 chars).
        StringBuilder capToml = new StringBuilder("[shader_hints]\\nfs_nan_zero = [");
        for (int i = 1; i <= 40; i++) {
            if (i > 1) capToml.append(", ");
            capToml.append('"').append(String.format(java.util.Locale.ROOT, "%016x", i)).append('"');
        }
        capToml.append("]\\n");
        List<String> capLines = PnkStore.parseRuntimeEnvLines(capToml.toString(), Collections.emptySet());
        check(capLines.size() == 1 && capLines.get(0).startsWith("DM_VK_FS_NAN_ZERO="), "cap line: " + capLines);
        String[] emittedKeys = capLines.get(0).substring("DM_VK_FS_NAN_ZERO=".length()).split(",");
        check(emittedKeys.length == 32, "expected 32 keys, got " + emittedKeys.length);

        // User-override precedence: caller/user keys are never overwritten.
        Set<String> overrides = new HashSet<>();
        overrides.add("DM_VK_FS_NAN_ZERO");
        overrides.add("DM_VK_RAWLOAD");
        overrides.add("DM_VK_TEX_MIP_WRITEBACK");
        List<String> filtered = PnkStore.parseRuntimeEnvLines(toml, overrides, true);
        for (String l : filtered) {
            check(!l.startsWith("DM_VK_FS_NAN_ZERO="), "override fs_nan_zero: " + l);
            check(!l.startsWith("DM_VK_RAWLOAD="), "override rawload: " + l);
            check(!l.startsWith("DM_VK_TEX_MIP_WRITEBACK="), "override writeback: " + l);
            check(!l.startsWith("DM_MEM_FILEBACK="), "override ram_saver: " + l);
        }
        check(filtered.contains("DM_VK_PREWARM=2"), "kept DM_VK_PREWARM");

        // File-based kit directory test.
        File kitDir = Files.createTempDirectory("pnk-rt-kit").toFile();
        File profileDir = new File(kitDir, "profile");
        profileDir.mkdirs();
        Files.write(new File(profileDir, "runtime.toml").toPath(), toml.getBytes(StandardCharsets.UTF_8));
        check(PnkStore.runtimeRamSaverRequested(kitDir), "runtimeRamSaverRequested");
        List<String> fromKit = PnkStore.runtimeEnvLinesOfKit(kitDir, Collections.emptySet());
        check(fromKit.equals(lines), "fromKit mismatch");
        System.out.println("ok runtime_env_bridge");
    }
}
"""
        with tempfile.TemporaryDirectory(prefix="pnk-phase3-rt-") as td:
            td_path = Path(td)
            classes = td_path / "classes"
            classes.mkdir()
            ctx = td_path / "Context.java"
            jexc = td_path / "JSONException.java"
            jshim = td_path / "JsonParser.java"
            jobj = td_path / "JSONObject.java"
            jarr = td_path / "JSONArray.java"
            driver = td_path / "RuntimeEnvBridgeJvmTest.java"
            ctx.write_text(imp.ANDROID_CONTEXT_JAVA, encoding="utf-8", newline="\n")
            jexc.write_text(imp.ORG_JSON_EXCEPTION, encoding="utf-8", newline="\n")
            jshim.write_text(imp.ORG_JSON_SHIM, encoding="utf-8", newline="\n")
            jobj.write_text(imp.ORG_JSON_OBJECT_JAVA, encoding="utf-8", newline="\n")
            jarr.write_text(imp.ORG_JSON_ARRAY_JAVA, encoding="utf-8", newline="\n")
            driver.write_text(driver_src, encoding="utf-8", newline="\n")

            comp = subprocess.run(
                [
                    "javac",
                    "-Xlint:all",
                    "-Werror",
                    "-d",
                    str(classes),
                    str(ctx),
                    str(jexc),
                    str(jshim),
                    str(jobj),
                    str(jarr),
                    str(PNK_NATIVE),
                    str(ROOT / "app/src/main/java/dev/peanuts/build/PnkImporter.java"),
                    str(PNK_STORE),
                    str(driver),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(comp.returncode, 0, comp.stdout + comp.stderr)

            run = subprocess.run(
                ["java", "-cp", str(classes), "dev.peanuts.build.RuntimeEnvBridgeJvmTest"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn("ok runtime_env_bridge", run.stdout)


if __name__ == "__main__":
    unittest.main()
