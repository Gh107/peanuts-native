# SPDX-License-Identifier: GPL-3.0-only
"""The reader of a compressed NCA (crates/rt-host/src/nx_ncz.rs) against the C it was (crates/rt-host/tests/nx_ncz)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, run_native
else:
    from native_tools import ROOT, run_native


class TestNxNczOldC(unittest.TestCase):
    def test_same_answers_bytes_and_errors_as_the_old_c(self) -> None:
        if not shutil.which("rustc"):
            self.skipTest("no rustc installed")
        with tempfile.TemporaryDirectory() as tmp:
            # as engine/peanuts/import/CMakeLists.txt compiles it: a panic left in the object is an undefined symbol here
            obj = Path(tmp) / "importer.o"
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            "rt-host/src/importer.rs", "-o", obj], cwd=ROOT / "crates", check=True)
            run_native(str(ROOT / "crates/rt-host/tests/nx_ncz/compare.c"), "-O2", "-I", ROOT / "engine/peanuts/import",
                       ROOT / "crates/rt-host/tests/importer_c_side.c", ROOT / "third_party/zstd/zstddeclib.c", obj, "-lpthread")


if __name__ == "__main__":
    unittest.main()
