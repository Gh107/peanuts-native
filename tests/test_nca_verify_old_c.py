# SPDX-License-Identifier: GPL-3.0-only
"""The importer's check of an NCA against its hash layers, against the C its rules were ported from (crates/rt-host/tests/old_c)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, run_native
else:
    from native_tools import ROOT, run_native


class TestNcaVerifyOldC(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "no rustc")
    def test_same_answers_errors_and_counts_as_the_old_c(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            obj = Path(tmp) / "importer.o"
            # as engine/peanuts/import/CMakeLists.txt compiles it
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            ROOT / "crates/rt-host/src/importer.rs", "-o", obj], cwd=ROOT / "crates", check=True)
            importer = ROOT / "engine/peanuts/import"
            # compare_verify.c by its full path: run_native looks in tests/native
            run_native(str(ROOT / "crates/rt-host/tests/old_c/compare_verify.c"), "-O2", f"-I{importer}", importer / "nx_verify.c",
                       ROOT / "crates/rt-host/tests/importer_c_side.c", obj, "-lpthread")


if __name__ == "__main__":
    unittest.main()
