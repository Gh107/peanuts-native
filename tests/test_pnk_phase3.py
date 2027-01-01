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
        check(lines.contains("DM_VK_POOL_BLOCKS=1"), "ram_saver pool_blocks: " + lines);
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

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_generic_profile_pnk_seed_resolution(self) -> None:
        from tests import test_pnk_importer as imp

        sources = {
            "android/content/pm/PackageManager.java": """package android.content.pm;
public class PackageManager {
    public static class NameNotFoundException extends Exception {}
    public long lastUpdateTime = 1700000000123L;
    public PackageManager getPackageInfo(String pkg, int flags) throws NameNotFoundException { return this; }
}
""",
            "android/content/res/AssetFileDescriptor.java": """package android.content.res;
import java.io.*;
public class AssetFileDescriptor implements Closeable {
    private final File file;
    private final long start, length;
    public AssetFileDescriptor(File file, long start, long length) { this.file = file; this.start = start; this.length = length; }
    public long getStartOffset() { return start; }
    public long getLength() { return length; }
    public FileInputStream createInputStream() throws IOException { return new FileInputStream(file); }
    public void close() {}
}
""",
            "android/content/Context.java": """package android.content;
import android.content.pm.PackageManager;
import android.content.res.AssetFileDescriptor;
import java.io.*;
public class Context {
    public final PackageManager pm = new PackageManager();
    public PackageManager getPackageManager() { return pm; }
    public String getPackageName() { return "test"; }
    public File getFilesDir() { return new File("private"); }
    public File getCacheDir() { return new File("private/cache"); }
    public Context getAssets() { return this; }
    public Context getApplicationContext() { return this; }
    public String[] list(String dir) { return new String[0]; }
    public InputStream open(String path) throws IOException { throw new FileNotFoundException(path); }
    public AssetFileDescriptor openFd(String path) throws IOException { throw new FileNotFoundException(path); }
}
""",
            "android/util/Log.java": "package android.util; public class Log { public static int i(String t, String m) { return 0; } }\n",
            "dev/peanuts/build/ModdedBuild.java": "package dev.peanuts.build; class ModdedBuild { static boolean isVariantPack(java.io.File f) { return false; } }\n",
            "dev/peanuts/app/BuildConfig.java": """package dev.peanuts.app;
public class BuildConfig {
    public static boolean NX_GENERIC_HOST = true;
    public static String NX_KITS = "bundled", VERSION_NAME = "0.2.0", NX_KITS_KEY = "", NX_PROFILES = "", NX_DMSH_VK_CHAIN = "";
    public static boolean NX_MOD_KITS = false;
}
""",
            "org/json/JSONException.java": imp.ORG_JSON_EXCEPTION,
            "org/json/JsonParser.java": imp.ORG_JSON_SHIM,
            "org/json/JSONObject.java": imp.ORG_JSON_OBJECT_JAVA,
            "org/json/JSONArray.java": imp.ORG_JSON_ARRAY_JAVA,
            "PnkSeedJvmTest.java": """import android.content.Context;
import dev.peanuts.build.GenericProfile;
import dev.peanuts.build.Kits;
import dev.peanuts.build.PnkImporter;
import dev.peanuts.build.PnkStore;
import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.List;

public final class PnkSeedJvmTest {
    private static final String TITLE = "0100112233445566";

    private static void check(boolean ok, String msg) {
        if (!ok) throw new AssertionError(msg);
    }

    private static Path envPath(List<String> env, String key) {
        String prefix = key + "=";
        for (String line : env) {
            if (line.startsWith(prefix)) {
                String v = line.substring(prefix.length());
                return v.isEmpty() ? null : Path.of(v);
            }
        }
        throw new AssertionError("missing " + key + " in " + env);
    }

    private static void writeMeta(File pnkRoot) throws Exception {
        PnkImporter.ProbeResult probe = new PnkImporter.ProbeResult(
                "kit.test", TITLE, "Test Game", "1.0.0", "summary",
                java.util.Collections.emptyList(), "GPL-3.0-only",
                0, java.util.Collections.emptyList(), "in_window", PnkImporter.BaselineStatus.IN_WINDOW,
                "signed", PnkImporter.Tier.OFFICIAL, java.util.Collections.emptyList(),
                new PnkImporter.Capabilities(
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        PnkImporter.CapabilityState.NOT_REQUESTED,
                        false, false, false),
                java.util.Collections.emptyMap(), "playable", "high",
                false, false, false);
        PnkImporter.InstallResult result = new PnkImporter.InstallResult(
                "kit.test", TITLE, "1.0.0", PnkImporter.Tier.OFFICIAL, 0, null, 0, 0);
        PnkStore.recordInstall(pnkRoot, probe, result);
    }

    public static void main(String[] args) throws Exception {
        Context c = new Context();
        File pack = Files.createDirectories(Path.of("pack")).toFile();
        Files.write(new File(pack, "profile.bin").toPath(), new byte[] {'R', 'P', 'N', 'P', 1, 0, 0, 0});
        PnkStore.recordBuilt(pack, "kit.test 1.0.0 abcdef");

        // 1. keepLists copies vk_prewarm.bin -> <pack>/kit/seed.bin and envLines prefers it.
        File gameWithSeed = Files.createDirectories(Path.of("placed-with-seed")).toFile();
        byte[] keptSeedBytes = new byte[] {11, 22, 33, 44};
        Files.write(new File(gameWithSeed, "vk_prewarm.bin").toPath(), keptSeedBytes);
        GenericProfile.keepLists(pack, gameWithSeed);
        File keptSeed = new File(new File(pack, Kits.PACK_KIT), Kits.SEED);
        check(keptSeed.isFile() && Arrays.equals(Files.readAllBytes(keptSeed.toPath()), keptSeedBytes), "keepLists must copy vk_prewarm.bin to kit/seed.bin");
        Path resolvedKept = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_PROFILE_SEED");
        check(resolvedKept != null && resolvedKept.toFile().getCanonicalPath().equals(keptSeed.getCanonicalPath()),
                "envLines must use kit/seed.bin: " + resolvedKept);

        // 2. keepLists without vk_prewarm.bin clears stale kit/seed.bin.
        File gameNoSeed = Files.createDirectories(Path.of("placed-no-seed")).toFile();
        GenericProfile.keepLists(pack, gameNoSeed);
        check(!keptSeed.exists(), "stale kit/seed.bin must be removed when game has no vk_prewarm.bin");

        // 3. No kit/seed.bin and no installed .pnk seed -> DM_PROFILE_SEED=.
        check(envPath(GenericProfile.envLines(c, TITLE, pack), "DM_PROFILE_SEED") == null,
                "expected empty DM_PROFILE_SEED when neither kept nor installed seed exists");

        // 4. Installed .pnk with seeds/vk_prewarm.bin -> extracted and emitted.
        File pnkRoot = PnkStore.dir(c);
        File kitSeeds = new File(PnkStore.kitDir(pnkRoot, TITLE), "seeds");
        Files.createDirectories(kitSeeds.toPath());
        byte[] pnkSeedBytes = new byte[] {55, 66, 77, 88, 99};
        Files.write(new File(kitSeeds, "vk_prewarm.bin").toPath(), pnkSeedBytes);
        writeMeta(pnkRoot);

        Path extracted = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_PROFILE_SEED");
        check(extracted != null && Arrays.equals(Files.readAllBytes(extracted), pnkSeedBytes),
                "envLines must extract seeds/vk_prewarm.bin from installed .pnk");
        check(extracted.getFileName().toString().equals(TITLE + ".pnk.seed"),
                "unexpected extracted seed filename: " + extracted);

        // 5. Updating seeds/vk_prewarm.bin refreshes cached extraction.
        byte[] updatedSeedBytes = new byte[] {1, 3, 5, 7, 9, 11};
        Files.write(new File(kitSeeds, "vk_prewarm.bin").toPath(), updatedSeedBytes);
        writeMeta(pnkRoot);
        Path refreshed = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_PROFILE_SEED");
        check(refreshed != null && Arrays.equals(Files.readAllBytes(refreshed), updatedSeedBytes),
                "envLines must refresh cached .pnk.seed when kit content changes");

        // 6. Removing seeds/vk_prewarm.bin cleans up stale .pnk.seed and returns empty DM_PROFILE_SEED=.
        Files.delete(new File(kitSeeds, "vk_prewarm.bin").toPath());
        writeMeta(pnkRoot);
        check(envPath(GenericProfile.envLines(c, TITLE, pack), "DM_PROFILE_SEED") == null,
                "expected empty DM_PROFILE_SEED after seed removal");
        check(!Files.exists(refreshed), "stale .pnk.seed must be deleted when seed disappears");

        // 7. Re-check keepLists + envLines when both kept and installed seed exist: kept wins.
        Files.write(new File(kitSeeds, "vk_prewarm.bin").toPath(), pnkSeedBytes);
        writeMeta(pnkRoot);
        GenericProfile.keepLists(pack, gameWithSeed);
        Path prefersKept = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_PROFILE_SEED");
        check(prefersKept != null && prefersKept.toFile().getCanonicalPath().equals(keptSeed.getCanonicalPath()),
                "kit/seed.bin must take precedence over installed .pnk seed");

        // 8. DM_RUNTIME_TOML_PATH falls back to installed .pnk profile/runtime.toml, prefers pack/profile/runtime.toml over pack/runtime.toml, and ignores empty/oversized files.
        File kitProfileDir = new File(PnkStore.kitDir(pnkRoot, TITLE), "profile");
        Files.createDirectories(kitProfileDir.toPath());
        File kitRt = new File(kitProfileDir, "runtime.toml");
        Files.writeString(kitRt.toPath(), "format = \\"pnk-runtime/1\\"\\n");
        Path fromKitRt = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_RUNTIME_TOML_PATH");
        check(fromKitRt != null && fromKitRt.toFile().getCanonicalPath().equals(kitRt.getCanonicalPath()),
                "envLines must fall back to installed .pnk profile/runtime.toml: " + fromKitRt);
        File packRootRt = new File(pack, "runtime.toml");
        Files.writeString(packRootRt.toPath(), "format = \\"pnk-runtime/1\\"\\n");
        Path fromPackRootRt = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_RUNTIME_TOML_PATH");
        check(fromPackRootRt != null && fromPackRootRt.toFile().getCanonicalPath().equals(packRootRt.getCanonicalPath()),
                "envLines must pick pack/runtime.toml when pack/profile/runtime.toml is absent: " + fromPackRootRt);
        File packProfileDir = new File(pack, "profile");
        Files.createDirectories(packProfileDir.toPath());
        File packRt = new File(packProfileDir, "runtime.toml");
        Files.write(packRt.toPath(), new byte[0]);
        Path afterEmpty = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_RUNTIME_TOML_PATH");
        check(afterEmpty != null && afterEmpty.toFile().getCanonicalPath().equals(packRootRt.getCanonicalPath()),
                "empty pack/profile/runtime.toml must be ignored: " + afterEmpty);
        Files.write(packRt.toPath(), new byte[256 * 1024 + 1]);
        Path afterBig = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_RUNTIME_TOML_PATH");
        check(afterBig != null && afterBig.toFile().getCanonicalPath().equals(packRootRt.getCanonicalPath()),
                "oversized pack/profile/runtime.toml must be ignored: " + afterBig);
        Files.writeString(packRt.toPath(), "format = \\"pnk-runtime/1\\"\\n");
        Path fromPackRt = envPath(GenericProfile.envLines(c, TITLE, pack), "DM_RUNTIME_TOML_PATH");
        check(fromPackRt != null && fromPackRt.toFile().getCanonicalPath().equals(packRt.getCanonicalPath()),
                "envLines must prefer pack/profile/runtime.toml over pack/runtime.toml and installed .pnk: " + fromPackRt);

        System.out.println("ok pnk_seed_resolution");
    }
}
""",
        }
        build = ROOT / "app/src/main/java/dev/peanuts/build"
        mods = ROOT / "app/src/main/java/dev/peanuts/mods"
        with tempfile.TemporaryDirectory(prefix="pnk-phase3-seed-") as td:
            work = Path(td)
            for rel, code in sources.items():
                p = work / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(code, encoding="utf-8", newline="\n")
            comp = subprocess.run(
                [
                    "javac",
                    "-d",
                    ".",
                    *sources.keys(),
                    *(
                        str(build / n)
                        for n in (
                            "GenericProfile.java",
                            "ProfileForm.java",
                            "ProfilePairs.java",
                            "ProfileManifest.java",
                            "Kits.java",
                            "ModKits.java",
                            "KitNotes.java",
                            "BuildListener.java",
                            "BuildLogBundle.java",
                            "BuildLog.java",
                            "PnkStore.java",
                            "PnkImporter.java",
                            "PnkNative.java",
                        )
                    ),
                    *(
                        str(mods / n)
                        for n in ("ModPort.java", "PortInstall.java", "ModStore.java", "Bflan.java", "Bflyt.java", "Bntx.java", "Msbt.java", "Sarc.java")
                    ),
                ],
                cwd=str(work),
                capture_output=True,
                text=True,
            )
            self.assertEqual(comp.returncode, 0, comp.stdout + comp.stderr)
            run = subprocess.run(["java", "-ea", "PnkSeedJvmTest"], cwd=str(work), capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn("ok pnk_seed_resolution", run.stdout)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_job_state_clears_stale_error_id(self) -> None:
        from tests import test_pnk_importer as imp

        sources = {
            "android/content/pm/PackageManager.java": """package android.content.pm;
public class PackageManager {
    public long lastUpdateTime = 1L;
    public PackageManager getPackageInfo(String pkg, int flags) { return this; }
}
""",
            "android/content/Context.java": """package android.content;
import android.content.pm.PackageManager;
import java.io.File;
public class Context {
    public PackageManager getPackageManager() { return new PackageManager(); }
    public String getPackageName() { return "test"; }
    public File getFilesDir() { return new File("private"); }
    public File getCacheDir() { return new File("private/cache"); }
    public File getNoBackupFilesDir() { return new File("private/nobackup"); }
}
""",
            "android/os/Process.java": "package android.os; public class Process { public static int myPid() { return 42; } }\n",
            "org/json/JSONException.java": "package org.json; public class JSONException extends Exception { public JSONException(String m) { super(m); } }\n",
            "org/json/JSONArray.java": """package org.json;
import java.util.*;
public class JSONArray {
    private final List<Object> items = new ArrayList<>();
    public JSONArray() {}
    public JSONArray(Collection<?> c) { if (c != null) items.addAll(c); }
    public int length() { return items.size(); }
    public JSONArray put(Object v) { items.add(v); return this; }
    public JSONArray put(int v) { items.add(v); return this; }
    public JSONArray put(long v) { items.add(v); return this; }
    public String optString(int i, String d) { return i < items.size() ? String.valueOf(items.get(i)) : d; }
    public int optInt(int i, int d) { return i < items.size() && items.get(i) instanceof Number ? ((Number) items.get(i)).intValue() : d; }
    public long optLong(int i, long d) { return i < items.size() && items.get(i) instanceof Number ? ((Number) items.get(i)).longValue() : d; }
    public String optString(int i) { return optString(i, ""); }
    public int optInt(int i) { return optInt(i, 0); }
    public long optLong(int i) { return optLong(i, 0L); }
}
""",
            "org/json/JSONObject.java": """package org.json;
import java.util.*;
public class JSONObject {
    public static final Object NULL = new Object();
    private final Map<String, Object> m = new LinkedHashMap<>();
    public JSONObject() {}
    public JSONObject(String s) throws JSONException {}
    public JSONObject put(String k, Object v) throws JSONException { m.put(k, v); return this; }
    public JSONObject put(String k, int v) throws JSONException { m.put(k, v); return this; }
    public JSONObject put(String k, long v) throws JSONException { m.put(k, v); return this; }
    public JSONObject put(String k, boolean v) throws JSONException { m.put(k, v); return this; }
    public Object remove(String k) { return m.remove(k); }
    public boolean has(String k) { return m.containsKey(k); }
    public boolean isNull(String k) { return !m.containsKey(k) || m.get(k) == NULL; }
    public String optString(String k) { return optString(k, ""); }
    public String optString(String k, String d) { Object v = m.get(k); return v == null || v == NULL ? d : String.valueOf(v); }
    public int optInt(String k) { return optInt(k, 0); }
    public int optInt(String k, int d) { Object v = m.get(k); return v instanceof Number ? ((Number) v).intValue() : d; }
    public long optLong(String k) { return optLong(k, 0L); }
    public long optLong(String k, long d) { Object v = m.get(k); return v instanceof Number ? ((Number) v).longValue() : d; }
    public boolean optBoolean(String k) { return optBoolean(k, false); }
    public boolean optBoolean(String k, boolean d) { Object v = m.get(k); return v instanceof Boolean ? (Boolean) v : d; }
    public JSONObject optJSONObject(String k) { Object v = m.get(k); return v instanceof JSONObject ? (JSONObject) v : null; }
    public JSONObject getJSONObject(String k) throws JSONException { JSONObject o = optJSONObject(k); if (o == null) throw new JSONException(k); return o; }
    public JSONArray optJSONArray(String k) { Object v = m.get(k); return v instanceof JSONArray ? (JSONArray) v : null; }
    public Iterator<String> keys() { return m.keySet().iterator(); }
    public String toString(int indent) throws JSONException { return m.toString(); }
    public String toString() { return m.toString(); }
}
""",
            "dev/peanuts/app/BuildConfig.java": """package dev.peanuts.app;
public class BuildConfig {
    public static String NX_PACK_ENGINE = "native", NX_DMSH_CHAIN = "a", NX_DMSH_VK_CHAIN = "b", NX_XLATE_SOURCE = "c";
    public static int VERSION_CODE = 1;
}
""",
            "dev/peanuts/app/DumpCheck.java": """package dev.peanuts.app;
import java.io.File;
public class DumpCheck {
    public static class Result {
        public String titleId = "0100112233445566", version = "1.0.0";
        public File dump = new File("dump"), work = new File("work");
        public boolean untested = false;
        public int program = 0;
    }
}
""",
            "dev/peanuts/app/Profile.java": """package dev.peanuts.app;
public class Profile {
    public String name = "Test";
    public long shaderTotal = 0;
    public static Profile of(String id) { return null; }
    public static String versionName(long v) { return String.valueOf(v); }
}
""",
            "dev/peanuts/app/PrepareText.java": """package dev.peanuts.app;
public class PrepareText {
    public static final String FIX_RETRY = "retry", FIX_UPDATE = "update", CAUSE_ADDON = "addon";
    public static class Failure {
        public final String text, detail, fix, id, cause;
        public final int lacks, of;
        public Failure(String text, String detail, String fix, String id) {
            this.text = text; this.detail = detail; this.fix = fix; this.id = id; this.cause = ""; this.lacks = 0; this.of = 0;
        }
    }
    public static String lower(String s) { return s; }
    public static String capital(String s) { return s; }
    public static String withNote(String a, String b, String c) { return a; }
    public static String failedText(String a, String b, boolean c) { return b; }
    public static String failedDetail(String a, String b, boolean c) { return b; }
    public static String failureSummary(String a, String b, String c) { return b; }
    public static String keepText(long a, long b) { return ""; }
    public static String progressLine(long a, boolean b, long c, long d, String e, long f) { return ""; }
    public static String stepCountText(String a, boolean b, long c, long d, String e) { return ""; }
    public static String countText(boolean a, long b, long c, String d) { return ""; }
    public static String quietText(long s) { return ""; }
}
""",
            "dev/peanuts/app/Outputs.java": """package dev.peanuts.app;
import java.io.File;
import java.util.*;
public class Outputs {
    public static boolean[] redo(boolean[] a, boolean[] b, int[][] u) { return new boolean[a.length]; }
    public static List<File> resultFolders(File a, File b, String c) { return Collections.emptyList(); }
    public static File results(File a, File b, String c) { return new File(a, "res"); }
    public static boolean codeComplete(File a, List<String> m) { return false; }
    public static boolean libraryComplete(File a, String v) { return false; }
    public static boolean complete(File a, boolean d) { return false; }
    public static void deleteTree(File f) {}
}
""",
            "dev/peanuts/app/Pack.java": "package dev.peanuts.app; public class Pack { public static boolean guestVulkan(String id) { return false; } }\n",
            "dev/peanuts/app/PackPolicy.java": "package dev.peanuts.app; public class PackPolicy { public static final String HOT_AGAIN = \"\"; public static final int HOT_AGAIN_AT = 2; }\n",
            "dev/peanuts/app/Prefs.java": """package dev.peanuts.app;
import android.content.Context;
public class Prefs {
    public static Prefs open(Context c, String n) { return new Prefs(); }
    public String getString(String k, String d) { return d; }
    public Prefs edit() { return this; }
    public Prefs putString(String k, String v) { return this; }
    public boolean commit() { return true; }
}
""",
            "dev/peanuts/build/ShaderUpgrade.java": """package dev.peanuts.build;
import java.util.function.Function;
public class ShaderUpgrade {
    public static boolean onlyVkChainDiffers(Function<String, String> a, Function<String, String> b) { return false; }
}
""",
            "dev/peanuts/build/NspDirect.java": "package dev.peanuts.build; import java.io.File; public class NspDirect { public static boolean isDirect(File f) { return false; } }\n",
            "JobErrorIdJvmTest.java": """package dev.peanuts.app;
import java.nio.file.Files;
public final class JobErrorIdJvmTest {
    private static void check(boolean ok, String msg) { if (!ok) throw new AssertionError(msg); }
    public static void main(String[] args) throws Exception {
        java.io.File pack = Files.createTempDirectory("job-pack").toFile();
        Job job = Job.create(new DumpCheck.Result(), pack);

        job.fail(new PrepareText.Failure("boom", "stack", PrepareText.FIX_RETRY, "E_TEST_1"));
        check("failed".equals(job.o.optString("state")), "expected failed");
        check("E_TEST_1".equals(job.o.optString("error_id")), "expected error_id E_TEST_1");
        check("stack".equals(job.o.optString("error_detail")), "expected error_detail");

        job.state("running", null, null);
        check(!job.o.has("error_id"), "running must clear stale error_id");
        check(!job.o.has("error_detail"), "running must clear stale error_detail");

        job.fail(new PrepareText.Failure("boom2", "stack2", PrepareText.FIX_RETRY, "E_TEST_2"));
        check("E_TEST_2".equals(job.o.optString("error_id")), "expected error_id E_TEST_2");

        job.state("done", null, null);
        check(!job.o.has("error_id"), "done must clear stale error_id");
        check(!job.o.has("error_detail"), "done must clear stale error_detail");

        System.out.println("ok job_error_id_cleared");
    }
}
""",
        }
        job_java = ROOT / "app/src/ondevice/java/dev/peanuts/app/Job.java"
        with tempfile.TemporaryDirectory(prefix="pnk-phase3-job-") as td:
            work = Path(td)
            for rel, code in sources.items():
                p = work / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(code, encoding="utf-8", newline="\n")
            comp = subprocess.run(
                ["javac", "-d", ".", *sources.keys(), str(job_java)],
                cwd=str(work),
                capture_output=True,
                text=True,
            )
            self.assertEqual(comp.returncode, 0, comp.stdout + comp.stderr)
            run = subprocess.run(
                ["java", "-ea", "dev.peanuts.app.JobErrorIdJvmTest"],
                cwd=str(work),
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn("ok job_error_id_cleared", run.stdout)


if __name__ == "__main__":
    unittest.main()
