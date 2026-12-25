# SPDX-License-Identifier: GPL-3.0-only
"""An import killed while it writes the .nup goes on where it was, and the .nup is the same (tests/native/t_import_resume.c, with nximport.c)."""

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
SOURCES = ("nx_direct.c", "nx_nca.c", "nx_ncz.c", "nx_verify.c", "nx_icon.c", "nx_zip.c")


@unittest.skipUnless(os.name == "posix" and HOST_CC and shutil.which("rustc"), "needs a POSIX system, a C compiler and rustc")
class TestImportResume(unittest.TestCase):
    def test_a_killed_import_goes_on_where_it_was(self) -> None:
        if subprocess.run([HOST_CC, "-fsyntax-only", "-x", "c", "-"], input=b"#include <zlib.h>\n", capture_output=True).returncode:
            self.skipTest("the importer needs zlib's header")
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O",
                            "rt-host/src/importer.rs", "-o", tmp / "importer.o"], cwd=ROOT / "crates", check=True)
            # chunks of 16 KiB, not 4 MiB: the fixture's files go through several
            code = (IMPORT / "nximport.c").read_text(encoding="utf-8")
            self.assertEqual(code.count("#define PIPE_CHUNK (4u << 20)"), 1)
            (tmp / "nximport.c").write_text(code.replace("#define PIPE_CHUNK (4u << 20)", "#define PIPE_CHUNK (16u << 10)"), encoding="utf-8")
            subprocess.run([HOST_CC, "-std=gnu11", "-O1", "-g", "-w", f"-I{tmp}", f"-I{IMPORT}", f"-I{IMPORT / 'tests'}", ROOT / "tests/native/t_import_resume.c", *(IMPORT / s for s in SOURCES),
                            ROOT / "third_party/zstd/zstddeclib.c", tmp / "importer.o", "-o", tmp / "resume", "-lpthread", "-lz", "-ldl"], check=True)
            (tmp / "dumps").mkdir()
            r = subprocess.run([tmp / "resume", tmp / "dumps"], capture_output=True, text=True, errors="replace", timeout=300)
        self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
