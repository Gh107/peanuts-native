#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Generic BYML float-scaling overlay tool for SARC packs and standalone BYML files.

Decompresses an optional zstd wrapper (plain or with a dictionary from a ZsDic SARC),
scans BYML members (little-endian YB or big-endian BY, versions 2..7), and scales inline
T_FLOAT (0xD2) values whose dictionary key matches one or more fnmatch globs in place.
Member byte lengths, offsets, alignment, and decompressed archive size are preserved.

Usage:
  byml_scale.py --archive <input> [--zsdic <ZsDic.pack.zs> [--dict-index N | --dict-name NAME]]
                --key-glob <pattern> [--key-glob ...] --pct <float>
                [--min-val <float>] [--max-val <float>] [--level 19] --out <output>
"""

from __future__ import annotations

import argparse
import fnmatch
import math
import os
import struct
import sys
from pathlib import Path
from typing import Any

ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
DICT_MAGIC = b"\x37\xa4\x30\xec"
BYML_MAGICS = (b"YB", b"BY")
SARC_MAGIC = b"SARC"

T_ARRAY = 0xC0
T_DICT = 0xC1
T_STRING_TABLE = 0xC2
T_HASH_DICT = 0x20
T_FLOAT = 0xD2

MAX_BYML_DEPTH = 256
DEFAULT_LEVEL = 19


class Error(Exception):
    """Raised when input validation, parsing, or compression checks fail."""


class _ZstdAdapter:
    """Thin wrapper over compression.zstd / backports.zstd or zstandard."""

    def __init__(self, backend: str, mod: Any) -> None:
        self.backend = backend
        self.mod = mod

    def make_dict(self, data: bytes) -> Any:
        if self.backend == "stdlib":
            return self.mod.ZstdDict(data)
        return self.mod.ZstdCompressionDict(data)

    def decompress(self, raw: bytes, zdict: Any = None) -> bytes:
        if self.backend == "stdlib":
            return self.mod.decompress(raw, zstd_dict=zdict) if zdict is not None else self.mod.decompress(raw)
        dec = self.mod.ZstdDecompressor(dict_data=zdict) if zdict is not None else self.mod.ZstdDecompressor()
        return dec.decompress(raw)

    def compress(
        self,
        data: bytes,
        level: int,
        content_size_flag: bool,
        checksum_flag: bool,
        dict_id_flag: bool,
        zdict: Any = None,
    ) -> bytes:
        if self.backend == "stdlib":
            param = self.mod.CompressionParameter
            opts = {
                int(param.compression_level): level,
                int(param.content_size_flag): int(content_size_flag),
                int(param.checksum_flag): int(checksum_flag),
                int(param.dict_id_flag): int(dict_id_flag),
            }
            if zdict is not None:
                return self.mod.compress(data, options=opts, zstd_dict=zdict)
            return self.mod.compress(data, options=opts)
        comp = self.mod.ZstdCompressor(
            level=level,
            dict_data=zdict,
            write_content_size=content_size_flag,
            write_checksum=checksum_flag,
            write_dict_id=dict_id_flag,
        )
        return comp.compress(data)


def load_zstd() -> _ZstdAdapter:
    """Return an available zstd backend (compression.zstd, backports.zstd, or zstandard)."""
    try:
        from compression import zstd as mod  # type: ignore[import-not-found]

        return _ZstdAdapter("stdlib", mod)
    except ImportError:
        pass
    try:
        from backports import zstd as mod  # type: ignore[import-not-found]

        return _ZstdAdapter("stdlib", mod)
    except ImportError:
        pass
    try:
        import zstandard as mod  # type: ignore[import-not-found]

        return _ZstdAdapter("zstandard", mod)
    except ImportError:
        raise Error(
            f"Python {sys.version_info[0]}.{sys.version_info[1]} has no zstd module "
            "(requires compression.zstd in Python 3.14+, backports.zstd, or zstandard)"
        ) from None


def is_zstd_input(raw: bytes, path: Path) -> bool:
    """Return True if raw starts with zstd magic or path ends with .zs/.zst."""
    if raw[:4] == ZSTD_MAGIC:
        return True
    lower = path.name.lower()
    return lower.endswith((".zs", ".zst"))


def frame_header(data: bytes) -> dict[str, Any]:
    """Parse a zstd frame header into dict_id, content_size, checksum, single."""
    if len(data) < 6 or data[:4] != ZSTD_MAGIC:
        raise Error("not a zstd frame")
    fhd = data[4]
    single = (fhd >> 5) & 1
    did_n = (0, 1, 2, 4)[fhd & 3]
    fcs_n = (single, 2, 4, 8)[fhd >> 6]
    off = 5 + (0 if single else 1)
    if off + did_n + fcs_n > len(data):
        raise Error("truncated zstd frame header")
    did = int.from_bytes(data[off : off + did_n], "little")
    off += did_n
    fcs = (
        int.from_bytes(data[off : off + fcs_n], "little") + (256 if fcs_n == 2 else 0)
        if fcs_n
        else None
    )
    return {
        "dict_id": did,
        "content_size": fcs,
        "checksum": (fhd >> 2) & 1,
        "single": single,
    }


def sarc_members(data: bytes, label: str = "archive") -> list[tuple[str, int, int]]:
    """Return [(name, abs_start, abs_end)] for a little-endian or big-endian SARC."""
    if len(data) < 0x14 or data[:4] != SARC_MAGIC:
        raise Error(f"{label}: not a SARC")
    bom_bytes = data[6:8]
    if bom_bytes == b"\xff\xfe":
        end = "<"
    elif bom_bytes == b"\xfe\xff":
        end = ">"
    else:
        raise Error(f"{label}: invalid SARC byte-order mark {bom_bytes.hex()}")
    hl, _bom, size, doff = struct.unpack_from(f"{end}HHII", data, 4)
    if hl < 0x14 or hl + 12 > len(data):
        raise Error(f"{label}: invalid SARC header length {hl:#x}")
    if size != len(data):
        raise Error(f"{label}: SARC header declares {size} bytes, got {len(data)}")
    if doff > len(data):
        raise Error(f"{label}: SARC data offset {doff:#x} exceeds size {len(data):#x}")
    if data[hl : hl + 4] != b"SFAT":
        raise Error(f"{label}: missing SFAT section")
    sfat_hl, count = struct.unpack_from(f"{end}HH", data, hl + 4)
    if sfat_hl < 12:
        raise Error(f"{label}: invalid SFAT header length {sfat_hl:#x}")
    entries_off = hl + sfat_hl
    names_off = entries_off + 16 * count
    if names_off + 8 > len(data):
        raise Error(f"{label}: truncated SFAT table")
    if data[names_off : names_off + 4] != b"SFNT":
        raise Error(f"{label}: missing SFNT section")
    names_base = names_off + 8
    data_len = len(data) - doff
    out: list[tuple[str, int, int]] = []
    for i in range(count):
        _name_hash, attr, rel_s, rel_e = struct.unpack_from(f"{end}IIII", data, entries_off + 16 * i)
        if not (rel_s <= rel_e <= data_len):
            raise Error(f"{label}: member {i} out of bounds ({rel_s:#x}..{rel_e:#x}, data {data_len:#x})")
        name = ""
        if attr >> 24:
            str_off = names_base + (attr & 0xFFFFFF) * 4
            if str_off >= len(data):
                raise Error(f"{label}: member {i} name offset out of bounds")
            nul = data.find(b"\x00", str_off)
            if nul == -1:
                raise Error(f"{label}: member {i} name is not NUL-terminated")
            name = data[str_off:nul].decode("utf-8", "replace")
        out.append((name, doff + rel_s, doff + rel_e))
    return out


def load_zsdic_entries(
    zsdic_path: Path,
    z: _ZstdAdapter,
) -> list[tuple[str, int, bytes]]:
    """Return [(member_name, dict_id, dict_bytes)] from a ZsDic SARC (plain or zstd-compressed)."""
    raw = zsdic_path.read_bytes()
    data = z.decompress(raw) if is_zstd_input(raw, zsdic_path) else raw
    entries: list[tuple[str, int, bytes]] = []
    for name, s, e in sarc_members(data, str(zsdic_path)):
        if e - s >= 8 and data[s : s + 4] == DICT_MAGIC:
            dict_id = struct.unpack_from("<I", data, s + 4)[0]
            entries.append((name, dict_id, data[s:e]))
    if not entries:
        raise Error(f"{zsdic_path}: no zstd dictionaries found")
    return entries


def select_zsdic(
    entries: list[tuple[str, int, bytes]],
    frame_dict_id: int,
    dict_index: int | None = None,
    dict_name: str | None = None,
    label: str = "ZsDic",
) -> tuple[int, bytes]:
    """Pick a dictionary matching scene_res.py semantics (dict_id lookup for --dict-index)."""
    if dict_index is not None and dict_name is not None:
        raise Error("cannot pass both --dict-index and --dict-name")
    available = ", ".join(f"{name}(id={did})" for name, did, _ in entries)
    if dict_name is not None:
        hits = [e for e in entries if e[0] == dict_name]
        if not hits:
            hits = [e for e in entries if e[0].rsplit("/", 1)[-1] == dict_name]
        if len(hits) != 1:
            raise Error(f"{label}: --dict-name {dict_name!r} matched {len(hits)} entries (available: {available})")
        _nm, did, blob = hits[0]
        if frame_dict_id and did != frame_dict_id:
            raise Error(f"{label}: dictionary {dict_name!r} has ID {did}, but archive frame requires ID {frame_dict_id}")
        return did, blob
    target_id = dict_index if dict_index is not None else frame_dict_id
    if target_id == 0:
        raise Error(f"{label}: archive frame uses no dictionary (dict_id=0); pass --dict-index/--dict-name only for dictionary frames")
    hits = [e for e in entries if e[1] == target_id]
    if len(hits) != 1:
        raise Error(f"{label}: dictionary ID {target_id} matched {len(hits)} entries (available: {available})")
    if frame_dict_id and target_id != frame_dict_id:
        raise Error(f"{label}: requested dictionary ID {target_id}, but archive frame requires ID {frame_dict_id}")
    return hits[0][1], hits[0][2]


def is_byml_bytes(data: bytes | bytearray | memoryview) -> bool:
    """Return True if data begins with a supported BYML magic and version (2..7)."""
    if len(data) < 16:
        return False
    magic = bytes(data[:2])
    if magic not in BYML_MAGICS:
        return False
    end = "<" if magic == b"YB" else ">"
    version = struct.unpack_from(f"{end}H", data, 2)[0]
    return 2 <= version <= 7


def _byml_header(data: bytes | bytearray, off_start: int, off_end: int, label: str) -> tuple[str, int, int, int]:
    size = off_end - off_start
    if size < 16:
        raise Error(f"{label}: BYML truncated ({size} bytes)")
    magic = bytes(data[off_start : off_start + 2])
    if magic == b"YB":
        end = "<"
    elif magic == b"BY":
        end = ">"
    else:
        raise Error(f"{label}: invalid BYML magic {magic!r}")
    version, key_off, _str_off, root_off = struct.unpack_from(f"{end}HIII", data, off_start + 2)
    if not 2 <= version <= 7:
        raise Error(f"{label}: unsupported BYML version {version}")
    if key_off >= size and key_off != 0:
        raise Error(f"{label}: BYML key table offset {key_off:#x} out of bounds ({size:#x})")
    if root_off >= size and root_off != 0:
        raise Error(f"{label}: BYML root offset {root_off:#x} out of bounds ({size:#x})")
    return end, version, key_off, root_off


def _read_u24_count(data: bytes | bytearray, pos: int, end: str) -> tuple[int, int]:
    word = struct.unpack_from(f"{end}I", data, pos)[0]
    if end == "<":
        return word & 0xFF, word >> 8
    return (word >> 24) & 0xFF, word & 0xFFFFFF


def _read_key_table(data: bytes | bytearray, off_start: int, off_end: int, key_off: int, end: str, label: str) -> list[str]:
    if key_off == 0:
        return []
    size = off_end - off_start
    abs_off = off_start + key_off
    if key_off + 4 > size:
        raise Error(f"{label}: BYML key table header out of bounds")
    node_type, count = _read_u24_count(data, abs_off, end)
    if node_type != T_STRING_TABLE:
        raise Error(f"{label}: expected string table {T_STRING_TABLE:#x} at {key_off:#x}, got {node_type:#x}")
    if key_off + 4 + 4 * (count + 1) > size:
        raise Error(f"{label}: BYML key table offset array out of bounds")
    rel_offs = struct.unpack_from(f"{end}{count + 1}I", data, abs_off + 4)
    keys: list[str] = []
    for i in range(count):
        s_rel = rel_offs[i]
        if key_off + s_rel >= size:
            raise Error(f"{label}: BYML key {i} offset out of bounds")
        s_abs = abs_off + s_rel
        nul = data.find(b"\x00", s_abs, off_end)
        if nul == -1:
            raise Error(f"{label}: BYML key {i} is not NUL-terminated")
        keys.append(bytes(data[s_abs:nul]).decode("utf-8", "replace"))
    return keys


def _key_matches(key: str, globs: tuple[str, ...]) -> bool:
    return any(fnmatch.fnmatchcase(key, g) for g in globs)


def _scale_float_in_place(
    buf: bytearray,
    abs_pos: int,
    end: str,
    pct: float,
    min_val: float | None,
    max_val: float | None,
) -> bool:
    """Scale a single 32-bit float word in place. Return True if bytes changed."""
    old_bytes = bytes(buf[abs_pos : abs_pos + 4])
    val = struct.unpack(f"{end}f", old_bytes)[0]
    if not math.isfinite(val):
        return False
    if pct == 100.0 and min_val is None and max_val is None:
        return False
    new_val = val * (pct / 100.0)
    if min_val is not None and new_val < min_val:
        new_val = min_val
    if max_val is not None and new_val > max_val:
        new_val = max_val
    if not math.isfinite(new_val):
        return False
    new_bytes = struct.pack(f"{end}f", new_val)
    if not math.isfinite(struct.unpack(f"{end}f", new_bytes)[0]):
        return False
    if new_bytes == old_bytes:
        return False
    buf[abs_pos : abs_pos + 4] = new_bytes
    return True


def scale_byml_region(
    buf: bytearray,
    off_start: int,
    off_end: int,
    globs: tuple[str, ...],
    pct: float,
    min_val: float | None,
    max_val: float | None,
    label: str,
    scaled_abs_offsets: set[int] | None = None,
) -> int:
    """Scale matching inline T_FLOAT values inside buf[off_start:off_end]. Return count scaled."""
    end, _version, key_off, root_off = _byml_header(buf, off_start, off_end, label)
    if root_off == 0:
        return 0
    keys = _read_key_table(buf, off_start, off_end, key_off, end, label)
    size = off_end - off_start
    byteorder = "little" if end == "<" else "big"
    seen_nodes: set[int] = set()
    if scaled_abs_offsets is None:
        scaled_abs_offsets = set()
    scaled_count = 0

    stack: list[tuple[int, int]] = [(root_off, 0)]
    while stack:
        rel_off, depth = stack.pop()
        if depth > MAX_BYML_DEPTH:
            raise Error(f"{label}: BYML nesting exceeds {MAX_BYML_DEPTH}")
        if rel_off in seen_nodes:
            continue
        if rel_off + 4 > size:
            raise Error(f"{label}: BYML node offset {rel_off:#x} out of bounds")
        seen_nodes.add(rel_off)
        abs_off = off_start + rel_off
        node_type, count = _read_u24_count(buf, abs_off, end)

        if node_type == T_DICT:
            if rel_off + 4 + 8 * count > size:
                raise Error(f"{label}: BYML dict at {rel_off:#x} out of bounds")
            for i in range(count):
                e_abs = abs_off + 4 + 8 * i
                key_idx = int.from_bytes(buf[e_abs : e_abs + 3], byteorder)
                val_type = buf[e_abs + 3]
                val_abs = e_abs + 4
                val_u32 = struct.unpack_from(f"{end}I", buf, val_abs)[0]
                if val_type == T_FLOAT:
                    if key_idx < len(keys) and _key_matches(keys[key_idx], globs):
                        if val_abs not in scaled_abs_offsets:
                            scaled_abs_offsets.add(val_abs)
                            if _scale_float_in_place(buf, val_abs, end, pct, min_val, max_val):
                                scaled_count += 1
                elif val_type in (T_ARRAY, T_DICT, T_HASH_DICT):
                    if val_u32 >= size:
                        raise Error(f"{label}: BYML child offset {val_u32:#x} out of bounds")
                    stack.append((val_u32, depth + 1))

        elif node_type == T_ARRAY:
            vals_rel = rel_off + 4 + ((count + 3) & ~3)
            if vals_rel + 4 * count > size:
                raise Error(f"{label}: BYML array at {rel_off:#x} out of bounds")
            vals_abs = off_start + vals_rel
            for i in range(count):
                val_type = buf[abs_off + 4 + i]
                if val_type in (T_ARRAY, T_DICT, T_HASH_DICT):
                    val_u32 = struct.unpack_from(f"{end}I", buf, vals_abs + 4 * i)[0]
                    if val_u32 >= size:
                        raise Error(f"{label}: BYML array child offset {val_u32:#x} out of bounds")
                    stack.append((val_u32, depth + 1))

        elif node_type == T_HASH_DICT:
            types_rel = rel_off + 4 + 8 * count
            if types_rel + count > size:
                raise Error(f"{label}: BYML hash dict at {rel_off:#x} out of bounds")
            types_abs = off_start + types_rel
            for i in range(count):
                val_type = buf[types_abs + i]
                if val_type in (T_ARRAY, T_DICT, T_HASH_DICT):
                    val_u32 = struct.unpack_from(f"{end}I", buf, abs_off + 8 + 8 * i)[0]
                    if val_u32 >= size:
                        raise Error(f"{label}: BYML hash dict child offset {val_u32:#x} out of bounds")
                    stack.append((val_u32, depth + 1))

        else:
            raise Error(f"{label}: node type {node_type:#x} at {rel_off:#x} is not a container")

    return scaled_count


def scale_payload(
    payload: bytes,
    globs: tuple[str, ...],
    pct: float,
    min_val: float | None = None,
    max_val: float | None = None,
    label: str = "archive",
) -> tuple[bytes, dict[str, int]]:
    """Scale matching BYML floats in a SARC or standalone BYML payload."""
    buf = bytearray(payload)
    members_scanned = 0
    byml_files_modified = 0
    floats_scaled = 0
    scaled_abs_offsets: set[int] = set()

    if payload[:4] == SARC_MAGIC:
        for name, start, end in sarc_members(payload, label):
            members_scanned += 1
            if not is_byml_bytes(payload[start:end]):
                continue
            member_label = f"{label}/{name}" if name else f"{label}[{start:#x}:{end:#x}]"
            count = scale_byml_region(
                buf,
                start,
                end,
                globs,
                pct,
                min_val,
                max_val,
                member_label,
                scaled_abs_offsets=scaled_abs_offsets,
            )
            if count:
                byml_files_modified += 1
                floats_scaled += count
    elif is_byml_bytes(payload) or label.lower().endswith((".byml", ".bgyml")):
        members_scanned = 1
        count = scale_byml_region(
            buf,
            0,
            len(buf),
            globs,
            pct,
            min_val,
            max_val,
            label,
            scaled_abs_offsets=scaled_abs_offsets,
        )
        if count:
            byml_files_modified = 1
            floats_scaled = count
    else:
        raise Error(f"{label}: unsupported format (expected SARC or BYML v2..7)")

    return bytes(buf), {
        "members_scanned": members_scanned,
        "byml_files_modified": byml_files_modified,
        "floats_scaled": floats_scaled,
    }


def _verify_recompressed(
    z: _ZstdAdapter,
    packed: bytes,
    expected_payload: bytes,
    orig_head: dict[str, Any],
    zdict: Any,
    label: str,
) -> None:
    new_head = frame_header(packed)
    for key in ("dict_id", "checksum"):
        if new_head[key] != orig_head[key]:
            raise Error(f"{label}: recompressed frame {key}={new_head[key]} differs from original {orig_head[key]}")
    if (new_head["content_size"] is None) != (orig_head["content_size"] is None):
        raise Error(f"{label}: recompressed frame content_size presence differs from original")
    if new_head["content_size"] is not None and new_head["content_size"] != len(expected_payload):
        raise Error(
            f"{label}: recompressed frame content_size={new_head['content_size']} "
            f"differs from payload length {len(expected_payload)}"
        )
    decoded = z.decompress(packed, zdict=zdict)
    if decoded != expected_payload:
        raise Error(f"{label}: recompressed frame failed roundtrip verification")


def write_atomic(path: Path, data: bytes) -> None:
    """Write data to path atomically via a sibling temporary file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".partial")
    tmp.write_bytes(data)
    os.replace(tmp, path)


def process_file(
    archive_path: Path,
    out_path: Path,
    key_globs: list[str],
    pct: float,
    min_val: float | None = None,
    max_val: float | None = None,
    zsdic_path: Path | None = None,
    dict_index: int | None = None,
    dict_name: str | None = None,
    level: int = DEFAULT_LEVEL,
) -> dict[str, int]:
    """Process an input archive or BYML file and write the scaled output to out_path."""
    if not key_globs:
        raise Error("at least one --key-glob is required")
    if not math.isfinite(pct) or pct < 0.0:
        raise Error(f"--pct must be finite and >= 0, got {pct}")
    if min_val is not None and not math.isfinite(min_val):
        raise Error(f"--min-val must be finite, got {min_val}")
    if max_val is not None and not math.isfinite(max_val):
        raise Error(f"--max-val must be finite, got {max_val}")
    if min_val is not None and max_val is not None and min_val > max_val:
        raise Error(f"--min-val ({min_val}) exceeds --max-val ({max_val})")
    if not archive_path.is_file():
        raise Error(f"{archive_path}: input file not found")

    raw = archive_path.read_bytes()
    compressed = is_zstd_input(raw, archive_path)
    z: _ZstdAdapter | None = None
    zdict: Any = None
    orig_head: dict[str, Any] | None = None

    if compressed:
        orig_head = frame_header(raw)
        z = load_zstd()
        if zsdic_path is not None:
            if not zsdic_path.is_file():
                raise Error(f"{zsdic_path}: dictionary archive not found")
            entries = load_zsdic_entries(zsdic_path, z)
            if orig_head["dict_id"] or dict_index is not None or dict_name is not None:
                _did, dict_blob = select_zsdic(
                    entries,
                    orig_head["dict_id"],
                    dict_index=dict_index,
                    dict_name=dict_name,
                    label=str(zsdic_path),
                )
                zdict = z.make_dict(dict_blob)
        elif orig_head["dict_id"]:
            raise Error(
                f"{archive_path}: frame requires zstd dictionary ID {orig_head['dict_id']}; pass --zsdic"
            )
        payload = z.decompress(raw, zdict=zdict)
        if orig_head["content_size"] is not None and orig_head["content_size"] != len(payload):
            raise Error(
                f"{archive_path}: frame declares content size {orig_head['content_size']}, got {len(payload)}"
            )
    else:
        payload = raw

    new_payload, stats = scale_payload(
        payload,
        tuple(key_globs),
        pct,
        min_val=min_val,
        max_val=max_val,
        label=archive_path.name,
    )

    if compressed:
        assert z is not None and orig_head is not None
        if new_payload == payload:
            out_bytes = raw
        else:
            out_bytes = z.compress(
                new_payload,
                level=level,
                content_size_flag=orig_head["content_size"] is not None,
                checksum_flag=bool(orig_head["checksum"]),
                dict_id_flag=bool(orig_head["dict_id"]),
                zdict=zdict,
            )
            _verify_recompressed(z, out_bytes, new_payload, orig_head, zdict, archive_path.name)
    else:
        out_bytes = new_payload

    write_atomic(out_path, out_bytes)
    return stats


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Scale matching BYML inline float values in a SARC pack or standalone BYML file."
    )
    parser.add_argument("--archive", required=True, type=Path, help="Input .pack.zs/.sarc/.pack/.byml/.bgyml file")
    parser.add_argument("--zsdic", type=Path, default=None, help="Optional ZsDic.pack.zs dictionary SARC")
    dict_group = parser.add_mutually_exclusive_group()
    dict_group.add_argument("--dict-index", type=int, default=None, help="Dictionary ID inside ZsDic (matches scene_res.py)")
    dict_group.add_argument("--dict-name", default=None, help="Dictionary member name inside ZsDic")
    parser.add_argument("--key-glob", action="append", required=True, help="fnmatch glob for BYML dict keys (repeatable)")
    parser.add_argument("--pct", required=True, type=float, help="Scale percentage (e.g. 50 halves matching floats)")
    parser.add_argument("--min-val", type=float, default=None, help="Optional lower clamp after scaling")
    parser.add_argument("--max-val", type=float, default=None, help="Optional upper clamp after scaling")
    parser.add_argument("--level", type=int, default=DEFAULT_LEVEL, help="zstd compression level (default: 19)")
    parser.add_argument("--out", required=True, type=Path, help="Output file path")
    args = parser.parse_args(argv)

    try:
        stats = process_file(
            archive_path=args.archive,
            out_path=args.out,
            key_globs=args.key_glob,
            pct=args.pct,
            min_val=args.min_val,
            max_val=args.max_val,
            zsdic_path=args.zsdic,
            dict_index=args.dict_index,
            dict_name=args.dict_name,
            level=args.level,
        )
    except (Error, OSError) as exc:
        print(f"[RED] {exc}", file=sys.stderr)
        return 1

    print(
        f"members_scanned={stats['members_scanned']} "
        f"byml_files_modified={stats['byml_files_modified']} "
        f"floats_scaled={stats['floats_scaled']}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
