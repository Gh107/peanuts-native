# SPDX-License-Identifier: GPL-3.0-only
"""The importer's zip directory in Rust against the C it was ported from (crates/rt-host/tests/old_c)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, run_native
else:
    from native_tools import HOST_CC, ROOT, run_native


@unittest.skipUnless(HOST_CC and shutil.which("rustc"), "needs a C compiler and rustc")
class TestImporterOldC(unittest.TestCase):
    def test_same_members_and_errors_as_the_old_c(self) -> None:
        importer = ROOT / "engine/peanuts/import"
        with tempfile.TemporaryDirectory() as tmp:
            # the importer's one Rust object, built as its CMakeLists.txt does
            obj = Path(tmp) / "nx_importer_rs.o"
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            ROOT / "crates/rt-host/src/importer.rs", "-o", obj], cwd=ROOT / "crates", check=True)
            # zip.c by its full path: run_native looks in tests/native
            run_native(str(ROOT / "crates/rt-host/tests/old_c/zip.c"), "-O2", "-D_GNU_SOURCE", "-D_FILE_OFFSET_BITS=64",
                       f"-I{importer}", ROOT / "crates/rt-host/tests/importer_c_side.c", obj)


if __name__ == "__main__":
    unittest.main()
