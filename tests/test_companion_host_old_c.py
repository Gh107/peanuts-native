# SPDX-License-Identifier: GPL-3.0-only
"""The companion's side of the host in Rust (crates/rt-companion/src/host.rs) against the C it was ported from: crates/rt-companion/tests/old_c/compare_host.c says how."""

import shutil
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, c_host_lib, run_native
else:
    from native_tools import ROOT, c_host_lib, run_native


class TestCompanionHostOldC(unittest.TestCase):
    @unittest.skipUnless(sys.platform.startswith("linux"), "the host names its memory as Linux does")
    def test_same_as_the_old_c(self) -> None:
        with tempfile.TemporaryDirectory() as profile:
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", Path(profile) / "game_profile.h")
            # by its full path: run_native looks in tests/native. The old file's includes are as from engine/peanuts, its place; -O0, as gcc takes its fault guard out as a dead store
            run_native(str(ROOT / "crates/rt-companion/tests/old_c/compare_host.c"), "-std=gnu11", "-O0", "-g", "-w", "-include", "stdbool.h", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H",
                       "-DPN_HAS_RT_CONFIG=1", "-DPN_HAS_RT_COMPANION=1", f"-I{profile}", f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'engine/host/tests/stub_android'}", f"-I{ROOT / 'engine/include'}",
                       f"-I{ROOT / 'engine/peanuts'}", f"-I{ROOT / 'engine/peanuts/profile'}", c_host_lib("rt-companion"), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
