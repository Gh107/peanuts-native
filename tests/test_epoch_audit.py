# SPDX-License-Identifier: GPL-3.0-only
"""Tests for scripts/epoch_audit.py."""

from __future__ import annotations

import contextlib
import datetime
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import epoch_audit  # noqa: E402


class EpochAuditTests(unittest.TestCase):
    def test_live_repo_status(self) -> None:
        report = epoch_audit.collect_status(REPO, datetime.date(2026, 12, 16))
        self.assertEqual(report["rt_config"]["floor"], 0)
        self.assertEqual(report["rt_config"]["current"], 4)
        self.assertEqual(len(report["rt_config"]["gates"]), 16)
        self.assertEqual(report["profiles"]["total"], 282)
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = epoch_audit.main(["status", "--today", "2026-12-16"])
        self.assertEqual(rc, 0)
        self.assertIn("rt-config window: [0 .. 4]", buf.getvalue())

    def test_synthetic_retire_and_promote(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "peanuts-docs" / "reference").mkdir(parents=True)
            (root / "games" / "0100AAAA00000000").mkdir(parents=True)
            (root / "games" / "0100BBBB00000000").mkdir(parents=True)
            (root / "games" / "README.md").write_text(
                "| Game | Title ID | Build | SDK | Engine | Graphics |\n"
                "|---|---|---|---|---|---|\n"
                "| A | `0100AAAA00000000` | 1.0 | 18 | Unreal Engine 4 | NVN |\n"
                "| B | `0100BBBB00000000` | 1.0 | 18 | Unity | NVN |\n",
                encoding="utf-8",
            )
            (root / "peanuts-docs" / "reference" / "env_switches.tsv").write_text(
                "name\tclass\tmeaning\tepoch\told_default\tretire_by\n"
                "DM_VK_A\tswitch\tA\t1\t0\t2026-12-01\n"
                "DM_VK_B\tswitch\tB\t3\t0\t2026-12-25\n",
                encoding="utf-8",
            )
            (root / "games" / "0100AAAA00000000" / "game.tsv").write_text(
                "name\tGame A\n", encoding="utf-8"
            )
            (root / "games" / "0100BBBB00000000" / "game.tsv").write_text(
                "name\tGame B\nbaseline\t3\n", encoding="utf-8"
            )

            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc_strict = epoch_audit.main(
                    ["status", "--root", str(root), "--today", "2026-12-16", "--strict-retire"]
                )
            self.assertEqual(rc_strict, 1)
            self.assertIn("OVERDUE", buf.getvalue())

            report = epoch_audit.collect_status(root, datetime.date(2026, 12, 16))
            self.assertEqual(report["overdue_count"], 1)
            self.assertEqual(report["upcoming_count"], 1)
            by_fam = {r["family"]: r for r in report["profiles"]["by_family"]}
            self.assertEqual(by_fam["UE4"]["below_tsv_current"], 1)
            self.assertEqual(by_fam["Unity"]["below_tsv_current"], 0)

            # Out-of-window epoch rejected (including rt-config > env_switches.tsv)
            (root / "crates" / "rt-config" / "src").mkdir(parents=True)
            (root / "crates" / "rt-config" / "src" / "epochs.rs").write_text(
                "pub const PN_EPOCH_FLOOR: u32 = 0;\npub const PN_EPOCH_CURRENT: u32 = 4;\n",
                encoding="utf-8",
            )
            rc_bad, _ = epoch_audit.promote_baselines(root, 9, ["0100AAAA00000000"])
            self.assertEqual(rc_bad, 1)
            rc_above_tsv, msgs_above = epoch_audit.promote_baselines(root, 4, ["0100AAAA00000000"])
            self.assertEqual(rc_above_tsv, 1)
            self.assertIn("env_switches.tsv", msgs_above[0])

            # No-downgrade guard
            rc_down, _ = epoch_audit.promote_baselines(root, 2, ["0100BBBB00000000"])
            self.assertEqual(rc_down, 1)

            # Dry-run leaves file unchanged; --apply writes baseline\t3
            rc_dry, _ = epoch_audit.promote_baselines(root, 3, ["0100AAAA00000000"], apply=False)
            self.assertEqual(rc_dry, 0)
            self.assertNotIn(
                "baseline\t3",
                (root / "games" / "0100AAAA00000000" / "game.tsv").read_text(encoding="utf-8"),
            )

            rc_apply, _ = epoch_audit.promote_baselines(root, 3, ["0100AAAA00000000"], apply=True)
            self.assertEqual(rc_apply, 0)
            self.assertIn(
                "baseline\t3",
                (root / "games" / "0100AAAA00000000" / "game.tsv").read_text(encoding="utf-8"),
            )
            # Ensure json serializable
            json.dumps(report)


if __name__ == "__main__":
    unittest.main()
