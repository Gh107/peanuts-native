"""shader_split DM_SPLIT_TARGETED=1 (the phone's split, pack_android.py's): when main's build is one of the profile's, only the RomFS files its shader_map.tsv names
(a member's source reduced to its RomFS file) are scanned, and the result is kept only when its tables are the profile's byte for byte; otherwise every file is scanned,
with a line saying why. Either way the outputs are the full split's. A file that holds only shaders found earlier but pairs them anew makes the targeted pairs differ,
so that dump takes the full scan; with DM_SPLIT_RESUME a stopped fall back resumes as the full scan. No game files needed: a synthetic RomFS and profile."""
import contextlib
import io
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib  # compressed ARC fixture
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'scripts'))
import tables   # noqa: E402  the large tables of the games (scripts/tables.py): need() for a test that reads them
sys.path.insert(0, str(REPO / 'packer'))
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '01007BB017812000'   # shader_split loads a profile at import; other tests expect no default game
import shader_split as ss   # its magics and skey; the splits below run it as a program, on this test's own profile
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had

GAME = '0100F00DF00D0000'   # a profile only this test has (DM_GAMES_DIR)
BUILD = bytes(range(0x10, 0x20))
TABLES = ('shader_map.tsv', 'shader_facts.tsv', 'shader_pairs.tsv', 'pso_pairs.tsv')


def sarc(members):   # a SARC of (name, bytes) members (packer/fuzz/fuzz_shader_split.py's)
    names = b''.join(n + b'\0' + bytes(-(len(n) + 1) % 4) for n, _ in members)
    sfat = b'SFAT' + struct.pack('<HHI', 0xc, len(members), 0x65)
    data, at, offs = b'', 0, []
    for n, m in members:
        offs.append(at); data += m + bytes(-len(m) % 0x100); at = len(data)
    noff = 0
    for (n, m), o in zip(members, offs):
        sfat += struct.pack('<IIII', 0, 0x01000000 | noff // 4, o, o + len(m)); noff += len(n) + 1 + (-(len(n) + 1) % 4)
    head = 0x14 + len(sfat) + 8 + len(names); doff = (head + 0xff) & ~0xff
    d = b'SARC' + struct.pack('<HHII', 0x14, 0xfeff, doff + len(data), doff) + bytes(4) + sfat + b'SFNT' + struct.pack('<HH', 8, 0) + names
    return d + bytes(doff - len(d)) + data


def stage(sph_type, n):
    """(control section, code area) of one stage as packer/fuzz/fuzz_shader_split.py's stage makes it, with n in an instruction word so each n is another shader"""
    code = bytearray(ss.GFX_MAGIC + bytes(0x2c)); code += struct.pack('<I', sph_type) + bytes(0x4c); code += bytes.fromhex('0f00000000000000') * 7 + struct.pack('<Q', n)
    ctl = bytearray(0x880); ctl[:4] = ss.CTL_MAGIC; struct.pack_into('<I', ctl, 0x20, 0x880); struct.pack_into('<I', ctl, 0x704, len(code))
    return bytes(ctl), bytes(code)


def vs(n): return stage(0x0461, n)
def ps(n): return stage(0x1462, n)


def bnsh(v, p):
    """A BNSH of one variation: vertex v, pixel p (packer/fuzz/fuzz_shader_split.py's layout)"""
    d = bytearray(0x300); d[:8] = b'BNSH\0\0\0\0'; d[0x60:0x64] = b'grsc'
    struct.pack_into('<IQ', d, 0x7c, 1, 0x100); struct.pack_into('<Q', d, 0x110, 0x140)
    for si, desc, (ctl, code) in ((0, 0x200, v), (4, 0x240, p)):
        struct.pack_into('<Q', d, 0x148 + 8 * si, desc)
        at = len(d); d += ctl + code
        struct.pack_into('<QQII', d, desc + 8, at, at + len(ctl), len(code), len(ctl))
    struct.pack_into('<I', d, 0x1c, len(d))
    return bytes(d)


# ARC v7 layout coverage.
class MtFramework(unittest.TestCase):
    @staticmethod
    def arc(path_size, members):
        table = bytearray(ss.MTARC + struct.pack('<HH', 7, len(members)))
        offset = len(table) + len(members) * (path_size + 16)
        payload = bytearray()
        for path, data, compress in members:
            stored = zlib.compress(data) if compress else data
            table += path.ljust(path_size, b'\0')
            table += struct.pack('<4I', 0x12345678, len(stored), 0x40000000 | len(data), offset)
            offset += len(stored)
            payload += stored
        return bytes(table + payload)

    def test_arc_v7_both_layouts(self):
        vctl, vcode = vs(1)
        pctl, pcode = ps(2)
        head = ss.MTSPK + bytes(28)
        spk = head + vcode + vctl + pcode + pctl
        members = [(b'other\\plain', b'stored member', False), (b'sc\\NX_64\\root', spk, True)]
        for path_size in (128, 64):
            with self.subTest(path_size=path_size):
                arc = self.arc(path_size, members)
                self.assertEqual(list(ss.mtarc_members(arc, 'test.arc')),
                                 [('other/plain', b'stored member'), ('sc/NX_64/root', spk)])
                found = []
                ss.mtarc_shaders(arc, 'test.arc', found)
                label = 'test.arc#sc/NX_64/root#MTSPK'
                self.assertEqual(found, [
                    (f'{label}@{len(head):#x}', 'vs', vctl, vcode),
                    (f'{label}@{len(head) + len(vcode) + len(vctl):#x}', 'ps', pctl, pcode),
                ])

    def test_arc_v7_short_entry_with_zero_padding(self):   # #1031, a 0x50 table whose 0x90 reading is all zero
        payload = b'shader package'
        offset = 0x8000
        header = bytearray(self.arc(64, [(b'sc/root', payload, True)])[:88])
        struct.pack_into('<I', header, 84, offset)
        archive = header.ljust(offset, b'\0') + zlib.compress(payload)
        self.assertEqual(list(ss.mtarc_members(archive, 'test.arc')), [('sc/root', payload)])

    def test_arc_v7_rejects_invalid_tables(self):
        arc = self.arc(64, [(b'first', b'one', False), (b'second', b'two', False)])
        for field, value in ((8 + 76, 8), (8 + 80 + 76, 8 + 160 + 1), (8 + 80 + 76, len(arc))):
            with self.subTest(field=field, value=value):
                malformed = bytearray(arc)
                struct.pack_into('<I', malformed, field, value)
                with self.assertRaisesRegex(SystemExit, r'\[RED\] test.arc: no consistent ARC v7 entry layout'):
                    list(ss.mtarc_members(malformed, 'test.arc'))

    def test_arc_v7_wide_table_keeps_its_old_reading(self):
        # The 0x90 reading never checked entry order or overlap, so such an archive still reads as 0x90: the strict checks
        # only choose the 0x50 layout for an archive the 0x90 reading cannot decode.
        def wide(payload, rows):
            d = bytearray(ss.MTARC + struct.pack('<HH', 7, len(rows)))
            base = len(d) + 0x90 * len(rows)
            for path, csz, usz, at in rows:
                d += path.ljust(0x80, b'\0') + struct.pack('<4I', 0x12345678, csz, 0x40000000 | usz, base + at)
            return bytes(d + payload)
        two = zlib.compress(b'two')
        out_of_order = wide(b'one' + two, [(b'first', len(two), 3, 3), (b'second', 3, 3, 0)])
        self.assertEqual(list(ss.mtarc_members(out_of_order, 'test.arc')), [('first', b'two'), ('second', b'one')])
        overlapping = wide(b'abcdef', [(b'whole', 6, 6, 0), (b'tail', 3, 3, 3)])
        self.assertEqual(list(ss.mtarc_members(overlapping, 'test.arc')), [('whole', b'abcdef'), ('tail', b'def')])


class Targeted(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp()); self.addCleanup(lambda: shutil.rmtree(self.tmp))
        self.rom = self.tmp / 'romfs'
        self.write('Shader/a.bnsh', bnsh(vs(1), ps(1)))
        self.write('Shader/pack.sarc', sarc([(b'b.bnsh', bnsh(vs(2), ps(2)))]))   # a member: its source is /Shader/pack.sarc/b.bnsh#...
        for i in range(20): self.write(f'Model/m{i:02}.bin', b'no shaders here %d' % i)
        self.write('Zdup/dup.bnsh', bnsh(vs(1), ps(1)))   # only copies of shaders found earlier, paired the same way: named by no map row
        self.main = self.tmp / 'main'; self.main.write_bytes(b'NSO0' + bytes(0x3c) + BUILD + bytes(0x100 - 0x50))
        self.prof = self.tmp / 'profiles' / GAME; self.prof.mkdir(parents=True)
        self.game_tsv(BUILD.hex())

    def write(self, rel, data):
        p = self.rom / rel; p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(data)

    def game_tsv(self, build):
        (self.prof / 'game.tsv').write_text(f'title_id\t{GAME}\nbuild\tv0\t1.0.0\tmain={build}\nshader_groups\t/Shader/=shader\nshader_note\tTest shaders\n')

    def split(self, name, targeted, resume=None, files=None):
        out = self.tmp / name
        env = dict(os.environ, DM_GAME=GAME, DM_GAMES_DIR=str(self.tmp / 'profiles'), J='1', DM_SPLIT_SELECTED='0')
        for k in ('DM_SPLIT_RESUME', 'DM_SPLIT_TARGETED', 'DM_SPLIT_FILES'): env.pop(k, None)
        if files: env['DM_SPLIT_FILES'] = str(files)
        if targeted: env['DM_SPLIT_TARGETED'] = '1'
        if resume: env['DM_SPLIT_RESUME'] = str(resume)
        r = subprocess.run([sys.executable, REPO / 'packer/shader_split.py', self.rom, self.main, out / 'pkg', *[out / t for t in TABLES]],
                           capture_output=True, text=True, env=env)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        return out, r.stdout

    def profile_from(self, out):   # the profile's tables: a full split's
        for t in TABLES: shutil.copyfile(out / t, self.prof / t)

    def same(self, a, b):
        self.assertEqual(sorted(os.listdir(a / 'pkg')), sorted(os.listdir(b / 'pkg')))
        for f in os.listdir(a / 'pkg'): self.assertEqual((a / 'pkg' / f).read_bytes(), (b / 'pkg' / f).read_bytes(), f)
        for t in TABLES: self.assertEqual((a / t).read_bytes(), (b / t).read_bytes(), t)

    def test_low_memory_full_targeted_and_resumed(self):
        # Mix an Unreal archive with the loose BNSH, SARC, and duplicate in setUp.
        records = []
        for tag, freq, (ctl, code) in [(b'SV', 0, vs(10)), (b'SP', 3, ps(11)), (b'SP', 3, ps(11))]:
            record = b'LSLG' + tag + b'\0name\0' + struct.pack('<I', len(code)) + code + struct.pack('<I', len(ctl)) + ctl + bytes(24)
            records.append((record, freq))
        head = bytearray(struct.pack('<5I', 2, 0, 0, 0, len(records)))
        body = bytearray()
        for record, freq in records:
            head += struct.pack('<QIIB', len(body), len(record), len(record), freq)
            body += record
        archives = self.tmp / 'ue_shaders'
        archives.mkdir()
        (archives / 'test.ushaderbytecode').write_bytes(head + bytes(8) + body)
        with mock.patch.dict(os.environ, DM_SPLIT_LOW_MEMORY='0'):
            normal, log = self.split('normal', False, files=self.tmp / 'normal.tsv')
            self.assertNotIn('temporary storage for shader records', log)
        self.profile_from(normal)
        with mock.patch.dict(os.environ, DM_SPLIT_LOW_MEMORY='1'):
            for name, targeted in [('full', False), ('targeted', True), ('resumed', True)]:
                out, log = self.split(name, targeted, self.tmp / 'cache', self.tmp / (name + '.tsv'))
                self.assertIn('temporary storage for shader records', log)
                self.assertNotIn('[RED]', log)
                if name == 'resumed': self.assertIn('resuming the split', log)
                self.same(normal, out)
                if not targeted: self.assertEqual((self.tmp / 'normal.tsv').read_bytes(), (self.tmp / 'full.tsv').read_bytes())

    def test_large_input_offsets_stay_out_of_resume_cache(self):
        with mock.patch.dict(os.environ, DM_SPLIT_LOW_MEMORY='1'), mock.patch.object(ss, 'CACHE_BYTES', 1), ss.shader_storage():
            shaders = ss.Shaders()
            shaders.append(('/test', 'vs', *vs(1)))
            cache = ss.ScanCache(str(self.tmp / 'cache'), 'test')
            cache.add(0, [('test', shaders.uniq, set(), {})])
            cache.flush()
            self.assertFalse(cache.has_batch(0, 1))
            first = next(iter(shaders.uniq.values()))[2]
            self.assertEqual(ss.SHADER_STORE.read(first), vs(1))
            second = ss.SHADER_STORE.append(*ps(2))
            self.assertEqual(ss.SHADER_STORE.read(first), vs(1))
            third = ss.SHADER_STORE.append(*ps(3))
            self.assertEqual(ss.SHADER_STORE.read(second), ps(2))
            self.assertEqual(ss.SHADER_STORE.read(third), ps(3))
        self.assertIsNone(ss.SHADER_STORE)

    def test_temporary_storage_error_stops_the_scan(self):
        with mock.patch.dict(os.environ, DM_SPLIT_LOW_MEMORY='1'), mock.patch.object(ss, 'CACHE_BYTES', 1), ss.shader_storage():
            def scan(_):
                ss.Shaders().append(('/test', 'vs', *vs(1)))
            with mock.patch.object(ss, 'DIRECT', None), mock.patch.object(ss, 'scan_file_in', scan), \
                    mock.patch.object(ss.SHADER_STORE.file, 'write', side_effect=OSError('disk full')):
                with self.assertRaisesRegex(OSError, 'disk full'), contextlib.redirect_stdout(io.StringIO()):
                    ss.scan_file(('test', 'test'))
        self.assertIsNone(ss.SHADER_STORE)

    def test_targeted_equals_full(self):
        full, said = self.split('full', False)
        self.assertNotIn('targeted split', said)
        self.assertIn('/Shader/pack.sarc/b.bnsh#BNSH', (full / 'shader_map.tsv').read_text())
        self.profile_from(full)
        t, said = self.split('targeted', True)
        self.assertIn('targeted split: 2 of 23 RomFS files hold the shaders', said)
        self.assertIn('progress: 2/2', said)   # the count is of the files it reads
        self.assertIn("targeted split: its tables are the profile's, byte for byte", said)
        self.same(full, t)

    def test_older_comment_lines_still_take_the_targeted_scan(self):   # Orbitals Deluxe Edition: its map's first line named the title ID; the split now writes the game's name
        full, _ = self.split('full', False); self.profile_from(full)
        m = self.prof / 'shader_map.tsv'
        m.write_text(''.join('# an older split wrote this line\n' if ln.startswith('#') else ln for ln in m.read_text().splitlines(keepends=True)))
        t, said = self.split('targeted', True)
        self.assertIn("targeted split: its tables are the profile's, byte for byte", said)
        self.same(full, t)
        m.write_text(m.read_text().replace('\t0\t', '\t9\t', 1))   # a data line that differs still sends the dump to the full scan
        t, said = self.split('targeted2', True)
        self.assertIn("made a shader_map.tsv that differs from the profile's", said)

    def test_a_copy_that_pairs_anew_takes_the_full_scan(self):
        self.write('Zdup/cross.bnsh', bnsh(vs(1), ps(2)))   # no shader of its own, but a pair no other file has
        full, _ = self.split('full', False); self.profile_from(full)
        self.assertIn(f'{self.key(vs(1))}\t{self.key(ps(2))}\n', (full / 'shader_pairs.tsv').read_text())
        scan = self.tmp / 'scan'
        t, said = self.split('targeted', True, scan)
        self.assertIn("not taken, the targeted scan made a shader_pairs.tsv that differs from the profile's: every file is scanned", said)
        self.assertIn('progress: 24/24', said)
        self.same(full, t)
        self.assertEqual(sorted(os.listdir(scan)), ['full', 'targeted', 'targeted.failed'])
        t2, said = self.split('again', True, scan)   # a rerun (the phone's after a stop) goes straight to the full scan, from its kept results
        self.assertIn("targeted split: not taken, the targeted scan's tables were found to differ from the profile's by an earlier run on these inputs: every file is scanned", said)   # the wording since the direct mode (DM_SPLIT_DIRECT: each mode names itself)
        self.assertIn('resuming the split: 24 file(s) already scanned', said)
        self.assertNotIn('only these are scanned', said)
        self.same(full, t2)

    def test_the_profiles_file_list_takes_such_copies(self):   # shader_files.tsv (DM_SPLIT_FILES of a full split): every file a shader was found in, so the targeted scan reads them
        self.write('Zdup/cross.bnsh', bnsh(vs(1), ps(2)))
        full, _ = self.split('full', False, files=self.prof / 'shader_files.tsv'); self.profile_from(full)
        listed = [ln for ln in (self.prof / 'shader_files.tsv').read_text().splitlines() if not ln.startswith('#')]
        self.assertEqual(listed, ['Shader/a.bnsh', 'Shader/pack.sarc', 'Zdup/cross.bnsh', 'Zdup/dup.bnsh'])
        t, said = self.split('targeted', True)
        self.assertIn('targeted split: 4 of 24 RomFS files hold the shaders', said)
        self.assertIn("its tables are the profile's, byte for byte", said)
        self.same(full, t)

    def test_ooz_output_that_differs_goes_to_the_games_decoder_before_a_full_scan(self):   # DRAGON QUEST XI S (LZ5): the ooz worker decodes none of it, and a full scan with it takes hours
        full, _ = self.split('full', False); self.profile_from(full)
        m = self.prof / 'shader_map.tsv'; m.write_text(m.read_text().replace('\t0\t', '\t9\t', 1))   # the profile's tables: not what a scan makes
        # the synthetic files hold no Oodle stream: each scan that may use the ooz worker says it did
        run = ("import sys; sys.path.insert(0, sys.argv.pop(1)); import ooz_split, shader_split as ss\n"
               "scan = ss.split_tables\n"
               "def scan_with_ooz(*a, **k):\n"
               "    if ooz_split.argv(): ooz_split.mark()\n"
               "    return scan(*a, **k)\n"
               "ss.split_tables = scan_with_ooz; ss.main()\n")
        out = self.tmp / 'ooz'
        env = dict(os.environ, DM_GAME=GAME, DM_GAMES_DIR=str(self.tmp / 'profiles'), J='1', DM_SPLIT_SELECTED='0', DM_SPLIT_TARGETED='1', DM_OODLE_OOZ='ooz',
                   DM_UE_HOST=sys.executable, DM_UE_HOST_LIB='libgame.so', DM_UE_MODULES=str(self.tmp))
        for k in ('DM_SPLIT_RESUME', 'DM_SPLIT_FILES', 'DM_SPLIT_DECODER_OFF', 'PN_REUSE_DIR'): env.pop(k, None)
        r = subprocess.run([sys.executable, '-c', run, REPO / 'packer', self.rom, self.main, out / 'pkg', *[out / t for t in TABLES]], capture_output=True, text=True, env=env)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        before, again, after = r.stdout.partition("the split runs again with the game's own decoder")
        self.assertTrue(again, r.stdout)
        self.assertNotIn('every file is scanned', before)
        self.assertIn('every file is scanned', after)   # the game's own decoder gives other tables too: that scan is the last word
        self.same(full, out)

    def test_another_build_takes_the_full_scan(self):
        full, _ = self.split('full', False); self.profile_from(full)
        self.game_tsv('00' * 16)
        t, said = self.split('targeted', True)
        self.assertIn(f"targeted split: not taken, main's build {BUILD.hex()} is not one the profile was made from", said)
        self.same(full, t)

    def test_registered_build_outside_shader_versions_scans_new_files(self):   # a supported executable can have unprofiled RomFS shaders
        known, _ = self.split('known', False)
        self.profile_from(known)
        self.game_tsv('12' * 16)
        with (self.prof / 'game.tsv').open('a') as f:
            f.write(f'build\tv65536\t1.0.1\tmain={BUILD.hex()}\nshader_versions\tv0\n')
        self.write('Update/new.bnsh', bnsh(vs(7), ps(8)))
        full, _ = self.split('full', False)
        actual, log = self.split('targeted', True)
        self.same(full, actual)
        self.assertIn('every file is scanned', log)

    def test_single_update_matches_version_tagged_profile(self):   # the union profile has v327680 paths, the Android update-only split does not
        present, _ = self.split('present', False)
        self.profile_from(present)
        mapping = self.prof / 'shader_map.tsv'
        mapping.write_text(mapping.read_text().replace('\t/Shader/', '\t/v327680/Shader/').replace('#BNSH@0x0', '#BNSH@0x100'))
        self.write('Old/old.bnsh', bnsh(vs(19), ps(19)))
        full_union, _ = self.split('union', False)
        old_rows = [ln for ln in (full_union / 'shader_map.tsv').read_text().splitlines() if '\t/Old/' in ln]
        self.assertEqual(len(old_rows), 2)
        with mapping.open('a') as f:
            f.write(old_rows[0].replace('\t/Old/', '\t/v65536/Old/') + '\n')
            f.write(old_rows[1].rsplit('\t', 1)[0] + '\tmain#BNSH@0x0#var0@v65536\n')   # a version tag at the end of an executable source
        for table in TABLES[1:]:
            shutil.copyfile(full_union / table, self.prof / table)
        (self.rom / 'Old/old.bnsh').unlink()
        (self.prof / 'game.tsv').write_text((self.prof / 'game.tsv').read_text().replace('build\tv0', 'build\tv327680')
            + 'build\tv65536\t1.0.0\tmain=' + '12' * 16 + '\nshader_versions\tv65536 v327680\n')
        actual, log = self.split('update-targeted', True)
        self.assertIn("2 shader(s) of the other listed builds", log)
        self.assertIn('targeted split: its tables match the profile for v327680', log)
        self.same(present, actual)

        pso = self.prof / 'pso_pairs.tsv'   # supplemental pairs can be optional for a particular build
        pair = f'{self.key(vs(1))}\t{self.key(ps(2))}\n'
        with pso.open('a') as f:
            f.write(pair)
        optional_pso = self.prof / 'pso_pairs_optional.tsv'
        optional_pso.write_text('v65536\t' + pair)
        actual, log = self.split('update-with-required-pair', True)
        self.assertIn("made a pso_pairs.tsv that differs from the profile's", log)
        self.same(present, actual)
        optional_pso.write_text('v327680\t' + pair)
        actual, log = self.split('update-with-optional-pair', True)
        self.assertIn('targeted split: its tables match the profile for v327680', log)
        self.same(present, actual)

        # regular variation pairs between shared shader keys can differ too.
        with (self.prof / 'shader_pairs.tsv').open('a') as f:
            f.write(pair)
        actual, log = self.split('update-with-required-variation', True)
        self.assertIn("made a shader_pairs.tsv that differs from the profile's", log)
        self.same(present, actual)
        (self.prof / 'shader_pairs_optional.tsv').write_text('v327680\t' + pair)
        actual, log = self.split('update-with-optional-variation', True)
        self.assertIn('targeted split: its tables match the profile for v327680', log)
        self.same(present, actual)

        mapping.write_text(mapping.read_text().replace('/v65536/Old/', '/Old/'))
        optional = self.prof / 'shader_optional.tsv'
        optional.write_text(''.join(row.split('\t')[3] + '\t1.0.0 (v65536) only\n' for row in old_rows))
        actual, log = self.split('update-with-optional-base', True)
        self.assertIn('targeted split: its tables match the profile for v327680', log)
        self.same(present, actual)

        optional.write_text(optional.read_text().replace('(v65536)', '(v327680)', 1))
        actual, log = self.split('update-with-missing-source', True)
        self.assertIn('and the dump has no such file: every file is scanned', log)
        self.same(present, actual)

    def test_a_named_file_missing_takes_the_full_scan(self):
        full, _ = self.split('full', False); self.profile_from(full)
        (self.rom / 'Shader/a.bnsh').unlink()
        full2, _ = self.split('full2', False)
        t, said = self.split('targeted', True)
        self.assertIn("names /Shader/a.bnsh#BNSH", said); self.assertIn('and the dump has no such file: every file is scanned', said)
        self.same(full2, t)

    def test_a_build_without_optional_keys_takes_the_targeted_scan(self):   # shader_optional.tsv: Mario Kart World 1.8.0 as update 917504 lacks one shader of the map
        self.write('Shader/pack.sarc', sarc([(b'a0.bnsh', bnsh(vs(3), ps(3))), (b'b.bnsh', bnsh(vs(2), ps(2)))]))   # the extra shaders come first: later rows renumber
        full, _ = self.split('full', False); self.profile_from(full)
        gone = (self.key(vs(3)), self.key(ps(3)))
        self.assertIn(f'{gone[0]}\t{gone[1]}\n', (full / 'shader_pairs.tsv').read_text())
        self.write('Shader/pack.sarc', sarc([(b'b.bnsh', bnsh(vs(2), ps(2)))]))   # the other build's RomFS
        full2, _ = self.split('full2', False)
        t, said = self.split('without', True)
        self.assertIn('not taken, the targeted scan made a shader_map.tsv that differs', said)   # not yet optional: the full scan
        self.same(full2, t)
        (self.prof / 'shader_optional.tsv').write_text('# key <TAB> which dumps have it\n' + ''.join(f'{k}\tthe first build only\n' for k in gone))
        t, said = self.split('optional', True)
        self.assertIn("compared with the profile's tables less the 2 shader(s) of shader_optional.tsv this dump does not have", said)
        self.assertIn("its tables are the profile's, byte for byte", said)
        self.assertIn('progress: 2/2', said)
        self.same(full2, t)
        (self.prof / 'shader_optional.tsv').write_text(f'{gone[0]}\tthe first build only\n')   # one of the two missing keys is not optional: the full scan
        t, said = self.split('half', True)
        self.assertIn('not taken', said)
        self.same(full2, t)

    def test_the_zip_probe_opens_only_wanted_files(self):   # a large RomFS (Mario Kart World: 206,326 files) is not opened file by file before the targeted scan
        tables.need('01007BB017812000')   # its run reads this game's profile tables (DM_GAME)
        files = [(str(self.tmp / 'missing' / f'f{i}'), f'f{i}') for i in range(3)] + [(str(self.rom / 'Shader/a.bnsh'), 'Shader/a.bnsh')]
        big, todo = ss.scan_jobs(files, {'Shader/a.bnsh'})   # the missing files would raise if they were opened
        self.assertEqual((big, [f[1] for f in todo]), ([], ['Shader/a.bnsh']))
        with self.assertRaises(FileNotFoundError): ss.scan_jobs(files)

    def test_a_cpk_source_can_end_with_an_entry_offset(self):   # Diablo III names a CPK offset before the shader record
        m = self.prof / 'shader_map.tsv'
        m.write_text('ps_main.bin\t0\tps\t0000000000001234\t/CPKs/ClientCommon.cpk@0x1478f23#D3@0x4f54\n')
        with mock.patch.object(ss, 'GAME', ss._game.Game(self.prof)):
            self.assertEqual(ss.profile_files([('archive', 'CPKs/ClientCommon.cpk')], [str(self.main)]), ({'CPKs/ClientCommon.cpk'}, None))

    def test_a_map_of_no_romfs_sources_reads_no_file(self):   # FINAL FANTASY RESONANCE, Hogwarts Legacy: every shader from decoded UE archives (#1379, #1439)
        m = self.prof / 'shader_map.tsv'
        m.write_text('# kind: evidence\npackage\tindex\tstage\tdm_ctl_sha16\tsource\nps_main.bin\t0\tps\t0000000000001234\t/ue_shaders/ShaderArchive-Game.ushaderbytecode#0\n')
        with mock.patch.object(ss, 'GAME', ss._game.Game(self.prof)):
            self.assertEqual(ss.profile_files([('archive', 'Paks/game.pak')], [str(self.main)]), (set(), None))

    def test_an_empty_map_takes_the_full_scan(self):   # a provisional profile's map, header only
        (self.prof / 'shader_map.tsv').write_text('# kind: evidence\npackage\tindex\tstage\tdm_ctl_sha16\tsource\n')
        with mock.patch.object(ss, 'GAME', ss._game.Game(self.prof)):
            want, why = ss.profile_files([('archive', 'Paks/game.pak')], [str(self.main)])
        self.assertIsNone(want)
        self.assertIn('names no shaders', why)

    def test_the_full_zip_probe_prints_progress(self):   # the full scan's probe of every file counts them for the phone's card ('progress: <done>/<total>')
        files = [(str(self.rom / 'Shader/a.bnsh'), f'f{i}') for i in range(1000)]
        clock = iter(range(10 ** 6))   # range already starts at zero.
        out = io.StringIO()
        with mock.patch.object(ss.time, 'monotonic', lambda: next(clock)), contextlib.redirect_stdout(out): ss.zip_jobs(files)
        lines = out.getvalue().splitlines()
        self.assertTrue(lines and all(ln.startswith('progress: ') and ln.endswith('/1000') for ln in lines), lines[:3])
        out = io.StringIO()
        with contextlib.redirect_stdout(out): ss.zip_jobs(files[:999])   # a small RomFS: no lines
        self.assertEqual(out.getvalue(), '')

    def test_no_map_takes_the_full_scan(self):
        full, _ = self.split('full', False)
        t, said = self.split('targeted', True)
        self.assertIn('not taken, the profile has no shader_map.tsv', said)
        self.same(full, t)

    @staticmethod
    def key(s): return ss.skey(*s)


if __name__ == '__main__': unittest.main()
