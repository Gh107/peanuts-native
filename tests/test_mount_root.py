# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""A game deletes, renames or empties the root of a mount: the first two are refused as on a console and nothing goes; after the third the save has to take writes and a
Commit at once, a game killed before the Commit has to find the save it had, and no other mount may be lost for the run either (tests/native/t_mount_root.c, with rt-horizon's file system and the Android host's copies and swaps on real folders)."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .fs_host import CAN_RUN, build
    from .native_tools import ROOT
else:
    from fs_host import CAN_RUN, build
    from native_tools import ROOT

# What keeps a root, one by one, and what the games say without it
CHANGES = (
    ("mounts.rs", ".any(|m| !m.name.is_empty() && m.dir == host)", ".any(|m| m.name.is_empty() && m.dir == host)"),
    ("files.rs", "let root = fs_paths::delete_dir(path);", "let root = 0;"),
    ("files.rs", "let r = fs_paths::rename_dir(from, to);", "let r = 0;"),
    ("files.rs", "        if target.read_only {\n            return read_only_mount(host);\n        }\n", ""),
)
SAID = ("nor is it as a file", "cache storage deleted while it is mounted", "DeleteDirectoryRecursively refuses save:/", "DeleteDirectory refuses save:/", "tmp:/ is not deleted",
        "a read-only root is refused as a root", "the next start has all of the save", "save:/ is not renamed", "nothing is renamed to save:/", "a root is not moved to another mount",
        "a file is not moved to a read-only mount")


@unittest.skipUnless(CAN_RUN, "the host's files build as if for Android on Linux")
class MountRoot(unittest.TestCase):
    def run_games(self, lib: Path | None = None) -> subprocess.CompletedProcess:
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            games = build("t_mount_root", tmp, lib=lib)
            (tmp / "saves").mkdir()
            return subprocess.run([games, tmp / "saves"], capture_output=True, text=True, errors="replace", timeout=120)

    def test_saves_and_mounts_keep_their_root(self) -> None:
        r = self.run_games()
        self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-1500:])

    def test_it_notices_what_no_longer_keeps_a_root(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            crates = Path(t) / "crates"
            shutil.copytree(ROOT / "crates", crates, ignore=shutil.ignore_patterns("target"))
            for beside in ("engine", "third_party"):
                (Path(t) / beside).symlink_to(ROOT / beside)
            for name, text, other in CHANGES:
                file = crates / "rt-horizon/src/host_os/fs" / name
                code = file.read_text(encoding="utf-8")
                self.assertEqual(code.count(text), 1, text)
                file.write_text(code.replace(text, other), encoding="utf-8")
            target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "crates/target").resolve() / "no-roots"
            subprocess.run(["cargo", "build", "-p", "rt-host", "--locked", "--target-dir", str(target), "--features", "rt-horizon/c-services"], cwd=crates, check=True,
                           env={**os.environ, "RUSTFLAGS": "-Awarnings"})
            r = self.run_games(target / "debug/librt_host.a")
        self.assertEqual(r.returncode, 1, r.stderr[-1500:])
        for said in SAID:
            self.assertIn(said, r.stdout)


if __name__ == "__main__":
    unittest.main()
