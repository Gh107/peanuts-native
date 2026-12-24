# SPDX-License-Identifier: GPL-3.0-only
"""The shadow buffer pool (rt-vk-backend memory/shadow and vka_shadow.c) against the C it was (crates/rt-vk-backend/tests/old_c)."""

import re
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
CONFIGURATIONS = 36
INCLUDES = [
    DESKTOP / "include",
    *([DESKTOP / "include-macos"] if sys.platform == "darwin" else []),
    *(ROOT / p for p in (
        "third_party/vulkan-headers/include", "engine/include", "engine/gfx/vk_android", "engine/gfx/nvn",
        "engine/gfx/nvn/include", "engine/host", "engine/host/tests/memory_profile")),
]


class TestShadowOldC(unittest.TestCase):
    def test_same_copies_and_calls_as_the_old_c(self) -> None:
        lib = host_hal_lib()

        def leave(tmp: Path, shadow: str) -> list[list[str]]:
            exe, out = tmp / f"{shadow}.exe", tmp / shadow
            out.mkdir()
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O2", "-funsigned-char", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-DPN_HAS_RT_CONFIG=1",
                '-DDM_GAME_ID="x"', f'-DSHADOW="{shadow}"', "-include", "stdbool.h",
                "-include", DESKTOP / "include/desktop_compat.h", *(a for i in INCLUDES for a in ("-I", i)),
                OLD_C / "compare_shadow.c", lib, "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            subprocess.run([exe, str(CONFIGURATIONS)], cwd=out, check=True)
            logs = ((out / f"log{i}").read_text() for i in range(CONFIGURATIONS))
            # the tracker's own line has the process's count of mappings
            return [re.sub(r"process mappings \d+", "", log).splitlines() for log in logs]

        with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor() as pool:
            old, new = pool.map(lambda c: leave(Path(tmp), c), ("old_shadow.h", "vka_shadow.c"))
        for i, (a, b) in enumerate(zip(old, new, strict=True)):
            self.assertGreater(len(a), 150, i)
            self.assertEqual(a, b, i)


if __name__ == "__main__":
    unittest.main()
