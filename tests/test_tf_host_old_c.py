# SPDX-License-Identifier: GPL-3.0-only
"""Transform feedback's recording and capture variants (rt-vk-backend diag/host/tf.rs), against the C they were (crates/rt-vk-backend/tests/old_c)."""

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
RUNS = range(-2, 25)   # too many shaders, no extension, then draws, states and shaders in random order, with what fails or is on by the number


class TestTfHostOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        if sys.platform != "linux":
            raise unittest.SkipTest("the link leaves out what the rest of the crate calls of the replay, and takes the program's own shaders")
        includes = ("engine/include", "third_party/vulkan-headers/include")
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_tf_host"
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", *(a for i in includes for a in ("-I", ROOT / i)), OLD_C / "compare_tf_host.c",
                c_host_lib("rt-vk-backend"), "-Wl,--gc-sections,--unresolved-symbols=ignore-all,--allow-multiple-definition", "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            made = []
            for run in RUNS:
                out = subprocess.run([exe, str(run)], stdout=subprocess.PIPE, check=True).stdout
                made.append(f"{run} {out.count(10)} {hashlib.sha256(out).hexdigest()[:16]}")
        self.assertEqual(made, (OLD_C / "tf_host_sums.txt").read_text(encoding="utf-8").splitlines())


if __name__ == "__main__":
    unittest.main()
