"""issue #120: the shader split's ooz Oodle decoder and its safety rule (packer/ooz_split.py, shader_split.py main): which worker is started
(the PC builder's program, the phone's library in a worker process, none), that only the game's own decoder waits for the rewrite beside the split, that ooz's
output is written only when the split's tables are the profile's, and that otherwise the split runs again with the game's own decoder and remembers that.
The phone's wiring (PackService, packer/android/build.sh, build.gradle) is read from the sources."""
import os
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
TOOLS = REPO / 'packer'
sys.path.insert(0, str(TOOLS)); sys.path.insert(0, str(REPO / 'packer'))
sys.path.insert(0, str(REPO / 'scripts'))
import tables   # noqa: E402  the large tables of the games (scripts/tables.py): the lookup, and need() for a test that reads them
GAME_ID = '01005270232F2000'   # OCTOPATH TRAVELER 0: a profile with a shader_map.tsv

# a stand-in worker: answers every request with the raw length of b'z' (uepak.OodleHost's protocol)
FAKE = ("import struct, sys\n"
        "i, o = sys.stdin.buffer, sys.stdout.buffer\n"
        "while len(h := i.read(16)) == 16:\n"
        "    c, n = struct.unpack('<QQ', h); i.read(c); o.write(struct.pack('<Q', n) + b'z' * n); o.flush()\n")
ENV = ('DM_OODLE_OOZ', 'DM_OODLE_OOZ_LIB', 'DM_UE_HOST', 'DM_UE_HOST_LIB', 'DM_UE_MODULES', 'DM_OODLE_HOST', 'DM_OODLE_MODULES', 'PN_REUSE_DIR', 'PN_REUSE',
       'DM_SPLIT_DECODER', 'DM_SPLIT_DECODER_OFF', 'DM_OODLE_OOZ_USED', 'PN_REWRITE_BESIDE_DONE', 'DM_GAME', 'DM_PACKER_COMMIT')


class Env(unittest.TestCase):
    def setUp(self):
        self.saved = {k: os.environ.get(k) for k in ENV}
        for k in ENV: os.environ.pop(k, None)
        os.environ['DM_GAME'] = GAME_ID
        self.tmp = Path(tempfile.mkdtemp(prefix='ooz_split_'))
        self.fake = self.tmp / 'fake.py'; self.fake.write_text(f'#!{sys.executable}\n' + FAKE); self.fake.chmod(0o755)

    def tearDown(self):
        for k, v in self.saved.items():
            if v is None: os.environ.pop(k, None)
            else: os.environ[k] = v
        import shutil; shutil.rmtree(self.tmp, ignore_errors=True)


class Worker(Env):
    def test_which_worker(self):
        import ooz_split
        self.assertIsNone(ooz_split.argv())
        os.environ['DM_OODLE_OOZ_LIB'] = 'libunoodle.so'
        self.assertIsNone(ooz_split.argv(), 'the library needs the worker command')
        os.environ['DM_UE_HOST'] = '/system/bin/linker64 /data/x/python/bin/nxpack_worker'
        a = ooz_split.argv()
        self.assertEqual(a[:2], ['/system/bin/linker64', '/data/x/python/bin/nxpack_worker'])
        self.assertEqual(a[-1], 'libunoodle.so'); self.assertIn('unoodle_main', a[-2])
        os.environ['DM_OODLE_OOZ'] = '/pc/unoodle'
        self.assertEqual(ooz_split.argv(), ['/pc/unoodle'], 'the PC builder\'s program wins')
        os.environ['DM_SPLIT_DECODER_OFF'] = '1'
        self.assertIsNone(ooz_split.argv(), 'the rerun takes the game\'s own decoder')

    def test_ooz_never_waits_for_the_rewrite(self):
        """shader_split.oodle_ask with the ooz worker starts it without rewrite_wait.wait(); without it, the game's own decoder waits first"""
        import rewrite_wait, shader_split
        os.environ.update(DM_UE_HOST=sys.executable, DM_UE_HOST_LIB='libgame.so', DM_UE_MODULES=str(self.tmp), DM_OODLE_OOZ=str(self.fake))
        with mock.patch.object(rewrite_wait, 'wait', side_effect=AssertionError('waited')):
            shader_split._OODLE = None
            self.assertEqual(shader_split.oodle_ask(b'abc', 4), (b'zzzz', False))
            self.assertEqual(shader_split._OODLE[0].args, [str(self.fake)])
            shader_split.oodle_close()
        os.environ.pop('DM_OODLE_OOZ')
        with mock.patch.object(rewrite_wait, 'wait', side_effect=RuntimeError('waited')):
            with self.assertRaisesRegex(RuntimeError, 'waited'): shader_split.oodle_ask(b'abc', 4)
        shader_split._OODLE = None

    def test_lzna_and_bitknit_go_to_the_game_decoder(self):
        """a stream ooz cannot decode (LZNA 5, Bitknit 11) closes a running ooz worker and starts the game's own decoder; with no game decoder the ooz worker takes it as before"""
        import ooz_split, rewrite_wait, shader_split
        lzna, kraken = b'\x8c\x05abc', b'\x8c\x06abc'
        self.assertTrue(shader_split.ooz_cannot(lzna)); self.assertTrue(shader_split.ooz_cannot(b'\xcc\x8b'))
        for other in (kraken, b'\x8c\x0a', b'\x8c\x0c', b'\x8c', b'\x05\x05'): self.assertFalse(shader_split.ooz_cannot(other))
        shader_split._OODLE = None
        with mock.patch.object(ooz_split, 'argv', lambda: [sys.executable, str(self.fake)]), mock.patch.object(ooz_split, 'mark', lambda: None):
            self.assertEqual(shader_split.oodle_ask(lzna, 4), (b'zzzz', False), 'no game decoder: the ooz worker gets it')
            self.assertTrue(shader_split._OODLE_OOZ)
            os.environ.update(DM_UE_HOST=sys.executable, DM_UE_HOST_LIB='libgame.so', DM_UE_MODULES=str(self.tmp))
            self.assertEqual(shader_split.oodle_ask(kraken, 4), (b'zzzz', False), 'Kraken stays with the running ooz worker')
            with mock.patch.object(rewrite_wait, 'wait', side_effect=RuntimeError('game decoder')):
                with self.assertRaisesRegex(RuntimeError, 'game decoder'): shader_split.oodle_ask(lzna, 4)
            self.assertIsNone(shader_split._OODLE, 'the ooz worker was closed for the LZNA stream')
        shader_split._OODLE = None

    def test_unreal_ooz_worker_never_waits(self):
        import rewrite_wait, ue_ondevice
        with mock.patch.object(rewrite_wait, 'wait', side_effect=AssertionError('waited')):
            w = ue_ondevice.OozWorker([sys.executable, '-c', FAKE])
            self.assertEqual(w(b'ab', 3), b'zzz'); w.close()
        with mock.patch.object(rewrite_wait, 'wait', side_effect=RuntimeError('waited')):
            with self.assertRaisesRegex(RuntimeError, 'waited'): ue_ondevice.DeviceOodle('x', 'y', 'z')

    def test_oodle_serve_fills_profile_path_when_unset(self):
        import rewrite_wait, shader_split, ue_ondevice
        mods = self.tmp / 'mods'; mods.mkdir()
        prof = mods / 'profile.bin'
        # Without profile.bin, DM_PROFILE_PATH stays unset.
        self.assertNotIn('DM_PROFILE_PATH', ue_ondevice.host_env(str(mods), {}))
        prof.write_bytes(b'RPNP')
        # Missing or empty DM_PROFILE_PATH falls back to modules/profile.bin.
        self.assertEqual(ue_ondevice.host_env(str(mods), {}), {'DM_OODLE_SERVE': '1', 'DM_PROFILE_PATH': str(prof)})
        self.assertEqual(ue_ondevice.host_env(str(mods), {'DM_PROFILE_PATH': ''})['DM_PROFILE_PATH'], str(prof))
        # Explicit DM_PROFILE_PATH is preserved.
        self.assertEqual(ue_ondevice.host_env(str(mods), {'DM_PROFILE_PATH': '/explicit.bin'})['DM_PROFILE_PATH'], '/explicit.bin')

        captured = []
        class FakeProc:
            def __init__(self, argv, **kw):
                captured.append(kw.get('env', {}))
                self.stdin = self.stdout = mock.Mock()
                self.stdout.read.return_value = struct.pack('<Q', 0)
            def poll(self): return 0
            def wait(self, timeout=None): return 0
            def kill(self): pass

        old_prof = os.environ.get('DM_PROFILE_PATH')
        try:
            os.environ['DM_PROFILE_PATH'] = ''
            with mock.patch.object(rewrite_wait, 'wait', lambda: None), mock.patch.object(subprocess, 'Popen', FakeProc):
                dev = ue_ondevice.DeviceOodle(sys.executable, 'libnxhost.so', str(mods))
                dev.close()
                self.assertEqual(captured[-1]['DM_OODLE_SERVE'], '1')
                self.assertEqual(captured[-1]['DM_PROFILE_PATH'], str(prof))
                os.environ.update(DM_UE_HOST=sys.executable, DM_UE_HOST_LIB='libnxhost.so', DM_UE_MODULES=str(mods))
                shader_split._OODLE = None
                shader_split.oodle_ask(b'abc', 4)
                shader_split.oodle_close()
                self.assertEqual(captured[-1]['DM_OODLE_SERVE'], '1')
                self.assertEqual(captured[-1]['DM_PROFILE_PATH'], str(prof))
        finally:
            if old_prof is None: os.environ.pop('DM_PROFILE_PATH', None)
            else: os.environ['DM_PROFILE_PATH'] = old_prof
            shader_split._OODLE = None

    def test_used_markers(self):
        import ooz_split
        tables.need(GAME_ID)
        os.environ.update(DM_OODLE_OOZ=str(self.fake), PN_REUSE_DIR=str(self.tmp / 'reuse'))
        self.assertTrue(ooz_split.begin(str(tables.table(GAME_ID, 'shader_map.tsv')), [], str(self.tmp / 'scan')))
        self.assertEqual(os.environ['DM_SPLIT_DECODER'], 'ooz')
        self.assertFalse(ooz_split.used())
        os.makedirs(self.tmp / 'reuse'); ooz_split.mark()
        self.assertTrue(ooz_split.used())
        marks = os.environ['DM_OODLE_OOZ_USED'].split(ooz_split.LIST_SEP)
        self.assertIn(str(self.tmp / 'scan.ooz-used'), marks); self.assertIn(str(self.tmp / 'reuse/ooz.used'), marks)
        self.assertTrue((self.tmp / 'scan.ooz-used').exists(), 'a resumed split knows its kept results hold ooz output')
        ooz_split.end()
        for k in ('DM_SPLIT_DECODER', 'DM_SPLIT_DECODER_OFF', 'DM_OODLE_OOZ_USED'): self.assertNotIn(k, os.environ, 'the app process\'s environment is left clean')

    def test_no_profile_map_no_ooz(self):
        import ooz_split
        os.environ['DM_OODLE_OOZ'] = str(self.fake)
        self.assertFalse(ooz_split.begin(str(self.tmp / 'none.tsv'), []))
        self.assertIsNone(ooz_split.argv())

    def test_identity_reads_virtual_nup_mains_and_separates_missing(self):
        import hashlib, ooz_split
        prof = self.tmp / 'shader_map.tsv'; prof.write_bytes(b'k\tvs\t0\n')
        dump = self.tmp / 'dump'
        for sub, tag in (('base', b'v101'), ('updates/65536', b'v102')):
            exefs = dump / sub / 'exefs'; exefs.mkdir(parents=True)
            (exefs / 'main').write_bytes(tag * 512)
            (exefs / 'main.npdm').write_bytes(b'META' + b'\0' * 0x6c + bytes([0x80, 0, 0, 0, 0x20, 0, 0, 0]) + b'\0' * 8 + b'ACI0' + b'\0' * 12 + (0x01003F00163CE000).to_bytes(8, 'little') + b'\0' * 0x68)
            (dump / sub / 'romfs').mkdir()
        nup_file = self.tmp / 'game.nup'
        r = subprocess.run([sys.executable, str(REPO / 'packer/nup_pack.py'), '--raw', str(dump), str(nup_file)], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        os.environ['DM_OODLE_OOZ'] = str(self.fake)
        id_base = ooz_split._identity(str(prof), [f'{nup_file}:base/exefs/main'])
        id_upd = ooz_split._identity(str(prof), [f'{nup_file}:update/65536/exefs/main'])
        self.assertNotEqual(id_base, id_upd, 'distinct main builds inside a .nup must not collide on the refusal marker')
        # matches hashing the real bytes directly
        expected = hashlib.sha256(repr((str(self.fake), None)).encode())
        expected.update(hashlib.sha256(prof.read_bytes()).digest())
        expected.update(hashlib.sha256(b'v101' * 512).digest())
        self.assertEqual(id_base, expected.hexdigest())
        # distinct missing paths must not collide either
        miss_a = ooz_split._identity(str(prof), [str(self.tmp / 'missing_a')])
        miss_b = ooz_split._identity(str(prof), [str(self.tmp / 'missing_b')])
        self.assertNotEqual(miss_a, miss_b)

    def test_scan_results_kept_apart(self):
        import shader_split
        a = shader_split.scan_digest(['x'], [], sources=[])
        os.environ['DM_SPLIT_DECODER'] = 'ooz'
        self.assertNotEqual(shader_split.scan_digest(['x'], [], sources=[]), a)
        self.assertIn("'DM_SPLIT_DECODER'", (TOOLS / 'shader_split.py').read_text(encoding='utf-8'))
        self.assertIn("k.startswith('DM_SPLIT_')", (REPO / 'engine/peanuts/reuse/split_reuse.py').read_text(encoding='utf-8'), 'split_reuse keys every DM_SPLIT_ variable')
        self.assertIn("'decoder\\tooz\\n' if ooz", (TOOLS / 'ue_ondevice.py').read_text(encoding='utf-8'), 'archives ooz decoded are not reused by the game decoder\'s split')

    def test_ue_archives_of_other_tools_not_reused(self):   # decoded archives are reused only by the same uepak.py, ue_ondevice.py and ooz_split.py
        import shutil, ue_ondevice, uepak
        romfs = self.tmp / 'romfs'; romfs.mkdir(); (romfs / 'pakchunk0-Switch.pak').write_bytes(b'pak')
        other = self.tmp / 'other'; other.mkdir()
        for f in ('uepak.py', 'ue_ondevice.py', 'ooz_split.py'): shutil.copy(TOOLS / f, other / f)
        with open(other / 'uepak.py', 'a') as f: f.write('\n# a reader of another version\n')
        out = self.tmp / 'ue_shaders'
        def decode():
            with mock.patch.object(uepak, 'io_shader_tocs', return_value=[]), mock.patch.object(uepak, 'job', side_effect=RuntimeError('decoded again')):
                return ue_ondevice.decode(str(romfs), 'unused-main', str(out))
        out.mkdir()
        for name, here in (('older tools', other), ('this version', None)):
            with mock.patch.object(ue_ondevice, 'HERE', str(here or TOOLS)): st = ue_ondevice.stamp(str(romfs)) + ue_ondevice.tools_line()
            (out / 'stamp').write_text(st)
            with self.subTest(name):
                if here: self.assertRaisesRegex(RuntimeError, 'decoded again', decode)
                else: self.assertEqual(decode(), str(out))
        (out / 'stamp').write_text(ue_ondevice.stamp(str(romfs)))   # a folder an APK before the tools line decoded
        self.assertRaisesRegex(RuntimeError, 'decoded again', decode)


class Fallback(Env):
    """shader_split.main with split_once, the comparison and the writing stood in for"""
    def setUp(self):
        tables.need(GAME_ID)   # shader_split.main reads the profile's map (DM_GAME)
        super().setUp()

    def run_main(self, results, used=True, decoder=True, differs=None):
        import shader_split, ooz_split
        os.environ['DM_OODLE_OOZ'] = str(self.fake)
        os.environ['PN_REUSE_DIR'] = str(self.tmp / 'reuse'); os.makedirs(self.tmp / 'reuse', exist_ok=True)
        if decoder: os.environ.update(DM_UE_HOST=sys.executable, DM_UE_HOST_LIB='libgame.so', DM_UE_MODULES=str(self.tmp))
        calls, saved = [], []
        def once():
            calls.append((ooz_split.argv(), os.environ.get('DM_SPLIT_DECODER')))
            if used and ooz_split.argv(): ooz_split.mark()
            r = results[len(calls) - 1]
            if isinstance(r, BaseException): raise r
            return r, ('pkg', 'm', 'f', 'p', 'o')
        with mock.patch.object(shader_split, 'split_once', once), mock.patch.object(shader_split, 'save', lambda out, paths: saved.append(out)), \
             mock.patch.object(shader_split, 'profile_differs', lambda out, *a: differs(out) if differs else None), \
             mock.patch.object(sys, 'argv', ['shader_split.py', 'romfs', 'main', 'pkg', 'm', 'f', 'p', 'o']):
            shader_split.main()
        return calls, saved

    def test_profile_tables_ooz_output_kept(self):
        calls, saved = self.run_main(['ooz'])
        self.assertEqual(len(calls), 1); self.assertEqual(calls[0][1], 'ooz'); self.assertEqual(saved, ['ooz'])
        self.assertFalse((self.tmp / 'reuse/ooz.refused').exists())
        self.assertNotIn('DM_SPLIT_DECODER', os.environ)

    def test_other_tables_game_decoder_again(self):
        calls, saved = self.run_main(['ooz', 'game'], differs=lambda out: 'made a shader_map.tsv that differs' if out == 'ooz' else None)
        self.assertEqual(len(calls), 2)
        self.assertIsNotNone(calls[0][0]); self.assertIsNone(calls[1][0], 'the rerun uses the game\'s own decoder'); self.assertIsNone(calls[1][1])
        self.assertEqual(saved, ['game'], 'ooz\'s output is never written')
        self.assertTrue((self.tmp / 'reuse/ooz.refused').exists())
        # the next split of the same files goes to the game's decoder at once
        calls, saved = self.run_main(['game'])
        self.assertEqual(len(calls), 1); self.assertIsNone(calls[0][0])

    def test_a_split_that_stops_with_ooz_runs_again(self):
        import shader_split
        for e in (SystemExit('[RED] the ooz worker failed'), ValueError('bad stream'), shader_split.OozDiffers('the targeted scan made a shader_map.tsv that differs')):
            calls, saved = self.run_main([e, 'game'])
            self.assertEqual(len(calls), 2, e); self.assertEqual(saved, ['game'])
            os.unlink(self.tmp / 'reuse/ooz.refused'); os.unlink(self.tmp / 'reuse/ooz.used')

    def test_an_interrupt_is_not_a_fallback(self):
        with self.assertRaises(KeyboardInterrupt): self.run_main([KeyboardInterrupt()])

    def test_memory_error_is_not_a_fallback(self):
        with self.assertRaises(MemoryError): self.run_main([MemoryError('oom')])
        self.assertFalse((self.tmp / 'reuse/ooz.refused').exists())

    def test_ooz_not_used_no_rerun(self):
        calls, saved = self.run_main(['plain'], used=False, differs=lambda out: 'differs')
        self.assertEqual(len(calls), 1); self.assertEqual(saved, ['plain'])
        with self.assertRaises(SystemExit): self.run_main([SystemExit('[RED] x')], used=False)

    def test_pc_without_a_game_decoder_writes_as_before(self):
        """The PC builder: no game decoder to fall back to; pack_android.py ooz_split_checked refuses tables that are not the profile's"""
        calls, saved = self.run_main(['ooz'], decoder=False, differs=lambda out: 'differs')
        self.assertEqual(len(calls), 1); self.assertEqual(saved, ['ooz'])
        self.assertIn('ooz_split_checked(ooz, g, tmp, ver)', (REPO / 'scripts/pack_android.py').read_text(encoding='utf-8'))


class Phone(unittest.TestCase):
    """The phone's wiring, from the sources"""
    def test_pack_service_sets_the_library(self):
        s = (REPO / 'app/src/ondevice/java/dev/peanuts/app/PackService.java').read_text(encoding='utf-8')
        self.assertIn('findLibrary("unoodle")', s)
        self.assertIn('PackEngine.setenv("DM_OODLE_OOZ_LIB", ooz == null ? "" : "libunoodle.so");', s)
        self.assertLess(s.index('"DM_OODLE_OOZ_LIB"'), s.index('PackJobPlanner.readEnvAssignments(new File(od, "env.txt"))'), 'env.txt can turn it off')
        self.assertIn('PackEngine.setenv("DM_UE_HOST"', s)

    def test_stage_and_apk(self):
        b = (REPO / 'packer/android/build.sh').read_text(encoding='utf-8')
        self.assertIn('third_party/ooz/build.sh $S/lib/libunoodle.so $BIN/clang++ --target=aarch64-linux-android33', b)
        self.assertIn('grep -qaF "$HOME" $S/lib/libunoodle.so', b)
        g = (REPO / 'app/build.gradle').read_text(encoding='utf-8')
        self.assertIn("need += ['lib/libunoodle.so']", g)
        self.assertIn("'libunoodle.so' }", g); self.assertIn('unoodleCheck   //', g)
        order = "['kraken.cpp', 'stdafx.h', 'unoodle.cpp', 'ooz-port.patch', 'ooz-guards.patch', 'ooz-multiarrays.patch', 'ooz-arm64.patch', 'ooz_neon.h', 'build.sh']"
        self.assertIn(order, g)
        sh = (REPO / 'third_party/ooz/build.sh').read_text(encoding='utf-8')
        self.assertIn('SOURCES="' + ' '.join(eval(order)) + '"', sh, 'build.gradle hashes the sources in build.sh\'s order')
        self.assertIn('-fno-strict-overflow', sh, 'Leviathan on arm64 (PR #889)')


if __name__ == '__main__':
    unittest.main()
