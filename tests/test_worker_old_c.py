# SPDX-License-Identifier: GPL-3.0-only
"""The replay worker (rt-vk-backend diag/host/replay_worker.rs) against the C it was (archive/c-reference, vka_worker.c)."""

import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, replay_host_lib
else:
    from native_tools import HOST_CC, ROOT, replay_host_lib

DESKTOP = ROOT / "crates/desktop-host"
CONFIGURATIONS = 96
INCLUDES = [DESKTOP / "include", *(ROOT / p for p in (
    "third_party/vulkan-headers/include", "engine/include", "engine/gfx/vk_android", "engine/gfx/nvn", "engine/gfx/nvn/include", "engine/host",
    "engine/host/tests/memory_profile", "archive/c-reference/engine/gfx/vk_android"))]
# what compare_worker.c stands between: the clock, the worker's timed wait, its thread, its memory, the log, and rt-nvn's jobs and record copies
WRAPPED = ("clock_gettime", "pthread_cond_timedwait", "syscall", "write", "malloc", "pthread_create", "sched_setaffinity",
           "pn_nvn_job_release", "pn_nvn_twin_begin", "pn_nvn_twin_end")
# lines the made-up games have to come to, or the comparison says little
SEEN = (
    "parked whole", "after a cut", "goes on after", "gated at", "held at once", "its producer did not come", "signal queued by submission",
    "parked at a wait for fence", "its first wait: a sync", "every wait passes", "waits for the CPU park too", "storage exhausted", "replay wait storage",
    "cannot start the replay worker", "opened by their event", "watched: 9", "GPU hang", ", inline", "errno 22", ", copies\n",
    *(f", {why} " for why in ("present", "queue finalized", "CPU wait", "command buffers", "backlog", "park time", "program finalized")),
)


@unittest.skipUnless(sys.platform == "linux", "the worker's wait is taken over through Linux's futex")
class TestWorkerOldC(unittest.TestCase):
    def test_same_calls_and_lines_as_the_old_c(self) -> None:
        # both are linked with the whole library: the C's functions come first, and what the rest of the replay would call is not there and is not called
        library = replay_host_lib()

        def leave(tmp: Path, name: str, *how: str) -> dict[str, str]:
            exe, out = tmp / f"{name}.exe", tmp / name
            out.mkdir()
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O1", "-w", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-DPN_HAS_RT_CONFIG=1", '-DDM_GAME_ID="x"',
                "-include", "stdbool.h", "-include", DESKTOP / "include/desktop_compat.h", *(a for i in INCLUDES for a in ("-I", i)), *how,
                ROOT / "crates/rt-vk-backend/tests/old_c/compare_worker.c", library, *(f"-Wl,--wrap={f}" for f in WRAPPED),
                "-Wl,--unresolved-symbols=ignore-all,--allow-multiple-definition", "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            subprocess.run([exe, str(CONFIGURATIONS)], cwd=out, check=True)
            return {p.name: p.read_text() for p in out.iterdir()}

        with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor() as pool:
            old, new = pool.map(lambda side: leave(Path(tmp), *side), (("old", '-DWORKER="vka_worker.c"'), ("new",)))
        self.assertEqual(len(old), 2 * CONFIGURATIONS)
        self.assertEqual(old.keys(), new.keys())
        for name in sorted(old):
            lines = zip(old[name].splitlines(), new[name].splitlines())
            first = next(((i, a, b) for i, (a, b) in enumerate(lines, 1) if a != b), None)
            self.assertIsNone(first, f"{name}: the first line that differs, the C's and the Rust's")
            self.assertEqual(len(old[name]), len(new[name]), name)
        everything = "".join(old.values())
        self.assertEqual([s for s in SEEN if s not in everything], [])


if __name__ == "__main__":
    unittest.main()
