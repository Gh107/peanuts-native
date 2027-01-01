# SPDX-License-Identifier: GPL-3.0-only
"""The render graph's side of the replay (rt-vk-backend diag/host/rg_facts.rs), against the C it was (crates/rt-vk-backend/tests/old_c)."""

import hashlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, c_host_lib
else:
    from native_tools import HOST_CC, ROOT, c_host_lib

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
RUNS = range(25)   # one with many submissions, then submissions with records, programs, targets and passes in random order
STAND_INS = ("rg_replay_graph", "rg_shadow_submit", "rg_shadow_done", "rg_shadow_end", "rg_shadow_cond", "rg_shadow_summary",
             "rg_plan_quiet", "rg_plan_fold", "rg_pass_ops", "rg_cb_switch", "pso_facts_get")   # the program has its own of these


class TestRgFactsOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        if sys.platform != "linux":
            raise unittest.SkipTest("the link leaves out what the rest of the crate calls of the replay")
        includes = ("engine/include", "third_party/vulkan-headers/include")
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_rg_facts"
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", *(a for i in includes for a in ("-I", ROOT / i)), OLD_C / "compare_rg_facts.c",
                c_host_lib("rt-vk-backend"), *(f"-Wl,--wrap=pn_{name}" for name in STAND_INS),
                "-Wl,--gc-sections,--unresolved-symbols=ignore-all,--allow-multiple-definition", "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            made = []
            for run in RUNS:
                out = subprocess.run([exe, str(run)], stdout=subprocess.PIPE, check=True).stdout
                made.append(f"{run} {out.count(10)} {hashlib.sha256(out).hexdigest()[:16]}")
        self.assertEqual(made, (OLD_C / "rg_facts_sums.txt").read_text(encoding="utf-8").splitlines())


if __name__ == "__main__":
    unittest.main()
