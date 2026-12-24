# SPDX-License-Identifier: GPL-3.0-only
"""The frame capture (rt-vk-backend diag/capture and vka_capture.c) against the C it was (crates/rt-vk-backend/tests/old_c)."""

import filecmp
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
DESKTOP = ROOT / "crates/desktop-host"
CONFIGURATIONS = 100
INCLUDES = [
    DESKTOP / "include",
    *([DESKTOP / "include-macos"] if sys.platform == "darwin" else []),
    *(ROOT / p for p in (
        "third_party/vulkan-headers/include", "engine/include", "engine/gfx/vk_android", "engine/gfx/nvn",
        "engine/gfx/nvn/include", "engine/host", "engine/host/tests/memory_profile")),
]


class TestCaptureOldC(unittest.TestCase):
    def test_same_files_and_lines_as_the_old_c(self) -> None:
        lib = host_hal_lib()

        def leave(tmp: Path, capture: str) -> Path:
            exe, out = tmp / f"{capture}.exe", tmp / capture
            out.mkdir()
            # the headers are the phone's, by way of desktop-host's; without contraction the pictures' colours round alike
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", "-funsigned-char", "-ffp-contract=off", "-D__ANDROID__=1", "-D_GNU_SOURCE",
                "-DPN_HAS_RT_CONFIG=1", '-DDM_GAME_ID="x"', f'-DCAPTURE="{capture}"', "-include", "stdbool.h",
                "-include", DESKTOP / "include/desktop_compat.h", *(a for i in INCLUDES for a in ("-I", i)),
                OLD_C / "compare_capture.c", lib, "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            subprocess.run([exe, str(CONFIGURATIONS)], cwd=out, check=True)
            return out

        with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor() as pool:
            old, new = pool.map(lambda c: leave(Path(tmp), c), ("old_capture.h", "vka_capture.c"))
            files = [sorted(p.relative_to(side) for p in side.rglob("*") if p.is_file()) for side in (old, new)]
            self.assertEqual(*files)
            self.assertGreater(sum(p.name == "cap" for p in files[0]), CONFIGURATIONS / 2)
            for p in files[0]:
                if p.name == "log":
                    self.assertEqual((old / p).read_text(), (new / p).read_text(), p)
            same, _, _ = filecmp.cmpfiles(old, new, files[0], shallow=False)
            self.assertEqual(sorted(same), files[0])


if __name__ == "__main__":
    unittest.main()
