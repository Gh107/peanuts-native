"""Peanuts Native supports Switch 1 games only (owner, 2026-11-26). Before the detach from Banana Native
(2026-12-02) upstream-update.sh refused a tracked path that scripts/dropped.py names; this test keeps
that guard: no tracked file may be a Switch 2 profile (dm/games/04...) or another path Peanuts does not carry."""
import os
import subprocess
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import dropped  # noqa: E402


class SwitchOneOnly(unittest.TestCase):
    def tracked(self):
        out = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True).stdout
        return [p for p in out.decode("utf-8", "surrogateescape").split("\0") if p]

    def test_no_dropped_path_is_tracked(self):
        bad = [p for p in self.tracked() if dropped.dropped(p)]
        self.assertEqual(bad, [], "Peanuts Native does not carry these (scripts/dropped.py): " + ", ".join(bad[:20]))

    def test_the_guard_sees_a_switch_2_profile(self):
        self.assertTrue(dropped.dropped("dm/games/0400000000000000/game.tsv"))
        self.assertFalse(dropped.dropped("dm/games/01007EF00011E000/game.tsv"))


if __name__ == "__main__":
    unittest.main()
