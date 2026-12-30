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

    def test_streaming_finalization_5000_shaders_parity_and_bounded_memory(self):
        """Two-pass streaming finalization writes byte-identical dmsh_vk.lib and index.json
        for 5,000 synthetic shaders while keeping Python peak allocation well below the
        full-materialization baseline."""
        import ast
        import collections
        import re
        import tracemalloc

        src = (Path(__file__).resolve().parents[1] / 'vk_android_build.py').read_text(encoding='utf-8')
        wanted = {
            'ResultCut', '_StoredCache', 'Stored', 'stored_bytes', 'result_path', 'result_file',
            '_make_head', '_compact_head', '_set_eh', 'write_shard', 'scan_shard', '_shard_sort_key',
            'refresh_shards', 'read_result', '_read_result_encoded', 'entry_parts', 'dim_byte',
            'key_int', 'write_library', '_new_summary', '_record_summary', 'check_results_meta',
            'write_library_stream', '_index_rows_iter',
        }
        consts = {'RESULT_MAGIC', 'SHARD_MAGIC', 'SHARD_CHUNK', 'BLOB_MAX'}
        body = [
            n for n in ast.parse(src).body
            if (isinstance(n, (ast.FunctionDef, ast.ClassDef)) and n.name in wanted)
            or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id in consts for t in n.targets))
        ]
        n_shaders = 5000
        keys = [f'{i + 1:016x}' for i in range(n_shaders)]
        kinds = {0: 0, 1: 1}
        with tempfile.TemporaryDirectory() as tmp:
            res = Path(tmp) / 'res'
            res.mkdir()
            out_old = Path(tmp) / 'old'
            out_new = Path(tmp) / 'new'
            out_old.mkdir()
            out_new.mkdir()

            class FakeGame:
                id = '0100000000001000'

            def make_ns(out_dir):
                ns = {
                    'os': os, 'sys': sys, 're': re, 'json': json, 'struct': struct,
                    'collections': collections, 'time': __import__('time'),
                    'RES': str(res), 'out': str(out_dir), 'TOOLS': 'vk0', 'INPUTS': 'in0',
                    'RAW': True, 'ZSTD_LEVEL': 0, 'VAL_ID': 'val0', 'CHAIN': 'c0', 'VKV': 'v0',
                    'ABI': 'a' * 12, 'GAME': FakeGame,
                    'ANSWERS': {'subgroup_size': 32, 'ssbo_align': 16},
                    'STAGE_OF': {k: 'ps' if i % 2 == 0 else 'vs' for i, k in enumerate(keys)},
                    'STAGE': {'vs': delta.VK['STAGE_VS'], 'ps': delta.VK['STAGE_FS']},
                    'KIND': {0: 'CBUF', 1: 'TEX'}, 'KIND_NUM': kinds,
                    'abi': __import__('dmsh_abi'), 'VK': dict(delta.VK), 'zstd': None,
                    'delta': delta, 'shader_save': shader_save,
                    'PAIR_TAG': {}, 'SHARD_LOC': {}, '_SCANNED_SHARDS': {},
                    '_EH': {}, '_EH_OF': {}, '_HEX16': re.compile(r'[0-9a-f]{16}'),
                    'stage': lambda *a, **kw: None,
                }
                exec(compile(ast.Module(body=body, type_ignores=[]), 'vk_android_build.py', 'exec'), ns)
                return ns

            ns_write = make_ns(out_old)
            spv_bytes = b'\x03\x02\x23\x07' * 8
            for start in range(0, n_shaders, 512):
                chunk = []
                for i in range(start, min(start + 512, n_shaders)):
                    k = keys[i]
                    st_name = 'ps' if i % 2 == 0 else 'vs'
                    refl = {
                        'key': k, 'stage': st_name, 'source': f'{st_name}.bin#{i}',
                        'pc_paired': '', 'c1': 'ab' * 16, 'local': [1, 1, 1], 'shared': 0,
                        'notes': [], 'vs_pad': [], 'mesh': None, 'ps_prim': [],
                        'caps_dropped': [], 'caps_added': [], 'precise': 0, 'hmma_lds': 0,
                        'drv_reads': {}, 'tf': None, 'flags': 0, 'caps': ['Shader'], 'exts': [],
                        'vin': {}, 'fout': {}, 'uint_mask': 0, 'variants': [0], 'hmma_fns': [],
                        'bindings': [{'kind': 0, 'desc': 0, 'binding': 0, 'set': 0, 'flags': 0, 'count': 1, 'name': f'cb{i % 4}'}],
                    }
                    chunk.append((k, 'ok', '', (refl, [(0, len(spv_bytes), spv_bytes, 0, None)]), None, f'{i:016x}'))
                ns_write['write_shard'](str(res / f'b_{start:06d}.rb'), chunk)

            meta = {'chain': 'c0', 'vk_chain': 'v0', 'game': FakeGame.id, 'inputs': 'in0'}
            # Baseline: materialize all reflections into `results` while SHARD_LOC is live.
            ns_old = make_ns(out_old)
            ns_old['refresh_shards']()
            tracemalloc.start()
            old_results = [ns_old['read_result'](k) for k in keys]
            ns_old['write_library'](old_results)
            old_index = {k: r[0] for k, st, _, r in old_results if st == 'ok'}
            shader_save._write_indexes_python(str(out_old), meta, old_index, old_results, ns_old['SHARD_LOC'], kinds)
            _, old_peak = tracemalloc.get_traced_memory()
            tracemalloc.stop()
            del old_results, old_index, ns_old

            # New two-pass streaming finalization: zero simultaneous decoded-reflection heap.
            ns_new = make_ns(out_new)
            tracemalloc.start()
            status_of, bad_all, cut = ns_new['check_results_meta'](keys)
            self.assertEqual((bad_all, cut), ([], []))
            summary = ns_new['_new_summary']()
            ns_new['write_library_stream'](keys, status_of, summary)
            bad_map = {}
            shader_save._write_indexes_python(
                str(out_new), meta, None,
                ns_new['_index_rows_iter'](keys, status_of, bad_map),
                ns_new['SHARD_LOC'], kinds,
            )
            ns_new['SHARD_LOC'].clear()
            _, new_peak = tracemalloc.get_traced_memory()
            tracemalloc.stop()

            for name in ('dmsh_vk.lib', 'index.json', '_vk_build.json'):
                self.assertEqual((out_new / name).read_bytes(), (out_old / name).read_bytes(), name)
            self.assertEqual(summary['st']['ok'], n_shaders)
            self.assertEqual(summary['mods'], n_shaders)
            self.assertLess(new_peak, old_peak, f'expected streaming peak {new_peak} < baseline {old_peak}')

    def test_streaming_finalization_edge_cases_and_cleanup(self):
        """Covers empty results, mixed ok/failed + standalone .r files, DMSH_VK_LOOSE=1,
        and .tmp file cleanup on exception."""
        import ast
        import collections
        import re
        from unittest.mock import patch

        src = (Path(__file__).resolve().parents[1] / 'vk_android_build.py').read_text(encoding='utf-8')
        wanted = {
            'ResultCut', '_StoredCache', 'Stored', 'stored_bytes', 'result_path', 'result_file',
            '_make_head', '_compact_head', '_set_eh', 'write_result', 'write_shard', 'scan_shard',
            '_shard_sort_key', 'refresh_shards', 'read_result', '_read_result_encoded', 'entry_parts',
            'dim_byte', 'key_int', '_new_summary', '_record_summary', 'check_results_meta',
            'write_library_stream', '_index_rows_iter',
        }
        consts = {'RESULT_MAGIC', 'SHARD_MAGIC', 'SHARD_CHUNK', 'BLOB_MAX'}
        body = [
            n for n in ast.parse(src).body
            if (isinstance(n, (ast.FunctionDef, ast.ClassDef)) and n.name in wanted)
            or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id in consts for t in n.targets))
        ]
        kinds = {0: 0, 1: 1}
        spv_bytes = b'\x03\x02\x23\x07' * 8

        def sample_refl(k, st_name):
            return {
                'key': k, 'stage': st_name, 'source': f'{st_name}.bin#0',
                'pc_paired': '', 'c1': 'cd' * 8, 'local': [1, 1, 1], 'shared': 0,
                'notes': [], 'vs_pad': [], 'mesh': None, 'ps_prim': [],
                'caps_dropped': [], 'caps_added': [], 'precise': 0, 'hmma_lds': 0,
                'drv_reads': {}, 'tf': None, 'flags': 0, 'caps': ['Shader'], 'exts': [],
                'vin': {}, 'fout': {}, 'uint_mask': 0, 'variants': [0], 'hmma_fns': [],
                'bindings': [{'kind': 0, 'desc': 0, 'binding': 0, 'set': 0, 'flags': 0, 'count': 1, 'name': 'cb0'}],
            }

        class FakeGame:
            id = '0100000000002000'

        def make_ns(res_dir, out_dir, stage_of):
            ns = {
                'os': os, 'sys': sys, 're': re, 'json': json, 'struct': struct,
                'collections': collections, 'time': __import__('time'),
                'RES': str(res_dir), 'out': str(out_dir), 'TOOLS': 'vk0', 'INPUTS': 'in0',
                'RAW': True, 'ZSTD_LEVEL': 0, 'VAL_ID': 'val0', 'CHAIN': 'c0', 'VKV': 'v0',
                'ABI': 'a' * 12, 'GAME': FakeGame,
                'ANSWERS': {'subgroup_size': 32, 'ssbo_align': 16},
                'STAGE_OF': stage_of, 'STAGE': {'vs': delta.VK['STAGE_VS'], 'ps': delta.VK['STAGE_FS']},
                'KIND': {0: 'CBUF', 1: 'TEX'}, 'KIND_NUM': kinds,
                'abi': __import__('dmsh_abi'), 'VK': dict(delta.VK), 'zstd': None,
                'delta': delta, 'shader_save': shader_save,
                'PAIR_TAG': {}, 'SHARD_LOC': {}, '_SCANNED_SHARDS': {},
                '_EH': {}, '_EH_OF': {}, '_HEX16': re.compile(r'[0-9a-f]{16}'),
                'stage': lambda *a, **kw: None,
            }
            exec(compile(ast.Module(body=body, type_ignores=[]), 'vk_android_build.py', 'exec'), ns)
            return ns

        meta = {'chain': 'c0', 'vk_chain': 'v0', 'game': FakeGame.id, 'inputs': 'in0'}
        with tempfile.TemporaryDirectory() as tmp:
            # 1) Empty results
            res_e, out_e = Path(tmp) / 'res_e', Path(tmp) / 'out_e'
            res_e.mkdir(); out_e.mkdir()
            ns_e = make_ns(res_e, out_e, {})
            st_e, bad_e, cut_e = ns_e['check_results_meta']([])
            self.assertEqual((st_e, bad_e, cut_e), ({}, [], []))
            sum_e = ns_e['_new_summary']()
            ns_e['write_library_stream']([], st_e, sum_e)
            shader_save._write_indexes_python(str(out_e), meta, None, [], {}, kinds)
            self.assertEqual(json.loads((out_e / 'index.json').read_text())['shaders'], {})
            self.assertEqual(json.loads((out_e / '_vk_build.json').read_text()), [])

            # 2) Mixed ok shard + standalone ok .r + failed .r + DMSH_VK_LOOSE=1
            res_m, out_m = Path(tmp) / 'res_m', Path(tmp) / 'out_m'
            res_m.mkdir(); out_m.mkdir()
            k_sh, k_r, k_fail = '0000000000000001', '0000000000000002', '0000000000000003'
            stage_of = {k_sh: 'ps', k_r: 'vs', k_fail: 'ps'}
            ns_m = make_ns(res_m, out_m, stage_of)
            ns_m['write_shard'](str(res_m / 'b_0.rb'), [
                (k_sh, 'ok', '', (sample_refl(k_sh, 'ps'), [(0, len(spv_bytes), spv_bytes, 0, None)]), None, '1' * 16),
            ])
            ns_m['write_result'](k_r, 'ok', '', (sample_refl(k_r, 'vs'), [(0, len(spv_bytes), spv_bytes, 0, None)]), None, eh='2' * 16)
            ns_m['write_result'](k_fail, 'translation failed', 'boom', None, None)

            with patch.dict(os.environ, {'DMSH_VK_LOOSE': '1'}):
                ns_m2 = make_ns(res_m, out_m, stage_of)
                st_m, bad_m, cut_m = ns_m2['check_results_meta']([k_sh, k_r, k_fail])
                self.assertEqual(cut_m, [])
                self.assertEqual(bad_m, [(k_fail, 'translation failed', 'boom')])
                sum_m = ns_m2['_new_summary']()
                ns_m2['_record_summary'](sum_m, k_fail, 'translation failed', 'boom')
                ns_m2['write_library_stream']([k_sh, k_r, k_fail], st_m, sum_m)
                bad_map = {k: err for k, _, err in bad_m}
                shader_save._write_indexes_python(
                    str(out_m), meta, None,
                    ns_m2['_index_rows_iter']([k_sh, k_r, k_fail], st_m, bad_map),
                    ns_m2['SHARD_LOC'], kinds,
                )
            self.assertEqual((out_m / 'spv' / f'{k_sh}.spv').read_bytes(), spv_bytes)
            self.assertEqual((out_m / 'spv' / f'{k_r}.spv').read_bytes(), spv_bytes)
            idx_m = json.loads((out_m / 'index.json').read_text())
            self.assertEqual(sorted(idx_m['shaders']), [k_sh, k_r])
            log_m = json.loads((out_m / '_vk_build.json').read_text())
            self.assertEqual([r['st'] for r in log_m], ['ok', 'ok', 'translation failed'])

            # 3) Cleanup removes .tmp on exception during Python index streaming
            out_c = Path(tmp) / 'out_c'
            out_c.mkdir()
            def failing_rows():
                yield (k_sh, 'ok', '', (sample_refl(k_sh, 'ps'), None))
                raise RuntimeError('stop')
            with self.assertRaisesRegex(RuntimeError, 'stop'):
                shader_save._write_indexes_python(str(out_c), meta, None, failing_rows(), {}, kinds)
            self.assertFalse((out_c / 'index.json.tmp').exists())
            self.assertFalse((out_c / '_vk_build.json.tmp').exists())

            # 4) Native Writer.indexes crosses the default 4 MiB batch boundary
            lib_path = os.getenv('PEANUTS_PACK_TEST_LIB')
            if lib_path:
                out_n = Path(tmp) / 'out_n'
                out_n.mkdir()
                big_note = 'x' * (600 * 1024)
                big_rows = []
                big_shards = {}
                for i in range(9):  # > 5 MiB total JSON across multiple 4 MiB flushes
                    k = f'{i:016x}'
                    refl = {'stage': 'ps', 'bindings': [{'kind': 'tex'}], 'note': big_note}
                    enc = json.dumps({'key': k, 'st': 'ok', 'err': '', 'refl': refl, 'modules': []}, separators=(',', ':')).encode()
                    big_shards[k] = ('s', 0, {'encoded': enc})
                    big_rows.append((k, 'ok', '', None))
                writer = shader_save.Writer(lib_path)
                self.assertTrue(writer.indexes(out_n, meta, big_rows, big_shards, {'tex': 2}))
                self.assertFalse((out_n / 'index.json.tmp').exists())
                self.assertEqual(len(json.loads((out_n / 'index.json').read_text())['shaders']), 9)
