# SPDX-License-Identifier: GPL-3.0-only
"""Online play's network calls (rt-multiplayer online/host: sockets, Poll and Select, names, nifm, nsd, pctl and nn::ssl on Mbed TLS) against the C they were ported
from (archive/c-reference/engine/peanuts/net). crates/rt-multiplayer/tests/old_c/compare_online_host.c is built with each and run part by part; what the calls answer,
the errors and the log must be the same. Servers on 127.0.0.0/8 only, no name goes to a DNS server. Linux only."""

import concurrent.futures
import difflib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, c_host_lib
else:
    from native_tools import HOST_CC, ROOT, c_host_lib

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
ARCHIVE = ROOT / "archive/c-reference/engine/peanuts/net"
MBED = ROOT / "third_party/mbedtls"
MBED_FLAGS = [f"-I{MBED / 'include'}", f"-I{ROOT / 'engine/peanuts/net'}", '-DMBEDTLS_USER_CONFIG_FILE="pn_mbedtls_config.h"']
FLAGS = ["-std=gnu11", "-O1", "-g", "-w", "-D_GNU_SOURCE", "-D__ANDROID__=1", "-DNX_COOP_VENDOR=1", "-DPN_HAS_RT_CONFIG=1", f"-I{OLD_C}", f"-I{ROOT / 'tests/native'}", f"-I{ROOT / 'engine/host'}",
         f"-I{ROOT / 'engine/include'}", f"-I{ROOT / 'engine/peanuts/profile'}", *MBED_FLAGS]
ACCOUNT = {"PN_ONLINE": "1", "PN_ONLINE_PID": "12345", "PN_ONLINE_TOKEN": "a.token"}
SERVERS = {"PN_ONLINE_SERVER": "127.0.0.1", "PN_ONLINE_NAT": "127.0.0.2", "PN_ONLINE_REDIRECT_SUFFIXES": "provider.test", "PN_ONLINE_REDIRECT_EXACT": "exact.test"}
OFF = {"PN_ONLINE", "PN_NET_TRACE", "DM_COOP", "PN_ONLINE_CA_FILE", "PN_ONLINE_PIN", "PN_ONLINE_ID_TOKEN", "PN_ONLINE_PROVIDER", "PN_ONLINE_LEGACY_NEXTENDO", *ACCOUNT, *SERVERS}


def shown(text: str) -> str:
    """less what differs between any two runs: thread numbers, the ports the system chose, addresses in memory, call sites and times"""
    # how much of a long send a socket takes before nobody reads it is the system's
    text = re.sub(r"^.*trace \[\d+\] Send\(\d+, 4096, flags 0x40\) = \d+ errno 0\n", "", text, flags=re.M)
    for what, by in ((r"(Send\(\d+, 6291456, flags 0\) = |online: close \d+ \(sent )\d{6}\b", r"\1part"), (r"trace \[\d+\]", "trace [t]"), (r"(127\.[\d.*]+):\d{4,5}\b", r"\1:port"), (r", from \S+( \.\.\.)?$", r", from there\1"), (r" from (0x[0-9a-f]+|\(nil\)) \.\.\.", " from there ..."),
                     (r"\(nil\)", "0x0"), (r"0x[0-9a-f]{6,16}\b", "address"), (r"\(\d+ ms\)", "(some ms)")):
        text = re.sub(what, by, text, flags=re.M)
    lines, unordered = [], None
    for line in [*text.splitlines(), "== end"]:   # a part whose threads end in any order is compared sorted
        if line.startswith("== "):
            lines += sorted(unordered or [])
            unordered = [] if "(any order)" in line else None
            lines.append(line)
        elif unordered is not None:
            unordered.append(line)
        else:
            lines.append(line)
    return "\n".join(lines)


@unittest.skipUnless(sys.platform.startswith("linux") and HOST_CC, "online play's host code is Linux's (accept4, SOCK_CLOEXEC)")
class TestOnlineHostOldC(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        libs = {"old": c_host_lib("rt-multiplayer", "mbedtls,old-c"), "new": c_host_lib("rt-multiplayer", "c-host")}
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.dir = Path(tmp.name)
        shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", cls.dir / "game_profile.h")
        names = re.findall(r'"((?:_ZN|nns)[A-Za-z0-9_]+)"', "".join((ARCHIVE / f).read_text(encoding="utf-8") for f in ("pn_net.c", "pn_ssl.c")))
        names = list(dict.fromkeys(names))
        cls.hooks = len(names)
        (cls.dir / "hook_names.inc").write_text("".join(f'"{n}",\n' for n in names), encoding="utf-8")
        host = OLD_C / "compare_online_host.c"
        old = [f"-I{ARCHIVE}", "-include", str(OLD_C / "old_online_host.h"), "-DOLD_C"]
        jobs = [([*MBED_FLAGS, "-O1", "-w"], src, src.stem) for src in sorted((MBED / "library").glob("*.c"))]
        jobs += [([*FLAGS, f"-I{cls.dir}"], host, "new_host"), ([*FLAGS, f"-I{cls.dir}", *old], host, "old_host"),
                 ([*FLAGS, f"-I{cls.dir}", *old], ARCHIVE / "pn_net.c", "old_net"), ([*FLAGS, f"-I{cls.dir}", *old], ARCHIVE / "pn_ssl.c", "old_ssl")]

        def build(job):
            flags, src, name = job
            subprocess.run([HOST_CC, *flags, "-c", str(src), "-o", str(cls.dir / f"{name}.o")], check=True)
            return str(cls.dir / f"{name}.o")
        with concurrent.futures.ThreadPoolExecutor(os.cpu_count() or 4) as pool:
            objects = list(pool.map(build, jobs))
        mbed, (new_host, *old_parts) = objects[:-4], objects[-4:]
        keep = ["-Wl,-u,pn_net_force,-u,pn_ssl_force"]
        for side, parts, more in (("old", old_parts, []), ("new", [new_host], keep)):
            subprocess.run([HOST_CC, *parts, *more, str(libs[side]), *mbed, "-o", str(cls.dir / side), "-lpthread", "-ldl", "-lm"], check=True)
        cls.run_side("new", "certificates", {})   # one set for both

    @classmethod
    def run_side(cls, side: str, part: str, env: dict[str, str]) -> str:
        base = {k: v for k, v in os.environ.items() if k not in OFF and not k.startswith("PN_NEXTENDO_")}
        r = subprocess.run([str(cls.dir / side), part, str(cls.dir)], env=base | env, capture_output=True, text=True, errors="replace", timeout=240)
        if r.returncode or not r.stdout.endswith("done\n"):
            raise AssertionError(f"{side} {part}: exit {r.returncode}\n{r.stdout[-6000:]}{r.stderr[-2000:]}")
        return r.stdout

    def same(self, part: str, **env: str) -> str:
        old, new = (self.run_side(side, part, env) for side in ("old", "new"))
        a, b = shown(old), shown(new)
        if a != b:
            self.fail(f"{part}: the C and the Rust differ\n" + "\n".join(list(difflib.unified_diff(a.splitlines(), b.splitlines(), "the C", "the Rust", lineterm="", n=2))[:200]))
        for wrong in ("WRONG", "DAMAGED", "FAIL", ": NO"):   # what must hold whatever the other does
            self.assertNotIn(wrong, b)
        return b

    def test_the_table(self) -> None:
        text = self.same("table", **ACCOUNT, DM_COOP="auto")
        self.assertIn(f"online: {self.hooks} network hooks", text)
        self.assertNotIn("no hook", text)
        self.assertEqual(text.count("online: force "), self.hooks)

    def test_off_without_the_launcher_s_word_and_an_account(self) -> None:
        for env in ({}, {"PN_ONLINE": "0", **{k: v for k, v in ACCOUNT.items() if k != "PN_ONLINE"}}, {"PN_ONLINE": "1"}, {"PN_ONLINE": "1", "PN_ONLINE_PID": "1"}, {"PN_ONLINE": "1", "PN_ONLINE_PID": "", "PN_ONLINE_TOKEN": "t"}):
            text = self.same("table", **env)
            self.assertEqual(text.count("no hook"), 2 * self.hooks, env)
        for env in ({"PN_ONLINE": "1", "PN_ONLINE_PID": "1", "PN_ONLINE_ID_TOKEN": "t"}, {"PN_ONLINE": "1", "PN_NEXTENDO_PID": "1", "PN_NEXTENDO_TOKEN": "t"}, {"PN_ONLINE": "1", "PN_ONLINE_PID": "", "PN_NEXTENDO_PID": "1", "PN_ONLINE_TOKEN": "t"}):
            self.assertNotIn("no hook", self.same("table", **env))

    def test_sockets(self) -> None:
        self.same("sockets", **ACCOUNT, **SERVERS)

    def test_sockets_traced(self) -> None:
        self.assertIn("online: trace [t] Poll fd", self.same("sockets", **ACCOUNT, **SERVERS, PN_NET_TRACE="1"))

    def test_names(self) -> None:
        text = self.same("names", **ACCOUNT, **SERVERS)
        self.assertIn("connect 3 to 127.0.0.2:port for nncs2-lp1.n.n.srv.nintendo.net", text)

    def test_names_of_the_old_provider(self) -> None:   # its addresses are only shown: nothing connects there
        for env in ({"PN_ONLINE_PROVIDER": "Nextendo"}, {"PN_ONLINE_LEGACY_NEXTENDO": "1", "PN_ONLINE_PROVIDER": "x"}, {"PN_NEXTENDO_PID": "5"}, {"PN_ONLINE_PROVIDER": "x", "PN_NEXTENDO_PID": "5"}, {"PN_ONLINE_SERVER": "127.0.0.1"}, {"PN_NEXTENDO_SERVER": "127.0.0.1", "PN_NEXTENDO_NAT": "127.0.0.4"}):
            self.same("redirect", **ACCOUNT, **env)

    def ssl(self, part: str, **env: str) -> str:
        return self.same(part, **ACCOUNT, **SERVERS, PN_ONLINE_CA_FILE=str(self.dir / "ca.pem"), **env)

    def test_tls_sessions(self) -> None:
        text = self.ssl("sessions", PN_NET_TRACE="1")
        for part in ("TLSv1.3, ", "TLSv1.2, ", "GET /v1/users/<id>/friends/<id>\n", "answer from api.nintendo.net: HTTP/1.1 200 OK\n", "ALPN: 1 http/1.1", "ALPN: 2 "):
            self.assertIn(part, text)
        self.assertNotIn("secret", text)
        self.assertNotIn("hidden", text)

    def test_tls_without_blocking(self) -> None:
        self.ssl("nonblocking")

    def test_what_is_trusted(self) -> None:
        text = self.ssl("refusals")
        self.assertEqual(text.count("server certificate refused"), 5)
        pin = (self.dir / "self.pin").read_text(encoding="utf-8").strip("\0")
        self.assertEqual(self.ssl("refusals", PN_ONLINE_PIN=pin).count("server certificate refused"), 4)   # the pinned key, on the redirect alone
        self.same("refusals", **ACCOUNT, **SERVERS)   # no provider CA

    def test_ssl_objects(self) -> None:
        self.ssl("objects", PN_NET_TRACE="1")

    def test_ssl_destroyed_while_it_waits(self) -> None:
        self.ssl("threads")

    def test_the_signing_key(self) -> None:
        self.same("signing", **ACCOUNT)


if __name__ == "__main__":
    unittest.main()
