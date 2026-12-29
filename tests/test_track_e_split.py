# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Verification tests for Track E pure-Java extractions (GameLaunchPolicy & PackJobPlanner)."""

from __future__ import annotations

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GAME_ACTIVITY = ROOT / "app/src/main/java/dev/peanuts/app/GameActivity.java"
LAUNCH_POLICY = ROOT / "app/src/main/java/dev/peanuts/app/GameLaunchPolicy.java"
PACK_SERVICE = ROOT / "app/src/ondevice/java/dev/peanuts/app/PackService.java"
JOB_PLANNER = ROOT / "app/src/ondevice/java/dev/peanuts/app/PackJobPlanner.java"


class TrackESplitTests(unittest.TestCase):
    def test_line_reduction_and_delegation(self) -> None:
        ga_lines = GAME_ACTIVITY.read_text(encoding="utf-8").splitlines()
        ps_lines = PACK_SERVICE.read_text(encoding="utf-8").splitlines()
        self.assertLess(len(ga_lines), 2173)
        self.assertLess(len(ps_lines), 2343)

        lp_src = LAUNCH_POLICY.read_text(encoding="utf-8")
        jp_src = JOB_PLANNER.read_text(encoding="utf-8")
        self.assertNotIn("import android.", lp_src)
        self.assertNotIn("import android.", jp_src)
        self.assertIn("GameLaunchPolicy.", GAME_ACTIVITY.read_text(encoding="utf-8"))
        self.assertIn("PackJobPlanner.", PACK_SERVICE.read_text(encoding="utf-8"))

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_pure_java_helpers_compile_and_run_on_jvm(self) -> None:
        driver_src = """
package dev.peanuts.app;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;

public final class TrackESplitJvmTest {
    public static void main(String[] args) throws Exception {
        String[] fg = {"DM_LSFG=0", "DM_FG_BACKEND= ZeroFG ", "DM_LSFG=1"};
        if (!GameLaunchPolicy.frameGenNote(fg, false, "LSFG", "test").equals("frame generation: on, ZeroFG; test"))
            throw new AssertionError("launch overrides");
        String noteAdreno = GameLaunchPolicy.android12Note(true);
        String noteMali = GameLaunchPolicy.android12Note(false);
        if (!noteAdreno.contains("Snapdragon GPU driver") || !noteMali.contains("Snapdragon (Adreno) GPUs only")) {
            throw new AssertionError("android12Note mismatch");
        }

        StringBuilder sb = new StringBuilder();
        GameLaunchPolicy.appendCheckEntry(sb, "!", "Driver", "Test detail");
        if (!sb.toString().equals("! Driver: Test detail\\n\\n")) {
            throw new AssertionError("appendCheckEntry mismatch: " + sb);
        }

        String k1 = GameLaunchPolicy.readinessWarnKey("Mali-G720", List.of("A", "B"));
        String k2 = GameLaunchPolicy.readinessWarnKey("Mali-G720", List.of("A", "B"));
        if (!k1.equals(k2) || k1.isEmpty()) throw new AssertionError("warnKey unstable");

        List<String> lines = GameLaunchPolicy.envLines("# comment\\n\\nDM_FOO=1\\r\\nDM_BAR=two\\n");
        if (lines.size() != 2 || !lines.get(0).equals("DM_FOO=1") || !lines.get(1).equals("DM_BAR=two")) {
            throw new AssertionError("envLines mismatch: " + lines);
        }
        GameLaunchPolicy.EnvOverrides ov = GameLaunchPolicy.parseEnvOverrides(
                List.of("DM_VK_PICTURE_SIZE=1080", "DM_VK_PICTURE_ASPECT=20:9", "DM_CTL=on", "DM_OVERLAY=1"),
                720, 16f / 9f);
        if (!ov.hasPicSize || ov.picSizeRaw != 1080 || !"on".equals(ov.ctl)
                || !Boolean.TRUE.equals(ov.overlayEnv) || Math.abs(ov.picAspect - (20f / 9f)) > 0.01f) {
            throw new AssertionError("parseEnvOverrides mismatch");
        }

        if (!PackJobPlanner.capWorkerEnvValue("DM_CUSTOM_CPU", "0x2", 4, 2, n -> Integer.toString(n)).equals("0x2")) {
            throw new AssertionError("capWorkerEnvValue passthrough mismatch");
        }
        if (!PackJobPlanner.capWorkerEnvValue("PN_REWRITE_J", "16", 4, 2, n -> "capped=" + n).equals("capped=4")) {
            throw new AssertionError("capWorkerEnvValue clamp mismatch");
        }
        if (!PackJobPlanner.capWorkerEnvValue("DMSH_VK_XLATE_J", "16", 4, 2, n -> Integer.toString(n)).equals("2")) {
            throw new AssertionError("capWorkerEnvValue xlate mismatch");
        }
        if (PackJobPlanner.computeGeneralWorkers(16, 6) != 12) {
            throw new AssertionError("computeGeneralWorkers mismatch");
        }
        if (!PackJobPlanner.formatElapsedMinSec(125_000L).equals("2 min 5 s")) {
            throw new AssertionError("formatElapsedMinSec mismatch");
        }

        File tmp = Files.createTempDirectory("track-e-planner-").toFile();
        PackJobPlanner.writeAtomicKeyFile(tmp, "main", "key123\\n");
        File kf = new File(tmp, "main.android.key");
        if (!kf.isFile() || !Files.readString(kf.toPath(), StandardCharsets.UTF_8).equals("key123\\n")) {
            throw new AssertionError("writeAtomicKeyFile mismatch");
        }

        PackJobPlanner.LogEvent ev = PackJobPlanner.parseLogLine("progress 3/10 rewriting", "rewrite");
        if (ev == null || ev.kind != PackJobPlanner.LogEvent.Kind.PROGRESS || ev.first != 3 || ev.second != 10 || !"rewriting".equals(ev.text)) {
            throw new AssertionError("parseLogLine mismatch");
        }

        // Parts without data are the game file's fault, before the decoder's words; a rewrite that failed still comes first
        String hole = "/a.utoc#p1: the game file is damaged: a compressed block of 40 bytes has no data", dec = "/b: the game's own decoder failed";
        PackJobPlanner.SplitUnreadSummary sum = unread(List.of(dec, hole, hole));
        if (sum.emptyParts != 2 || !"/a.utoc#p1".equals(sum.firstEmpty) || !sum.returnMessage.startsWith("the game file is damaged: 2 of the parts")) {
            throw new AssertionError("empty parts: " + sum.emptyParts + " " + sum.firstEmpty + " " + sum.returnMessage);
        }
        sum = unread(List.of(dec));
        if (sum.emptyParts != 0 || !sum.noRetry || sum.cardMessage == null) throw new AssertionError("a refused format is no damaged file");
        sum = unread(List.of(hole, "/c: the rewrite beside the split failed"));
        if (sum.emptyParts != 0 || sum.noRetry) throw new AssertionError("the failed rewrite comes first");
        System.out.println("ok track_e_split");
    }

    private static PackJobPlanner.SplitUnreadSummary unread(List<String> skipped) {
        return PackJobPlanner.analyzeSplitUnread(skipped, "Game", "RETRY", ": the game file is damaged: ", new File("split.log"), new File("rewrite.log"), "");
    }
}
"""
        with tempfile.TemporaryDirectory(prefix="track-e-jvm-") as td:
            td_path = Path(td)
            classes = td_path / "classes"
            classes.mkdir()
            driver = td_path / "TrackESplitJvmTest.java"
            driver.write_text(driver_src, encoding="utf-8", newline="\n")

            comp = subprocess.run(
                ["javac", "-Xlint:all", "-Werror", "-d", str(classes), str(LAUNCH_POLICY), str(JOB_PLANNER), str(driver)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(comp.returncode, 0, comp.stdout + comp.stderr)

            run = subprocess.run(
                ["java", "-cp", str(classes), "dev.peanuts.app.TrackESplitJvmTest"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn("ok track_e_split", run.stdout)


if __name__ == "__main__":
    unittest.main()
