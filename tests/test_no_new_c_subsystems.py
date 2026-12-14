# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
"""Unit tests for the Core v2 no-new-C-subsystems CI guardrail."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "check_no_new_c_subsystems.py"
BASELINE = ROOT / "scripts" / "c_subsystem_baseline.json"


class NoNewCSubsystemsTests(unittest.TestCase):
    def test_current_repo_passes(self):
        res = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(ROOT), "--baseline", str(BASELINE)],
            capture_output=True,
            text=True,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("0 new", res.stdout)

    def test_adding_new_c_or_cpp_file_fails(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            (repo / "engine/gfx/vk_android").mkdir(parents=True)
            (repo / "app/host").mkdir(parents=True)
            (repo / "engine/include").mkdir(parents=True)
            (repo / "engine/gfx/vk_android/vka_dev.c").write_text("int ok = 1;\n", encoding="utf-8")

            baseline = repo / "baseline.json"
            baseline.write_text(
                json.dumps(
                    {
                        "version": 1,
                        "roots": ["engine", "app/host"],
                        "files": ["engine/gfx/vk_android/vka_dev.c"],
                    }
                )
                + "\n",
                encoding="utf-8",
            )

            # cbindgen headers under engine/include/ are allowed.
            (repo / "engine/include/pn_gpu_hal.h").write_text("#pragma once\n", encoding="utf-8")
            ok_res = subprocess.run(
                [sys.executable, str(SCRIPT), "--root", str(repo), "--baseline", str(baseline)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(ok_res.returncode, 0, ok_res.stdout + ok_res.stderr)

            # New .c file under engine/ fails.
            (repo / "engine/gfx/vk_android/new_subsystem.c").write_text("int bad = 1;\n", encoding="utf-8")
            fail_res = subprocess.run(
                [sys.executable, str(SCRIPT), "--root", str(repo), "--baseline", str(baseline)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(fail_res.returncode, 0)
            self.assertIn("engine/gfx/vk_android/new_subsystem.c", fail_res.stderr)
            self.assertIn("crates/", fail_res.stderr)

            # Deleting both the new and baseline .c file passes (migration shrink is encouraged).
            (repo / "engine/gfx/vk_android/new_subsystem.c").unlink()
            (repo / "engine/gfx/vk_android/vka_dev.c").unlink()
            shrink_res = subprocess.run(
                [sys.executable, str(SCRIPT), "--root", str(repo), "--baseline", str(baseline)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(shrink_res.returncode, 0, shrink_res.stdout + shrink_res.stderr)


if __name__ == "__main__":
    unittest.main()
