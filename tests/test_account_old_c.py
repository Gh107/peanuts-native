# SPDX-License-Identifier: GPL-3.0-only
"""The console's users of rt-horizon (account) against the C of engine/host/hle_account.c they were ported from (crates/rt-horizon/tests/old_c)."""

import shutil
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

DARWIN = ["-D_XOPEN_SOURCE=700", "-D_DARWIN_C_SOURCE"] if sys.platform == "darwin" else []


class TestAccountOldC(unittest.TestCase):
    def test_same_users_saves_choices_and_pictures_as_the_old_c(self) -> None:
        # compare_account.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_account.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    @unittest.skipIf(sys.platform == "win32", "the host's files need POSIX threads")
    def test_the_hooks_answer_for_the_user_who_plays(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", Path(tmp) / "game_profile.h")
            run_native("t_account_users.c", "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_GNU_SOURCE", "-D_ASM_X86_SIGCONTEXT_H", "-include", "stdbool.h",
                       *DARWIN, f"-I{ROOT / 'engine/host/tests/stub_android'}", f"-I{tmp}", f"-I{ROOT}", f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'engine/peanuts/profile'}",
                       f"-I{ROOT / 'engine/include'}", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
