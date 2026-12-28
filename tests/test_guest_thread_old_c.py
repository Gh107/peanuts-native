# SPDX-License-Identifier: GPL-3.0-only
"""The host's own guest threads (crates/rt-scheduler/src/guest_thread.rs) against the C they were (crates/rt-scheduler/tests/old_c)."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

# What the made-up SDK does, of which function, and DM_GUEST_SPAWN_TEST. Then what the log must hold, so that a case is what it says
SPAWNS = [
    ("plain", "", "joined, 10"),
    ("aligned", "", "joined, 10"),
    ("vam", "", "stacks come from virtual address memory (0x10000 at 0x40000000)"),
    ("vam", "off", "stack allocation failed"),
    ("vam", "region", "AllocateAddressRegion 0x200000 failed 0xd401"),
    ("vam", "region0", "AllocateAddressRegion 0x200000 failed 0\n"),
    ("vam", "pages", "AllocateMemoryPages 0x10000 failed 0xffffffff"),
    ("create", "", "CreateThread failed 0xfffffffb"),
    *(("no-malloc", name, "stack allocation failed") for name in ("IsVirtual", "AllocateAddress", "AllocateMemory", "FreeAddress")),
    *(("missing", name, "missing symbol ") for name in ("malloc", "free", "CreateThread", "StartThread", "WaitThread", "DestroyThread")),
]
CHECKS = [
    ("plain", "1", "\n[dm] host guest thread self-check: SDK malloc/free ok"),
    ("plain", "2", "start a resident thread"),
    ("plain", "", "self-check: SDK"),
    ("check-malloc", "1", "[RED] host guest thread self-check: SDK malloc/free broken"),
    ("owner", "1", "mutex owner is this thread no"),
    ("handle0", "1", "thread handle 0 (main thread 0)"),
    ("handle-same", "1", "thread handle 0x1001 (main thread 0x1001)"),
    ("no-check", None, "checked"),
]


@unittest.skipUnless(HOST_CC and sys.platform != "win32", "needs a C compiler and POSIX threads")
class TestGuestThreadOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        source = ROOT / "crates/rt-scheduler/tests/old_c/compare_guest_thread.c"
        lib = host_hal_lib()
        cases = [(case, part, None, line) for case, part, line in SPAWNS] + [(case, "", switch, line) for case, switch, line in CHECKS]
        with tempfile.TemporaryDirectory() as tmp:
            for name, args in (("old", ["-DOLD_C"]), ("new", [lib])):
                command = [HOST_CC, "-std=gnu11", "-D_GNU_SOURCE", "-O1", "-Wall", "-Werror", source, *args, "-o", Path(tmp, name), "-lpthread", "-ldl", "-lm"]
                subprocess.run(command, check=True)
            for case, part, switch, line in cases:
                with self.subTest(case=case, part=part, switch=switch):
                    env = {key: value for key, value in os.environ.items() if key != "DM_GUEST_SPAWN_TEST"}
                    if switch is not None:
                        env["DM_GUEST_SPAWN_TEST"] = switch
                    old, new = (subprocess.run([Path(tmp, name), case, part], env=env, capture_output=True, text=True, timeout=60) for name in ("old", "new"))
                    self.assertEqual((old.returncode, old.stderr), (new.returncode, new.stderr))
                    self.assertIn(line, new.stderr)


if __name__ == "__main__":
    unittest.main()
