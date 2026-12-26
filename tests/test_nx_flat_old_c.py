# SPDX-License-Identifier: GPL-3.0-only
"""The flat index of a dump's RomFS (crates/rt-host/src/nx_flat.rs) against the C it was ported from (crates/rt-host/tests/nx_flat)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, run_native
else:
    from native_tools import ROOT, run_native


class TestNxFlatOldC(unittest.TestCase):
    def test_same_index_and_lookups_as_the_old_c(self) -> None:
        if not shutil.which("rustc"):
            self.skipTest("no rustc installed")
        with tempfile.TemporaryDirectory() as tmp:
            # as engine/peanuts/import/CMakeLists.txt compiles it: a panic left in the object is an undefined symbol here
            obj = Path(tmp) / "importer.o"
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            "rt-host/src/importer.rs", "-o", obj], cwd=ROOT / "crates", check=True)
            run_native(str(ROOT / "crates/rt-host/tests/nx_flat/compare.c"), "-O2", "-I", ROOT / "engine/peanuts/import",
                       ROOT / "crates/rt-host/tests/importer_c_side.c", obj)


if __name__ == "__main__":
    unittest.main()
