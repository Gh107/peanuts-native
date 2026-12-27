"""Synthetic NLG v4 shader archives, including their RomFS and targeted scan paths."""
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / 'packer'), str(REPO / 'scripts')]
with mock.patch.dict(os.environ, {'DM_GAME': '01007BB017812000'}):
    import shader_split as ss
import ssr_nlg
from ssr_nlg import DICT_V4, PATCH_V4

NAMES = b'data\0nxpc\0debug\0'
TABLES = ('shader_map.tsv', 'shader_facts.tsv', 'shader_pairs.tsv', 'pso_pairs.tsv')


def archive(zstd, chunks, entries):
    """Build the index and its companions. Each chunk has a file ID and a list of independent frames."""
    headers, lengths, files = [], [], {1: bytearray(), 2: bytearray(), 3: bytearray()}
    for file_id, frames in chunks:
        stored = [zstd.compress(frame) for frame in frames]
        file = files[file_id]
        headers.append(struct.pack('<7I', len(file), sum(map(len, stored)), sum(map(len, frames)),
                                   len(lengths), len(frames), 0, file_id << 8))
        lengths.extend(struct.pack('<2I', len(a), len(b)) for a, b in zip(stored, frames))
        file.extend(b''.join(stored))
    table = b''.join(struct.pack('<3I', *e) for e in entries)
    frame = zstd.compress(b''.join(headers) + table + bytes(8) + b''.join(lengths) + NAMES)
    head = struct.pack('<5IB3s', len(frame), 1, len(entries), len(lengths), 0, len(chunks), b'\x04\x10\0')
    return DICT_V4 + bytes(32) + head + frame, files


def overlay(zstd, entries, nchunk, payload):
    body = b''.join(struct.pack('<3I', *e) for e in entries) + bytes(8 + 20 * nchunk) + payload
    return PATCH_V4 + struct.pack('<4I', len(body), 1, len(entries), nchunk) + zstd.compress(body)


def program(stage, variant=0):
    ctl, code = bytearray(0x880), bytearray(0x80)
    ctl[:4], code[:4] = ss.CTL_MAGIC, ss.GFX_MAGIC
    struct.pack_into('<I', ctl, 0x20, len(ctl))
    struct.pack_into('<I', ctl, 0x704, len(code))
    struct.pack_into('<I', code, 0x30, {'vs': 1, 'ps': 5}[stage] << 10)
    if stage == 'ps':
        code[0x48 + variant] = 1  # generic input, so targeted split must generate the separable pair
    code[-1] = variant
    return bytes(ctl), bytes(code)


def bnsh(variant=0):
    data = bytearray(0x200)
    data[:4], data[0x60:0x64] = b'BNSH', b'grsc'
    struct.pack_into('<IQ', data, 0x7c, 1, 0x90)
    struct.pack_into('<Q', data, 0xa0, 0xd0)
    for slot, rec, st in ((0, 0x130, 'vs'), (4, 0x150, 'ps')):
        ctl, code = program(st, variant)
        struct.pack_into('<Q', data, 0xd8 + 8 * slot, rec)
        struct.pack_into('<QQII', data, rec + 8, len(data), len(data) + len(ctl), len(code), len(ctl))
        data.extend(ctl + code)
    return bytes(data)


class NlgV4(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.rom = self.root / 'dump/base/romfs'
        self.rom.mkdir(parents=True)
        self.zstd = ss.zstd_mod()

    def write(self, chunks, entries):
        index, files = archive(self.zstd, chunks, entries)
        path = self.rom / 'a.dict'
        path.write_bytes(index)
        for file_id, ext in ((1, '.data'), (2, '.nxpc'), (3, '.debug')):
            if files[file_id]:
                path.with_suffix(ext).write_bytes(files[file_id])
        return path

    def scan(self, path):
        rel, keys, pairs, extra = ss.scan_file_in((str(path), 'a.dict'))
        self.assertEqual(rel, 'a.dict')
        self.assertEqual(extra, {})
        return keys, pairs

    def test_raw_shaders_across_frames_and_chunks(self):
        vs, vcode = program('vs')
        ps, pcode = program('ps')
        path = self.write([(1, [b'prefix']), (1, [vcode[:9], vcode[9:] + pcode]), (1, [vs, ps])],
                          [(0x800000, 4, 1), (0x010db401, len(vcode), 0), (0x020db402, len(vs), 0),
                           (0x02000001, len(ps), len(vs)), (0x01000002, len(pcode), len(vcode))])
        keys, pairs = self.scan(path)
        self.assertEqual(set(keys), {ss.skey(vs, vcode), ss.skey(ps, pcode)})
        self.assertEqual({row[1] for row in keys.values()}, {'vs', 'ps'})
        self.assertTrue(all(any(tag in row[0] for tag in ss.SINGLE_STAGE) for row in keys.values()))
        self.assertEqual(pairs, set())

    def test_forward_pairs_do_not_reuse_previous_code(self):
        vs, vcode = program('vs')
        ps, pcode = program('ps')
        resources = [vs, vcode, ps, pcode]
        entries, off = [], 0
        for i, data in enumerate(resources):
            entries.append((i + 1, len(data), off))
            off += len(data)
        path = self.write([(1, resources)], entries)
        keys, _ = self.scan(path)
        self.assertEqual(set(keys), {ss.skey(vs, vcode), ss.skey(ps, pcode)})

    def test_bnsh_pairs_are_scoped_to_each_resource(self):
        first, second = bnsh(), bnsh(1)
        path = self.write([(1, [first + second])], [(1, len(first), 0), (2, len(second), len(first))])
        keys, pairs = self.scan(path)
        expected = {tuple(ss.skey(*program(st, variant)) for st in ('vs', 'ps')) for variant in (0, 1)}
        self.assertEqual(pairs, expected)
        self.assertEqual(set(keys), {key for pair in expected for key in pair})
        self.assertEqual(len({row[0] for row in keys.values()}), 2)
        self.assertTrue(all('#BNSH@0x0#var0' in row[0] for row in keys.values()))

    def test_patch_replaces_entries_and_reads_shared_payload(self):
        vs, old = program('vs')
        _, new = program('vs', 1)
        removed = bnsh()
        original = old + removed
        path = self.write([(1, [original]), (1, [vs])],
                          [(0x010db402, len(vs), 0), (0x000db401, len(old), 0), (2, len(removed), len(old))])
        path.with_suffix('.patch').write_bytes(overlay(
            self.zstd, [(0x000db401, len(new), len(original) + 2), (0x010db402, len(vs), 0),
                        (2, len(removed), 0xffffffff)], 2, b'xx' + new))
        keys, pairs = self.scan(path)
        self.assertEqual(set(keys), {ss.skey(vs, new)})
        self.assertEqual(pairs, set())

    def test_non_nlg_patch_is_ignored(self):
        shader = bnsh()
        path = self.write([(1, [shader])], [(1, len(shader), 0)])
        expected = self.scan(path)
        path.with_suffix('.patch').write_bytes(b'AKPK' + bytes(60))
        self.assertEqual(self.scan(path), expected)

    def test_optional_companions_are_read_when_present(self):
        shader = bnsh()
        path = self.write([(2, [shader]), (3, [shader])], [(1, len(shader), 0), (0x01000001, len(shader), 0)])
        expected = self.scan(path)
        self.assertEqual(len(expected[0]), 2)
        path.with_suffix('.debug').unlink()
        self.assertEqual(self.scan(path), expected)
        path.with_suffix('.nxpc').unlink()
        self.assertEqual(self.scan(path), ({}, set()))

    def test_bad_index_reports_red(self):
        path = self.write([], [])
        valid = path.read_bytes()
        for data, why in ((valid[:0x3f], 'header'), (valid[:-1], 'stored frame length'),
                          (valid[:0x40] + bytes(len(valid) - 0x40), 'invalid zstd frame'),
                          (valid[:0x30] + struct.pack('<I', 20) + valid[0x34:], 'inflating to')):
            with self.subTest(why=why), self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*' + why):
                path.write_bytes(data)
                self.scan(path)

    def test_oversized_headers_reject_before_inflate(self):
        path = self.write([], [])
        valid = path.read_bytes()
        for field in (0x28, 0x2c, 0x30, 0x34):
            with self.subTest(dict_field=field), mock.patch.object(ssr_nlg, 'inflate') as inflate:
                header = bytearray(valid[:0x40])
                struct.pack_into('<I', header, field, 0xffffffff)
                path.write_bytes(header)
                with self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*metadata budget'):
                    self.scan(path)
                inflate.assert_not_called()
        path.write_bytes(valid)
        for field in range(4):
            with self.subTest(patch_field=field), mock.patch.object(ssr_nlg, 'inflate', wraps=ssr_nlg.inflate) as inflate:
                fields = [16, 0, 0, 0]
                fields[field] = 0xffffffff
                path.with_suffix('.patch').write_bytes(PATCH_V4 + struct.pack('<4I', *fields))
                with self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*patch exceeds the memory budget'):
                    self.scan(path)
                self.assertEqual(inflate.call_count, 1)  # only the dictionary

    def test_tiny_resource_reads_only_its_frame_in_large_chunk(self):
        unused_count = 128
        unused_size = 31 << 20
        first = self.zstd.compress(b'x')
        companion = first + bytes(unused_count)  # deliberately invalid unused frames
        size = 1 + unused_count * unused_size
        chunk = struct.pack('<7I', 0, len(companion), size, 0, 1 + unused_count, 0, 1 << 8)
        entry = struct.pack('<3I', 1, 1, 0)
        frames = struct.pack('<2I', len(first), 1) + struct.pack('<2I', 1, unused_size) * unused_count
        path = self.rom / 'a.dict'
        path.with_suffix('.data').write_bytes(companion)

        def write_index(record, frame_table=frames):
            frame = self.zstd.compress(chunk + record + frame_table + NAMES)
            head = struct.pack('<5IB3x', len(frame), 0, 1, 1 + unused_count, 0, 1)
            path.write_bytes(DICT_V4 + bytes(32) + head + frame)

        write_index(entry)
        with mock.patch.object(ssr_nlg, 'inflate', wraps=ssr_nlg.inflate) as inflate:
            self.assertEqual(self.scan(path), ({}, set()))
            self.assertEqual(inflate.call_count, 2)  # index and the first frame
            self.assertEqual(inflate.call_args.args[2:4], (first, 1))
        write_index(struct.pack('<3I', 1, size, 0))
        with self.assertRaisesRegex(SystemExit, 'resource exceeds the memory budget'):
            self.scan(path)
        oversized = struct.pack('<2I', len(first), ssr_nlg.FRAME_LIMIT + 1) + frames[8:]
        write_index(entry, oversized)
        with self.assertRaisesRegex(SystemExit, 'frame exceeds the memory budget'):
            self.scan(path)

    def test_bad_frame_table_reports_red(self):
        path = self.write([(1, [b'ab'])], [(1, 2, 0)])
        valid = path.read_bytes()
        for field, value, why in ((12, 1, 'frame range'), (8, 3, 'chunk totals'), (24, 0, 'file ID')):
            with self.subTest(why=why), self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*' + why):
                body = bytearray(self.zstd.decompress(valid[0x40:]))
                struct.pack_into('<I', body, field, value)
                frame = self.zstd.compress(body)
                path.write_bytes(valid[:0x28] + struct.pack('<I', len(frame)) + valid[0x2c:0x40] + frame)
                self.scan(path)

    def test_bad_chunks_and_entries_report_red(self):
        for entries, why in (([(0x01000001, 1, 0)], 'chunk index'), ([(1, 10, 0)], 'resource range')):
            with self.subTest(why=why), self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*' + why):
                self.scan(self.write([(1, [b'ab'])], entries))
        path = self.write([(1, [b'ab'])], [(1, 2, 0)])
        contents = path.with_suffix('.data').read_bytes()
        for data, why in ((contents[:-1], 'stored range'), (bytes(len(contents)), 'invalid zstd frame')):
            with self.subTest(why=why), self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*' + why):
                path.with_suffix('.data').write_bytes(data)
                self.scan(path)

    def test_bad_patch_reports_red(self):
        path = self.write([(1, [b'ab'])], [(1, 2, 0)])
        valid = overlay(self.zstd, [(1, 2, 2)], 1, b'cd')
        for data, why in ((PATCH_V4, 'header'), (valid[:-1], 'complete zstd frame'),
                          (valid[:0x10] + struct.pack('<I', 99) + valid[0x14:], 'tables exceed'),
                          (overlay(self.zstd, [(1, 2, 3)], 1, b'cd'), 'patch payload')):
            with self.subTest(why=why), self.assertRaisesRegex(SystemExit, r'^\[RED\] /a\.dict.*' + why):
                path.with_suffix('.patch').write_bytes(data)
                self.scan(path)

    def test_truncated_or_malformed_nlg_patch_signature_reports_red(self):
        path = self.write([], [])
        for signature in [PATCH_V4[:n] for n in range(4, 8)] + [PATCH_V4[:7] + b'X']:
            with self.subTest(signature=signature), self.assertRaisesRegex(
                    SystemExit, r'^\[RED\] /a\.dict.*patch.*header signature'):
                path.with_suffix('.patch').write_bytes(signature)
                self.scan(path)

    def test_lm3_dispatch(self):
        path = self.rom / 'a.dict'
        path.write_bytes(ss.NLG_DICT + b'\x04\x01\x01\0' + bytes(8))
        with mock.patch.object(ss, 'nlg_shaders') as legacy:
            self.assertEqual(self.scan(path), ({}, set()))
        legacy.assert_called_once_with(str(path), '/a.dict', mock.ANY)

    def test_nup_targeted_scan_reads_companions(self):
        shader = bnsh()
        path = self.write([(1, [shader])], [(1, len(shader), 0)])
        path.with_suffix('.patch').write_bytes(overlay(
            self.zstd, [(1, len(shader), len(shader)), (2, len(shader), 0)], 1, bnsh(1)))
        expected = self.scan(path)
        exefs = self.rom.parent / 'exefs'
        exefs.mkdir()
        (exefs / 'main').write_bytes(b'NSO0' + bytes(0xfc))
        nup = self.root / 'game.nup'
        subprocess.run([sys.executable, REPO / 'packer/nup_pack.py', self.root / 'dump', nup, '--raw'],
                       capture_output=True, check=True)
        root = f'{nup}:base/romfs'
        files = [(f'{root}/{p.name}', p.name) for p in self.rom.iterdir()]
        profile = self.root / 'shader_map.tsv'
        profile.write_text(''.join(f'{key}.bin\t0\t{row[1]}\t{key}\t{row[0]}\n' for key, row in expected[0].items()))
        game = mock.Mock()
        game.table.side_effect = lambda name: self.root / name
        game.words.return_value = []
        game.builds.return_value = {}
        with mock.patch.object(ss, 'GAME', game), mock.patch.dict(os.environ, {'DM_SPLIT_TARGETED': '1', 'DM_SPLIT_DIRECT': '1'}):
            selected, why = ss.profile_files(files, [])
            self.assertIsNone(why)
            self.assertEqual(selected, {'a.dict'})
            jobs = [(p, r) for p, r in files if r in selected]
            direct = ss.direct_targets(jobs)
            self.assertIn('a.dict', direct)
            with mock.patch.object(ss, 'DIRECT', direct):
                self.assertEqual(ss.scan_file(jobs[0]), ('a.dict', *expected, {}))

    def test_update_nup_targeted_tables_match_directory(self):
        self.rom = self.root / 'dump/updates/393216/romfs'
        self.rom.mkdir(parents=True)
        exefs = self.rom.parent / 'exefs'
        exefs.mkdir()
        build = bytes(range(16))
        main = exefs / 'main'
        main.write_bytes(b'NSO0' + bytes(0x3c) + build + bytes(0xb0))

        shader = bnsh()
        path = self.write([(1, [shader])], [(1, len(shader), 0)])
        resources = [part for stage in ('vs', 'ps') for part in program(stage, 1)]
        resources.append(bnsh(2))
        entries = [(1, len(shader), 0)]
        offset = len(shader)
        for i, resource in enumerate(resources, start=2):
            entries.append((i, len(resource), offset))
            offset += len(resource)
        path.with_suffix('.patch').write_bytes(overlay(self.zstd, entries, 1, b''.join(resources)))
        (self.rom / 'unrelated.bin').write_bytes(b'no shaders')

        nup = self.root / 'game.nup'
        packed = subprocess.run([sys.executable, REPO / 'packer/nup_pack.py', self.root / 'dump', nup],
                                capture_output=True, text=True)
        self.assertEqual(packed.returncode, 0, packed.stdout + packed.stderr)

        title = '0100F00DF00D0000'
        profile = self.root / 'profiles' / title
        profile.mkdir(parents=True)
        (profile / 'game.tsv').write_text(f'title_id\t{title}\nbuild\tv393216\t1.3.2\tmain={build.hex()}\nshader_note\tTest shaders\n')
        env = dict(os.environ, DM_GAME=title, DM_GAMES_DIR=str(profile.parent), J='1',
                   DM_SPLIT_SELECTED='0', DM_SPLIT_DIRECT='0')
        for key in ('DM_SPLIT_RESUME', 'DM_SPLIT_FILES', 'DM_SPLIT_DIFF_DIR'):
            env.pop(key, None)

        def split(name, romfs, executable, targeted):
            out = self.root / name
            result = subprocess.run([sys.executable, REPO / 'packer/shader_split.py', romfs, executable,
                                     out / 'pkg', *(out / table for table in TABLES)],
                                    capture_output=True, text=True, env=dict(env, DM_SPLIT_TARGETED=targeted))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return out, result.stdout

        full, _ = split('full', self.rom, main, '0')
        for table in TABLES:
            shutil.copyfile(full / table, profile / table)
        vkey, pkey = (ss.skey(*program(stage, 1)) for stage in ('vs', 'ps'))
        self.assertIn(f'{vkey}\t{pkey}\n', (full / 'shader_pairs.tsv').read_text())
        self.assertIn('#NLG4@', (full / 'shader_map.tsv').read_text())
        self.assertIn('#BNSH@', (full / 'shader_map.tsv').read_text())

        root = f'{nup}:update/393216'
        for name, romfs, executable in (('directory', self.rom, main),
                                         ('nup', f'{root}/romfs', f'{root}/exefs/main')):
            with self.subTest(source=name):
                out, stdout = split(name, romfs, executable, '1')
                self.assertIn("targeted split: its tables are the profile's, byte for byte", stdout)
                for table in TABLES:
                    self.assertEqual((out / table).read_bytes(), (full / table).read_bytes(), table)


if __name__ == '__main__':
    unittest.main()
