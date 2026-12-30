# SPDX-License-Identifier: GPL-3.0-only
"""Task and mesh modules through compute, by rt-pso, against the C they were ported from (crates/rt-pso/tests/old_c)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, host_hal_lib
else:
    from native_tools import ROOT, host_hal_lib

OLD_C = ROOT / "crates/rt-pso/tests/old_c"
INCLUDES = (OLD_C, ROOT / "engine/include", ROOT / "engine/gfx/vk_android", ROOT / "engine/host/tests/memu")


class TestMemuOldC(unittest.TestCase):
    def test_same_modules_and_refusals_as_the_old_c(self) -> None:
        # the old C numbers its ids inside nested calls: left to right by clang, as the NDK's does, in another order by gcc
        clang = shutil.which("clang")
        if not clang:
            raise unittest.SkipTest("the old C gives Android's words only when clang compiles it")
        lib = host_hal_lib()
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_memu"
            # The Rust replay now exports these names too. Keep the reference calls bound to the old C.
            old = [f"-Dvka_memu_{name}=old_memu_{name}" for name in ("layout_of", "cs", "cs_ex")]
            subprocess.run([clang, "-O2", *old, *(f"-I{i}" for i in INCLUDES), OLD_C / "compare_memu.c", OLD_C / "old_memu_spv.c",
                            lib, "-lpthread", "-ldl", "-lm", "-o", exe], cwd=ROOT, check=True)
            for seed in ("0", "1", "2", "3"):
                subprocess.run([exe, "1500", seed], check=True)


if __name__ == "__main__":
    unittest.main()
