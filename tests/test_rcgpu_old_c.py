# SPDX-License-Identifier: GPL-3.0-only
"""The predicate pass of DM_VK_RC_GPU (rt-vk-backend exec/predicate, handed over by vka_rcgpu.h) against the C it was (crates/rt-vk-backend/tests/old_c)."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
DESKTOP = ROOT / "crates/desktop-host"
INCLUDES = [
    DESKTOP / "include",
    *([DESKTOP / "include-macos"] if sys.platform == "darwin" else []),
    *(ROOT / p for p in (
        "third_party/vulkan-headers/include", "engine/include", "engine/gfx/vk_android", "engine/gfx/nvn",
        "engine/gfx/nvn/include", "engine/host", "engine/host/tests/memory_profile")),
]
# the calls of a case until it is known whether the GPU can decide, the last one, and its log
ENDS = [
    ("module gone", "render conditions: the GPU decides"),
    ("", "no VK_EXT_conditional_rendering"),
    ("", "no buffer device address"),
    ("proc ", "no vkCmdBeginConditionalRenderingEXT"),
    ("proc ", "no vkCmdBeginConditionalRenderingEXT"),
    ("buffer: ", "no predicate buffer"),
    ("module gone", "render conditions: the GPU decides"),
    ("buffer gone", "no predicate memory"),
    ("buffer gone", "no predicate memory"),
    ("memory gone", "no predicate memory"),
    ("memory gone", "no predicate pass"),
    ("memory gone", "no predicate pass"),
    ("memory gone", "no predicate pass"),
    ("memory gone", "predicate pipeline -2"),
]


@unittest.skipIf(sys.platform == "win32", "forks")
class TestRcGpuOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        lib = host_hal_lib()

        def said(tmp: str, name: str, *args: str | Path) -> list[str]:
            exe = Path(tmp, name)
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", "-g", "-fsanitize=address,undefined", "-funsigned-char", "-D__ANDROID__=1", "-D_GNU_SOURCE",
                "-DPN_HAS_RT_CONFIG=1", '-DDM_GAME_ID="x"', "-include", "stdbool.h", "-include", DESKTOP / "include/desktop_compat.h",
                *(a for i in INCLUDES for a in ("-I", i)), *args[:2], OLD_C / "compare_rcgpu.c", *args[2:], "-o", exe,
            ], check=True)
            return subprocess.run([exe], check=True, capture_output=True, text=True, timeout=60).stdout.splitlines()

        with tempfile.TemporaryDirectory() as tmp:
            old = said(tmp, "old", '-DRCGPU="old_rcgpu.h"', "-UNEW")
            new = said(tmp, "new", '-DRCGPU="vka_rcgpu.h"', "-DNEW", lib, "-lpthread", "-ldl", "-lm")
        self.assertEqual(old, new)
        cases = "\n".join(old).split("== case ")[1:]
        self.assertEqual(len(cases), len(ENDS))
        for i, (case, (last, line)) in enumerate(zip(cases, ENDS, strict=True)):
            before, _, after = case.partition("log: ")
            self.assertIn(line, after.splitlines()[0], i)
            self.assertTrue(before.splitlines()[-1].startswith(last), i)
            ready = "the GPU decides" in line
            self.assertEqual(case.count("log: "), 1, i)
            self.assertEqual(case.count(f"ready {int(ready)}"), 3, i)
            self.assertEqual(case.count("dispatch "), 209 if ready else 0, i)   # 3 slots by 3 places, and 200 anywhere
            self.assertEqual(case.count("begin: "), 4 if ready else 0, i)


if __name__ == "__main__":
    unittest.main()
