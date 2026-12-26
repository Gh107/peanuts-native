# SPDX-License-Identifier: GPL-3.0-only
"""The importer's section maps (crates/rt-host/src/nx_maps.rs) against the C they were ported from, and damaged NCA headers through nx_nca.c
(crates/rt-host/tests/nx_maps)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, run_native
else:
    from native_tools import HOST_CC, ROOT, run_native

SRC = ROOT / "crates/rt-host/tests/nx_maps"
IMPORT = ROOT / "engine/peanuts/import"


@unittest.skipUnless(HOST_CC and shutil.which("rustc"), "needs a C compiler and rustc")
class TestNxMapsOldC(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        # as engine/peanuts/import/CMakeLists.txt compiles it: a panic left in the object is an undefined symbol here
        cls.obj = Path(tmp.name) / "importer.o"
        subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                        "rt-host/src/importer.rs", "-o", cls.obj], cwd=ROOT / "crates", check=True)

    def test_same_entries_and_pieces_as_the_old_c(self) -> None:
        run_native(str(SRC / "compare.c"), "-O2", ROOT / "crates/rt-host/tests/importer_c_side.c", self.obj)

    def test_headers_whose_sums_wrap_are_refused(self) -> None:
        if subprocess.run([HOST_CC, "-fsyntax-only", "-x", "c", "-"], input=b"#include <zlib.h>\n", capture_output=True).returncode:
            self.skipTest("nx_nca.c needs zlib's header")
        run_native(str(SRC / "damaged.c"), "-O2", "-w", f"-I{IMPORT}", IMPORT / "nx_nca.c", ROOT / "crates/rt-host/tests/importer_c_side.c", self.obj,
                   "-lpthread", "-lz")


if __name__ == "__main__":
    unittest.main()
