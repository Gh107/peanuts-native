# SPDX-License-Identifier: GPL-3.0-only
"""The GPU profile's queries in rt-vk-backend make the Vulkan calls and the log the C did (crates/rt-vk-backend/tests/old_c/compare_gpu_marks.c)."""

import re
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
VKA = ROOT / "engine/gfx/vk_android"
SETS = 64
# what the runs have to show between them, or they compare too little
SEEN = ("create", "reset", "write", "results", "[vk] gpu prof: frame", "results not ready", "[vk] gpu prof: step #", "[vk] gpu prof split:  shape", "by compute shader:",
        "[RED] vk: gpu prof: no timestamp query pool", "[vk] overlap", " 8191\n")


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "requires a Unix C compiler")
class TestGpuMarksOldC(unittest.TestCase):
    def test_same_calls_and_lines_as_the_old_c(self) -> None:
        lib = host_hal_lib()
        # today's C around the Rust: the calls of vka.h and what vka_exec.c hands over
        calls = re.findall(r"^#define vka_gp_\w+ pn_vkb_gp_\w+", (VKA / "vka.h").read_text(encoding="utf-8"), re.M)
        install = re.findall(r"^    pn_vkb_gp_install\(.*$", (VKA / "vka_exec.c").read_text(encoding="utf-8"), re.M)
        self.assertEqual((len(calls), len(install)), (8, 1))
        with tempfile.TemporaryDirectory() as tmp:
            put = {"GP_CALLS": "\n".join(calls), "GP_INSTALL": install[0]}
            for name, text in put.items():
                (Path(tmp) / name).write_text(text + "\n", encoding="utf-8")

            def build(name: str, *flags: str) -> Path:
                exe = Path(tmp) / name
                subprocess.run([HOST_CC, OLD_C / "compare_gpu_marks.c", "-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", *flags, "-I", ROOT / "engine/include",
                                "-I", ROOT / "third_party/vulkan-headers/include", lib, "-lpthread", "-ldl", "-lm", "-o", exe], check=True)
                return exe

            def run(exe: Path, number: int) -> str:
                return subprocess.run([exe, str(number)], check=True, capture_output=True, text=True, timeout=120).stdout

            with ThreadPoolExecutor(4) as pool:
                old, new = pool.map(lambda a: build(*a), (("old", "-DOLD_C"), ("new", *(f'-D{name}="{Path(tmp) / name}"' for name in put))))
                runs = pool.map(lambda n: (run(old, n), run(new, n)), range(SETS))
                seen = set()
                for number, (was, now) in enumerate(runs):
                    if was != now:
                        lines = list(zip(was.splitlines() + ["(end)"], now.splitlines() + ["(end)"]))
                        at = next((i for i, (a, b) in enumerate(lines) if a != b), len(lines) - 1)
                        self.fail(f"set {number}, line {at + 1}: C {lines[at][0]!r}, Rust {lines[at][1]!r}, after {[a for a, _ in lines[max(0, at - 5):at]]}")
                    seen.update(x for x in SEEN if x in was)
        self.assertEqual(seen, set(SEEN))


if __name__ == "__main__":
    unittest.main()
