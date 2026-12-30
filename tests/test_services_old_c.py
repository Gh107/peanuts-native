# SPDX-License-Identifier: GPL-3.0-only
"""The services of rt-horizon (src/host_os) against the C of engine/host they were ported from (archive/c-reference): crates/rt-horizon/tests/old_c/services.h says how."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .fs_host import plat_inc
    from .native_tools import HOST_CC, ROOT, c_host_lib, run_native
else:
    from fs_host import plat_inc
    from native_tools import HOST_CC, ROOT, c_host_lib, run_native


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

    def test_fs(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            zstd = Path(t) / "zstd.o"
            plat_inc(Path(t))
            subprocess.run([HOST_CC, "-O1", "-w", "-c", ROOT / "third_party/zstd/zstddeclib.c", "-o", zstd], check=True)
            self.same("fs", f"-I{t}", f"-I{ROOT / 'crates/rt-horizon/tests/old_c'}", "-DDM_NUP_ZSTD", "-DDM_NSP_DIRECT", "-Wno-unused-variable", "-Wno-misleading-indentation", zstd)

    def test_misc(self) -> None:
        self.same("misc")

    def test_ro(self) -> None:
        self.same("ro")

    def test_fps_lock(self) -> None:
        self.same("fps_lock", "-Wl,--wrap=clock_gettime", "-Wno-misleading-indentation")

    def same_at_ease(self, *args: str | Path) -> None:
        """Twice at most: these run threads of the host in real time, and on a busy computer a look at them can come a step early in one of the two"""
        try:
            self.same(*args)
        except subprocess.CalledProcessError:
            self.same(*args)

    def test_hid(self) -> None:
        self.same_at_ease("hid", "-Wl,--wrap=clock_gettime", "-Wno-misleading-indentation", ROOT / "crates/rt-horizon/tests/old_c/hid_front.c")

    def test_launcher(self) -> None:
        # (the archived C includes ../hle.h of the folder it was in)
        self.same_at_ease("launcher", f"-I{ROOT / 'engine/host/tests'}", f"-I{ROOT / 'tests/native/stub_input'}", "-Wl,--wrap=clock_gettime", "-Wno-misleading-indentation", "-Wno-unknown-pragmas", "-Wno-unused-variable")

    def test_oe(self) -> None:
        self.same("oe", "-Wno-misleading-indentation")

    def test_sdk16(self) -> None:
        self.same("sdk16", "-Wno-misleading-indentation", "-Wno-frame-address")


if __name__ == "__main__":
    unittest.main()
