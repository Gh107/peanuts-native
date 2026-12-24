# SPDX-License-Identifier: GPL-3.0-only
"""The importer's section maps (crates/rt-host/src/nx_maps.rs) against the C they were ported from (crates/rt-host/tests/nx_maps)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, run_native
else:
    from native_tools import ROOT, run_native


class TestNxMapsOldC(unittest.TestCase):
    def test_same_entries_and_pieces_as_the_old_c(self) -> None:
        if not shutil.which("rustc"):
            self.skipTest("no rustc installed")
        with tempfile.TemporaryDirectory() as tmp:
            # as engine/peanuts/import/CMakeLists.txt compiles it: a panic left in the object is an undefined symbol here
            obj = Path(tmp) / "importer.o"
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            "rt-host/src/importer.rs", "-o", obj], cwd=ROOT / "crates", check=True)
            run_native(str(ROOT / "crates/rt-host/tests/nx_maps/compare.c"), "-O2", obj)


if __name__ == "__main__":
    unittest.main()
