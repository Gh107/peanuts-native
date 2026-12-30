# SPDX-License-Identifier: GPL-3.0-only
"""rt-horizon's rules of a guest path (pn_hz_fs_*), under the last C that called them (archive/c-reference), against the C they were (crates/rt-horizon/tests/old_c). The whole
file system against that last C: test_services_old_c.py."""

import re
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-horizon/tests/old_c"
FUNCTIONS = ("path_ok", "img_path_ex", "root_path", "host_path_ex", "is_save_mount_n", "is_save_path", "set_guest_name")


class TestFsPathsOldC(unittest.TestCase):
    def test_same_paths_and_errors_as_the_old_c(self) -> None:
        source = (ROOT / "archive/c-reference/engine/host/hle_fs.c").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            bodies = []
            for name in FUNCTIONS:
                found = re.findall(rf"^static int {name}\([^;\n]*\{{.*?^\}}\n", source, re.M | re.S)
                self.assertEqual(len(found), 1, f"hle_fs.c must define {name} once")
                bodies += found
            Path(tmp, "new_fs_paths.h").write_text("".join(bodies), encoding="utf-8")
            # compare_fs_paths.c by its full path: run_native looks in tests/native
            run_native(str(OLD_C / "compare_fs_paths.c"), "-O2", f"-I{tmp}", f"-I{ROOT / 'engine/include'}", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
