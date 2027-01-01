# SPDX-License-Identifier: GPL-3.0-only
"""Mesh draws through compute, the part that is not a draw (rt-vk-backend diag/host/memu.rs), against the C it was (crates/rt-vk-backend/tests/old_c)."""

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
RUNS = range(-2, 93)   # small limits, no push descriptors, no failure, then each call that creates something fails in turn


class TestMemuHostOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        if sys.platform != "linux":
            raise unittest.SkipTest("the link leaves out what the rest of the crate calls of the replay, and takes the program's own shaders")
        includes = ("engine/include", "third_party/vulkan-headers/include")
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_memu_host"
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", *(a for i in includes for a in ("-I", ROOT / i)), OLD_C / "compare_memu_host.c",
                c_host_lib("rt-vk-backend"), "-Wl,--gc-sections,--unresolved-symbols=ignore-all,--allow-multiple-definition", "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            made = []
            for run in RUNS:
                out = subprocess.run([exe, str(run)], stdout=subprocess.PIPE, check=True).stdout
                made.append(f"{run} {out.count(10)} {hashlib.sha256(out).hexdigest()[:16]}")
        self.assertEqual(made, (OLD_C / "memu_host_sums.txt").read_text(encoding="utf-8").splitlines())


if __name__ == "__main__":
    unittest.main()
