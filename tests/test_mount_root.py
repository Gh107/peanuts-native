# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""A game deletes, renames or empties the root of a mount: the first two are refused as on a console and nothing goes; after the third the save has to take writes and a
Commit at once, a game killed before the Commit has to find the save it had, and no other mount may be lost for the run either (tests/native/t_mount_root.c, with engine/host/hle_fs.c and the Android host's copies and swaps on real folders)."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

# plat_android.c: the copies and swaps of a save and the attributes, without the parts only arm64 has
FROM, TO = "static int copy_file(", "// ---- Device ----"
ROOTS = "!strcmp(g_mnt[i].dir, hp)) return 1;"
REFUSED = "Result root = pn_hz_fs_delete_dir(path);"


@unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
class MountRoot(unittest.TestCase):
    def run_games(self, change=None) -> subprocess.CompletedProcess:
        plat = (ROOT / "engine/host/plat/plat_android.c").read_text(encoding="utf-8")
        at = plat.index("\n" + FROM) + 1
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            (tmp / "plat.inc").write_text(plat[at:plat.index("\n" + TO, at) + 1], encoding="utf-8")
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", tmp / "game_profile.h")
            fs = (ROOT / "engine/host/hle_fs.c").read_text(encoding="utf-8")
            if change:
                self.assertEqual(fs.count(change[0]), 1)
                fs = fs.replace(*change)
            (tmp / "engine/host").mkdir(parents=True)
            (tmp / "engine/host/hle_fs.c").write_text(fs, encoding="utf-8")
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-include", "stdbool.h",
                            "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{tmp}", f"-I{ROOT}", f"-I{ROOT / 'engine/host'}",
                            f"-I{ROOT / 'crates/desktop-host/include'}", f"-I{ROOT / 'engine/peanuts/profile'}", f"-I{ROOT / 'engine/include'}",
                            ROOT / "tests/native/t_mount_root.c", ROOT / "engine/host/tests/t_fs_stub.c",
                            host_hal_lib(), "-o", tmp / "games", "-lpthread", "-ldl", "-lm"], check=True)
            (tmp / "saves").mkdir()
            return subprocess.run([tmp / "games", tmp / "saves"], capture_output=True, text=True, errors="replace", timeout=120)

    def test_saves_and_mounts_keep_their_root(self) -> None:
        r = self.run_games()
        self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-1500:])

    def test_it_notices_a_root_that_goes(self) -> None:
        r = self.run_games((ROOTS, ROOTS.replace("return 1", "return 0")))
        self.assertEqual(r.returncode, 1, r.stderr[-1500:])
        for said in ("nor is it as a file", "cache storage deleted while it is mounted"):
            self.assertIn(said, r.stdout)

    def test_it_notices_a_root_that_is_deleted(self) -> None:
        r = self.run_games((REFUSED, "Result root = 0;"))
        self.assertEqual(r.returncode, 1, r.stderr[-1500:])
        for said in ("DeleteDirectoryRecursively refuses save:/", "DeleteDirectory refuses save:/", "tmp:/ is not deleted", "a read-only root is refused as a root",
                     "the next start has all of the save"):
            self.assertIn(said, r.stdout)

    def test_it_notices_a_root_that_is_renamed(self) -> None:
        r = self.run_games(("Result r = pn_hz_fs_rename_dir(from, to);", "Result r = 0;"))
        self.assertEqual(r.returncode, 1, r.stderr[-1500:])
        for said in ("save:/ is not renamed", "nothing is renamed to save:/", "a root is not moved to another mount"):
            self.assertIn(said, r.stdout)

    def test_it_notices_a_move_to_a_read_only_mount(self) -> None:
        r = self.run_games(("    RW();   // the target's mount\n", ""))
        self.assertEqual(r.returncode, 1, r.stderr[-1500:])
        self.assertIn("a file is not moved to a read-only mount", r.stdout)


if __name__ == "__main__":
    unittest.main()
