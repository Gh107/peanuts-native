# SPDX-License-Identifier: GPL-3.0-only
"""Internet play's room code, link keys and message tags (rt-multiplayer local/auth) against the C of engine/peanuts/coop/coop_auth.c they were ported from
(crates/rt-multiplayer/tests/old_c): the same bytes. Whole sessions: test_coop_node_old_c.py."""

import unittest

if __package__:
    from .native_tools import ROOT, c_host_lib, run_native
else:
    from native_tools import ROOT, c_host_lib, run_native

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")


class TestCoopAuthOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_coop_auth.c"), *flags, "-Wall", "-Werror", c_host_lib("rt-multiplayer", "old-c"), *LIBS)

    def test_same_bytes_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_bytes_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
