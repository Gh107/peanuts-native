# SPDX-License-Identifier: GPL-3.0-only
"""The shadow buffer pool (rt-vk-backend memory/shadow) against the C it was (crates/rt-vk-backend/tests/old_c)."""

import re
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, c_host_lib, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, c_host_lib, host_hal_lib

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


STATE_RE = re.compile(
    r"^  slabs (\d+) syncs (\d+) skips (\d+) copied (\d+) hot (\d+) bytes (\d+), "
    r"copies (0x[0-9a-f]+|0) guest (0x[0-9a-f]+|0); Vulkan (\d+) (\d+) (\d+)$"
)


class TestShadowOldC(unittest.TestCase):
    def test_same_copies_and_calls_as_the_old_c(self) -> None:
        # the old C brings the functions that the library has with the feature
        libs = {"old": host_hal_lib(), "new": c_host_lib("rt-host", "rt-vk-backend/c-shadow")}

        def leave(tmp: Path, side: str) -> list[list[str]]:
            exe, out = tmp / f"{side}.exe", tmp / side
            out.mkdir()
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O2", "-funsigned-char", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-DPN_HAS_RT_CONFIG=1",
                '-DDM_GAME_ID="x"', *(["-DOLD"] if side == "old" else []), "-include", "stdbool.h",
                "-include", DESKTOP / "include/desktop_compat.h", *(a for i in INCLUDES for a in ("-I", i)),
                OLD_C / "compare_shadow.c", libs[side], "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            subprocess.run([exe, str(CONFIGURATIONS)], cwd=out, check=True)
            logs = ((out / f"log{i}").read_text() for i in range(CONFIGURATIONS))
            # the tracker's own line has the process's count of mappings
            return [re.sub(r"process mappings \d+", "", log).splitlines() for log in logs]

        with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor() as pool:
            old, new = pool.map(lambda c: leave(Path(tmp), c), libs)
        total_old_copied = 0
        total_new_copied = 0
        total_old_skips = 0
        total_new_skips = 0
        for i, (a, b) in enumerate(zip(old, new, strict=True)):
            self.assertGreater(len(a), 150, i)
            self.assertEqual(len(a), len(b), i)
            for j, (la, lb) in enumerate(zip(a, b, strict=True)):
                ma, mb = STATE_RE.match(la), STATE_RE.match(lb)
                if ma and mb:
                    sa, ya, ka, ca, ha, _ba, cha, gha, v1a, v2a, v3a = ma.groups()
                    sb, yb, kb, cb, hb, bb, chb, ghb, v1b, v2b, v3b = mb.groups()
                    self.assertEqual((sa, ya, cha, gha, v1a, v2a, v3a), (sb, yb, chb, ghb, v1b, v2b, v3b), (i, j, la, lb))
                    self.assertEqual(int(bb), int(cb) << 12, (i, j, lb))
                    self.assertLessEqual(int(cb), int(ca), (i, j, la, lb))
                    self.assertLessEqual(int(hb), int(ha), (i, j, la, lb))
                    total_old_copied += int(ca)
                    total_new_copied += int(cb)
                    total_old_skips += int(ka)
                    total_new_skips += int(kb)
                else:
                    self.assertEqual(la, lb, (i, j))
        self.assertLess(total_new_copied, total_old_copied)
        self.assertGreaterEqual(total_new_skips, total_old_skips)


if __name__ == "__main__":
    unittest.main()
