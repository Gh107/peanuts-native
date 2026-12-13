"""A game's pairs for the preparing step are made on the phone, not shipped twice in the APK.

build.gradle used to write assets/profiles/<title ID>.pairs from each profile's shader_pairs.tsv and pso_pairs.tsv, which tools.zip carries anyway
(9.5 MB of a 95-game APK). The launcher now makes the same bytes from tools.zip (dev.peanuts.build.ProfilePairs, GenericProfile). They must stay
byte for byte what build.gradle wrote: the host stamps how far it prepared a driver's cache with their hash (vka_pso.c pstamp pairs_id), so any
change would prepare the whole list again.

The rule's cases and the zip reading run on the JVM (android/app/src/jvmtest/java/dev/peanuts/build/ProfilePairsJvmTest.java). Every profile in
dm/games then goes through the Java code from a tools.zip stored inside a larger zip, as in the APK, and is compared with build.gradle's rule as it
was (gradle_rule below). Skipped without a JDK."""
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app'
SRC = APP / 'src/main/java/dev/peanuts/build/ProfilePairs.java'
TEST = APP / 'src/jvmtest/java/dev/peanuts/build/ProfilePairsJvmTest.java'
GAMES = REPO / 'dm/games'
TABLES = ('shader_pairs.tsv', 'pso_pairs.tsv')
KEY = re.compile('[0-9a-fA-F]{16}')
LINES = re.compile(r'\r\n|\r|\n')   # BufferedReader.readLine
SPACE = re.compile(r'[ \t\n\x0b\f\r]+')   # Java's \s
TRIM = ''.join(map(chr, range(33)))   # String.trim


def gradle_rule(game):
    """build.gradle nxGenericProfiles before the change: File.eachLine (lines end at \\n, \\r or \\r\\n), a line starting with '#' skipped,
    l.trim().split(/\\s+/), both keys 16 hexadecimal digits, each pair once as written (seenPairs), (c[0] + c[1]).decodeHex(). The PC builder's own copy
    (peanuts_build.pairs_bytes, for a pack made on a computer) is checked against it below"""
    seen, out = set(), bytearray()
    for t in TABLES:
        f = game / t
        if not f.is_file():
            continue
        text = f.read_bytes().decode('utf-8')
        lines = LINES.split(text)
        if lines and lines[-1] == '':
            lines.pop()
        for line in lines:
            if line.startswith('#'):
                continue
            c = SPACE.split(line.strip(TRIM), 2)
            if len(c) >= 2 and KEY.fullmatch(c[0]) and KEY.fullmatch(c[1]) and c[0] + c[1] not in seen:
                seen.add(c[0] + c[1])
                out += bytes.fromhex(c[0] + c[1])
    return bytes(out)


def javac(d, *extra):
    return subprocess.run(['javac', '-Xlint:all,-serial', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST), *map(str, extra)], capture_output=True, text=True)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class PairsJvm(unittest.TestCase):
    def test_rule_and_zip(self):
        with tempfile.TemporaryDirectory() as d:
            c = javac(d)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.build.ProfilePairsJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')

    def test_every_profile_as_gradle_wrote_it(self):
        games = sorted(g for g in GAMES.iterdir() if g.is_dir() and any((g / t).is_file() for t in TABLES))
        self.assertGreater(len(games), 50)
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            c = javac(d / 'classes')
            self.assertEqual(c.returncode, 0, c.stderr)
            # tools.zip as build.gradle's Zip task makes it (deflated, reproducible order), stored in an APK-like zip behind other entries
            tools = d / 'tools.zip'
            with zipfile.ZipFile(tools, 'w', zipfile.ZIP_DEFLATED) as z:
                for g in games:
                    for t in ('game.tsv',) + TABLES:
                        if (g / t).is_file():
                            z.write(g / t, f'dm/games/{g.name}/{t}')
            apk = d / 'app.apk'
            with zipfile.ZipFile(apk, 'w') as z:
                z.writestr('AndroidManifest.xml', b'\0' * 1000, zipfile.ZIP_DEFLATED)
                z.write(tools, 'assets/pack/tools.zip', zipfile.ZIP_STORED)
                z.writestr('classes.dex', b'dex\n' * 1000, zipfile.ZIP_DEFLATED)
            with zipfile.ZipFile(apk) as z:
                info = z.getinfo('assets/pack/tools.zip')
            with open(apk, 'rb') as f:
                f.seek(info.header_offset)
                head = f.read(30)
            start = info.header_offset + 30 + struct.unpack('<H', head[26:28])[0] + struct.unpack('<H', head[28:30])[0]
            out = d / 'out'
            out.mkdir()
            r = subprocess.run(['java', '-cp', str(d / 'classes'), 'dev.peanuts.build.ProfilePairsJvmTest', str(apk), str(start), str(info.file_size), str(out)]
                               + [g.name for g in games], capture_output=True, text=True, timeout=300)
            self.assertEqual(r.returncode, 0, r.stderr)
            sys.path.insert(0, str(REPO / 'scripts'))
            import peanuts_build
            for g in games:
                self.assertEqual((out / f'{g.name}.pairs').read_bytes(), gradle_rule(g), g.name)
                self.assertEqual(peanuts_build.pairs_bytes(g), gradle_rule(g), 'peanuts_build.pairs_bytes ' + g.name)


class Wiring(unittest.TestCase):
    def test_no_second_copy_in_the_apk(self):
        gradle = (APP / 'build.gradle').read_text(encoding='utf-8')
        self.assertNotIn('.pairs").bytes', gradle, 'build.gradle writes no .pairs asset')
        self.assertIn('"dm/games/$it/**" }', gradle, 'a bundled tools.zip carries each game\'s tables (a remote APK\'s build kits do: test_kits.py)')
        self.assertIn("android.androidResources.noCompress.add('zip')", gradle, 'tools.zip is stored, so the launcher reads it in place')

    def test_launcher_makes_them(self):
        src = (APP / 'src/main/java/dev/peanuts/build/GenericProfile.java').read_text(encoding='utf-8')
        self.assertIn('File pairs = pairs(c, new File(dir, titleId + ".pairs"), installed, titleId, packDir);', src)
        self.assertIn('ProfilePairs.fromZip(in.getChannel(), fd.getStartOffset(), fd.getLength(), titleId)', src)
        self.assertIn('ProfilePairs.fromStream(in, titleId)', src)
        self.assertIn('"DM_PROFILE_PAIRS=" + (pairs != null && pairs.length() > 0 ? pairs.getPath() : "")', src)
        self.assertNotIn('import android', SRC.read_text(encoding='utf-8'), 'ProfilePairs runs on a plain JVM')


if __name__ == '__main__':
    unittest.main()
