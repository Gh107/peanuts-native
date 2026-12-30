# SPDX-License-Identifier: GPL-3.0-only
"""The importer in Rust (crates/archives/src/import) against the C it was (archive/c-reference/engine/peanuts/import): both run over the same dumps, whole and
damaged ones, and give the same words, exit codes, progress and files, byte for byte; and the C tests written for that C run over the Rust. No game data: the dumps
are the fixture's, with made-up keys."""

import hashlib
import random
import re
import shutil
import struct
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from . import old_importer as importer
else:
    import old_importer as importer

# what differs from run to run: times, memory and the two output folders
RUNS = ((r"\d+\.\d+s", "T"), (r"\[ *T\]", "[T]"), (r"peak memory \d+ MiB", "peak"), (r"/(?:old|new)/", "/out/"))


def files(folder: Path) -> dict[str, str]:
    each = (f for f in sorted(folder.rglob("*")) if f.is_file())
    return {str(f.relative_to(folder)): hashlib.sha256(re.sub(rb"/(?:old|new)/", b"/out/", f.read_bytes())).hexdigest() for f in each}


class TestImporterOldC(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        importer.needs_c()
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.tmp = Path(tmp.name)
        cls.objects = importer.old_objects(cls.tmp)
        cls.new, cls.lib = importer.new_build()
        cls.old = importer.old_cli(cls.tmp, cls.objects)
        cls.dumps = cls.tmp / "dumps"
        cls.dumps.mkdir()
        (cls.tmp / "bin").mkdir()
        importer.run_c_test(importer.c_test(cls.tmp / "bin", "dumps", cls.objects), cls.lib, cls.dumps)

    def both(self, command: str, *args, out: str = "", keys: Path | None = None) -> int:
        """Runs the two nximport_cli and compares everything; `out`: the output's name in a folder of each one's own"""
        got = []
        for name, exe in (("old", self.old), ("new", self.new)):
            folder = self.tmp / name
            shutil.rmtree(folder, ignore_errors=True)
            folder.mkdir()
            if command == "icon":
                args_now = [args[0], "-", folder / out]
            else:
                args_now = [folder / out, *args] if out else args
            flags = ["--keep-base"] if command == "keep" else []
            r = subprocess.run([exe, "--keys", keys or self.dumps / "prod.keys", "nup" if command == "keep" else command, *flags, *args_now],
                               capture_output=True, text=True, errors="replace", timeout=120)
            said = [r.stdout, r.stderr]
            for i, s in enumerate(said):
                for find, put in RUNS:
                    s = re.sub(find, put, s)
                said[i] = s.replace("\r", "\n")
            if command == "check":   # the Rust opens every file before it checks the first
                said = [sorted(x for x in s.split("\n") if x) for s in said]
            if command == "icon" and r.returncode:
                said = []   # the C had no words for a title without control data
            got.append((r.returncode, said, files(folder)))
        self.assertEqual(got[0], got[1], (command, args))
        return got[0][0]

    def test_the_c_tests(self) -> None:
        for name in ("direct_test", "font_test", "keys_test", "ncz_test", "nup_meta_test", "program_test", "take_test", "verify_test", "xci_test"):
            with self.subTest(name):
                importer.run_c_test(importer.c_test(self.tmp / "bin", name, self.objects), self.lib, env={"TMPDIR": str(self.tmp)})

    def test_the_same_nup_from_every_dump(self) -> None:
        d = self.dumps
        plain, update = d / "plain-base.nsp", d / "plain-update.nsp"
        addons = [d / "dlc1.nsp", d / "dlc2.nsp"]
        for app, inputs in (
            ("0100aaaa0000c000", [plain, update, addons[0]]),
            ("0100aaaa0000c000", [addons[0], update, plain, d / "z-dlc1.nsz"]),
            ("0100aaaa0000c000", [d / "z-base-blocks.nsz", d / "z-update.nsz", d / "z-dlc1.nsz"]),
            ("0100aaaa0000c000", [d / "z-base-solid.nsz", update]),
            ("0100aaaa0000c000", [plain]),
            ("0100aaaa0000c000", [update]),
            ("0100aaaa0000c000", [plain, addons[1]]),
            ("0100bbbb0000c000", [d / "lz4-base.nsp", d / "lz4-update.nsp"]),
            ("0100bbbb0000c000", [d / "z-lz4.nsz", d / "lz4-update.nsp"]),
            ("0100cccc0000c000", [d / "card-base.xci", d / "card-update.nsp"]),
            ("0100cccc0000c000", [d / "z-card.xcz", d / "card-update.nsp"]),
        ):
            for command in ("nup", "keep", "exefs"):
                self.both(command, app, *inputs, out="out")
            self.both("check", *inputs)
        for dump in sorted(d.glob("*.[nx][sc]?")):
            self.both("probe", dump)
            self.both("icon", dump, out="icon.png")

    def test_damaged_dumps(self) -> None:
        """Bytes changed where the tables, headers and hash levels lie, and files cut short: the same answer, and no crash"""
        rnd = random.Random(482)
        games = {"0100aaaa0000c000": ["plain-base.nsp", "plain-update.nsp", "dlc1.nsp", "z-base-blocks.nsz", "z-base-solid.nsz", "z-update.nsz", "z-dlc1.nsz"],
                 "0100bbbb0000c000": ["lz4-base.nsp", "lz4-update.nsp", "z-lz4.nsz"], "0100cccc0000c000": ["card-base.xci", "card-update.nsp", "z-card.xcz"]}
        good = 0
        for _ in range(250):
            app, names = rnd.choice(sorted(games.items()))
            name = rnd.choice(names)
            data = bytearray((self.dumps / name).read_bytes())
            if rnd.random() < 0.12:
                del data[rnd.randrange(len(data)):]
            else:
                for _ in range(rnd.choice((1, 1, 2, 8))):
                    self.damage(rnd, data)
            bad = self.tmp / "bad" / name
            bad.parent.mkdir(exist_ok=True)
            bad.write_bytes(data)
            inputs = [bad, *(self.dumps / n for n in rnd.sample(names, rnd.choice((0, 1, 2))) if n != name)]
            rnd.shuffle(inputs)
            command = rnd.choice(("nup", "nup", "keep", "exefs", "probe", "check"))
            with self.subTest(command=command, inputs=[p.name for p in inputs]):
                if command in ("probe", "check"):
                    good += not self.both(command, *inputs)
                else:
                    good += not self.both(command, app, *inputs, out="out")
        self.assertGreater(good, 40, "most damage must not stop at the first table")

    def test_a_section_damaged_at_its_start(self) -> None:
        """One byte after the other of what follows the program NCA's header: the hash levels and the first blocks"""
        data = (self.dumps / "plain-base.nsp").read_bytes()
        count, names = struct.unpack("<II", data[4:12])
        start = max(((size, off) for off, size in (struct.unpack("<QQ", data[0x10 + 0x18 * i:0x20 + 0x18 * i]) for i in range(count))))[1]
        start += 0x10 + 0x18 * count + names + 0xC00
        bad = self.tmp / "start.nsp"
        for at in range(start, start + 0x3000, 0xC1):
            bad.write_bytes(data[:at] + bytes([data[at] ^ 1]) + data[at + 1:])
            with self.subTest(at - start):
                self.both("nup", "0100aaaa0000c000", bad, out="out")

    def test_keys_files_of_every_kind(self) -> None:
        """Keys with other spaces and letter case, damaged, missing, twice and derived from master keys, and a title.keys beside them"""
        rnd = random.Random(1427)
        lines = [s for s in (self.dumps / "prod.keys").read_text().split("\n") if "=" in s]
        more = [f"master_key_{g:02x} = {rnd.randbytes(16).hex()}" for g in (0, 1, 31, 32)]
        more += [f"{n} = {rnd.randbytes(16).hex()}" for n in ("key_area_key_application_source", "key_area_key_system_source", "aes_kek_generation_source",
                                                            "aes_key_generation_source", "titlekek_source")]
        folder = self.tmp / "keys"
        folder.mkdir()
        good = 0
        for i in range(120):
            now = [s for s in lines if rnd.random() < 0.93] + rnd.sample(more, rnd.randrange(len(more)))
            for _ in range(rnd.randrange(3)):
                k = rnd.randrange(len(now))
                name, _, key = now[k].partition("=")
                now[k] = rnd.choice((f"  {name}={key.strip().upper()} \r", f"{name}={key[:-1]}", f"{name}=+{key.strip()[1:]}", f"{name}{key}", f"# {now[k]}",
                                     f"{name}={key}\n{name}={rnd.randbytes(16).hex()}", f"\t{name}\t= {key}\v", f"{name.upper()}={key}"))
            rnd.shuffle(now)
            (folder / "prod.keys").write_bytes("\n".join(now).encode() + rnd.choice((b"", b"\n", b"\xff\xfe\n")))
            (folder / "title.keys").write_text(f"{rnd.randbytes(16).hex()} = {rnd.randbytes(16).hex()}\nnothing\n")
            with self.subTest(i):
                good += not self.both("nup", "0100aaaa0000c000", self.dumps / rnd.choice(("plain-base.nsp", "dlc1.nsp")), out="out", keys=folder / "prod.keys")
        self.assertGreater(good, 20)
        self.both("probe", self.dumps / "plain-base.nsp", keys=folder / "none.keys")

    @staticmethod
    def damage(rnd: random.Random, data: bytearray) -> None:
        places = [(0, 0x400), (0, len(data))]
        if data[:4] == b"PFS0":
            count, names = struct.unpack("<II", data[4:12])
            for i in range(min(count, 16)):
                off, size = struct.unpack("<QQ", data[0x10 + 0x18 * i:0x20 + 0x18 * i].ljust(16, b"\0"))
                off += 0x10 + 0x18 * count + names
                # an NCA's header, a compressed one's tables, the hash levels and tables at its end
                places += [(off, 0xC00), (off + 0xC00, 0x3400), (off + 0x4000, 0x4200), (off + max(0, size - 0x9000), 0x9000)]
        at, size = rnd.choice(places)
        at = min(len(data) - 8, at + rnd.randrange(size))
        if rnd.random() < 0.7:
            data[at] ^= 1 << rnd.randrange(8)
        else:
            word = rnd.choice((0, 1, 1 << 63, (1 << 64) - 1, len(data), rnd.getrandbits(64), rnd.getrandbits(32)))
            data[at & ~7:(at & ~7) + 8] = struct.pack("<Q", word)


if __name__ == "__main__":
    unittest.main()
