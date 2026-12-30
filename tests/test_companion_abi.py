# SPDX-License-Identifier: GPL-3.0-only
"""The layouts crates/rt-companion has of the host's and the companion runtime's headers, against those headers (tests/native/t_companion_abi.c), and the launcher's
calls (dev.peanuts.Bridge), which the VM finds by name."""

import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT
else:
    from native_tools import HOST_CC, ROOT


@unittest.skipUnless(HOST_CC, "no host C compiler installed")
class CompanionAbi(unittest.TestCase):
    def test_layouts(self) -> None:
        with tempfile.TemporaryDirectory() as profile:
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", Path(profile) / "game_profile.h")
            include = [f"-I{d}" for d in (profile, ROOT / "engine/peanuts/profile", ROOT / "engine/host", ROOT / "engine/include")]
            # as the Android host reads the headers, on any 64-bit computer
            android = ["-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H", "-include", "stdbool.h"]
            subprocess.run([HOST_CC, "-std=gnu11", "-fsyntax-only", "-w", *android, *include, ROOT / "tests/native/t_companion_abi.c"], check=True)


class Bridge(unittest.TestCase):
    def test_every_native_method_is_in_the_host(self) -> None:
        bridge = (ROOT / "app/src/main/java/dev/peanuts/Bridge.java").read_text(encoding="utf-8")
        names = re.findall(r"\bnative [\w\[\]]+ (\w+)\(", bridge)
        self.assertGreater(len(names), 30)
        rust = "".join(p.read_text(encoding="utf-8") for p in (ROOT / "crates").glob("*/src/**/*.rs"))
        rust += (ROOT / "engine/peanuts/peanuts_amiibo.c").read_text(encoding="utf-8")
        kept = (ROOT / "app/host/CMakeLists.txt").read_text(encoding="utf-8")
        for name in names:
            self.assertRegex(rust, rf"fn Java_dev_peanuts_Bridge_{name}\(")
            self.assertRegex(kept, rf"\bJava_dev_peanuts_Bridge_{name}\b", "nothing in the host calls it: the link has to keep it")


if __name__ == "__main__":
    unittest.main()
