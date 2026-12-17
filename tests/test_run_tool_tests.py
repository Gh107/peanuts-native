"""scripts/run_tool_tests.py: a failure needs its row in tests/known_failures.tsv, and the list only shrinks."""
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import run_tool_tests as rt  # noqa: E402


class KnownFailures(unittest.TestCase):
    def test_rows_need_owner_kind_and_why(self):
        known, problems = rt.read_known("# header\ntests/test_a.py\tapp\treal\twhy\ntests/test_b.py\tapp\tflaky\twhy\ntests/test_c.py\tapp\treal\n")
        self.assertEqual(set(known), {"tests/test_a.py", "tests/test_b.py"})
        self.assertEqual(len(problems), 2)   # an unknown kind, a missing cell

    def test_verdict(self):
        known = {"tests/test_a.py": ("app", "real", "x"), "tests/test_gone.py": ("app", "real", "x"), "tests/test_ok.py": ("app", "real", "x")}
        results = {"tests/test_a.py": 1, "tests/test_new.py": 1, "tests/test_ok.py": 0, "tests/test_fine.py": 0}
        bad = rt.verdict(results, known, list(results))
        self.assertEqual(len(bad), 3)
        self.assertTrue(any("test_new.py fails" in b for b in bad))
        self.assertTrue(any("test_ok.py passes now" in b for b in bad))
        self.assertTrue(any("test_gone.py" in b for b in bad))

    def test_the_list_of_the_tree_is_well_formed(self):
        known, problems = rt.read_known((REPO / "tests" / "known_failures.tsv").read_text(encoding="utf-8"))
        self.assertEqual(problems, [])
        present = set(rt.tool_modules())
        self.assertEqual(sorted(set(known) - present), [], "rows for modules that are no tool tests")


if __name__ == "__main__":
    unittest.main()
