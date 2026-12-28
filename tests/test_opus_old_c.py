# SPDX-License-Identifier: GPL-3.0-only
"""The hardware Opus decoders (rt-horizon host_os/opus.rs) against the C of engine/host/hle_codec.c they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, c_host_lib, run_native
else:
    from native_tools import ROOT, c_host_lib, run_native


class TestOpusOldC(unittest.TestCase):
    def test_same_as_the_old_c(self) -> None:
        # compare_opus.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_opus.c"), "-O2", "-Wall", "-Werror", "-Wno-unused-function", "-D_GNU_SOURCE", f"-I{ROOT / 'engine/include'}",
                   f"-I{ROOT / 'tests/native'}", c_host_lib("rt-horizon", "c-opus"), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
