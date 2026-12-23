# SPDX-License-Identifier: GPL-3.0-only
"""The yield, spin wait and short timed wait functions of engine/host/hle_thread.c, linked with the Rust they call, against the C they were
(crates/rt-scheduler/tests/old_c)."""

import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


@unittest.skipIf(sys.platform == "win32", "the program forks")
class TestYieldWaitOldC(unittest.TestCase):
    def test_same_waits_as_the_old_c(self) -> None:
        source = (ROOT / "engine/host/hle_thread.c").read_text(encoding="utf-8")
        begin, end = (f"// tests/test_yield_wait_old_c.py: {mark}\n" for mark in ("begin", "end"))
        for mark in (begin, end):
            self.assertEqual(source.count(mark), 1, f"hle_thread.c must have the line {mark.strip()!r} once, around the functions this test runs")
        waits = source.partition(begin)[2].partition(end)[0]
        old_c = ROOT / "crates/rt-scheduler/tests/old_c"
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "new_yield_wait.h").write_text(waits, encoding="utf-8")
            # compare.c by its full path: run_native looks in tests/native
            run_native(str(old_c / "compare.c"), "-O2", f"-I{tmp}", f"-I{ROOT / 'engine/include'}", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
