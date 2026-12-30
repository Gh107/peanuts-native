# SPDX-License-Identifier: GPL-3.0-only
"""A game's RomFS read straight from its dumps at run time (crates/rt-horizon/src/nsp) through the host's file system, engine/host/hle_fs.c as it is, beside the
.nup the importer makes of the same dumps (tests/native/import/nsp_test.c). No game data: the dumps are written by the test, with made-up keys."""

import os
import platform
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from . import old_importer as importer
    from .native_tools import ROOT
else:
    import old_importer as importer
    from native_tools import ROOT

GAME = "0100000000010000"   # dm.h wants a game's profile header: any does, as the test sets its own title


@unittest.skipUnless(sys.platform == "linux" and platform.machine() == "x86_64", "hle_fs.c is compiled here as if for Android arm64, on x86-64 Linux")
class TestNspMount(unittest.TestCase):
    def test_the_host_reads_dumps_as_it_reads_their_nup(self) -> None:
        importer.needs_c()
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            subprocess.run([sys.executable, ROOT / "games/game.py", "header", GAME, tmp / "game_profile.h"], cwd=ROOT, check=True)
            host = tmp / "libpn_nup_host.a"
            subprocess.run(["rustc", "--edition", "2024", "--crate-type", "staticlib", "--crate-name", "pn_nup_host", "-C", "panic=abort", "-O",
                            ROOT / "engine/host/tests/nsp_host.rs", "-o", host], cwd=ROOT / "crates", check=True)
            _, lib = importer.new_build()
            exe = importer.c_test(tmp, "nsp_test", [*importer.old_objects(tmp), host], f"-I{tmp}", f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'games' / GAME}",
                                  "-DDM_NUP_ZSTD", "-DDM_NSP_DIRECT", "-DPN_NUP_PROVIDER", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H")
            importer.run_c_test(exe, lib, env={"TMPDIR": t, "DM_NX_KEYS": os.environ.get("DM_NX_KEYS", "")})


if __name__ == "__main__":
    unittest.main()
