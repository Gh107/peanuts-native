# SPDX-License-Identifier: GPL-3.0-only
"""The co-op node (rt-multiplayer local/node) against the C it was ported from (archive/c-reference/engine/peanuts/coop, with the rules it called in
the old C too): the same answers, logs and counts to the same bytes at both ends of a link, and whole sessions between a build with the old C
and one with the Rust, each as host and as visitor: on the LAN, over the control link alone, in internet play and through a relay."""

import difflib
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

HERE = ROOT / "crates/rt-multiplayer/tests/old_c"
COOP = ROOT / "archive/c-reference/engine/peanuts/coop"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-D_GNU_SOURCE")
LIBS = ("-lpthread", "-ldl", "-lm")
ROOM, WRONG = "ABCD-EFGH-JKMN-PQRS", "ABCD-EFGH-JKMN-PQRT"
PAIRS = [("old", "new"), ("new", "old"), ("new", "new")]


class Relay:
    """The relay's side of the protocol: rooms, the pairing of a visitor's link with the host's, and (udp) the relay UDP extension"""

    def __init__(self, udp: bool):
        self.udp = udp
        self.tcp = socket.create_server(("127.0.0.1", 0))
        self.port = self.tcp.getsockname()[1]
        self.dgram = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.dgram.bind(("127.0.0.1", self.port))
        self.rooms, self.waiting, self.ends, self.links, self.forwarded = {}, {}, {}, [], 0
        self.open = threading.Event()   # a host's room is there
        for loop in (self.accept, self.datagrams):
            threading.Thread(target=loop, daemon=True).start()

    def close(self) -> None:
        for s in (self.tcp, self.dgram, *self.links):
            s.close()

    @staticmethod
    def message(kind: int, code: int = 0, arg: int = 0, cookie: int = 0) -> bytes:
        return struct.pack("<4sBBHII", b"PKR1", kind, code, 0, arg, cookie)

    def accept(self) -> None:
        while True:
            try:
                s = self.tcp.accept()[0]
            except OSError:
                return
            self.links.append(s)
            threading.Thread(target=self.link, args=(s,), daemon=True).start()

    def link(self, s: socket.socket) -> None:
        hello = s.recv(32, socket.MSG_WAITALL)
        if len(hello) < 32:
            return
        kind, udp, room = hello[4], hello[6] == 0xC5 and self.udp, hello[8:24]
        number, cookie = struct.unpack("<II", hello[24:32])
        if kind == 1:   # a host's control link
            self.rooms[room] = s
            s.sendall(self.message(1))
            self.open.set()
            try:
                while s.recv(16):
                    s.sendall(self.message(5))
            except OSError:
                pass
        elif kind == 2:   # a visitor
            if room not in self.rooms:
                s.sendall(self.message(4, 1))
                return
            number = len(self.waiting) + 1
            self.waiting[number, number * 77] = s, udp
            self.rooms[room].sendall(self.message(2, 0, number, number * 77))
        else:   # the host's link for one
            visitor, theirs = self.waiting[number, cookie]
            if udp and theirs:
                a, b = number * 2 + (1 << 40), number * 2 + 1 + (1 << 40)
                self.ends[a], self.ends[b] = [b, None], [a, None]
                for end, token in ((s, a), (visitor, b)):
                    end.sendall(self.message(0xC5, 0, token & 0xFFFFFFFF, token >> 32))
            visitor.sendall(self.message(1))
            threading.Thread(target=self.copy, args=(visitor, s), daemon=True).start()
            self.copy(s, visitor)

    @staticmethod
    def copy(a: socket.socket, b: socket.socket) -> None:
        try:
            while data := a.recv(65536):
                b.sendall(data)
            b.shutdown(socket.SHUT_WR)
        except OSError:
            pass

    def datagrams(self) -> None:
        while True:
            try:
                p, source = self.dgram.recvfrom(65536)
            except OSError:
                return
            kind, token = p[4], struct.unpack("<Q", p[8:16])[0]
            if p[:4] != b"PRU1" or token not in self.ends:
                continue
            other, _ = self.ends[token]
            self.ends[token][1] = source
            if not self.ends[other][1]:
                continue
            if kind == 1:
                for end, to in ((token, source), (other, self.ends[other][1])):
                    self.dgram.sendto(struct.pack("<4sBBHQ", b"PRU1", 2, 1, 0, end), to)
            elif kind == 3:
                self.forwarded += 1
                self.dgram.sendto(p[:8] + struct.pack("<Q", other) + p[16:], self.ends[other][1])


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "needs BSD sockets and a C compiler")
class TestCoopNodeOldC(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        lib = host_hal_lib()
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        root = Path(tmp.name)
        # what the module's "../../include/..." names, from a folder two levels down
        (root / "include").mkdir()
        (root / "a/b").mkdir(parents=True)
        shutil.copy(HERE / "rules.h", root / "include/pn_multiplayer.h")
        (root / "include/pn_rt_env.h").write_text("#include <stdlib.h>\nstatic inline const char *pn_env_get(const char *k) { return getenv(k); }\n")
        cls.exes = {"old": root / "old", "new": root / "new"}
        module = [COOP / f"coop_{part}.c" for part in ("ldn", "vnet", "mpnet", "plat", "disc")]
        subprocess.run([HOST_CC, *SANITIZE, "-DOLD", f"-I{COOP}", f"-I{root / 'a/b'}", f"-I{HERE}", HERE / "talk_node.c", HERE / "old_rules.c", *module,
                        "-o", cls.exes["old"], *LIBS], check=True)
        subprocess.run([HOST_CC, *SANITIZE, "-Wall", "-Wno-unused-function", f"-I{ROOT / 'engine/include'}", HERE / "talk_node.c", lib, "-o", cls.exes["new"], *LIBS], check=True)

    def same(self, mode: str, least: int, **env: str) -> None:
        def run(exe: Path) -> subprocess.CompletedProcess:
            return subprocess.run([exe, mode], capture_output=True, text=True, errors="backslashreplace", timeout=400, env=env)
        with ThreadPoolExecutor() as pool:
            old, new = pool.map(run, (self.exes["old"], self.exes["new"]))
        self.assertEqual((old.returncode, new.returncode), (0, 0), old.stderr + new.stderr)
        a, b = old.stdout.splitlines(), new.stdout.splitlines()
        self.assertGreater(len(a), least)
        self.assertEqual(a, b, "\n".join(list(difflib.unified_diff(a, b, "old", "new", lineterm="", n=8))[:80]))

    def test_a_host_answers_every_message_as_the_old_c(self) -> None:
        self.same("feed-host", 2500)

    def test_a_station_answers_every_message_as_the_old_c(self) -> None:
        self.same("feed-station", 2500)

    def test_the_same_configurations(self) -> None:
        self.same("config", 30000)

    def test_the_same_socket_calls(self) -> None:
        self.same("sockets", 20000)

    def test_the_node_of_the_environment(self) -> None:
        uid = "0123456789abcdef0123456789abcdef"
        for env in ({}, {"DM_COOP": ""}, {"DM_COOP": "off", "DM_UID": uid}, {"DM_COOP": "auto"}, {"DM_COOP": "auto:7000", "DM_UID": uid, "DM_COOP_DISCOVERY": "0"},
                    {"DM_COOP": "auto", "DM_COOP_JOIN": "169.254.0.2:5"}, {"DM_COOP": "auto", "DM_COOP_JOIN": "8.8.8.8"}, {"DM_COOP": "auto", "DM_COOP_JOIN": "1" * 64},
                    {"DM_COOP": "host:0", "DM_COOP_JOIN": "169.254.0.2", "DM_COOP_TCP": "1"}, {"DM_COOP": "join:26.1.2.3", "DM_UID": "x"}, {"DM_COOP": "nonsense"},
                    {"DM_COOP": "join:127.0.0.1", "DM_COOP_INTERNET": "1", "DM_COOP_ROOM": ROOM, "DM_COOP_RELAY": "9.9.9.9", "DM_COOP_TCP": "0"},
                    {"DM_COOP": "auto", "DM_COOP_INTERNET": "0", "DM_COOP_RELAY": "9.9.9.9"}):
            with self.subTest(env=env):
                self.same("env", 0, **env)

    def session(self, pair, host_mode="host:0", join_mode="join:127.0.0.1:{}", rooms=("-",), relay="-", tcp="0", ready=None):
        """The exit codes of a visitor with each room code and of the host, and the logs. ready: what the visitors wait for once the host is up"""
        with subprocess.Popen([self.exes[pair[0]], "host", host_mode, rooms[-1], relay, tcp], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as host:
            try:
                port = host.stdout.readline().split()[-1]
                if ready:
                    ready.wait(60)
                visits = [subprocess.run([self.exes[pair[1]], "join", join_mode.format(port), room, relay, tcp], capture_output=True, text=True, timeout=90) for room in rooms]
                log = "".join(v.stderr for v in visits) + host.communicate(timeout=60)[1]
            finally:
                host.kill()
        return [v.returncode for v in visits] + [host.returncode], log

    def play(self, want, **how) -> None:
        with ThreadPoolExecutor() as pool:
            for pair, (codes, log) in zip(PAIRS, pool.map(lambda pair: self.session(pair, **how), PAIRS)):
                with self.subTest(host=pair[0], visitor=pair[1]):
                    self.assertEqual(codes, want, log)

    def test_sessions_on_the_lan(self) -> None:
        self.play([0, 0])

    def test_sessions_over_the_control_link(self) -> None:
        self.play([0, 0], tcp="1")

    def test_sessions_of_internet_play(self) -> None:
        self.play([3, 0, 0], rooms=(WRONG, ROOM))

    def test_sessions_through_a_relay(self) -> None:
        for udp in (True, False):
            for pair in PAIRS:
                relay = Relay(udp)
                with self.subTest(host=pair[0], visitor=pair[1], udp=udp):
                    codes, log = self.session(pair, "auto", "auto", (ROOM,), f"127.0.0.1:{relay.port}", "0" if udp else "1", relay.open)
                    self.assertEqual(codes, [0, 0], log)
                    self.assertEqual(relay.forwarded > 100, udp, log)
                relay.close()


if __name__ == "__main__":
    unittest.main()
