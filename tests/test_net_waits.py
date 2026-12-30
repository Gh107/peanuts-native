# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The socket calls that wait (engine/host/hle_net.c): the eventfd, Poll and Select rules of engine/host/tests/t_net_eventfd.c, and that each such call runs on the host's big
stack, without which a game's garbage collector cannot stop a thread that waits in one (hle_thread.c nat_ctx_ok, engine/host/tests/t_pause_native_wait.c)."""

import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

HOST = ROOT / "engine/host"


class NetWaits(unittest.TestCase):
    def test_every_call_that_waits_is_on_the_big_stack(self) -> None:
        waits = 0
        for name in ("hle_net.c",):
            source = (HOST / name).read_text(encoding="utf-8")
            self.assertTrue(name != "hle_net.c" or re.search(r"#define SKW\(m, cname, \.\.\.\) HLE_FORCE_BIG\(m,", source))
            hooks = re.split(r"\n(?=(?:SKF|SKW|SSF|HLE_FORCE|HLE_FORCE_BIG)\()", source)
            for hook in hooks[1:]:
                body = hook.split("\n}\n")[0] if not re.match(r"[^\n]*\}\s*(//[^\n]*)?(\n|$)", hook) else hook.split("\n")[0]
                if re.search(r"\b(dm_sk_poll|dm_sk_select|dm_sk_udp_recv|efd_wait|sk_idle)\(", body):
                    waits += 1
                    self.assertRegex(hook, r"^(SKW|HLE_FORCE_BIG)\(", f"{name}: a call that waits: {hook[:90]}")
        # the plain overloads are Rust's: what waits there is registered through its big stack stub
        table = (ROOT / "crates/rt-horizon/src/host_os/offline.rs").read_text(encoding="utf-8")
        for waiting in ("poll", "select", "receive_from", "receive"):
            self.assertNotRegex(table, rf"=> socket::{waiting},")
            waits += len(re.findall(rf"=> {waiting}_big,", table))
            self.assertRegex(table, rf'{waiting}_big "\w+" socket::{waiting};')
        self.assertEqual(waits, 14, "Poll and Select in their four and two forms, EventFdRead and EventFdWrite, and the six receives")

    def test_every_call_on_the_big_stack_has_a_name_of_its_own(self) -> None:
        # HLE_FORCE_BIG (hle.h) makes a global symbol of it: the library does not link when two files have the same one
        source = "\n".join(p.read_text(encoding="utf-8") for p in sorted(HOST.glob("*.c")))
        names = re.findall(r'^(?:SKW\("[^"]*"|HLE_FORCE_BIG\("[^"]*", "(?:[^"\\]|\\.)*", [^,\n]+), (\w+)[,)]', source, re.M)
        self.assertGreater(len(names), 20)
        self.assertEqual([n for n in set(names) if names.count(n) > 1], [])

    @unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
    def test_eventfd_poll_and_select(self) -> None:
        self.run_hooks("engine/host/tests/t_net_eventfd.c")

    @unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
    def test_local_udp_sockets(self) -> None:
        self.run_hooks("tests/native/t_net_udp_local.c")

    def run_hooks(self, test: str) -> None:
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", tmp / "game_profile.h")
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H", "-D_GNU_SOURCE", "-include", "stdbool.h",
                            "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{tmp}",
                            *(f"-I{ROOT / i}" for i in ("crates/desktop-host/include", ".", "engine/host", "engine/include", "engine/peanuts/profile")),
                            ROOT / test, host_hal_lib(), "-o", tmp / "net", "-lpthread", "-ldl", "-lm", "-Wl,--unresolved-symbols=ignore-all"], check=True)
            r = subprocess.run([tmp / "net"], capture_output=True, text=True, errors="replace", timeout=60)
        self.assertEqual(r.returncode, 0, "\n".join(x for x in r.stdout.splitlines() if not x.startswith("✓")) + r.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
