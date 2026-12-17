"""Each check of scripts/rust_core_gate.py has one home in CI: the Rust workflow runs `--ci rust`, the Guards workflow `--ci guards`,
the tool-test workflow every other tests/test_*.py (scripts/run_tool_tests.py). Nothing runs twice, nothing is left out."""
import re
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
WF = REPO / ".github" / "workflows"
sys.path.insert(0, str(REPO / "scripts"))
import rust_core_gate as gate  # noqa: E402


class CiLayout(unittest.TestCase):
    def test_each_group_is_run_by_one_workflow(self):
        for group, wf in (("rust", "rust-core.yml"), ("guards", "policy.yml")):
            runs = [p.name for p in WF.glob("*.yml") if re.search(rf"^(?!\s*#).*rust_core_gate\.py --ci {group}\b", p.read_text(encoding="utf-8"), re.M)]
            self.assertEqual(runs, [wf], f"--ci {group}")

    def test_the_tool_tests_run(self):
        self.assertRegex((WF / "peanuts.yml").read_text(encoding="utf-8"), r"(?m)^\s*run: python scripts/run_tool_tests\.py")

    def test_no_test_module_in_two_lists(self):
        g, u = set(gate.GUARD_TEST_MODULES), set(gate.UNITTEST_MODULES)
        self.assertEqual(g & u, set())
        self.assertEqual(len(g), len(gate.GUARD_TEST_MODULES))
        self.assertEqual(len(u), len(gate.UNITTEST_MODULES))
        for m in g | u:
            self.assertTrue((REPO / m).is_file(), m)

    def test_workflows_call_no_guard_script_themselves(self):
        # a guard runs in the gate's step list, so the gate and CI cannot drift apart
        for p in WF.glob("*.yml"):
            for script in re.findall(r"scripts/(check_[a-z_]+\.py)", p.read_text(encoding="utf-8")):
                self.assertEqual(script, "check_core_release.py", f"{p.name} runs {script} outside the gate")

    def test_every_guard_script_has_a_step(self):
        steps = gate.steps("py", [], gate.argparse.Namespace(base=None, check_publish=None, pr_author=None, labels=None))
        run = {cmd[1] for _, _, cmd in steps if len(cmd) > 1 and cmd[1].startswith("scripts/check_")}   # the step's own script
        for p in (REPO / "scripts").glob("check_*.py"):
            if p.name == "check_core_release.py":   # the release workflow's check of a tag, not a guard
                continue
            self.assertIn(f"scripts/{p.name}", run, f"{p.name} is no step of rust_core_gate.py")


if __name__ == "__main__":
    unittest.main()
