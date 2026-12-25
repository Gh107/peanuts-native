"""A game's recorded programs for the preparing step are made on the phone from its pso_manifest.tsv (dev.peanuts.build.ProfileManifest, GenericProfile).

The manifest's R rows are render pipeline keys from real play on the Mac (nvn_pso_skey.h pso_skey, as hex). The launcher turns each distinct one into the
host's 64-byte program record (vka_pso.c prec) and hands the file over as DM_PROFILE_MANIFEST. The rule's cases and the zip reading run on the JVM
(app/src/jvmtest/java/dev/peanuts/build/ProfileManifestJvmTest.java). Every profile's manifest then goes through the Java code from a tools.zip
stored inside a larger zip, as in the APK, and is compared with an independent decoder of the pso_skey layout (decode below). Skipped without a JDK."""
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app'
BUILD = APP / 'src/main/java/dev/peanuts/build'
SRC = [BUILD / 'ProfilePairs.java', BUILD / 'ProfileManifest.java']
TEST = APP / 'src/jvmtest/java/dev/peanuts/build/ProfileManifestJvmTest.java'
GAMES = REPO / 'games'
sys.path.insert(0, str(REPO / 'scripts'))
import tables   # the large tables of the games (scripts/tables.py): the lookup, and need() for a test that reads them

# pso_skey on the Mac's 64-bit build: vs[24], fs[24], vs_stage, fs_stage, merged, fz, pso_fz_desc (kind, fbmask, fx[32]), then pso_key at the next 8 bytes:
# vs, fs (pointers), cfmt[8], dfmt, sfmt, samples, blend_en, chmask, a2c, blend[8] (8 bytes each), attr[16] (4), stream[16] (8), lmap[8], fsfn, atest, logic
KEY_AT = (24 + 24 + 4 + 34 + 7) // 8 * 8
SIZE = KEY_AT + 8 + 8 + 32 + 6 * 4 + 8 * 8 + 16 * 4 + 16 * 8 + 8 + 8 + 4 + 4


def library_key(name):
    s = name.split(b'\0', 1)[0]
    if len(s) != 18 or not s.endswith(b'_b') or name[18:].strip(b'\0'):
        return None
    try:
        return bytes.fromhex(s[:16].decode('ascii'))
    except ValueError:
        return None


def decode(manifest):
    """The records the launcher must make: each R row a vertex and an optional pixel library shader ("_b"), stages 0 and 1, no function the Mac made
    (fz), as md[6][8] n fs_variant alpha_func a2c samples depth_clamp poly_mode pad vin_u vin_s; each record once, in file order"""
    seen, out = set(), bytearray()
    for line in manifest.read_text(encoding='utf-8').splitlines():
        c = line.split()
        if len(c) < 2 or c[0] != 'R':
            continue
        try:
            b = bytes.fromhex(c[1])
        except ValueError:
            continue
        if len(b) not in (SIZE, SIZE - 8):
            continue
        b = b.ljust(SIZE, b'\0')
        vs, fs, no_fs = library_key(b[0:24]), library_key(b[24:48]), b[24] == 0
        if b[51] or vs is None or b[48] != 0 or not no_fs and (fs is None or b[49] != 1):
            continue
        samples, = struct.unpack_from('<I', b, KEY_AT + 56)
        a2c, = struct.unpack_from('<I', b, KEY_AT + 68)
        rec = vs + (bytes(8) if no_fs else fs) + bytes(32) + struct.pack('<8B2I', 1 if no_fs else 2, 0, 0, 1 if a2c else 0, samples if 0 < samples < 256 else 1, 0, 0, 0, 0, 0)
        if rec not in seen:
            seen.add(rec)
            out += rec
    return bytes(out)


def javac(d):
    return subprocess.run(['javac', '-Xlint:all,-serial', '-Werror', '-encoding', 'UTF-8', '-d', str(d), *map(str, SRC), str(TEST)], capture_output=True, text=True)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class ManifestJvm(unittest.TestCase):
    def test_rule_and_zip(self):
        with tempfile.TemporaryDirectory() as d:
            c = javac(d)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.build.ProfileManifestJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')

    def test_every_profile(self):
        self.assertEqual((KEY_AT, SIZE), (88, 440))
        tables.need()
        games = sorted(g for g, _ in tables.every('pso_manifest.tsv'))
        self.assertGreater(len(games), 30)
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            c = javac(d / 'classes')
            self.assertEqual(c.returncode, 0, c.stderr)
            tools = d / 'tools.zip'
            with zipfile.ZipFile(tools, 'w', zipfile.ZIP_DEFLATED) as z:
                for g in games:
                    z.write(tables.table(g.name, 'pso_manifest.tsv'), f'games/{g.name}/pso_manifest.tsv')
            apk = d / 'app.apk'
            with zipfile.ZipFile(apk, 'w') as z:
                z.writestr('AndroidManifest.xml', b'\0' * 1000, zipfile.ZIP_DEFLATED)
                z.write(tools, 'assets/pack/tools.zip', zipfile.ZIP_STORED)
            with zipfile.ZipFile(apk) as z:
                info = z.getinfo('assets/pack/tools.zip')
            with open(apk, 'rb') as f:
                f.seek(info.header_offset)
                head = f.read(30)
            start = info.header_offset + 30 + struct.unpack('<H', head[26:28])[0] + struct.unpack('<H', head[28:30])[0]
            out = d / 'out'
            out.mkdir()
            r = subprocess.run(['java', '-cp', str(d / 'classes'), 'dev.peanuts.build.ProfileManifestJvmTest', str(apk), str(start), str(info.file_size), str(out)]
                               + [g.name for g in games], capture_output=True, text=True, timeout=300)
            self.assertEqual(r.returncode, 0, r.stderr)
            made = 0
            for g in games:
                got = (out / f'{g.name}.manifest').read_bytes()
                self.assertEqual(got, decode(tables.table(g.name, 'pso_manifest.tsv')), g.name)
                made += len(got) > 0
            self.assertGreater(made, 30, 'games with recorded programs')


class Wiring(unittest.TestCase):
    def test_launcher_hands_them_over(self):
        src = (BUILD / 'GenericProfile.java').read_text(encoding='utf-8')
        self.assertIn('File manifest = manifest(c, new File(dir, titleId + ".manifest"), installed, titleId, packDir);', src)
        self.assertIn('"DM_PROFILE_MANIFEST=" + (manifest != null && manifest.length() > 0 ? manifest.getPath() : "")', src)
        self.assertNotIn('import android', (BUILD / 'ProfileManifest.java').read_text(encoding='utf-8'), 'ProfileManifest runs on a plain JVM')
        gradle = (APP / 'build.gradle').read_text(encoding='utf-8')
        self.assertNotIn('pso_manifest', gradle, 'tools.zip and the build kits carry pso_manifest.tsv (no exclude names it)')


if __name__ == '__main__':
    unittest.main()
