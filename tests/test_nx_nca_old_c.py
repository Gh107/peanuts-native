# SPDX-License-Identifier: GPL-3.0-only
"""The importer's pure NCA/key/container/RomFS/CNMT helpers (crates/rt-host/src/nx_nca.rs) against the C they were
ported from (crates/rt-host/tests/old_c/compare_nx_nca.c)."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, run_native
else:
    from native_tools import HOST_CC, ROOT, run_native

OLD_C = ROOT / "crates/rt-host/tests/old_c"
IMPORT = ROOT / "engine/peanuts/import"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")


@unittest.skipUnless(sys.platform != "win32" and HOST_CC and shutil.which("rustc"), "needs a Unix C compiler and rustc")
class TestNxNcaOldC(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        # as engine/peanuts/import/CMakeLists.txt compiles it: a panic left in the object is an undefined symbol here
        cls.obj = Path(tmp.name) / "nx_importer_rs.o"
        subprocess.run(
            [
                "rustc",
                "--edition",
                "2024",
                "--crate-type",
                "lib",
                "--emit=obj",
                "-C",
                "panic=abort",
                "-O",
                ROOT / "crates/rt-host/src/importer.rs",
                "-o",
                cls.obj,
            ],
            cwd=ROOT / "crates",
            check=True,
        )

    def compare(self, *flags: str) -> None:
        run_native(
            str(OLD_C / "compare_nx_nca.c"),
            *flags,
            "-Wall",
            "-Werror",
            f"-I{IMPORT}",
            ROOT / "crates/rt-host/tests/importer_c_side.c",
            self.obj,
            "-lpthread",
        )

    def test_same_results_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_results_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
