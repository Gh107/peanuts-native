# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The guest's stack region: the Switch's 2 GB behind an unmoved heap region, and an ended thread's stack given back to the system (tests/native/t_stack_region.c, with
engine/host/hle_svc.c)."""

import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

FLAGS = ("-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H", "-D_GNU_SOURCE", "-DMINCORE_INCORE=1", "-include", "stdbool.h",
         "-include", ROOT / "crates/desktop-host/include/desktop_compat.h",
         *(f"-I{ROOT / i}" for i in ("crates/desktop-host/include", ".", "engine/host", "engine/include")))
PROFILE = ROOT / "engine/host/tests/memory_profile/game_profile.h"
LAYOUT = {"RESERVE": 0x40000000, "ALIAS": 0x10000000, "STACK": 0x10000000}   # as a profile states it


@unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
class StackRegion(unittest.TestCase):
    def play(self, source: str, layout: dict[str, int], *flags: str) -> None:
        profile = PROFILE.read_text(encoding="utf-8")
        for key, size in layout.items():
            profile, n = re.subn(rf"(#define DM_GAME_MEM_{key} ).*", rf"\g<1>UINT64_C({size:#x})", profile)
            self.assertEqual(n, 1, key)
        with tempfile.TemporaryDirectory() as t:
            exe = Path(t) / "test"
            (Path(t) / "game_profile.h").write_text(profile, encoding="utf-8")
            subprocess.run([HOST_CC, *FLAGS, *flags, f"-I{t}", ROOT / source, ROOT / "tests/native/t_svc_memory_plat.c", host_hal_lib(), "-o", exe, "-lpthread", "-ldl", "-lm", "-Wl,--unresolved-symbols=ignore-all"], check=True)
            r = subprocess.run([exe], capture_output=True, text=True, errors="replace", timeout=120)
        self.assertEqual(r.returncode, 0, r.stdout[-1500:] + r.stderr[-2500:])

    def test_a_profile_that_states_256_mb_gets_the_switchs(self) -> None:
        self.play("tests/native/t_stack_region.c", LAYOUT)

    def test_on_a_device_with_16_kib_pages(self) -> None:
        self.play("tests/native/t_stack_region.c", LAYOUT, "-DTEST_PAGE_16K")


if __name__ == "__main__":
    unittest.main()
