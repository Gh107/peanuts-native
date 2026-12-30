"""vk_android_build.py's result files (<RES>/<key>.r): written whole (temporary name, fsync, rename), and a file shorter or longer than its head says, what a stop left
on storage that lost the end of a renamed file (#82), is not a result: the start's check (result_file) has it translated again, and read_result raises ResultCut for one
cut later, which the build translates again instead of stopping. The functions are taken from the script (it cannot be imported) with stand-in globals."""
import ast
import collections
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
TOOLS = REPO / 'packer'
NAMES = (
    'ResultCut', '_StoredCache', 'Stored', 'stored_bytes', 'result_path', 'result_file', 'result_head',
    '_make_head', '_compact_head', '_set_eh', 'write_result', 'write_shard', 'scan_shard', '_shard_sort_key', 'refresh_shards', '_drop_cut_keys',
    'read_result', 'sync_results', 'run_batch', 'worker_batch', '_tmp_owner_gone', 'fin', 'Stop', 'pairs_tag',
    '_NoOpVal', 'entry_parts', 'dim_byte', 'key_int', 'translate_keys',
)
CONST_NAMES = ('RESULT_MAGIC', 'SHARD_MAGIC', 'SHARD_CHUNK')


def vk_functions(res):
    src = (TOOLS / 'vk_android_build.py').read_text(encoding='utf-8')
    # retain the statement list type accepted by ast.Module.
    keep: list[ast.stmt] = [
        n for n in ast.parse(src).body
        if (isinstance(n, (ast.FunctionDef, ast.ClassDef)) and n.name in NAMES)
        or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id in CONST_NAMES for t in n.targets))
    ]
    sys.path.insert(0, str(TOOLS))
    try:
        import vk_android_delta as delta
    finally:
        sys.path.remove(str(TOOLS))
    ns = {
        'os': os, 'sys': sys, 're': re, 'json': json, 'struct': struct, 'collections': collections,
        'RES': str(res), 'TOOLS': 'vk0', 'INPUTS': 'in0', 'RAW': False, 'ZSTD_LEVEL': 19, 'VAL_ID': 'val0',
        'STAGE_OF': {}, 'VK': dict(delta.VK), 'zstd': None, 'delta': delta,
        'hashlib': __import__('hashlib'), 'PAIRS': {}, 'MESH_PRIM': {}, 'PAIR_TAG': {},
        'SHARD_LOC': {}, '_SCANNED_SHARDS': {}, '_EH': {}, '_EH_OF': {}, '_HEX16': re.compile(r'[0-9a-f]{16}'),
        'is_lib': lambda _: False, 'XLATE': '', 'XLATE_LIB': None, '_ensure_xlate_lib': lambda: None,
        'FACTS': {}, 'pc_of': {}, 'DUAL_WANT': set(), 'PS_INPUTS': {}, 'TESS_MODES': {}, 'loc': {}, '_RECS': {},
        'STAGE': {'vs': delta.VK['STAGE_VS'], 'ps': delta.VK['STAGE_FS'], 'cs': delta.VK['STAGE_CS']},
        'KIND_NUM': {0: 0, 1: 1},
        'SLIM_PROC': False,
    }
    exec(compile(ast.Module(body=keep, type_ignores=[]), 'vk_android_build.py', 'exec'), ns)
    return ns


class Results(unittest.TestCase):
    def setUp(self):
        self.res = Path(tempfile.mkdtemp(prefix='vkres_'))
        self.ns = vk_functions(self.res)

    def tearDown(self):
        shutil.rmtree(self.res, ignore_errors=True)

    def write(self, key, mods=((0, b'\x03\x02\x23\x07' * 8), (1, b'\x03\x02\x23\x07' * 3))):
        self.ns['STAGE_OF'][key] = 'ps'
        self.ns['write_result'](key, 'ok', '', ({'stage': 'ps'}, [(v, len(b), b, 0, None) for v, b in mods]), {'in0'})
        return self.res / f'{key}.r'

    def test_whole_file(self):
        p = self.write('00000000000000aa')
        self.assertEqual(self.ns['result_file'](str(p))[1], False)
        self.assertEqual(self.ns['result_head'](str(p))['ps_inputs'], ['in0'])
        key, st, _, (refl, mods) = self.ns['read_result']('00000000000000aa')
        self.assertEqual((key, st, refl), ('00000000000000aa', 'ok', {'stage': 'ps'}))
        self.assertEqual([self.ns['stored_bytes'](m[2]) for m in mods], [b'\x03\x02\x23\x07' * 8, b'\x03\x02\x23\x07' * 3])
        self.assertEqual([n for n in os.listdir(self.res)], ['00000000000000aa.r'])   # no temporary file left

    def test_cut_modules(self):   # #82: the head whole, the modules not: not a result, so the shader is translated again
        p = self.write('00000000000000bb')
        with open(p, 'r+b') as f: f.truncate(p.stat().st_size - 5)
        self.assertEqual(self.ns['result_file'](str(p)), (None, True))
        self.assertIsNone(self.ns['result_head'](str(p)))
        with self.assertRaises(self.ns['ResultCut']): self.ns['read_result']('00000000000000bb')

    def test_cut_head(self):
        p = self.write('00000000000000cc')
        with open(p, 'r+b') as f: f.truncate(20)
        self.assertEqual(self.ns['result_file'](str(p)), (None, True))

    def test_longer_than_head(self):   # bytes past the modules: not what write_result made
        p = self.write('00000000000000dd')
        with open(p, 'ab') as f: f.write(b'\0' * 16)
        self.assertEqual(self.ns['result_file'](str(p)), (None, True))

    def test_stale_is_not_cut(self):   # another build's result: rebuilt, but not reported as cut
        p = self.write('00000000000000ee')
        self.ns['TOOLS'] = 'vk1'
        self.assertEqual(self.ns['result_file'](str(p)), (None, False))

    def test_any_module_error_is_the_shaders(self):   # fin(): an error of one shader's module (a TypeError the post-passes did not expect) fails that shader, not the build
        (self.res / '00000000000000ab.spv').write_bytes(b'')
        def finish(key, bd, job, c1): raise TypeError("'NoneType' object is not subscriptable")
        self.ns['finish'] = finish
        self.assertEqual(self.ns['fin']('00000000000000ab', str(self.res), {}, b'', {}),
                         ('00000000000000ab', 'reflection failed', "TypeError: 'NoneType' object is not subscriptable", None))
        def finish(key, bd, job, c1): raise KeyError(7)
        self.ns['finish'] = finish   # the errors fin() caught before give the same text
        self.assertEqual(self.ns['fin']('00000000000000ab', str(self.res), {}, b'', {})[1:3], ('reflection failed', 'KeyError: 7'))
        for err in (MemoryError(), OSError(28, 'No space left on device'), self.ns['Stop']()):   # the machine's (a full disk) or a stop (QueueGate), not the shader's
            def finish(key, bd, job, c1, err=err): raise err
            self.ns['finish'] = finish
            with self.assertRaises(type(err)): self.ns['fin']('00000000000000ab', str(self.res), {}, b'', {})
        self.assertEqual(sorted(n for n in os.listdir(self.res) if n.endswith('.r')), [])   # no result written: a rerun translates the shader again

    def test_module_without_entry_point(self):   # vk_android_spv.py Module.interface: a ValueError, which fin() takes as the shader's
        sys.path.insert(0, str(TOOLS))
        try: import vk_android_spv as spv
        finally: sys.path.remove(str(TOOLS))
        m = spv.Module(struct.pack('<7I', spv.MAGIC, 0x10300, 0, 8, 0, 2 << 16 | 17, 1))   # OpCapability Shader, no OpEntryPoint
        with self.assertRaisesRegex(ValueError, 'OpEntryPoint'): m.interface()

    def test_other_zstd_level_is_stale(self):   # DMSH_VK_ZSTD_LEVEL: a result stores its modules as the library does, so another level builds it again
        p = self.write('00000000000000ef')
        self.ns['ZSTD_LEVEL'] = 3
        self.assertEqual(self.ns['result_file'](str(p)), (None, False))

    def test_split_pairs_changed(self):   # a split again with other pso_pairs.tsv rows (load_pairs' fallback, not in the profile inputs): the shaders whose pairs changed
        ns, vs, vs2, ps1, ps2, ps3 = self.ns, 'a' * 16, 'b' * 16, '1' * 16, '2' * 16, '3' * 16
        ns['STAGE_OF'].update({vs: 'vs', vs2: 'vs', ps1: 'ps', ps2: 'ps', ps3: 'ps'})
        def stamp(pairs, mesh=None):
            ns['PAIRS'].clear(); ns['PAIRS'].update(pairs); ns['MESH_PRIM'].clear(); ns['MESH_PRIM'].update(mesh or {})
            ns['PAIR_TAG'].clear(); ns['PAIR_TAG'].update({k: ns['pairs_tag'](k) for k in ns['STAGE_OF']})
        stamp({vs: {ps1}, vs2: {ps3}}, {ps2: {1}})
        for k in (vs, vs2, ps1, ps2, ps3):
            ns['write_result'](k, 'ok', '', ({'stage': ns['STAGE_OF'][k]}, [(0, 4, b'\x03\x02\x23\x07', 0, None)]), None)
        whole = lambda: {k for k in ns['STAGE_OF'] if ns['result_file'](str(self.res / f'{k}.r'))[0]}
        self.assertEqual(whole(), {vs, vs2, ps1, ps2, ps3})
        stamp({vs: {ps1}, vs2: {ps3}, 'c' * 16: {ps1}}, {ps2: {1}})   # a pair of a vertex shader this build does not make: nothing changes
        self.assertEqual(whole(), {vs, vs2, ps1, ps2, ps3})
        stamp({vs: {ps1, ps2}, vs2: {ps3}}, {ps2: {1}})   # vs pads for ps2 too now
        self.assertEqual(whole(), {vs2, ps1, ps2, ps3})
        stamp({vs: {ps1}, vs2: {ps3}}, {})   # ps2 also drawn with a vertex shader: its inputs stay per vertex
        self.assertEqual(whole(), {vs, vs2, ps1, ps3})
        del ns['STAGE_OF'][ps3]; stamp({vs: {ps1}, vs2: {ps3}}, {ps2: {1}})   # vs2's pixel shader not in this build (its padding has no inputs of it)
        self.assertEqual(whole(), {vs, ps1, ps2})

    def test_failure_without_modules(self):
        self.ns['STAGE_OF']['00000000000000ff'] = 'vs'
        self.ns['write_result']('00000000000000ff', 'translation failed', 'no spv', None, None)
        h, cut = self.ns['result_file'](str(self.res / '00000000000000ff.r'))
        self.assertEqual((h['st'], cut), ('translation failed', False))

    def test_not_a_result(self):
        (self.res / '0000000000000011.r').write_bytes(b'not a result')
        self.assertEqual(self.ns['result_file'](str(self.res / '0000000000000011.r')), (None, False))
        self.assertEqual(self.ns['result_file'](str(self.res / 'missing.r')), (None, False))

    def test_kept_shaders_one_sync(self):   # a delta's kept shaders: written unflushed and unnamed, then one os.sync for all of them before they take their names
        keys = [f'{i:016x}' for i in range(1, 6)]; tmps = []
        for k in keys:
            self.ns['STAGE_OF'][k] = 'ps'
            t = self.ns['write_result'](k, 'ok', '', ({'stage': 'ps', 'reused': 'v0'}, [(0, 8, b'\x03\x02\x23\x07' * 2, 0, None)]), None, sync=False)
            self.assertTrue(t.endswith('.tmp') and os.path.isfile(t)); tmps.append((t, k))
        self.assertEqual([n for n in os.listdir(self.res) if n.endswith('.r')], [])   # no result under its name before the sync
        order = []
        with mock.patch.object(os, 'sync', lambda: order.append('sync'), create=True), mock.patch.object(os, 'fsync', side_effect=AssertionError('an fsync each')), \
                mock.patch.object(os, 'replace', side_effect=lambda a, b, _r=os.replace: (order.append('replace'), _r(a, b))):
            self.ns['sync_results'](tmps)
        self.assertEqual(order, ['sync'] + ['replace'] * len(keys))
        self.assertEqual(sorted(os.listdir(self.res)), [k + '.r' for k in keys])
        for k in keys: self.assertEqual(self.ns['result_file'](str(self.res / f'{k}.r'))[0]['reused'], 'v0')

    def test_kept_shaders_without_os_sync(self):   # Windows: an fsync each, still before the rename
        self.ns['STAGE_OF']['0000000000000077'] = 'ps'
        t = self.ns['write_result']('0000000000000077', 'ok', '', ({'stage': 'ps'}, []), None, sync=False)
        n = []
        real = os.fsync
        with mock.patch.object(os, 'sync', create=True) as sy:
            del os.sync
            try:
                with mock.patch.object(os, 'fsync', side_effect=lambda fd: (n.append(fd), real(fd))): self.ns['sync_results']([(t, '0000000000000077')])
            finally: os.sync = sy
        self.assertEqual(len(n), 1); self.assertTrue((self.res / '0000000000000077.r').is_file())

    def test_stale_temporary_files(self):   # a stopped build's (this process, or one that ended) go at the start; a running build's stay
        gone = self.ns['_tmp_owner_gone']
        self.assertTrue(gone(f'0000000000000001.r.{os.getpid()}.tmp'))
        self.assertTrue(gone('0000000000000001.r.notapid.tmp'))
        if os.name != 'nt':
            self.assertFalse(gone(f'0000000000000001.r.{os.getppid()}.tmp'))
            child = subprocess.Popen([sys.executable, '-c', '']); child.wait()   # a pid whose process has ended
            self.assertTrue(gone(f'0000000000000001.r.{child.pid}.tmp'))
            self.assertTrue(gone('0000000000000001.r.99999999999.tmp'))   # no pid is that large

    def test_flushed_before_rename(self):   # the order that keeps a renamed file whole
        src = (TOOLS / 'vk_android_build.py').read_text()
        body = src[src.index('def write_result('):src.index('def read_result(')]
        self.assertLess(body.index('os.fsync('), body.index('os.replace('))


    # run_batch writes all ok results to one .rb shard with one fsync and one rename (no os.sync), and failures as individual .r files.
    def test_run_batch_writes_one_shard_and_individual_failures(self):
        keys = [f'{i:016x}' for i in range(1, 5)]
        bad_key = f'{99:016x}'
        for k in keys + [bad_key]:
            self.ns['STAGE_OF'][k] = 'ps'
        self.ns['PS_INPUTS'] = {}
        self.ns['progress'] = lambda *a, **kw: None
        self.ns['_EH'].update({k: f'{i:016x}' for i, k in enumerate(keys, 10)})
        self.ns['batch_results'] = lambda b: [
            (k, 'ok', '', ({'stage': 'ps'}, [(0, 8, b'\x03\x02\x23\x07' * 2, 0, None)]), {'in0'})
            for k in keys
        ] + [(bad_key, 'translation failed', 'boom', None, None)]
        order = []
        real_fsync = os.fsync
        with mock.patch.object(os, 'sync', side_effect=AssertionError('global os.sync'), create=True), \
                mock.patch.object(os, 'fsync', side_effect=lambda fd: (order.append('fsync'), real_fsync(fd))), \
                mock.patch.object(os, 'replace', side_effect=lambda a, b, _r=os.replace: (order.append('replace'), _r(a, b))):
            self.ns['run_batch'](keys + [bad_key], count=False)
        self.assertEqual(order, ['fsync', 'replace', 'fsync', 'replace'])
        self.assertEqual(sorted(os.listdir(self.res)), [f'{bad_key}.r', f'b_{keys[0]}.rb'])
        for i, k in enumerate(keys, 10):
            self.assertEqual(self.ns['_EH_OF'][k], f'{i:016x}')
            rk, st, _, (refl, mods) = self.ns['read_result'](k)
            self.assertEqual((rk, st), (k, 'ok'))
            self.assertNotIn('eh', refl)
            self.assertEqual(self.ns['stored_bytes'](mods[0][2]), b'\x03\x02\x23\x07' * 2)
        h, cut = self.ns['result_file'](str(self.res / f'{bad_key}.r'))
        self.assertEqual((h['st'], cut), ('translation failed', False))

    def test_shard_write_scan_and_head_order(self):
        k1, k2 = '0000000000000010', '0000000000000020'
        for k in (k1, k2):
            self.ns['STAGE_OF'][k] = 'ps'
        sp = str(self.res / 'b_0000000000000010.rb')
        items = [
            (k1, 'ok', '', ({'stage': 'ps'}, [(0, 8, b'\x03\x02\x23\x07' * 2, 0, None)]), {'in0'}, 'a' * 16),
            (k2, 'ok', '', ({'stage': 'ps'}, [(0, 4, b'\x01\x02\x03\x04', 0, None)]), {'in1'}, 'b' * 16),
        ]
        self.ns['write_shard'](sp, items)
        compact = self.ns['SHARD_LOC'][k1][2]
        self.assertNotIn('refl', compact)
        self.assertNotIn('modules', compact)
        self.assertEqual(json.loads(compact['encoded'])['refl'], {'stage': 'ps'})
        entries, cut = self.ns['scan_shard'](sp)
        self.assertFalse(cut)
        self.assertEqual([h['key'] for h, _ in entries], [k1, k2])
        raw = Path(sp).read_bytes()
        self.assertEqual(raw[:8], self.ns['SHARD_MAGIC'])
        self.assertEqual(raw[-8:], self.ns['SHARD_MAGIC'])
        self.assertEqual(struct.unpack_from('<Q', raw, len(raw) - 16)[0], len(raw))
        jlen = struct.unpack_from('<I', raw, 16)[0]
        head_txt = raw[20:20 + jlen].decode('utf-8')
        self.assertLess(head_txt.index('"st"'), head_txt.index('"eh"'))
        self.assertLess(head_txt.index('"eh"'), head_txt.index('"refl"'))

        # fresh namespace scans shard from disk
        ns2 = vk_functions(self.res)
        ns2['STAGE_OF'].update({k1: 'ps', k2: 'ps'})
        heads = {}
        self.assertEqual(ns2['refresh_shards'](heads), [])
        self.assertEqual(sorted(heads), [k1, k2])
        self.assertEqual(ns2['_EH_OF'], {k1: 'a' * 16, k2: 'b' * 16})
        _, _, _, (refl, mods) = ns2['read_result'](k2)
        self.assertNotIn('eh', refl)
        self.assertEqual(ns2['stored_bytes'](mods[0][2]), b'\x01\x02\x03\x04')

    def test_cut_and_corrupt_shards(self):
        k1, k2 = '0000000000000031', '0000000000000032'
        self.ns['STAGE_OF'].update({k1: 'ps', k2: 'ps'})
        sp = self.res / 'b_cut.rb'
        self.ns['write_shard'](str(sp), [
            (k1, 'ok', '', ({'stage': 'ps'}, [(0, 8, b'\x03\x02\x23\x07' * 2, 0, None)]), None, '1' * 16),
            (k2, 'ok', '', ({'stage': 'ps'}, [(0, 8, b'\x04\x02\x23\x07' * 2, 0, None)]), None, '2' * 16),
        ])
        good = sp.read_bytes()
        for label, bad in (
            ('short', good[:10]),
            ('bad_magic', b'XXXXXXXX' + good[8:]),
            ('bad_ver', good[:8] + struct.pack('<II', 99, 2) + good[16:]),
            ('cut_footer', good[:-5]),
            ('trailing_byte', good + b'\0'),
            ('bad_total', good[:-16] + struct.pack('<Q', len(good) - 1) + good[-8:]),
        ):
            with self.subTest(label=label):
                sp.write_bytes(bad)
                self.assertEqual(self.ns['scan_shard'](str(sp)), (None, True))

        # read_result raises ResultCut if truncated after scan, and _drop_cut_keys removes the whole shard and expands keys
        sp.write_bytes(good)
        self.ns['_SCANNED_SHARDS'].clear()
        self.ns['SHARD_LOC'].clear()
        self.assertEqual(self.ns['refresh_shards'](), [])
        with open(sp, 'r+b') as f: f.truncate(len(good) - 20)
        with self.assertRaises(self.ns['ResultCut']): self.ns['read_result'](k2)
        redo = self.ns['_drop_cut_keys']([k2])
        self.assertEqual(sorted(redo), [k1, k2])
        self.assertFalse(sp.exists())
        self.assertEqual(self.ns['SHARD_LOC'], {})

    def test_mixed_r_and_rb_resume_rb_ok_wins(self):
        k_ok, k_old, k_fail = '0000000000000041', '0000000000000042', '0000000000000043'
        for k in (k_ok, k_old, k_fail):
            self.ns['STAGE_OF'][k] = 'ps'
        # stale .r for k_ok, legacy .r for k_old, failed .r for k_fail
        self.ns['write_result'](k_ok, 'translation failed', 'old error', None, None)
        self.ns['write_result'](k_old, 'ok', '', ({'stage': 'ps'}, [(0, 4, b'OLD!', 0, None)]), {'in0'}, eh='c' * 16)
        self.ns['write_result'](k_fail, 'reflection failed', 'bad', None, None)
        # .rb has ok for k_ok
        self.ns['write_shard'](str(self.res / f'b_{k_ok}.rb'), [
            (k_ok, 'ok', '', ({'stage': 'ps'}, [(0, 4, b'NEW!', 0, None)]), {'in1'}, 'd' * 16),
        ])
        ns2 = vk_functions(self.res)
        ns2['STAGE_OF'].update({k_ok: 'ps', k_old: 'ps', k_fail: 'ps'})
        heads = {}
        ns2['refresh_shards'](heads, unlink_cut=True)
        for k in (k_ok, k_old, k_fail):
            if k in ns2['SHARD_LOC'] and heads.get(k, {}).get('st') == 'ok':
                continue
            h, _ = ns2['result_file'](ns2['result_path'](k))
            if h:
                ns2['SHARD_LOC'].pop(k, None)
                heads[k] = h
                ns2['_set_eh'](k, h)
        self.assertEqual(heads[k_ok]['st'], 'ok')
        self.assertEqual(ns2['_EH_OF'][k_ok], 'd' * 16)
        self.assertEqual(heads[k_old]['st'], 'ok')
        self.assertEqual(ns2['_EH_OF'][k_old], 'c' * 16)
        self.assertEqual(heads[k_fail]['st'], 'reflection failed')
        self.assertEqual(ns2['stored_bytes'](ns2['read_result'](k_ok)[3][1][0][2]), b'NEW!')

    def test_stored_cache_bounded_4_fds(self):
        files = []
        for i in range(6):
            p = self.res / f's{i}.bin'
            p.write_bytes(f'DATA{i:04d}'.encode())
            files.append(str(p))
        cache = self.ns['_StoredCache'](4)
        try:
            for i in range(6):
                d = self.ns['stored_bytes'](self.ns['Stored'](files[i], 0, 8), cache)
                self.assertEqual(d, f'DATA{i:04d}'.encode())
                self.assertLessEqual(len(cache.fds), 4)
            # re-read an already-open file and confirm LRU eviction stays <= 4
            self.assertEqual(self.ns['stored_bytes'](self.ns['Stored'](files[3], 4, 4), cache), b'0003')
            self.assertEqual(len(cache.fds), 4)
        finally:
            cache.close()
        self.assertEqual(len(cache.fds), 0)

    def test_no_val_stamp_invalidation(self):
        k = '0000000000000051'
        self.ns['STAGE_OF'][k] = 'ps'
        nv = self.ns['_NoOpVal']()
        self.assertEqual(nv.version, 'skipped')
        self.assertIsNone(nv(b'\x03\x02\x23\x07'))
        self.ns['write_result'](k, 'ok', '', ({'stage': 'ps'}, []), None)
        self.assertIsNotNone(self.ns['result_file'](str(self.res / f'{k}.r'))[0])
        self.ns['VAL_ID'] = nv.version
        self.assertEqual(self.ns['result_file'](str(self.res / f'{k}.r')), (None, False))

    def test_eh_matches_delta_library_hashes(self):
        delta = self.ns['delta']
        vk = delta.VK
        k = '0000000000000061'
        spv_bytes = struct.pack('<5I', 0x07230203, 0x00010300, 0, 8, 0) + b'\x01' * 32
        c1 = b'\xaa' * 16
        refl = {
            'stage': 'ps', 'flags': 0, 'vin': {}, 'fout': {0: 0}, 'local': [1, 1, 1],
            'uint_mask': 0, 'shared': 0, 'c1': c1.hex(),
            'bindings': [{'kind': 1, 'desc': 6, 'binding': 256, 'set': 0, 'flags': 0, 'count': 1, 'reg': 0, 'off': 0}],
        }
        entry, bb, c1_b = self.ns['entry_parts'](k, refl, 1)
        eh = delta.entry_hash(entry, bb, c1_b, [(0, spv_bytes)])
        # Build a minimal dmsh_vk.lib with the same entry and verify delta.library_hashes agrees byte-for-byte
        blob = bytearray()
        c1_off = 0; blob += c1
        blob += b'\0' * (-len(blob) % 16)
        m_off = len(blob); blob += spv_bytes
        e = bytearray(entry)
        for o, v in zip(delta.POS, (0, 0, c1_off, 0)): struct.pack_into('<I', e, o, v)
        mods = delta.MOD.pack(m_off, len(spv_bytes), len(spv_bytes), 0, vk['CODEC_RAW'], 0)
        eo = vk['HEADER_SIZE']; bo = eo + len(e); mo = bo + len(bb); blob_off = (mo + len(mods) + 15) // 16 * 16
        pad = lambda s: s.encode().ljust(16, b'\0')
        head = delta.HEAD.pack(vk['LIB_MAGIC'], vk['LIB_VERSION'], pad('a139922bad5c'), pad('b139922bad5c'),
                               pad('0100000000001000'), pad('0123456789ab'), 1, eo, 1, bo, 1, mo, blob_off, len(blob), 64, 64, b'0123456789ab')
        data = head + bytes(e) + bb + mods
        data += b'\0' * (blob_off - len(data)) + bytes(blob)
        lib = self.res / 'dmsh_vk.lib'
        lib.write_bytes(data)
        L, hs = delta.library_hashes(str(lib), None, 1)
        L.close()
        self.assertEqual(hs, {k: eh})

    def test_slim_worker_batch_meta_populated_and_cleared(self):
        k = '0000000000000071'
        self.ns['SLIM_PROC'] = True
        seen = {}
        def fake_batch(batch):
            seen['facts'] = dict(self.ns['FACTS'])
            seen['pc_of'] = dict(self.ns['pc_of'])
            seen['pairs'] = dict(self.ns['PAIRS'])
            seen['dual'] = set(self.ns['DUAL_WANT'])
            seen['mesh_prim'] = dict(self.ns['MESH_PRIM'])
            seen['stage'] = dict(self.ns['STAGE_OF'])
            self.ns['_EH'][k] = 'e' * 16
            return [(k, 'ok', '', ({'stage': 'ps'}, []), {'in0'})]
        self.ns['batch_results'] = fake_batch
        meta = {
            'facts': {k: {'tex': [1]}},
            'pc_of': {k: '/test#0'},
            'pairs': {k: {'p1'}},
            'dual': {k},
            'mesh_prim': {k: {2}},
            'stage': {k: 'ps'},
        }
        rs, eh_map = self.ns['worker_batch']([k], {k: ('ps.bin', 0, b'REC')}, {'p1': {3}}, meta)
        self.assertEqual(len(rs), 1)
        self.assertEqual(eh_map, {k: 'e' * 16})
        self.assertEqual(seen['facts'], meta['facts'])
        self.assertEqual(seen['pc_of'], meta['pc_of'])
        self.assertEqual(seen['pairs'], meta['pairs'])
        self.assertEqual(seen['dual'], meta['dual'])
        self.assertEqual(seen['mesh_prim'], meta['mesh_prim'])
        self.assertEqual(seen['stage'], meta['stage'])
        # cleared in finally:
        self.assertEqual(self.ns['FACTS'], {})
        self.assertEqual(self.ns['pc_of'], {})
        self.assertEqual(self.ns['PAIRS'], {})
        self.assertEqual(self.ns['DUAL_WANT'], set())
        self.assertEqual(self.ns['MESH_PRIM'], {})
        self.assertEqual(self.ns['STAGE_OF'], {})
        self.assertEqual(self.ns['_EH'], {})
        self.assertEqual(self.ns['_RECS'], {})
        self.assertEqual(self.ns['PS_INPUTS'], {})

    def test_shard_rejects_bad_modules_and_missing_keys(self):
        def pack_raw(head_obj, payload=b'', count=None):
            j = json.dumps(head_obj, separators=(',', ':')).encode('utf-8')
            body = struct.pack('<I', len(j)) + j + payload
            total = 16 + len(body) + 16
            return self.ns['SHARD_MAGIC'] + struct.pack('<II', 1, 1 if count is None else count) + body + struct.pack('<Q', total) + self.ns['SHARD_MAGIC']

        k = '0000000000000081'
        sp = self.res / 'b_bad.rb'
        cases = (
            ('bool_len', pack_raw({'key': k, 'st': 'ok', 'err': '', 'refl': {}, 'modules': [[0, 1, True, 0]]}, b'\x01')),
            ('len3_mod', pack_raw({'key': k, 'st': 'ok', 'err': '', 'refl': {}, 'modules': [[0, 1, 1]]}, b'\x01')),
            ('len5_mod', pack_raw({'key': k, 'st': 'ok', 'err': '', 'refl': {}, 'modules': [[0, 1, 1, 0, 0]]}, b'\x01')),
            ('missing_st', pack_raw({'key': k, 'err': '', 'refl': {}, 'modules': []})),
            ('missing_err', pack_raw({'key': k, 'st': 'ok', 'refl': {}, 'modules': []})),
            ('missing_refl', pack_raw({'key': k, 'st': 'ok', 'err': '', 'modules': []})),
            ('huge_count', pack_raw({'key': k, 'st': 'ok', 'err': '', 'refl': {}, 'modules': []}, count=1000000)),
        )
        for label, data in cases:
            with self.subTest(label=label):
                sp.write_bytes(data)
                self.assertEqual(self.ns['scan_shard'](str(sp)), (None, True))

    def test_shard_sort_key_numeric_suffix(self):
        sk = self.ns['_shard_sort_key']
        names = ['b_0001_10.rb', 'b_0001_2.rb', 'b_0001.rb', 'b_0001_1.rb', 'k_10.rb', 'k_2.rb', 'k_0.rb']
        self.assertEqual(sorted(names, key=sk), ['b_0001.rb', 'b_0001_1.rb', 'b_0001_2.rb', 'b_0001_10.rb', 'k_0.rb', 'k_2.rb', 'k_10.rb'])

    def test_eh_popped_on_failure(self):
        k = '0000000000000091'
        self.ns['STAGE_OF'][k] = 'ps'
        self.ns['progress'] = lambda *a, **kw: None
        self.ns['_EH'][k] = 'f' * 16
        self.ns['batch_results'] = lambda b: [(k, 'reflection failed', 'bad', None, None)]
        self.ns['run_batch']([k], count=False)
        self.assertNotIn(k, self.ns['_EH'])
        self.assertNotIn(k, self.ns['_EH_OF'])

    def test_cut_mixed_shard_during_ps_inputs_scan(self):
        import concurrent.futures as cf
        p1, p2, vs1, vs2 = '0000000000000101', '0000000000000102', '0000000000000201', '0000000000000202'
        self.ns['STAGE_OF'].update({p1: 'ps', p2: 'ps', vs1: 'vs', vs2: 'vs'})
        self.ns['PAIRS'].update({vs1: {p1, p2}, vs2: {p1}})
        self.ns['BATCH'] = 1
        self.ns['NJ'] = 1
        self.ns['POOL'] = []
        self.ns['cf'] = cf
        self.ns['split_pool'] = type('SP', (), {'PipePool': type('PP', (), {})})()
        self.ns['stage'] = lambda *a, **kw: None
        self.ns['pool_for'] = lambda n: None
        self.ns['open_packs'] = lambda ks: list(ks)
        # Reused pixel shader p1 shares a shard with p2 and vs2; place p1 last and truncate into its payload so read_result(p1) raises ResultCut.
        sp = self.res / 'k_0.rb'
        self.ns['write_shard'](str(sp), [
            (p2, 'ok', '', ({'stage': 'ps', 'reused': 'v0'}, [(0, 4, b'\x02' * 4, 0, None)]), None, 'b' * 16),
            (vs2, 'ok', '', ({'stage': 'vs', 'reused': 'v0'}, [(0, 4, b'\x03' * 4, 0, None)]), None, 'c' * 16),
            (p1, 'ok', '', ({'stage': 'ps', 'reused': 'v0'}, [(0, 4, b'\x01' * 4, 0, None)]), None, 'a' * 16),
        ])
        with open(sp, 'r+b') as f: f.truncate(sp.stat().st_size - 18)
        calls = []
        def fake_run_batch(b, count=True, procs=None):
            calls.append(list(b))
            for x in b:
                if self.ns['STAGE_OF'][x] == 'ps':
                    self.ns['PS_INPUTS'][x] = {1}
        self.ns['run_batch'] = fake_run_batch
        # Stub spv only in case p2 is parsed before p1 triggers ResultCut
        self.ns['spv'] = type('SPV', (), {'SC_INPUT': 1, 'Module': staticmethod(lambda d: d), 'io_locations': staticmethod(lambda m, sc: {1})})()
        # Monkeypatch module-level keys list used by translate_keys
        self.ns['keys'] = [p1, p2, vs1, vs2]
        self.ns['translate_keys']([vs1], count=False)
        # Non-VS keys (p1, p2) re-translated in BATCH=1 chunks FIRST; VS keys (vs1, vs2) only after both PS finished.
        self.assertEqual(sorted(calls[:2]), [[p1], [p2]])
        self.assertEqual(calls[2:], [[vs1], [vs2]])

if __name__ == '__main__':
    unittest.main()
