# SPDX-License-Identifier: GPL-3.0-only
"""rt-horizon's file system on real folders (tests/native/fs_host.h): lists of mounts in one Commit and writes beside it, folders and RAM disks, and saves in step with a cloud
folder. The saves themselves: test_save_steps.py and test_mount_root.py; against the C it was: test_services_old_c.py."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .fs_host import CAN_RUN, build
else:
    from fs_host import CAN_RUN, build


@unittest.skipUnless(CAN_RUN, "the host's files build as if for Android on Linux")
class FsHost(unittest.TestCase):
    def passes(self, name: str, *wrap: str) -> None:
        with tempfile.TemporaryDirectory() as t:
            program = build(name, Path(t), *(f"-Wl,--wrap={w}" for w in wrap))
            r = subprocess.run([program], env={**os.environ, "TMPDIR": t}, capture_output=True, text=True, errors="replace", timeout=300)
        self.assertEqual(r.returncode, 0, r.stdout[-4000:] + r.stderr[-1500:])

    def test_a_list_of_mounts_is_one_commit(self) -> None:
        self.passes("t_fs_commit_list", "pwrite", "ftruncate")

    def test_folders_and_ram_disks(self) -> None:
        self.passes("t_fs_directory", "opendir")

    def test_saves_in_step_with_a_cloud_folder(self) -> None:
        self.passes("t_save_sync")


if __name__ == "__main__":
    unittest.main()
