# SPDX-License-Identifier: GPL-3.0-only
"""A NUP file's index and cache (rt-horizon nup_image) against the C of engine/host/nup_image.h they were ported from (crates/rt-horizon/tests/old_c)."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

DARWIN = ["-D_XOPEN_SOURCE=700", "-D_DARWIN_C_SOURCE"] if sys.platform == "darwin" else []


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "requires a Unix C compiler")
class TestNupImageOldC(unittest.TestCase):
    def test_same_images_files_and_errors_as_the_old_c(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_nup_image"
            zstd = Path(tmp) / "zstddec.o"
            subprocess.run([HOST_CC, "-O2", "-w", "-c", str(ROOT / "third_party/zstd/zstddeclib.c"), "-o", str(zstd)], check=True)
            # engine/host/plat/plat.h stops a target that is not Android arm64; only declarations are used here
            subprocess.run([HOST_CC, "-O1", "-g", "-Wall", "-Wno-unused-function", "-DDM_NUP_ZSTD", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H", *DARWIN,
                            f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'engine/host/tests'}", str(ROOT / "crates/rt-horizon/tests/old_c/compare_nup_image.c"),
                            str(zstd), str(host_hal_lib()), "-lpthread", "-ldl", "-lm", "-o", str(exe)], check=True)
            run = subprocess.run([str(exe), tmp], capture_output=True, text=True, errors="replace", timeout=300)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr[-2000:])
            self.assertEqual(list(Path(tmp).glob("nup-*")), [], "temporary files were left")


if __name__ == "__main__":
    unittest.main()
