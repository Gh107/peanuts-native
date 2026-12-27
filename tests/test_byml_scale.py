# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Synthetic unit tests for packer/byml_scale.py (zero game data)."""

from __future__ import annotations

import math
import random
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "packer"))

import byml_scale  # noqa: E402

try:
    ZSTD = byml_scale.load_zstd()
except byml_scale.Error:
    ZSTD = None


def _pad4(data: bytes) -> bytes:
    return data + b"\x00" * (-len(data) % 4)


class SyntheticBymlWriter:
    """Minimal synthetic BYML v2..v7 writer supporting little- and big-endian output."""

    def __init__(self, keys: list[str], version: int = 7, big_endian: bool = False) -> None:
        self.keys = sorted(keys)
        self.version = version
        self.end = ">" if big_endian else "<"
        self.magic = b"BY" if big_endian else b"YB"

        node_head = self._node_header(0xC2, len(self.keys))
        offs: list[int] = []
        strs = bytearray()
        base = 4 + 4 * (len(self.keys) + 1)
        for key in self.keys:
            offs.append(base + len(strs))
            strs += key.encode("utf-8") + b"\x00"
        offs.append(base + len(strs))
        kt = node_head + struct.pack(f"{self.end}{len(offs)}I", *offs) + bytes(strs)
        self.buf = bytearray(16) + _pad4(kt)

    def _node_header(self, node_type: int, count: int) -> bytes:
        if self.end == "<":
            return struct.pack("<I", node_type | (count << 8))
        return struct.pack(">I", (node_type << 24) | count)

    def _append(self, raw: bytes) -> int:
        at = len(self.buf)
        self.buf += _pad4(raw)
        return at

    def f32_u32(self, value: float) -> int:
        return struct.unpack(f"{self.end}I", struct.pack(f"{self.end}f", value))[0]

    def dict_node(self, items: list[tuple[str, int, int]]) -> int:
        byteorder = "big" if self.end == ">" else "little"
        items_sorted = sorted(items, key=lambda item: self.keys.index(item[0]))
        parts = [self._node_header(0xC1, len(items_sorted))]
        for key, val_type, val_u32 in items_sorted:
            key_idx = self.keys.index(key)
            parts.append(key_idx.to_bytes(3, byteorder))
            parts.append(bytes((val_type,)))
            parts.append(struct.pack(f"{self.end}I", val_u32))
        return self._append(b"".join(parts))

    def array_node(self, items: list[tuple[int, int]]) -> int:
        types = _pad4(bytes(val_type for val_type, _ in items))
        values = b"".join(struct.pack(f"{self.end}I", val_u32) for _, val_u32 in items)
        return self._append(self._node_header(0xC0, len(items)) + types + values)

    def hashdict_node(self, items: list[tuple[int, int, int]]) -> int:
        pairs = b"".join(struct.pack(f"{self.end}II", h, val_u32) for h, _, val_u32 in items)
        types = _pad4(bytes(val_type for _, val_type, _ in items))
        return self._append(self._node_header(0x20, len(items)) + pairs + types)

    def finish(self, root_off: int) -> bytes:
        struct.pack_into(f"{self.end}2sHIII", self.buf, 0, self.magic, self.version, 16, 0, root_off)
        return bytes(self.buf)


def _read_byml_dict_values(data: bytes) -> dict[str, object]:
    """Decode synthetic test BYML dicts/arrays/scalars back to Python values."""
    end = "<" if data[:2] == b"YB" else ">"
    byteorder = "little" if end == "<" else "big"
    _ver, key_off, _str_off, root_off = struct.unpack_from(f"{end}HIII", data, 2)

    def node_head(off: int) -> tuple[int, int]:
        word = struct.unpack_from(f"{end}I", data, off)[0]
        return (word & 0xFF, word >> 8) if end == "<" else ((word >> 24) & 0xFF, word & 0xFFFFFF)

    keys: list[str] = []
    if key_off:
        _t, n = node_head(key_off)
        offs = struct.unpack_from(f"{end}{n + 1}I", data, key_off + 4)
        for o in offs[:-1]:
            nul = data.index(b"\x00", key_off + o)
            keys.append(data[key_off + o : nul].decode("utf-8"))

    def decode(off: int) -> object:
        t, n = node_head(off)
        if t == 0xC1:
            out: dict[str, object] = {}
            for i in range(n):
                e = off + 4 + 8 * i
                ki = int.from_bytes(data[e : e + 3], byteorder)
                vt = data[e + 3]
                vu = struct.unpack_from(f"{end}I", data, e + 4)[0]
                out[keys[ki]] = decode_val(vt, vu)
            return out
        if t == 0xC0:
            vo = off + 4 + ((n + 3) & ~3)
            return [decode_val(data[off + 4 + i], struct.unpack_from(f"{end}I", data, vo + 4 * i)[0]) for i in range(n)]
        if t == 0x20:
            out_h: dict[str, object] = {}
            for i in range(n):
                h, vu = struct.unpack_from(f"{end}II", data, off + 4 + 8 * i)
                vt = data[off + 4 + 8 * n + i]
                out_h[f"{h:#x}"] = decode_val(vt, vu)
            return out_h
        raise AssertionError(f"unexpected node type {t:#x}")

    def decode_val(vt: int, vu: int) -> object:
        if vt in (0xC0, 0xC1, 0x20):
            return decode(vu)
        if vt == 0xD2:
            return struct.unpack(f"{end}f", struct.pack(f"{end}I", vu))[0]
        if vt == 0xD1:
            return struct.unpack(f"{end}i", struct.pack(f"{end}I", vu))[0]
        if vt == 0xD0:
            return bool(vu)
        if vt == 0xA0:
            return vu
        return (vt, vu)

    res = decode(root_off)
    assert isinstance(res, dict)
    return res


def _build_sarc(members: list[tuple[str, bytes]], big_endian: bool = False) -> bytes:
    end = ">" if big_endian else "<"
    bom = 0xFEFF
    names = bytearray()
    entries: list[tuple[int, int, int]] = []
    payload = bytearray()
    for name, body in members:
        while len(payload) % 8:
            payload += b"\x00"
        entries.append((len(names) // 4, len(payload), len(payload) + len(body)))
        payload += body
        names += _pad4(name.encode("utf-8") + b"\x00")
    sfat = b"SFAT" + struct.pack(f"{end}HHI", 12, len(members), 0x65) + b"".join(
        struct.pack(f"{end}IIII", i, 0x01000000 | no, s, e) for i, (no, s, e) in enumerate(entries)
    )
    sfnt = b"SFNT" + struct.pack(f"{end}HH", 8, 0) + bytes(names)
    doff = 0x14 + len(sfat) + len(sfnt)
    doff += -doff % 0x10
    head = b"SARC" + struct.pack(f"{end}HHIIHH", 0x14, bom, doff + len(payload), doff, 0x100, 0)
    header_block = head + sfat + sfnt
    return header_block + b"\x00" * (doff - len(header_block)) + bytes(payload)


def _train_synthetic_dict() -> bytes:
    assert ZSTD is not None
    rng = random.Random(11)
    tokens = [b"YB", b"SARC", b"TurfDensity", b"TurfPatchDensity", b"OtherParam", b"\x00\x00\x80\x3f", b"Layer"]
    samples = [b"".join(rng.choice(tokens) for _ in range(rng.randint(40, 240))) for _ in range(300)]
    if ZSTD.backend == "stdlib":
        return ZSTD.mod.train_dict(samples, 4096).dict_content
    return ZSTD.mod.train_dictionary(4096, samples).as_bytes()


def _make_fake_zsdic_blob(dict_id: int) -> bytes:
    return byml_scale.DICT_MAGIC + struct.pack("<I", dict_id) + b"\x00" * 56


class BymlScaleTests(unittest.TestCase):
    def test_plain_byml_scaling_and_clamping(self) -> None:
        w = SyntheticBymlWriter(
            ["TurfBaseDensity", "TurfEdgeDensity", "TurfHighDensity", "UnrelatedFloat", "TurfFlag", "TurfCount", "TurfNameIdx"],
            version=7,
        )
        root = w.dict_node(
            [
                ("TurfBaseDensity", 0xD2, w.f32_u32(1.0)),
                ("TurfEdgeDensity", 0xD2, w.f32_u32(0.1)),
                ("TurfHighDensity", 0xD2, w.f32_u32(5.0)),
                ("UnrelatedFloat", 0xD2, w.f32_u32(2.5)),
                ("TurfFlag", 0xD0, 1),
                ("TurfCount", 0xD1, 7),
                ("TurfNameIdx", 0xA0, 3),
            ]
        )
        src = w.finish(root)

        out, stats = byml_scale.scale_payload(
            src,
            ("Turf*Density",),
            pct=50.0,
            min_val=0.2,
            max_val=1.5,
            label="sample.bgyml",
        )
        self.assertEqual(len(out), len(src))
        self.assertEqual(stats, {"members_scanned": 1, "byml_files_modified": 1, "floats_scaled": 3})

        got = _read_byml_dict_values(out)
        self.assertAlmostEqual(float(got["TurfBaseDensity"]), 0.5, places=6)
        self.assertAlmostEqual(float(got["TurfEdgeDensity"]), 0.2, places=6)
        self.assertAlmostEqual(float(got["TurfHighDensity"]), 1.5, places=6)
        self.assertAlmostEqual(float(got["UnrelatedFloat"]), 2.5, places=6)
        self.assertIs(got["TurfFlag"], True)
        self.assertEqual(got["TurfCount"], 7)
        self.assertEqual(got["TurfNameIdx"], 3)

    def test_nested_arrays_dicts_shared_node_and_v2_big_endian(self) -> None:
        for version, big_endian in ((2, False), (7, False), (2, True), (7, True)):
            with self.subTest(version=version, big_endian=big_endian):
                w = SyntheticBymlWriter(
                    ["LayerList", "TurfNearDensity", "TurfFarDensity", "SpecialValue", "Group"],
                    version=version,
                    big_endian=big_endian,
                )
                shared = w.dict_node([("TurfNearDensity", 0xD2, w.f32_u32(2.0))])
                leaf_b = w.dict_node(
                    [
                        ("TurfFarDensity", 0xD2, w.f32_u32(4.0)),
                        ("SpecialValue", 0xD2, w.f32_u32(math.nan)),
                    ]
                )
                arr = w.array_node([(0xC1, shared), (0xC1, leaf_b)])
                group = w.dict_node([("LayerList", 0xC0, arr)])
                if version == 7:
                    hmap = w.hashdict_node([(0x11223344, 0xC1, shared), (0x55667788, 0xC1, group)])
                    root = w.dict_node([("Group", 0x20, hmap)])
                else:
                    root = w.dict_node([("Group", 0xC1, group), ("LayerList", 0xC0, w.array_node([(0xC1, shared)]))])

                src = w.finish(root)
                out, stats = byml_scale.scale_payload(
                    src,
                    ("Turf*Density", "SpecialValue"),
                    pct=25.0,
                    label=f"nested_v{version}.byml",
                )
                self.assertEqual(stats["floats_scaled"], 2)
                got = _read_byml_dict_values(out)
                if version == 7:
                    shared_dec = got["Group"]["0x11223344"]  # type: ignore[index]
                    leaf_b_dec = got["Group"]["0x55667788"]["LayerList"][1]  # type: ignore[index]
                else:
                    shared_dec = got["LayerList"][0]  # type: ignore[index]
                    leaf_b_dec = got["Group"]["LayerList"][1]  # type: ignore[index]
                self.assertAlmostEqual(float(shared_dec["TurfNearDensity"]), 0.5, places=6)
                self.assertAlmostEqual(float(leaf_b_dec["TurfFarDensity"]), 1.0, places=6)
                self.assertTrue(math.isnan(float(leaf_b_dec["SpecialValue"])))

    def test_pct_100_byte_exact_idempotence(self) -> None:
        w = SyntheticBymlWriter(["TurfDensity", "NegZero"], version=7)
        root = w.dict_node(
            [
                ("TurfDensity", 0xD2, w.f32_u32(0.75)),
                ("NegZero", 0xD2, w.f32_u32(-0.0)),
            ]
        )
        byml = w.finish(root)
        out_byml, stats_byml = byml_scale.scale_payload(byml, ("Turf*", "NegZero"), pct=100.0, label="idemp.byml")
        self.assertEqual(out_byml, byml)
        self.assertEqual(stats_byml, {"members_scanned": 1, "byml_files_modified": 0, "floats_scaled": 0})

        sarc = _build_sarc([("a/raw.bin", b"RAWDATA!" * 8), ("b/test.bgyml", byml)])
        out_sarc, stats_sarc = byml_scale.scale_payload(sarc, ("Turf*", "NegZero"), pct=100.0, label="idemp.sarc")
        self.assertEqual(out_sarc, sarc)
        self.assertEqual(stats_sarc, {"members_scanned": 2, "byml_files_modified": 0, "floats_scaled": 0})

    def test_sarc_roundtrip_le_and_be_preserves_other_members(self) -> None:
        for big_endian in (False, True):
            with self.subTest(big_endian=big_endian):
                w = SyntheticBymlWriter(["TurfDensity", "KeepFloat"], version=7, big_endian=big_endian)
                byml = w.finish(
                    w.dict_node(
                        [
                            ("TurfDensity", 0xD2, w.f32_u32(1.6)),
                            ("KeepFloat", 0xD2, w.f32_u32(3.25)),
                        ]
                    )
                )
                first = bytes(range(64))
                last = b"TAIL-MARKER-1234" * 3
                sarc = _build_sarc(
                    [("first.bin", first), ("nested/cfg.bgyml", byml), ("last.bin", last)],
                    big_endian=big_endian,
                )
                out, stats = byml_scale.scale_payload(sarc, ("Turf*",), pct=50.0, label="pack.sarc")
                self.assertEqual(len(out), len(sarc))
                self.assertEqual(stats, {"members_scanned": 3, "byml_files_modified": 1, "floats_scaled": 1})

                orig_m = byml_scale.sarc_members(sarc, "orig")
                new_m = byml_scale.sarc_members(out, "new")
                self.assertEqual(orig_m, new_m)
                self.assertEqual(out[new_m[0][1] : new_m[0][2]], first)
                self.assertEqual(out[new_m[2][1] : new_m[2][2]], last)
                dec = _read_byml_dict_values(out[new_m[1][1] : new_m[1][2]])
                self.assertAlmostEqual(float(dec["TurfDensity"]), 0.8, places=6)
                self.assertAlmostEqual(float(dec["KeepFloat"]), 3.25, places=6)

    def test_zsdic_selection_matches_dict_id(self) -> None:
        blob_4 = _make_fake_zsdic_blob(4)
        blob_9 = _make_fake_zsdic_blob(9)
        entries = [("zs.zsdic", 9, blob_9), ("pack.zsdic", 4, blob_4)]

        did, got = byml_scale.select_zsdic(entries, frame_dict_id=4, dict_index=4)
        self.assertEqual(did, 4)
        self.assertEqual(got, blob_4)

        did_auto, got_auto = byml_scale.select_zsdic(entries, frame_dict_id=4)
        self.assertEqual((did_auto, got_auto), (4, blob_4))

        did_name, got_name = byml_scale.select_zsdic(entries, frame_dict_id=4, dict_name="pack.zsdic")
        self.assertEqual((did_name, got_name), (4, blob_4))

        with self.assertRaises(byml_scale.Error):
            byml_scale.select_zsdic(entries, frame_dict_id=4, dict_index=99)

    def test_cli_end_to_end_plain_sarc_and_byml(self) -> None:
        tool = str(REPO / "packer" / "byml_scale.py")
        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            w = SyntheticBymlWriter(["TurfDensity", "Other"], version=7)
            byml = w.finish(w.dict_node([("TurfDensity", 0xD2, w.f32_u32(2.0)), ("Other", 0xD2, w.f32_u32(1.0))]))
            sarc = _build_sarc([("a.bin", b"XYZ"), ("m.bgyml", byml)])

            in_sarc = td / "in.pack"
            out_sarc = td / "out" / "scaled.pack"
            in_sarc.write_bytes(sarc)

            res = subprocess.run(
                [
                    sys.executable,
                    tool,
                    "--archive",
                    str(in_sarc),
                    "--key-glob",
                    "Turf*",
                    "--pct",
                    "50",
                    "--out",
                    str(out_sarc),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
            self.assertIn("members_scanned=2 byml_files_modified=1 floats_scaled=1", res.stdout)
            m = byml_scale.sarc_members(out_sarc.read_bytes(), "out")
            dec = _read_byml_dict_values(out_sarc.read_bytes()[m[1][1] : m[1][2]])
            self.assertAlmostEqual(float(dec["TurfDensity"]), 1.0, places=6)
            self.assertAlmostEqual(float(dec["Other"]), 1.0, places=6)

            in_byml = td / "single.byml"
            out_byml = td / "single_out.byml"
            in_byml.write_bytes(byml)
            res2 = subprocess.run(
                [
                    sys.executable,
                    tool,
                    "--archive",
                    str(in_byml),
                    "--key-glob",
                    "Turf*",
                    "--pct",
                    "100",
                    "--out",
                    str(out_byml),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res2.returncode, 0, res2.stderr + res2.stdout)
            self.assertEqual(out_byml.read_bytes(), byml)

    @unittest.skipUnless(ZSTD is not None, "no zstd module (compression.zstd, backports.zstd, or zstandard)")
    def test_zstd_plain_and_zsdic_roundtrip(self) -> None:
        assert ZSTD is not None
        dict_bytes = _train_synthetic_dict()
        dict_id = struct.unpack_from("<I", dict_bytes, 4)[0]
        zd = ZSTD.make_dict(dict_bytes)

        w = SyntheticBymlWriter(["TurfPatchDensity", "OtherDensity"], version=7)
        byml = w.finish(
            w.dict_node(
                [
                    ("TurfPatchDensity", 0xD2, w.f32_u32(4.0)),
                    ("OtherDensity", 0xD2, w.f32_u32(3.0)),
                ]
            )
        )
        sarc = _build_sarc([("pad.bin", b"A" * 512), ("World/Turf.bgyml", byml)])

        with tempfile.TemporaryDirectory() as tmp:
            td = Path(tmp)
            # Plain zstd
            plain_in = td / "plain.pack.zs"
            plain_out = td / "plain_out.pack.zs"
            plain_in.write_bytes(ZSTD.compress(sarc, level=3, content_size_flag=True, checksum_flag=False, dict_id_flag=False))
            stats = byml_scale.process_file(plain_in, plain_out, ["Turf*"], pct=50.0, level=3)
            self.assertEqual(stats, {"members_scanned": 2, "byml_files_modified": 1, "floats_scaled": 1})
            plain_dec = ZSTD.decompress(plain_out.read_bytes())
            self.assertEqual(len(plain_dec), len(sarc))
            pm = byml_scale.sarc_members(plain_dec, "plain_out")
            self.assertAlmostEqual(float(_read_byml_dict_values(plain_dec[pm[1][1] : pm[1][2]])["TurfPatchDensity"]), 2.0, places=6)

            # ZsDic dictionary zstd
            zsdic_path = td / "ZsDic.pack.zs"
            zsdic_sarc = _build_sarc([("zs.zsdic", _make_fake_zsdic_blob(dict_id + 1)), ("pack.zsdic", dict_bytes)])
            zsdic_path.write_bytes(ZSTD.compress(zsdic_sarc, level=3, content_size_flag=True, checksum_flag=False, dict_id_flag=False))

            dic_in = td / "dic.pack.zs"
            dic_out = td / "dic_out.pack.zs"
            dic_in.write_bytes(
                ZSTD.compress(sarc, level=3, content_size_flag=True, checksum_flag=True, dict_id_flag=True, zdict=zd)
            )
            stats2 = byml_scale.process_file(
                dic_in,
                dic_out,
                ["Turf*Density"],
                pct=25.0,
                zsdic_path=zsdic_path,
                dict_index=dict_id,
                level=3,
            )
            self.assertEqual(stats2, {"members_scanned": 2, "byml_files_modified": 1, "floats_scaled": 1})
            head = byml_scale.frame_header(dic_out.read_bytes())
            self.assertEqual(head["dict_id"], dict_id)
            self.assertEqual(head["checksum"], 1)
            self.assertEqual(head["content_size"], len(sarc))
            dic_dec = ZSTD.decompress(dic_out.read_bytes(), zdict=zd)
            dm = byml_scale.sarc_members(dic_dec, "dic_out")
            dec = _read_byml_dict_values(dic_dec[dm[1][1] : dm[1][2]])
            self.assertAlmostEqual(float(dec["TurfPatchDensity"]), 1.0, places=6)
            self.assertAlmostEqual(float(dec["OtherDensity"]), 3.0, places=6)


if __name__ == "__main__":
    unittest.main()
