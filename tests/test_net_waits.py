# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The socket calls that wait (rt-horizon host_os/net.rs and offline.rs): the eventfd, Poll and Select rules of engine/host/tests/t_net_eventfd.c, and that each such call runs on the host's big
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
HOST_OS = ROOT / "crates/rt-horizon/src/host_os"


class NetWaits(unittest.TestCase):
    def test_every_call_that_waits_is_on_the_big_stack(self) -> None:
        # what waits is registered through its big stack stub, and nothing else is
        waits = 0
        waiting = {"dm_sk_poll": "poll", "dm_sk_select": "select", "event_fd_read": "event_fd_read", "event_fd_write": "event_fd_write",
                   "receive_from": "receive_from", "receive": "receive", "read": "read"}
        for name in ("net.rs", "offline.rs"):
            source = (HOST_OS / name).read_text(encoding="utf-8")
            table = source[source.index("takeovers! {"):]
            for function, stub in waiting.items():
                self.assertNotRegex(table, rf"=> (\w+::)?{function},", f"{name}: a call that waits")
                if used := len(re.findall(rf"=> {stub}_big,", table)):
                    self.assertRegex(source, rf'{stub}_big "\w+" (\w+::)?{function};')
                    waits += used
        self.assertEqual(waits, 14, "Poll and Select in their four and two forms, EventFdRead and EventFdWrite, and the six receives")

    def test_every_call_on_the_big_stack_has_a_name_of_its_own(self) -> None:
        # HLE_FORCE_BIG (hle.h) and on_big_stack! (host_os.rs) make a global symbol of it: the library does not link when two files have the same one
        source = "\n".join(p.read_text(encoding="utf-8") for p in sorted(HOST.glob("*.c")))
        names = [n + "_bs" for n in re.findall(r'^HLE_FORCE_BIG\("[^"]*", "(?:[^"\\]|\\.)*", [^,\n]+, (\w+)[,)]', source, re.M)]
        for p in sorted(HOST_OS.rglob("*.rs")):
            for stubs in re.findall(r"on_big_stack! \{\n(.*?)\n\}", p.read_text(encoding="utf-8"), re.S):
                names += re.findall(r'^    \w+ "(\w+)" ', stubs, re.M)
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
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_ASM_X86_SIGCONTEXT_H", "-D_GNU_SOURCE", "-DHOOKS_NET", "-include", "stdbool.h",
                            "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{tmp}",
                            *(f"-I{ROOT / i}" for i in ("crates/desktop-host/include", ".", "tests/native", "engine/host", "engine/include", "engine/peanuts/profile")),
                            ROOT / test, host_hal_lib("c-services"), "-o", tmp / "net", "-lpthread", "-ldl", "-lm", "-Wl,--unresolved-symbols=ignore-all"], check=True)
            r = subprocess.run([tmp / "net"], capture_output=True, text=True, errors="replace", timeout=60)
        self.assertEqual(r.returncode, 0, "\n".join(x for x in r.stdout.splitlines() if not x.startswith("✓")) + r.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
