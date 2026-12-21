# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit tests for targeted Trinity pack selection in packer/shader_split.py."""
import contextlib
import io
import os
import shutil
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))
_had = os.environ.get('DM_GAME')
os.environ['DM_GAME'] = '01007BB017812000'
import shader_split as ss
if _had is None:
    del os.environ['DM_GAME']
else:
    os.environ['DM_GAME'] = _had


def _fb_table(fields):
    """Build a minimal FlatBuffers table inside a standalone buffer with fields [(kind, val), ...].

    kind:
      'u64': scalar uint64
      'bytes': raw pre-built child table/vector referenced by uoffset (None for absent)
    """
    # Place vtable at offset 4, table right after it.
    vtable_size = 4 + 2 * len(fields)
    table_start = 4 + ((vtable_size + 7) & ~7)
    # Build table body with 8-byte slots for alignment simplicity.
    slots = []
    cur = 4
    voffs = []
    for kind, val in fields:
        if val is None:
            voffs.append(0)
            continue
        if kind == 'u64':
            cur = (cur + 7) & ~7
            voffs.append(cur)
            slots.append((cur, 'u64', val))
            cur += 8
        elif kind == 'ref':
            cur = (cur + 3) & ~3
            voffs.append(cur)
            slots.append((cur, 'ref', val))
            cur += 4
        else:
            raise ValueError(kind)
    table_size = (cur + 7) & ~7
    buf = bytearray(table_start + table_size)
    struct.pack_into('<I', buf, 0, table_start)
    struct.pack_into('<HH', buf, 4, vtable_size, table_size)
    for i, off in enumerate(voffs):
        struct.pack_into('<H', buf, 4 + 4 + 2 * i, off)
    struct.pack_into('<i', buf, table_start, table_start - 4)

    def align(n):
        pad = (-len(buf)) % n
        if pad:
            buf.extend(bytes(pad))

    def patch_ref(pos, target):
        struct.pack_into('<I', buf, pos, target - pos)

    def emit_value(val):
        kind, payload = val
        if kind == 'str':
            align(4)
            at = len(buf)
            raw = payload.encode('utf-8')
            buf.extend(struct.pack('<I', len(raw)))
            buf.extend(raw)
            buf.append(0)
            return at
        if kind == 'vec_u64':
            align(8)
            at = len(buf)
            buf.extend(struct.pack('<I', len(payload)))
            for x in payload:
                buf.extend(struct.pack('<Q', x))
            return at
        if kind == 'vec_refs':
            align(4)
            at = len(buf)
            buf.extend(struct.pack('<I', len(payload)))
            ref_pos = []
            for _ in payload:
                ref_pos.append(len(buf))
                buf.extend(b'\0\0\0\0')
            for pos, item in zip(ref_pos, payload):
                target = emit_value(item)
                patch_ref(pos, target)
            return at
        if kind == 'table':
            return emit_table(payload)
        raise ValueError(kind)

    def emit_table(tfields):
        vt_sz = 4 + 2 * len(tfields)
        align(4)
        vt_at = len(buf)
        buf.extend(bytes(vt_sz))
        align(8)
        tb_at = len(buf)
        tslots = []
        tcur = 4
        tvoffs = []
        for tk, tv in tfields:
            if tv is None:
                tvoffs.append(0)
                continue
            if tk == 'u64':
                tcur = (tcur + 7) & ~7
                tvoffs.append(tcur)
                tslots.append((tcur, 'u64', tv))
                tcur += 8
            elif tk == 'ref':
                tcur = (tcur + 3) & ~3
                tvoffs.append(tcur)
                tslots.append((tcur, 'ref', tv))
                tcur += 4
            else:
                raise ValueError(tk)
        tb_sz = (tcur + 7) & ~7
        buf.extend(bytes(tb_sz))
        struct.pack_into('<HH', buf, vt_at, vt_sz, tb_sz)
        for i, off in enumerate(tvoffs):
            struct.pack_into('<H', buf, vt_at + 4 + 2 * i, off)
        struct.pack_into('<i', buf, tb_at, tb_at - vt_at)
        for off, tk, tv in tslots:
            if tk == 'u64':
                struct.pack_into('<Q', buf, tb_at + off, tv)
            else:
                target = emit_value(tv)
                patch_ref(tb_at + off, target)
        return tb_at

    for off, kind, val in slots:
        if kind == 'u64':
            struct.pack_into('<Q', buf, table_start + off, val)
        else:
            target = emit_value(val)
            patch_ref(table_start + off, target)
    return bytes(buf)


def build_trpfs_pair(tmp_dir, rel, pack_names):
    """Create a minimal valid data.trpfs + data.trpfd pair containing pack_names."""
    pfs = tmp_dir / rel
    pfs.parent.mkdir(parents=True, exist_ok=True)
    pfd = pfs.with_suffix('.trpfd')

    # Descriptor: 0 file hashes, 1 pack names, 2 file infos [{0 pack idx}], 3 pack infos [{0 size}]
    hashes = [0x1000 + i for i in range(len(pack_names))]
    fd_bytes = _fb_table([
        ('ref', ('vec_u64', hashes)),
        ('ref', ('vec_refs', [('str', name) for name in pack_names])),
        ('ref', ('vec_refs', [('table', [('u64', i)]) for i in range(len(pack_names))])),
        ('ref', ('vec_refs', [('table', [('u64', 100 + i)]) for i in range(len(pack_names))])),
    ])
    pfd.write_bytes(fd_bytes)

    # File system: ONEPACK\0 + u64 root_off + pack tables + root table {0 name hashes, 1 pack offsets}
    out = bytearray(ss.ONEPACK + b'\0' * 8)
    pack_offs = []
    for h in hashes:
        while len(out) % 8:
            out.append(0)
        pack_offs.append(len(out))
        out.extend(_fb_table([('ref', ('vec_u64', [h]))]))
    while len(out) % 8:
        out.append(0)
    root_off = len(out)
    struct.pack_into('<Q', out, 8, root_off)
    out.extend(_fb_table([
        ('ref', ('vec_u64', [0x2000 + i for i in range(len(pack_names))])),
        ('ref', ('vec_u64', pack_offs)),
    ]))
    pfs.write_bytes(bytes(out))
    return str(pfs), rel


def selected_packs(jobs):
    return sorted(name for _, _, group in jobs for _, name in group)


class TrpfsTargetedTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: shutil.rmtree(self.tmp))
        self.pack_names = [
            'a.shader.trpak',
            'b.shader.trpak',
            'c.effect.trpak',
            'd.audio.trpak',
            'e.model.trpak',
        ]
        self.entry = build_trpfs_pair(self.tmp, 'arc/data.trpfs', self.pack_names)

    def _run(self, sources):
        out = io.StringIO()
        with mock.patch.object(ss, 'map_sources', return_value=set(sources)), contextlib.redirect_stdout(out):
            jobs, taken = ss.trpfs_jobs([self.entry], parts=4, targeted=True)
        return selected_packs(jobs), taken, out.getvalue()

    def test_single_version_all_wanted_present(self):
        got, taken, log = self._run([
            'arc/data.trpfs#a.shader.trpak#0123456789abcdef',
        ])
        # Includes same-suffix .shader.trpak packs as well.
        self.assertEqual(got, ['a.shader.trpak', 'b.shader.trpak'])
        self.assertEqual(len(taken), 2)
        self.assertIn('targeted Trinity: /arc/data.trpfs: reading 2 of 5 packs (matched 1 of 1 profile packs)', log)

    def test_multi_version_with_version_prefix_and_absent_old_packs(self):
        got, _, log = self._run([
            'arc/data.trpfs#old_v0_only.legacy.trpak#1111111111111111',
            'v786432/arc/data.trpfs#c.effect.trpak#2222222222222222',
        ])
        self.assertEqual(got, ['c.effect.trpak'])
        self.assertIn('targeted Trinity: /arc/data.trpfs: reading 1 of 5 packs (matched 1 of 2 profile packs)', log)

    def test_empty_intersection_falls_back_to_all_packs(self):
        got, _, log = self._run([
            'v999999/arc/data.trpfs#unknown_pack.trpak#3333333333333333',
        ])
        self.assertEqual(got, sorted(self.pack_names))
        self.assertNotIn('targeted Trinity:', log)

    def test_unrelated_archive_prefix_does_not_match(self):
        got, _, log = self._run([
            'other/data.trpfs#a.shader.trpak#4444444444444444',
            'v786432/other/data.trpfs#c.effect.trpak#5555555555555555',
            'aoc/0100000000000001/arc/data.trpfs#d.audio.trpak#6666666666666666',
        ])
        self.assertEqual(got, sorted(self.pack_names))
        self.assertNotIn('targeted Trinity:', log)


if __name__ == '__main__':
    unittest.main()
