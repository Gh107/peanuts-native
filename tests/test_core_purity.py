# Tests for Core Architecture Purity & PR Boundary Guard
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit tests for scripts/check_core_purity.py."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import check_core_purity as guard  # noqa: E402


def _git(cwd: Path, *args: str) -> str:
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    res = subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        check=True,
    )
    return res.stdout.decode("utf-8", errors="replace").strip()


def _init_temp_repo(files: dict[str, bytes]) -> Path:
    td = Path(tempfile.mkdtemp(prefix="pn-purity-"))
    _git(td, "init", "-b", "main")
    _git(td, "config", "core.autocrlf", "false")
    _git(td, "config", "user.name", "Test")
    _git(td, "config", "user.email", "test@example.com")
    for rel, content in files.items():
        dest = td / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(content)
    _git(td, "add", "-A")
    _git(td, "commit", "-m", "base")
    return td


class CorePurityTests(unittest.TestCase):
    def test_profile_moves_are_bound_to_the_retired_source_and_exact_call(self):
        diff = """diff --git a/engine/host/main.c b/engine/host/main.c
--- a/engine/host/main.c
+++ b/engine/host/main.c
@@ -0,0 +1 @@
+pn_hz_host_os_init(DM_GAME_ENV);
diff --git a/engine/host/hle_os.c b/engine/host/hle_os.c
--- a/engine/host/hle_os.c
+++ /dev/null
@@ -1,2 +0,0 @@
-int a = DM_GAME_ENV;
-log("DM_GAME_ENV");
"""
        scan = guard.scan_added_core_lines
        call = "pn_hz_host_os_init(DM_GAME_ENV);"
        self.assertEqual(scan(diff), [])
        self.assertTrue(scan(diff.replace("hle_os.c", "other.c")))
        self.assertTrue(scan(diff.replace("main.c", "other.c")))
        for replacement in ("if (pn_enabled(DM_GAME_ENV)) run();",
                            'if (getenv("DM_GAME_ENV")) run();',
                            "pn_hz_host_os_init(DM_GAME_NEW);", call + "\n+" + call):
            self.assertTrue(scan(diff.replace(call, replacement)), replacement)

    def test_each_profile_move_is_limited_to_its_destination(self):
        for source, entries in guard.PROFILE_MOVES.items():
            for path, code in entries:
                with self.subTest(source=source, code=code):
                    diff = (f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n"
                            f"@@ -0,0 +1 @@\n+{code}\ndiff --git a/{source} b/test.h\n"
                            f"rename from {source}\nrename to crates/demo/tests/old_c/test.h\n")
                    self.assertEqual(guard.scan_added_core_lines(diff), [])
                    self.assertEqual(guard.scan_added_core_lines(diff.replace("crates/demo/tests/old_c/test.h", f"archive/c-reference/{source}")), [])
                    self.assertTrue(guard.scan_added_core_lines(diff.replace("tests/old_c", "src")))
                    self.assertEqual(guard.scan_added_core_lines(diff.replace("crates/demo/tests/old_c", "archive/c-reference")), [])

    def test_game_notes_are_docs_but_the_profile_is_not(self):
        self.assertEqual(guard.classify_layer("games/README.md"), "docs")
        self.assertEqual(guard.classify_layer("games/demo/README.md"), "docs")
        self.assertEqual(guard.classify_layer("games/demo/game.tsv"), "games")


    def setUp(self) -> None:
        self.repos: list[Path] = []

    def tearDown(self) -> None:
        for r in self.repos:
            shutil.rmtree(r, ignore_errors=True)

    def _make_repo(self, files: dict[str, bytes]) -> Path:
        r = _init_temp_repo(files)
        self.repos.append(r)
        return r

    def test_layer_boundary_blocks_mixed_games_and_core_for_external(self) -> None:
        repo = self._make_repo({
            "crates/rt-gpu-hal/src/hal.rs": b"pub fn hal_ok() -> bool { true }\n",
            "games/0100123456789000/game.tsv": b"name\tDemo\n",
        })
        base = _git(repo, "rev-parse", "HEAD")
        (repo / "crates/rt-gpu-hal/src/hal.rs").write_bytes(b"pub fn hal_ok() -> bool { false }\n")
        (repo / "games/0100123456789000/game.tsv").write_bytes(b"name\tDemo\npackage\t1.0.0\n")
        _git(repo, "add", "-A")
        _git(repo, "commit", "-m", "mixed")

        rep = guard.check_pr_diff(repo, base, "HEAD", pr_author="contributor")
        self.assertTrue(any("Layer boundary violation" in e for e in rep.errors), rep.errors)

        rep_label = guard.check_pr_diff(
            repo, base, "HEAD", pr_author="contributor", labels_csv="core-and-profile"
        )
        self.assertEqual(rep_label.errors, [])

        rep_maint = guard.check_pr_diff(repo, base, "HEAD", pr_author="davdxpx")
        self.assertEqual(rep_maint.errors, [])

    def test_layer_boundary_allows_single_layer(self) -> None:
        repo = self._make_repo({
            "crates/rt-gpu-hal/src/hal.rs": b"pub fn a() -> i32 { 1 }\n",
            "games/0100123456789000/game.tsv": b"name\tDemo\n",
        })
        base = _git(repo, "rev-parse", "HEAD")
        (repo / "crates/rt-gpu-hal/src/hal.rs").write_bytes(b"pub fn a() -> i32 { 2 }\n")
        _git(repo, "add", "-A")
        _git(repo, "commit", "-m", "core-only")

        rep = guard.check_pr_diff(repo, base, "HEAD", pr_author="contributor")
        self.assertEqual(rep.errors, [])

    def test_per_game_branch_heuristic_catches_rust_and_c_and_ignores_comments_or_tests(self) -> None:
        repo = self._make_repo({
            "crates/rt-gpu-hal/src/hal.rs": b"pub fn check() -> bool { false }\n",
            "engine/gfx/vk_android/vka_hal.c": b"int check_c(const char *title_id) { return 0; }\n",
            "crates/rt-gpu-hal/tests/hal_tests.rs": b"fn t() {}\n",
        })
        base = _git(repo, "rev-parse", "HEAD")
        (repo / "crates/rt-gpu-hal/src/hal.rs").write_bytes(
            b"// comment mentioning 0100ABCD12345678 is allowed\n"
            b"/* block 0100ABCD12345678 */\n"
            b'pub fn check(title_id: &str) -> bool { title_id == "0100ABCD12345678" }\n'
        )
        (repo / "engine/gfx/vk_android/vka_hal.c").write_bytes(
            b"int check_c(const char *title_id) {\n"
            b"    if (DM_GAME_FOO) return 1;\n"
            b'    return strcmp(title_id, "0100999988887777") == 0;\n'
            b"}\n"
        )
        (repo / "crates/rt-gpu-hal/tests/hal_tests.rs").write_bytes(
            b'const TEST_TID: &str = "0100ABCD12345678";\n'
        )
        _git(repo, "add", "-A")
        _git(repo, "commit", "-m", "bad-core")

        rep = guard.check_pr_diff(repo, base, "HEAD", pr_author="contributor")
        rust_hits = [e for e in rep.errors if e.startswith("crates/rt-gpu-hal/src/hal.rs:3:")]
        c_hits = [e for e in rep.errors if e.startswith("engine/gfx/vk_android/vka_hal.c:")]
        test_hits = [e for e in rep.errors if "hal_tests.rs" in e]
        comment_hits = [
            e for e in rep.errors
            if e.startswith("crates/rt-gpu-hal/src/hal.rs:1:")
            or e.startswith("crates/rt-gpu-hal/src/hal.rs:2:")
        ]
        self.assertEqual(len(rust_hits), 1, rep.errors)
        self.assertGreaterEqual(len(c_hits), 2, rep.errors)
        self.assertEqual(test_hits, [])
        self.assertEqual(comment_hits, [])

    def test_anti_ratchet_guard(self) -> None:
        base_json = json.dumps({"version": 1, "files": ["engine/a.c", "engine/b.c"]}, indent=2) + "\n"
        repo = self._make_repo({
            "release/game-ids-allowlist.tsv": b"# header\nengine/a.c\t0100111122223333\ttitle\n",
            "scripts/c_subsystem_baseline.json": base_json.encode("utf-8"),
        })
        base = _git(repo, "rev-parse", "HEAD")

        # Growing allowlist and JSON baseline -> fails
        (repo / "release/game-ids-allowlist.tsv").write_bytes(
            b"# header\nengine/a.c\t0100111122223333\ttitle\nengine/b.c\t0100444455556666\ttitle\n"
        )
        grown_json = json.dumps({"version": 1, "files": ["engine/a.c", "engine/b.c", "engine/c.c"]}, indent=2) + "\n"
        (repo / "scripts/c_subsystem_baseline.json").write_bytes(grown_json.encode("utf-8"))
        _git(repo, "add", "-A")
        _git(repo, "commit", "-m", "grow")

        rep = guard.check_pr_diff(repo, base, "HEAD", pr_author="davdxpx")
        self.assertEqual(len([e for e in rep.errors if "Anti-ratchet" in e]), 2, rep.errors)

        rep_ok = guard.check_pr_diff(
            repo, base, "HEAD", pr_author="davdxpx", labels_csv="baseline-update"
        )
        self.assertEqual(rep_ok.errors, [])

        # Shrinking baselines -> passes
        (repo / "release/game-ids-allowlist.tsv").write_bytes(b"# header\n")
        shrunk_json = json.dumps({"version": 1, "files": ["engine/a.c"]}, indent=2) + "\n"
        (repo / "scripts/c_subsystem_baseline.json").write_bytes(shrunk_json.encode("utf-8"))
        _git(repo, "add", "-A")
        _git(repo, "commit", "-m", "shrink")
        rep_shrink = guard.check_pr_diff(repo, base, "HEAD", pr_author="contributor")
        self.assertEqual(rep_shrink.errors, [])

    def test_diff_lf_hygiene_and_summary(self) -> None:
        repo = self._make_repo({
            "crates/rt-gpu-hal/src/lib.rs": b"pub fn x() {}\n",
            "scripts/win.bat": b"@echo off\r\n",
        })
        base = _git(repo, "rev-parse", "HEAD")
        (repo / "crates/rt-gpu-hal/src/lib.rs").write_bytes(b"pub fn x() {}\r\n")
        (repo / "scripts/win.bat").write_bytes(b"@echo ok\r\n")
        _git(repo, "add", "-A")
        _git(repo, "commit", "-m", "crlf")

        rep = guard.check_pr_diff(repo, base, "HEAD", pr_author="contributor")
        self.assertTrue(any("CRLF line ending" in e and "lib.rs" in e for e in rep.errors), rep.errors)
        self.assertFalse(any("win.bat" in e for e in rep.errors), rep.errors)

        md = guard.format_summary_markdown(rep)
        self.assertIn("### Core Purity & PR Scope Summary", md)
        self.assertIn("| `core` | 1 |", md)


if __name__ == "__main__":
    unittest.main()
