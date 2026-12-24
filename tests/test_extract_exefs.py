# SPDX-License-Identifier: GPL-3.0-only
"""The game code taken out of a dump replaces an earlier version's only as a whole, whatever fails on the way (tests/native/t_extract_exefs.c, with nx_direct.c)."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT
else:
    from native_tools import HOST_CC, ROOT

IMPORT = ROOT / "engine/peanuts/import"
SOURCES = ("nximport.c", "nx_nca.c", "nx_ncz.c", "nx_verify.c", "nx_icon.c", "nx_zip.c")


@unittest.skipUnless(os.name == "posix" and HOST_CC and shutil.which("rustc"), "needs a POSIX system, a C compiler and rustc")
class TestExtractExefs(unittest.TestCase):
    def test_the_earlier_version_stays_until_the_new_one_is_in_place(self) -> None:
        if subprocess.run([HOST_CC, "-fsyntax-only", "-x", "c", "-"], input=b"#include <zlib.h>\n", capture_output=True).returncode:
            self.skipTest("the importer needs zlib's header")
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            "rt-host/src/importer.rs", "-o", tmp / "importer.o"], cwd=ROOT / "crates", check=True)
            subprocess.run([HOST_CC, "-std=gnu11", "-O1", "-g", "-w", f"-I{IMPORT}", ROOT / "tests/native/t_extract_exefs.c", *(IMPORT / s for s in SOURCES),
                            ROOT / "third_party/zstd/zstddeclib.c", tmp / "importer.o", "-o", tmp / "extract", "-lpthread", "-lz"], check=True)
            (tmp / "dumps").mkdir()
            r = subprocess.run([tmp / "extract", tmp / "dumps"], capture_output=True, text=True, errors="replace", timeout=300)
        self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
