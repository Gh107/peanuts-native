# Peanuts Native Core v2 — Internal Reflection Guardrail Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
"""Unit tests for the Core v2 no-internal-reflection CI guardrail."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "check_no_internal_reflection.py"


class NoInternalReflectionTests(unittest.TestCase):
    def _run(self, repo_root: Path) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(repo_root)],
            capture_output=True,
            text=True,
        )

    def test_current_repo_passes(self):
        res = self._run(ROOT)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("0 internal Class.forName calls", res.stdout)

    def test_allows_external_reflection_and_comments_or_strings(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            main_dir = repo / "app/src/main/java/dev/peanuts/app"
            ond_dir = repo / "app/src/ondevice/java/dev/peanuts/app"
            main_dir.mkdir(parents=True)
            ond_dir.mkdir(parents=True)

            (main_dir / "Allowed.java").write_text(
                """package dev.peanuts.app;
/**
 * Class.forName("dev.peanuts.app.InJavadoc")
 */
public final class Allowed {
    // Class.forName("dev.peanuts.app.InLineComment")
    /* Class.forName("dev.nxnative.InBlockComment") */
    static final String DOC = "Class.forName(\\"dev.peanuts.app.InString\\")";
    static int sdk() throws Exception {
        Class.forName("dalvik.system.CloseGuard");
        return Class.forName("android.os.Build$VERSION").getField("SDK_INT").getInt(null);
    }
}
""",
                encoding="utf-8",
            )
            (ond_dir / "Clean.java").write_text(
                "package dev.peanuts.app;\npublic final class Clean {}\n",
                encoding="utf-8",
            )

            res = self._run(repo)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("2 Java file(s) scanned", res.stdout)

    def test_detects_direct_multiline_concat_and_indirect_internal_reflection(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            main_dir = repo / "app/src/main/java/dev/peanuts/ui"
            ond_dir = repo / "app/src/ondevice/java/dev/peanuts/app"
            main_dir.mkdir(parents=True)
            ond_dir.mkdir(parents=True)

            (main_dir / "BadDirect.java").write_text(
                """package dev.peanuts.ui;
class BadDirect {
    Class<?> f() throws Exception {
        return Class
            .forName(
                "dev.peanuts.app.Pack"
            );
    }
}
""",
                encoding="utf-8",
            )
            (main_dir / "BadConcat.java").write_text(
                """package dev.peanuts.ui;
class BadConcat {
    Class<?> f() throws Exception {
        return Class.forName("dev." + "nxnative.Host");
    }
}
""",
                encoding="utf-8",
            )
            (ond_dir / "BadIndirect.java").write_text(
                """package dev.peanuts.app;
class BadIndirect {
    private static final String PKG = "dev.peanuts.app.";
    Class<?> k(String name) throws Exception {
        return Class.forName(PKG + name);
    }
}
""",
                encoding="utf-8",
            )

            res = self._run(repo)
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("BadDirect.java", res.stderr)
            self.assertIn("BadConcat.java", res.stderr)
            self.assertIn("BadIndirect.java", res.stderr)


if __name__ == "__main__":
    unittest.main()
