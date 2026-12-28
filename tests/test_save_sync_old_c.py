# SPDX-License-Identifier: GPL-3.0-only
"""The saves in a cloud folder (rt-horizon save_sync) against the C of engine/host/save_sync.c they were ported from (crates/rt-horizon/tests/old_c)."""

import hashlib
import os
import re
import struct
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

NOW = 1_500_000_000  # the dates the program sets are older
OLD_C = ROOT / "crates/rt-horizon/tests/old_c"
FRONT = ("front_save_sync_fetch", "front_save_sync_store")
# What a session meets, and a line it must print, so that a case is what it says
SESSIONS = {
    "nothing": "flush: 1", "first": "flush: 1", "no-model": "flush: 1", "pull": "flush: 1", "same": "flush: 1", "same-date": "flush: 1", "mine-newer": "flush: 1",
    "theirs-newer": "swap d/save.new d/save", "mine-changed": "flush: 1", "theirs-changed": "swap d/save.new d/save", "device-goes": "flush: 1", "device-comes": "swap d/save_device.new d/save_device",
    "damaged": "flush: 1", "title": "set org.d2rmobile.guest-name of /xname", "cloud-is-a-file": "flush: 0", "cloud-is-a-folder": "flush: 0", "clone-fails": "clone d/save", "backup-fails": "recover d/save",
    "left-over": "flush: 1", "journal": "recover d/save", "journal-2": "recover d/save", "new-left": "swap d/save.new d/save", "finder": "swap d/save.new d/save", "prune": "swap d/save.new d/save",
    "swap-fails": "swap d/save.new d/save", "swap-stops": "swap d/save.new d/save",
    "sync-open": "flush: 1", "sync-rename": "flush: 1", "sync-write": "", "sync-text": "flush: 1",
    "own-folder": "flush: 1", "own-folder-slash": "flush: 1", "off": "flush: 1", "off-empty": "flush: 1", "unset": "flush: 1", "icloud": "flush: 1", "no-title": "flush: 1", "slash-title": "flush: 1",
    "exit-only": "after the exit: 1", "exit-slash": "after the exit: 1",
}
HOOKS = {"first": "store cloud/GAME/save.dmsync", "pull": "fetch cloud/GAME/save.dmsync", "theirs-newer": "fetch cloud/GAME/save.dmsync", "hook-fetch-fails": "flush: 0", "hook-store-fails": "flush after a Commit: 0"}


def contents(path: Path) -> bytes:
    """A file's bytes; in a packed save, without the dates of the run (the folders' own)"""
    data = bytearray(path.read_bytes())
    if data.startswith(b"DMSYNC1\n") and data.endswith(b"DMSYNCE\n"):
        at = 144
        while at < len(data) - 8:
            _, _, name, guest, _, size, date = struct.unpack_from("<BBHHHQq", data, at)
            if date >= NOW:
                data[at + 16:at + 24] = bytes(8)
            at += 24 + name + guest + size
    return bytes(data)


def left(root: Path) -> list[str]:
    """The files a case leaves: a date the program did not set is "now", and so is a backup's name"""
    lines = []
    for path in sorted(root.rglob("*")):
        st = path.lstat()
        name = re.sub(r"20[2-9]\d-\d\d-\d\d \d\d\.\d\d\.\d\d", "<now>", str(path.relative_to(root)))
        what = "link" if path.is_symlink() else "folder" if path.is_dir() else hashlib.sha256(contents(path)).hexdigest()
        lines.append(f"{name}: {what} {int(st.st_mtime) if what not in ('link', 'folder') and st.st_mtime < NOW else 'now'}")
    return sorted(lines)


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "needs a Unix C compiler")
class TestSaveSyncOldC(unittest.TestCase):
    def test_same_files_and_answers_as_the_old_c(self) -> None:
        lib = host_hal_lib()
        includes = [ROOT / "crates/desktop-host/include", ROOT / "engine/host", ROOT / "engine/include"]
        # Apple's linker takes a weak function nobody has only when it is named
        absent = [f"-Wl,-U,_{name}" for name in FRONT] if sys.platform == "darwin" else []
        with tempfile.TemporaryDirectory() as tmp:
            for name, args in (("old", ["-DOLD_C"]), ("new", [lib, *absent]), ("old-hooks", ["-DOLD_C", "-DHOOKS"]), ("new-hooks", ["-DHOOKS", lib])):
                subprocess.run([
                    HOST_CC, "-std=gnu11", "-O1", "-g", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-include", includes[0] / "desktop_compat.h", *(f"-I{i}" for i in includes),
                    OLD_C / "compare_save_sync.c", *args, "-o", Path(tmp, name), "-lpthread", "-ldl", "-lm",
                ], check=True)

            no_log, end = os.pipe()
            os.close(no_log)
            self.addCleanup(os.close, end)

            def run(case: tuple[str, str], log: int = subprocess.PIPE) -> tuple[list[str], list[str], str]:
                program, name = case
                root = Path(tmp, f"{program} {name} {log}")
                root.mkdir()
                done = subprocess.run([Path(tmp, program), name], cwd=root, stdout=subprocess.PIPE, stderr=log, text=True, errors="replace", timeout=120, restore_signals=False)
                self.assertEqual(done.returncode, 0, (case, done.stderr))
                return done.stdout.splitlines(), left(root), done.stderr

            cases = [("", name, line) for name, line in SESSIONS.items()] + [("-hooks", name, line) for name, line in HOOKS.items()]
            cases += [("", "packing", "unpack: 0, 8 files"), ("", "damage", "changed: 0, 3 files"), ("", "paths", "save/ok, type 2: -1"), ("", "decide", "aa||bb 1: 1 1")]
            with ThreadPoolExecutor(8) as pool:
                old = pool.map(run, [("old" + hooks, name) for hooks, name, _ in cases])
                new = pool.map(run, [("new" + hooks, name) for hooks, name, _ in cases])
                for (hooks, name, line), was, now in zip(cases, old, new, strict=True):
                    with self.subTest(case=name + hooks):
                        self.assertEqual(was[0], now[0], (was[2], now[2]))
                        self.assertEqual(was[1], now[1], (was[2], now[2]))
                        self.assertIn(line, "\n".join(now[0]))
                # a log that cannot be written (here a pipe nobody reads) changes nothing
                for name in ("first", "pull", "damaged"):
                    with self.subTest(no_log=name):
                        self.assertEqual(run(("old", name), end)[:2], run(("new", name), end)[:2])


if __name__ == "__main__":
    unittest.main()
