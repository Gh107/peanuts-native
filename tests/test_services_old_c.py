# SPDX-License-Identifier: GPL-3.0-only
"""The services of rt-horizon (src/host_os) against the C of engine/host they were ported from (archive/c-reference): crates/rt-horizon/tests/old_c/services.h says how."""

import shutil
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, c_host_lib, run_native
else:
    from native_tools import ROOT, c_host_lib, run_native


class TestServicesOldC(unittest.TestCase):
    def same(self, service: str, *args: str | Path) -> None:
        with tempfile.TemporaryDirectory() as profile:
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", Path(profile) / "game_profile.h")
            # by its full path: run_native looks in tests/native
            run_native(str(ROOT / f"crates/rt-horizon/tests/old_c/compare_{service}_service.c"), "-std=gnu11", "-O1", "-g", "-Wall", "-Werror", "-Wno-unused-function", "-Wno-format", "-Wno-attributes",
                       "-D_GNU_SOURCE", "-D__ANDROID__=1", "-DPN_HAS_RT_CONFIG=1", f"-I{profile}", f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'engine/include'}", f"-I{ROOT / 'engine/peanuts/profile'}",
                       f"-I{ROOT / 'tests/native'}", *args, c_host_lib("rt-horizon", "c-services"), "-lpthread", "-ldl", "-lm")

    def test_time(self) -> None:
        self.same("time")

    def test_lifecycle_and_the_c_library(self) -> None:
        self.same("lifecycle")

    def test_touch(self) -> None:
        self.same("touch")

    def test_swkbd(self) -> None:
        self.same("swkbd")

    def test_sf(self) -> None:
        self.same("sf")

    def test_account(self) -> None:
        self.same("account")

    def test_offline_and_the_co_op_node(self) -> None:
        self.same("offline")

    def test_cheats(self) -> None:
        self.same("cheats")

    def test_misc(self) -> None:
        self.same("misc")

    def test_ro(self) -> None:
        self.same("ro")


if __name__ == "__main__":
    unittest.main()
