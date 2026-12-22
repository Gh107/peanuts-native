# Peanuts Native Core — Maintainer Copyright Guardrail Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit tests for scripts/check_copyright_headers.py."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import check_copyright_headers as guard  # noqa: E402


def _make_diff(path: str, added_line: str) -> str:
    return (
        f"diff --git a/{path} b/{path}\n"
        f"new file mode 100644\n"
        f"--- /dev/null\n"
        f"+++ b/{path}\n"
        f"@@ -0,0 +1,1 @@\n"
        f"+{added_line}\n"
    )


class CopyrightHeaderGuardTests(unittest.TestCase):
    def test_repo_tree_passes_cleanly(self) -> None:
        violations = guard.scan_tree(ROOT)
        self.assertEqual(violations, [], msg="\n".join(violations))

    def test_non_maintainer_cannot_add_own_copyright(self) -> None:
        diff = _make_diff(
            "app/src/main/java/dev/peanuts/Example.java",
            "// Copyright (C) 2026 SennNova",
        )
        violations = guard.scan_diff_text(diff, pr_author="SennNova")
        self.assertEqual(len(violations), 1)
        self.assertIn("not permitted", violations[0])

    def test_non_maintainer_cannot_add_even_maintainer_copyright(self) -> None:
        diff = _make_diff(
            "app/src/main/java/dev/peanuts/Example.java",
            "// Copyright (C) 2026 davdxpx",
        )
        violations = guard.scan_diff_text(diff, pr_author="RandomContributor")
        self.assertEqual(len(violations), 1)
        self.assertIn("not permitted", violations[0])

    def test_non_maintainer_may_add_only_the_exact_header_and_only_in_crates(self) -> None:
        header = "// Copyright (C) 2026 davdxpx"
        for path, line, count in (
            ("crates/rt-memory/src/example.rs", header, 0),
            ("crates/rt-memory/tests/example.rs", header, 0),
            ("crates/rt-memory/src/example.rs", header + " and RandomContributor", 1),
            ("crates/rt-memory/src/example.rs", "// Copyright (C) 2026 RandomContributor", 1),
            ("crates/rt-memory/src/example.rs", "// Copyright (C) 2026 igawa6", 1),
            ("crates/rt-memory/build.py", "# Copyright (C) 2026 davdxpx", 1),
            ("engine/gfx/example.rs", header, 1),
        ):
            diff = _make_diff(path, line)
            violations = guard.scan_diff_text(diff, pr_author="RandomContributor")
            self.assertEqual(len(violations), count, msg=f"{path}: {line}: {violations}")

    def test_non_maintainer_normal_code_without_copyright_passes(self) -> None:
        diff = _make_diff(
            "app/src/main/java/dev/peanuts/Example.java",
            "// Helper for display brightness",
        )
        violations = guard.scan_diff_text(diff, pr_author="RandomContributor")
        self.assertEqual(violations, [])

    def test_maintainers_allowed_for_davdxpx_and_igawa6(self) -> None:
        for author in ("davdxpx", "igawa6"):
            for holder in ("davdxpx", "igawa6"):
                diff = _make_diff(
                    "crates/rt-config/src/example.rs",
                    f"// Copyright (C) 2026 {holder}",
                )
                violations = guard.scan_diff_text(diff, pr_author=author)
                self.assertEqual(violations, [], msg=f"{author} adding {holder}: {violations}")

    def test_maintainer_cannot_insert_unknown_holder_or_three_way_header(self) -> None:
        diff_unknown = _make_diff(
            "crates/rt-config/src/example.rs",
            "// Copyright (C) 2026 RandomUser",
        )
        self.assertEqual(len(guard.scan_diff_text(diff_unknown, pr_author="davdxpx")), 1)

        diff_three_way = _make_diff(
            "crates/rt-config/src/example.rs",
            "// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors",
        )
        self.assertEqual(len(guard.scan_diff_text(diff_three_way, pr_author="davdxpx")), 1)

        diff_piggyback = _make_diff(
            "crates/rt-config/src/example.rs",
            "// Copyright (C) 2026 davdxpx and SomeoneElse",
        )
        self.assertEqual(len(guard.scan_diff_text(diff_piggyback, pr_author="davdxpx")), 1)

        diff_spdx = _make_diff(
            "crates/rt-config/src/example.rs",
            "// SPDX-FileCopyrightText: 2026 SennNova",
        )
        self.assertEqual(len(guard.scan_diff_text(diff_spdx, pr_author="SennNova")), 1)

        diff_symbol = _make_diff(
            "crates/rt-config/src/example.rs",
            "// © 2026 SennNova",
        )
        self.assertEqual(len(guard.scan_diff_text(diff_symbol, pr_author="SennNova")), 1)

    def test_third_party_notice_files_are_skipped(self) -> None:
        diff = _make_diff(
            "third_party/example/lib.c",
            "/* Copyright (C) 2024 Upstream Author */",
        )
        self.assertEqual(guard.scan_diff_text(diff, pr_author="RandomContributor"), [])


if __name__ == "__main__":
    unittest.main()
