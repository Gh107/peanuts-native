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


if __name__ == "__main__":
    unittest.main()
