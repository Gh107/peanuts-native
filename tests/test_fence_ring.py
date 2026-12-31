# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The fences of engine/gfx/vk_android/vka_dev.c with its completion thread, while submissions fail and older ones are still on the GPU
(tests/native/t_fence_ring.c)."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

SOURCE = "engine/gfx/vk_android/vka_dev.c"
WAITS = "    vka_wait_done(vka_fence_queued(), UINT64_MAX);"


def between(text: str, first: str, end: str) -> str:
    at = text.index("\n" + first) + 1
    return text[at:text.index("\n" + end, at) + 1]


@unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the threads are built with gcc or clang on Linux")
class FenceRing(unittest.TestCase):
    def runs(self, source: str, seeds: range) -> list[subprocess.CompletedProcess]:
        parts = [between(source, "uint64_t vka_fence_queued(void)", "// ---------- Fences"),
                 between(source, "// ---------- Fences", "void vka_dev_teardown("),
                 between(source, "static int cut_reached(", "// ---------- Scratch memory")]
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "fences.inc").write_text("".join(parts), encoding="utf-8")
            exe = Path(tmp) / "fences"
            subprocess.run([HOST_CC, "-std=gnu11", "-D_GNU_SOURCE", "-w", "-O1", "-g", ROOT / "tests/native/t_fence_ring.c", f"-I{tmp}", f"-I{ROOT / 'engine/gfx/vk_android'}",
                            f"-I{ROOT / 'third_party/vulkan-headers/include'}", "-o", exe, host_hal_lib(), "-lpthread", "-ldl", "-lm"], check=True)
            return [subprocess.run([exe, str(seed)], capture_output=True, text=True, timeout=90) for seed in seeds]

    def test_every_effect_runs_once_and_in_order(self) -> None:
        for run in self.runs((ROOT / SOURCE).read_text(encoding="utf-8"), range(1, 9)):
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

    def test_it_notices_when_the_older_ones_are_not_waited_for(self) -> None:
        source = (ROOT / SOURCE).read_text(encoding="utf-8")
        self.assertEqual(source.count(WAITS), 1)
        self.assertTrue(any(run.returncode for run in self.runs(source.replace(WAITS, "    "), range(1, 4))))

    def test_framegen_teardown(self) -> None:
        source = (ROOT / "engine/gfx/vk_android/vka_framegen.c").read_text("utf8")
        with tempfile.TemporaryDirectory() as tmp:
            code = between(source, "static uint64_t retry_teardown;", "// An output as a vka_img")
            (Path(tmp) / "teardown.inc").write_text(code, encoding="utf8")
            exe = Path(tmp) / "teardown"
            subprocess.run([HOST_CC, ROOT / "tests/native/t_framegen_teardown.c", f"-I{tmp}", "-o", exe], check=True)
            subprocess.run([exe], check=True)

    def test_the_queue_gets_idle_while_submissions_come_in(self) -> None:
        source = (ROOT / SOURCE).read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "idle.inc").write_text(between(source, "int vka_queue_idle(void)", "uint64_t vka_fence_queued(void)"), encoding="utf-8")
            exe = Path(tmp) / "idle"
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-g", ROOT / "tests/native/t_queue_idle.c", f"-I{tmp}", f"-I{ROOT / 'third_party/vulkan-headers/include'}", "-o", exe, "-lpthread"], check=True)
            run = subprocess.run([exe], capture_output=True, text=True, timeout=30)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)


if __name__ == "__main__":
    unittest.main()
