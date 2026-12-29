# SPDX-License-Identifier: GPL-3.0-only
"""Internet play's room code, link keys and message tags (rt-multiplayer local/auth) against the C of engine/peanuts/coop/coop_auth.c they were ported from
(crates/rt-multiplayer/tests/old_c): the same bytes, and whole sessions between a build with the old C and one with the Rust, each as host and as visitor."""

import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib, run_native
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
COOP = ROOT / "engine/peanuts/coop"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")
ROOM, WRONG = "ABCD-EFGH-JKMN-PQRS", "ABCD-EFGH-JKMN-PQRT"


class TestCoopAuthOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_coop_auth.c"), *flags, "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}", host_hal_lib(), *LIBS)

    def test_same_bytes_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_bytes_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)

    @unittest.skipIf(sys.platform == "win32", "the session test is for BSD sockets")
    def test_old_and_new_builds_play_together(self) -> None:
        lib = host_hal_lib()
        with tempfile.TemporaryDirectory() as tmp:
            sources = [OLD_C / "talk_coop_auth.c", *(COOP / f"coop_{part}.c" for part in ("ldn", "vnet", "mpnet", "plat", "disc"))]
            flags = (*SANITIZE, "-D_GNU_SOURCE", f"-I{COOP}", f"-I{ROOT / 'engine/include'}")
            exes = {"old": Path(tmp) / "old", "new": Path(tmp) / "new"}
            subprocess.run([HOST_CC, *flags, "-DOLD_COOP_AUTH", *sources, "-o", exes["old"], *LIBS], check=True)
            subprocess.run([HOST_CC, *flags, *sources, "-o", exes["new"], lib, *LIBS], check=True)

            def session(pair: tuple[str, str]) -> tuple[int, int, int, str]:
                """a visitor with a wrong code, then one with the right one: both exit codes, the host's, and the logs"""
                with subprocess.Popen([exes[pair[0]], "host", ROOM], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as host:
                    try:
                        port = host.stdout.readline().strip()
                        wrong, right = (subprocess.run([exes[pair[1]], "join", port, room], capture_output=True, text=True, timeout=60) for room in (WRONG, ROOM))
                        log = wrong.stderr + right.stderr + host.communicate(timeout=30)[1]
                    finally:
                        host.kill()
                return wrong.returncode, right.returncode, host.returncode, log

            pairs = [("old", "new"), ("new", "old"), ("new", "new")]
            with ThreadPoolExecutor() as pool:
                for pair, (wrong, right, host, log) in zip(pairs, pool.map(session, pairs)):
                    with self.subTest(host=pair[0], visitor=pair[1]):
                        self.assertEqual((wrong, right, host), (3, 0, 0), log)


if __name__ == "__main__":
    unittest.main()
