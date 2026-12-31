# SPDX-License-Identifier: GPL-3.0-only
"""The Vulkan recording of the FSR 1 and GSR2 stand-ins (rt-vk-backend diag/host/dlss.rs) against the C it was (crates/rt-vk-backend/tests/old_c)."""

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
RUNS = range(-1, 27)   # no push descriptors, no failure, then each call that creates something fails in turn: the pipelines, then two work images


class TestDlssOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        if sys.platform != "linux":
            raise unittest.SkipTest("the link leaves out what the rest of the crate calls of the replay")
        includes = ("engine/include", "third_party/vulkan-headers/include")
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_dlss"
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", *(a for i in includes for a in ("-I", ROOT / i)), OLD_C / "compare_dlss.c",
                c_host_lib("rt-vk-backend"), "-Wl,--gc-sections,--unresolved-symbols=ignore-all", "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            made = []
            for run in RUNS:
                out = subprocess.run([exe, str(run)], stdout=subprocess.PIPE, check=True).stdout
                made.append(f"{run} {out.count(10)} {hashlib.sha256(out).hexdigest()[:16]}")
        self.assertEqual(made, (OLD_C / "dlss_sums.txt").read_text(encoding="utf-8").splitlines())


if __name__ == "__main__":
    unittest.main()
