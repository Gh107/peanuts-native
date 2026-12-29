# SPDX-License-Identifier: GPL-3.0-only
"""Online networking pure helpers (rt-multiplayer online/net) against the C of engine/peanuts/net/pn_net.c they were ported from
(crates/rt-multiplayer/tests/old_c): identical FNV-1a table hash, DNS redirect matching and cache, IPv4 log redaction, guest
sockaddr_in conversion, Linux socket option mapping, fcntl/MSG_DONTWAIT/SOCK_NONBLOCK flag helpers, timeval conversions,
and 1024-bit fd_set helpers."""

import sys
import unittest

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib, run_native
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "POSIX socket and poll headers require a Unix C compiler")
class TestOnlineNetOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_online_net.c"), *flags, "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}", host_hal_lib(), *LIBS)

    def test_same_results_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_results_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
