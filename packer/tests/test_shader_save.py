"""Synthetic Vulkan output parity. Set PEANUTS_PACK_TEST_LIB to run the native writer."""
import json
import os
from pathlib import Path
import random
import struct
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from collections import namedtuple

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import shader_save
import vk_android_delta as delta

try:
    from compression import zstd
except ImportError:
    zstd = None


class Store(namedtuple('Store', 'path off n')):
    def __len__(self):
        return self.n


class ShaderSave(unittest.TestCase):
    @unittest.skipUnless(zstd, 'requires compression.zstd')
    def test_independent_frames(self):
        rng = random.Random(17)
        inputs = [b'', b'test' * 10000, rng.randbytes(131072), b'abc' * 170000, b'end']

        def worker(level):
            for data in inputs:
                self.assertEqual(shader_save.compress(zstd, data, level), zstd.compress(data, level=level))
        with ThreadPoolExecutor(3) as pool:
            list(pool.map(worker, [3, 6, 3, 1, 3, 3]))

    @unittest.skipUnless(os.getenv('PEANUTS_PACK_TEST_LIB'), 'requires native test library')
    def test_native_indexes(self):
        writer = shader_save.Writer(os.environ['PEANUTS_PACK_TEST_LIB'])
        meta = {'chain': 'sample', 'inputs': 'quoted " title'}
        refl = {'stage': 'vs', 'bindings': [{'kind': 'tex', 'name': 'a\n"b'}, {'kind': 'buf'}], 'flags': 7}
        records = [('a', 'failed', 'line 1\nline 2', None), ('b', 'ok', '', (refl, [])),
                   ('c', 'ok', '', ({'reused': 'prev'}, [])), ('d', 'failed', 'oops', None)]
        shards = {'b': ('shard', 0, {'encoded': json.dumps(dict(key='b', st='ok', err='', refl=refl, modules=[]),
                                                          separators=(',', ':')).encode()})}
        with tempfile.TemporaryDirectory() as tmp:
            for rows in ([], records[:1], records):
                for limit in (1, 1024 * 1024):
                    kinds = {'tex': 2, 'buf': 3}
                    self.assertTrue(writer.indexes(tmp, meta, rows, shards, kinds, limit))
                    paths = [Path(tmp) / n for n in ('index.json', '_vk_build.json')]
                    expected = [p.read_bytes() for p in paths]
                    values = {k: json.loads(json.dumps(r[0])) for k, st, _, r in rows if st == 'ok'}
                    shader_save.write_indexes(tmp, meta, values, rows, kinds=kinds)
                    self.assertEqual(expected, [p.read_bytes() for p in paths])
            self.assertFalse(writer.indexes(tmp, meta, records, shards, {}))
            self.assertEqual(expected, [p.read_bytes() for p in paths])

    def test_indexes(self):
        meta = {'chain': 'x', 'game': 'test'}
        for shaders in [{}, {'a': {'stage': 'ps'}, 'b': {'flags': [7, 2]}}]:
            records = [(k, 'ok', 'quotes "\n', None) for k in shaders]
            with tempfile.TemporaryDirectory() as tmp:
                shader_save.write_indexes(tmp, meta, shaders, records)
                self.assertEqual((Path(tmp) / 'index.json').read_text(),
                                 json.dumps(dict(meta, shaders=shaders), separators=(',', ':')))
                self.assertEqual((Path(tmp) / '_vk_build.json').read_text(),
                                 json.dumps([dict(key=k, st=s, err=e) for k, s, e, _ in records]))

    @unittest.skipUnless(os.getenv('PEANUTS_PACK_TEST_LIB'), 'requires native test library')
    def test_native_spans_and_replay_checks(self):
        writer = shader_save.Writer(os.environ['PEANUTS_PACK_TEST_LIB'])
        with tempfile.TemporaryDirectory() as tmp:
            fn = Path(tmp) / 'out.tmp'
            part = Path(tmp) / 'piece'
            payload = bytes(range(20))
            part.write_bytes(b'prefix' + payload)
            head = delta.HEAD.pack(delta.VK['LIB_MAGIC'], 1, b'c', b'v', b'g', b'i',
                                   1, 128, 0, 192, 1, 192, 208, 36, 32, 16, b'a')
            e = bytearray(64)
            e[17] = 1
            struct.pack_into('<I', e, 48, 3)
            header = head + e + delta.MOD.pack(16, 20, 20, 0, 0, 0)
            pieces = [(0, b'abc'), (16, Store(str(part), 6, 20))]
            def write(h):
                writer.write(fn, h, pieces, Store, 36, lambda *a: None)
            write(header)
            self.assertEqual(fn.read_bytes(), header + b'abc' + bytes(13) + payload)
            with self.assertRaises(ValueError):
                write(b'BAD!' + header[4:])
            part.write_bytes(b'cut')
            with self.assertRaises(OSError):
                write(header)
