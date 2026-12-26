# SPDX-License-Identifier: GPL-3.0-only
"""The game's barriers in rt-vk-backend make the Vulkan calls the C did (crates/rt-vk-backend/tests/old_c/compare_gbar.c)."""

import re
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
VKA = ROOT / "engine/gfx/vk_android"


class TestGbarOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        lib = host_hal_lib()
        # today's C around the Rust: the calls of vka.h and the entries vka_dev.c hands over
        calls = re.findall(r"^#define vka_gbar_\w+ pn_vkb_gbar_\w+", (VKA / "vka.h").read_text(encoding="utf-8"), re.M)
        install = re.search(r"^    const PnVkbWorkCommands work = .*?^    pn_vkb_gbar_install\(.*?$", (VKA / "vka_dev.c").read_text(encoding="utf-8"), re.M | re.S)
        self.assertEqual(len(calls), 7)
        self.assertIsNotNone(install)
        with tempfile.TemporaryDirectory() as tmp:
            put = {"GBAR_CALLS": "\n".join(calls), "GBAR_INSTALL": install[0]}
            for name, text in put.items():
                (Path(tmp) / name).write_text(text + "\n", encoding="utf-8")
            exe = Path(tmp) / "compare"
            subprocess.run([HOST_CC, OLD_C / "compare_gbar.c", "-O1", "-g", "-fsanitize=address,undefined", *(f'-D{name}="{Path(tmp) / name}"' for name in put),
                            "-I", ROOT / "engine/include", "-I", ROOT / "third_party/vulkan-headers/include", lib, "-lpthread", "-ldl", "-lm", "-o", exe], check=True)
            made = subprocess.run([exe], check=True, capture_output=True, text=True).stdout
        self.assertEqual(made.splitlines(), (OLD_C / "gbar_sums.txt").read_text(encoding="utf-8").splitlines())


if __name__ == "__main__":
    unittest.main()
