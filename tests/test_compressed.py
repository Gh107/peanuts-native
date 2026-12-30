"""Compressed game files, .nsz and .xcz (issue #149), in the app: dev.peanuts.build's Compressed and SpaceEstimate on the JVM (javac/java only, the pattern of
test_reimport.py): the importer's steps in words, the bar that never goes back, the importer's errors in a player's words, the space a solid file needs while
it is unpacked. The source checks say that the library, the sheet, the build and the log bundle keep to them. The importer itself is tested in C
(tests/native/import/ncz_test.c)."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
JAVA = REPO / 'app/src/main/java/dev/peanuts'
SRC = [JAVA / 'build/Compressed.java', JAVA / 'build/SpaceEstimate.java']

RUNNER = r'''package dev.peanuts.build;
import java.io.File;
public final class CompressedTest {
    public static void main(String[] a) {
        switch (a[0]) {
            case "is": System.out.println(Compressed.is(new File(a[1])) + " " + Compressed.kind(new File(a[1]))); break;
            case "step": System.out.println(Compressed.stepText(a[1], Long.parseLong(a[2]), Long.parseLong(a[3]))); break;
            case "pct": System.out.println(Compressed.percent(a[1], Long.parseLong(a[2]), Long.parseLong(a[3]), Long.parseLong(a[4]), Long.parseLong(a[5]), Integer.parseInt(a[6]))); break;
            case "fail": { String f = Compressed.failure(a[1], a[2], a[3].equals("1")); System.out.println(f == null ? "null" : f); break; }
            case "keys": { String f = Compressed.keys(a[1], a[2], a[3].equals("1")); System.out.println(f == null ? "null" : f); break; }
            case "update": { String f = Compressed.notItsUpdate(a[1], a[2], a[3].equals("1")); System.out.println(f == null ? "null" : f); break; }
            case "unpack": System.out.println("[" + SpaceEstimate.unpackSentence(Long.parseLong(a[1])) + "]"); break;
            default: throw new IllegalArgumentException(a[0]);
        }
    }
}
'''
GB = 1 << 30


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Logic(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix='compressed_')
        cls.root = Path(cls.tmp.name)
        cls.classes = cls.root / 'classes'
        cls.classes.mkdir()
        runner = cls.root / 'CompressedTest.java'
        runner.write_text(RUNNER, encoding='utf-8')
        subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(cls.classes), *map(str, SRC), str(runner)], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def java(self, *args):
        r = subprocess.run(['java', '-Dfile.encoding=UTF-8', '-Dstdout.encoding=UTF-8', '-cp', str(self.classes), 'dev.peanuts.build.CompressedTest', *map(str, args)],
                           capture_output=True, text=True, encoding='utf-8')
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout.rstrip('\n')

    def test_kinds(self):
        self.assertEqual(self.java('is', '/g/Game [0100].NSZ'), 'true NSZ')
        self.assertEqual(self.java('is', '/g/Game.xcz'), 'true XCZ')
        self.assertEqual(self.java('is', '/g/Game.xci'), 'false XCI')
        self.assertEqual(self.java('is', '/g/Game.nsp'), 'false ')
        self.assertEqual(self.java('is', '/g/nsz.nup'), 'false ')

    def test_steps_in_words(self):
        self.assertEqual(self.java('step', 'unpack/Game [0100].nsz', 37, 100), 'Unpacking Game [0100].nsz: 37 %')
        self.assertEqual(self.java('step', 'check/Game.xcz', 1, 8), 'Checking Game.xcz: 12 %')
        self.assertEqual(self.java('step', 'base/romfs', 50, 200), 'Importing the game files: 25 %')   # the writer's steps take turns: one sentence for all
        self.assertEqual(self.java('step', 'update/65536/exefs', 1, 2), 'Importing the game files: 50 %')
        self.assertEqual(self.java('step', 'probe', 0, 0), 'Reading the game files')

    def test_the_bar(self):
        # 6 GB unpacked before a 12 GB .nup: a third of the import's share (44 of 45) for unpacking, the rest for the writer; it never goes back
        seq = [('probe', 0, 0), ('unpack/a.nsz', 0, 6 * GB), ('unpack/a.nsz', 3 * GB, 6 * GB), ('unpack/a.nsz', 6 * GB, 6 * GB),
               ('base/exefs', 0, 12 * GB), ('base/romfs', 6 * GB, 12 * GB), ('toc', 12 * GB, 12 * GB)]
        got = [int(self.java('pct', s, d, t, 6 * GB, 12 * GB, 45)) for s, d, t in seq]
        self.assertEqual(got, [0, 0, 7, 14, 14, 29, 44])
        self.assertEqual([int(self.java('pct', s, d, t, 0, 12 * GB, 45)) for s, d, t in seq[4:]], [0, 22, 44], 'nothing compressed: as before')
        self.assertEqual(int(self.java('pct', 'check/a.xcz', 1, 2, 1 * GB, 0, 45)), 7, 'the .nup\'s size unknown: unpacking and checking take a third')

    def test_errors_in_a_players_words(self):
        cases = {
            'Game.nsz: abc.ncz does not match its checksum: the file is damaged or incomplete.': 'Game.nsz is damaged or incomplete, so Kart was not imported. Nothing was changed. Copy or compress the file again, or build from the uncompressed file.',
            'Game.nsz is cut off: abc.ncz ends after 100 of its 200 bytes': 'Game.nsz is damaged or incomplete, so Kart was not imported. Nothing was changed. Copy or compress the file again, or build from the uncompressed file.',
            'Game.xcz: abc.ncz: block 3 does not decompress (Corrupted block detected): the file is damaged': 'Game.xcz is damaged or incomplete, so Kart was not imported. Nothing was changed. Copy or compress the file again, or build from the uncompressed file.',
            'Game.nsz: the keys inside abc.ncz do not match the ones from its ticket and your keys: the file is damaged, or was compressed from another dump': 'Game.nsz does not match your keys, so Kart was not imported. Nothing was changed. Compress the game again from your own dump, or build from the uncompressed file.',
            'Game.nsz: abc.ncz was compressed with a zstd window larger than 128 MiB, more than an import can hold': 'Game.nsz was compressed with settings the app cannot read, so Kart was not imported. Nothing was changed. Compress it again with nsz\'s default settings, or build from the uncompressed file.',
            'Game.nsz: abc.ncz uses a newer NCZ layout (NCZSECT2) that cannot be read here': 'Game.nsz was compressed with settings the app cannot read, so Kart was not imported. Nothing was changed. Compress it again with nsz\'s default settings, or build from the uncompressed file.',
        }
        cut = ' is cut off, so Kart was not imported. Nothing was changed. The file is shorter than its own contents say, so it was not copied or downloaded completely. Copy the file again, then build the game again.'
        cases.update({   # any game file cut off when it was copied, not only a compressed one (nx/nca.rs; issues #488, #674)
            'Game.nsp: 641047dca2089c06cfe65619af39c180.cnmt.nca lies outside its file (114848 + 4096 > 105632 bytes): the file is cut off': 'Game.nsp' + cut,
            'Game [DLC].xci: abc.nca lies outside its file (1576726 + 128254464 > 100663296 bytes): the file is cut off': 'Game [DLC].xci' + cut,
            'abc.nca: lies outside its file (1 + 2 > 2): a cut-off dump?': 'A game file' + cut,   # the message before the file's name was in it
        })
        bad = (' is damaged, so Kart was not imported. Nothing was changed. Its contents do not match the checksums inside it, so it changed when it was copied or'
               ' downloaded. Copy the file again, or dump it again from your console, then build the game again.')
        cases.update({   # an uncompressed file whose bytes do not match its own hash layers (import/verify.rs, package.rs; issue #561): the cut-off file's sentence shape
            'Z-A Update [0100F43008C44800][v393216].nsp: the update v393216 is damaged: the bytes at 0x11b5a0000 of its RomFS do not match their checksum':
                'Z-A Update [0100F43008C44800][v393216].nsp' + bad,
            'Base.xci: the base game is damaged: hash level 1 of its RomFS does not match its checksum': 'Base.xci' + bad,
            "Extra.nsp: the DLC 0100f43008c45001 is damaged: 0123.nca is 4096 bytes, its title's metadata says 8192": 'Extra.nsp' + bad,
            # a plain NCA inside a compressed file keeps the compressed file's words (what to do differs: compress it again)
            'Game.nsz: the base game is damaged: the bytes at 0x4000 of its ExeFS do not match their checksum':
                'Game.nsz is damaged or incomplete, so Kart was not imported. Nothing was changed. Copy or compress the file again, or build from the uncompressed file.',
        })
        nodump = (' is not a game dump the app can read, so Kart was not imported. Nothing was changed. It does not begin as an NSP, XCI or NCA file does: it may be'
                  " another kind of file with a game's name, or a download that has not finished. Copy the file from your own dump again, then build the game again.")
        cases.update({   # a file that begins as no dump does (nx/container.rs, issue #1524): named by its file name, not the path the importer gives
            '/storage/emulated/0/Download/Pokemon shield/Pokemon Shield [01008DB008C2C000][v0] (1).nsp: not an NSP, XCI or NCA':
                'Pokemon Shield [01008DB008C2C000][v0] (1).nsp' + nodump,
            'Game.xci: not an NSP, XCI or NCA': 'Game.xci' + nodump,
            'C:\\Games\\Game.nsp: not an NSP, XCI or NCA': 'Game.nsp' + nodump,
            '/g/game.bin: not an NSP, XCI or NCA': 'A game file' + nodump,
        })
        for msg, words in cases.items():
            self.assertEqual(self.java('fail', msg, 'Kart', 1), words, msg)
        self.assertEqual(self.java('fail', 'Game.nsp: not an NSP or XCI (and no header key to try an NCA)', 'Kart', 1), 'null', 'no header key: a keys problem, not the file')
        self.assertEqual(self.java('fail', 'Game.nsz: abc.ncz does not match its checksum', 'Kart', 0),
                         'Game.nsz is damaged or incomplete, so Kart was not imported. Copy or compress the file again, or build from the uncompressed file.', 'the old .nup was deleted first: not "nothing was changed"')
        self.assertEqual(self.java('fail', 'abc.nca is not in /g/Game.nsp', 'Kart', 1), 'null', 'not about a compressed file: the message as it was')
        self.assertEqual(self.java('fail', 'cannot write into /x: No space left on device (unpacking Game.nsz)', 'Kart', 1), 'null', 'out of space is the space code\'s')
        for words in cases.values():   # UI-RULES: no separator glyphs, no dashes, no exclamation marks
            self.assertFalse(re.search(r'[·•—–!]| - ', words), words)

    def test_keys_in_a_players_words(self):   # a file the player's keys cannot open (nx/nca.rs, issue #1427): new keys, then Retry
        tail = (' Your keys come from an older firmware than this file needs. Dump the keys again from your console after updating it, pick them in'
                ' Settings › Console › Keys, then tap Retry.')
        msg = 'Mario Kart 8 Deluxe [DLC] [0100152000023001][v65536][US].nsp: 1fa7f2036e3aabdede91fa1cd78705ca.cnmt.nca: prod.keys has no key_area_key_application_0c'
        self.assertEqual(self.java('keys', msg, 'Kart', 1), 'Mario Kart 8 Deluxe [DLC] [0100152000023001][v65536][US].nsp needs a key your prod.keys does not have'
                         ' (key_area_key_application_0c), so Kart was not imported. Nothing was changed.' + tail)
        self.assertEqual(self.java('keys', 'abc.nca: prod.keys has no titlekek_10', 'Kart', 0),
                         'A game file needs a key your prod.keys does not have (titlekek_10), so Kart was not imported.' + tail, 'no file name: still the key')
        self.assertEqual(self.java('fail', msg, 'Kart', 1), 'null', 'not a damaged file')
        self.assertEqual(self.java('keys', 'Game.nsp: abc.nca lies outside its file (1 + 2 > 2): the file is cut off', 'Kart', 1), 'null')

    def test_meta_not_nca_in_a_players_words(self):   # a meta NCA that does not read as an NCA (nx/titles.rs meta_not_nca; issues #1697, #1745, #1750)
        damaged = ('EoW [01008CF01BAAC000][v0].nsp is damaged, so Kart was not imported. Nothing was changed. One part of it does not read as game data, while its'
                   ' other parts read with your keys, so your keys are fine. It likely changed when it was copied or downloaded. Copy the file again, or dump it again'
                   ' from your console, then build the game again.')
        msg = ('EoW [01008CF01BAAC000][v0].nsp: 2f0192658a2c19c89163099bffa425de.cnmt.nca does not read as an NCA, while the file\'s other NCAs read with the same'
               ' keys: the file is damaged')
        self.assertEqual(self.java('fail', msg, 'Kart', 1), damaged)
        self.assertEqual(self.java('keys', msg, 'Kart', 1), 'null', 'the keys are fine')
        msg = 'Game.xci: abc.cnmt.nca does not read as an NCA: its header is not encrypted, as a tool that decrypts NCAs leaves it'
        self.assertEqual(self.java('fail', msg, 'Kart', 0), 'Game.xci was changed by a tool after it was dumped, so Kart was not imported. Its parts are stored'
                         ' decrypted, and the app reads game files only as the console dumps them. Dump the game again from your console, then build the game again.')
        keys = (' does not open with your keys, so Kart was not imported. Nothing was changed. None of its parts read with your keys.'
                ' If those keys build your other games, the file is not a dump the app can read, so dump the game again from your console. If no game builds, dump'
                ' the keys again from your console, pick them in Settings › Console › Keys, then tap Retry.')
        for msg, f in (('Game.nsp: abc.cnmt.nca does not read as an NCA, nor do any of the file\'s other NCAs (wrong header key, or not a dump?)', 'Game.nsp'),
                       ('Game.nsz: abc.cnmt.nca does not read as an NCA, nor does the file\'s other NCA (wrong header key, or not a dump?)', 'Game.nsz'),
                       ('Game.xci: abc.cnmt.nca does not read as an NCA, nor is there another NCA in the file to try (wrong header key, or not a dump?)', 'Game.xci')):
            self.assertEqual(self.java('fail', msg, 'Kart', 1), 'null', 'not the file alone: ' + msg)
            self.assertEqual(self.java('keys', msg, 'Kart', 1), f + keys, msg)
        self.assertEqual(self.java('fail', 'abc.cnmt.nca: not an NCA (wrong header key?)', 'Kart', 1), 'null', 'another NCA than a meta NCA: the message as it was')
        self.assertEqual(self.java('keys', 'abc.cnmt.nca: not an NCA (wrong header key?)', 'Kart', 1), 'null')
        for words in (damaged, keys):   # UI-RULES: no separator glyphs, no dashes, no exclamation marks
            self.assertFalse(re.search(r'[·•—–!]| - ', words), words)

    def test_no_ticket_in_a_players_words(self):   # #1662, #2559, #2682: the file has no ticket for its data; the card said "Tap Retry", which never helps
        words = (' has no ticket in it, so Kart was not imported. Nothing was changed. The app needs the ticket to read the game\'s data, and it was left out when the'
                 ' file was made. Dump that file again from your console with its ticket, then build the game again.')
        why = 'no ticket for its rights id (not in the file, nor in title.keys)'
        for msg, f in ((f'914582c40401b660.nca in /storage/emulated/0/ROMs/switch/Kart [0100] (1G+1U).nsp: {why}', 'Kart [0100] (1G+1U).nsp'),   # import/package.rs, Job::open
                       (f'Kart™ [0100][v327680][UPD].nsp: the update program NCA cannot be decrypted: {why}', 'Kart™ [0100][v327680][UPD].nsp'),   # nx/direct.rs, open_nca
                       (f'914582c40401b660.nca: {why}', 'A game file')):
            self.assertEqual(self.java('fail', msg, 'Kart', 1), f + words)
            self.assertEqual(self.java('keys', msg, 'Kart', 1), 'null', 'the keys are fine')
        personal = (' has a ticket that works only on the console it was made for, so Kart was not imported. Dump that file again from your console with a common'
                    ' ticket, then build the game again.')
        for msg in ('Kart.nsp: the base program NCA\'s ticket is personalized (its title key is wrapped for one console), which cannot be read',
                    'ab.nca in /sd/Kart.nsp: no ticket it can be read with: the file\'s is personalized (its title key is wrapped for one console)'):
            self.assertEqual(self.java('fail', msg, 'Kart', 0), 'Kart.nsp' + personal)
        self.assertTrue(self.java('keys', 'ab.nca in /sd/roms/Kart.nsp: prod.keys has no titlekek_12', 'Kart', 1).startswith('Kart.nsp needs a key'), 'the file, not its path')
        for w in (words, personal):   # UI-RULES: no separator glyphs, no dashes, no exclamation marks
            self.assertFalse(re.search(r'[·•—–!]| - ', w), w)
        for rel, msg in (('crates/archives/src/nx/nca.rs', why),
                         ('crates/archives/src/nx/nca.rs', 'no ticket it can be read with: the file\'s is personalized'),
                         ('crates/archives/src/nx/direct.rs', "NCA's ticket is personalized"),
                         ('crates/archives/src/import/package.rs', '"{id}.{end} in {}: {}", c.path, nca.key_why')):
            self.assertIn(msg, (REPO / rel).read_text(encoding='utf-8'), 'the importer says it in these words')

    def test_another_titles_update_in_a_players_words(self):   # the picked update is not this game's (import/package.rs, issue #2816)
        said = self.java('update', "the update v262144 that was picked is not in the game's files", 'DRAGON QUEST XI S', 1)
        self.assertTrue(said.startswith('The update picked for DRAGON QUEST XI S is not an update of this game, so DRAGON QUEST XI S was not imported. Nothing was changed.'), said)
        self.assertIn("pick this game's own update, or No update, then build again.", said)
        self.assertNotIn('Retry', said, 'the same file stops the same way')
        self.assertNotIn('Nothing was changed', self.java('update', "the update v1 that was picked is not in the game's files", '', 0))
        for msg in ("nothing for 01006C300E9F0000 in the inputs (no base, update or add-on with that application id)", 'Game.nsp: abc.nca lies outside its file (1 + 2 > 2): the file is cut off'):
            self.assertEqual(self.java('update', msg, 'Kart', 1), 'null', msg)
        for check in ('fail', 'keys'):
            self.assertEqual(self.java(check, "the update v262144 that was picked is not in the game's files", 'Kart', 1), 'null', 'no other card takes it first')

    def test_unpack_sentence(self):
        self.assertEqual(self.java('unpack', 0), '[]')
        self.assertEqual(self.java('unpack', 15 * GB), '[ About 15.0 GB of it only while the compressed game is unpacked.]')


class Wiring(unittest.TestCase):
    def read(self, rel):
        return (JAVA / rel).read_text(encoding='utf-8')

    def test_library_and_sheet(self):
        scan = self.read('ui/LibraryScanner.java')
        self.assertIn('".nsp", ".xci", ".nsz", ".xcz", ".nup"', scan)
        self.assertIn('s.size = o.optLong("size", -1); s.unpack = o.optLong("unpack", 0)', scan)
        self.assertIn('t.base.isCompressed() && s.needsImport() && !s.isCompressed()', scan, 'an uncompressed base wins over a compressed one')
        sheet = self.read('ui/GameSheet.java')
        self.assertIn('importBytes += s.importBytes(); unpackBytes += s.unpack;', sheet)
        self.assertIn('SpaceEstimate.unpackSentence(unpackBytes)', sheet)
        self.assertIn('"Pick the update (.nsp, .nsz, .xci or .xcz)"', sheet)

    def test_build(self):
        svc = self.read('build/BuildService.java')
        self.assertRegex(svc, r'cancelled = true;\s*Importer\.cancel\(true\);', 'Stop reaches the importer')
        self.assertIn('Importer.cancel(false);', svc)
        self.assertIn('Importer.sizes(inputs, importId(r), r.take)', svc)
        self.assertIn('Compressed.percent(step, done, total, unpackBytes + checkBytes, nupBytes, 1001)', svc)
        self.assertIn('BuildListener.FILE_DAMAGED', svc)
        self.assertIn('String missingKey = Compressed.keys(why, name, !deleted);', svc)
        self.assertIn('String otherUpdate = Compressed.notItsUpdate(why, name, !deleted);', svc)
        self.assertLess(svc.index('Compressed.notItsUpdate('), svc.index('throw new IOException("The import stopped."'), 'before the card that only says Retry')
        c = (REPO / 'crates/archives/src/import/package.rs').read_text(encoding='utf-8')
        self.assertIn('that was picked is not in the game\'s files"', c, "the importer's words that notItsUpdate looks for")
        self.assertIn('deleteUnpacked(tmp);', svc)
        direct = svc[svc.index('private File runDirectExtract('):svc.index('throw new IOException("Direct NSP/XCI setup failed: ')]   # the direct extract asks the same
        self.assertIn('Compressed.failure(why, name, true)', direct)
        self.assertIn('Compressed.keys(why, name, true)', direct)
        lib = self.read('ui/Library.java')
        self.assertIn('case BuildListener.FILE_DAMAGED:', lib)
        native = self.read('importer/Native.java')
        self.assertIn('public static native void   cancel(boolean on);', native)
        jni = (REPO / 'crates/android-pack-jni/src/importer.rs').read_text(encoding='utf-8')
        self.assertIn('Java_dev_peanuts_importer_Native_cancel(_env: *mut JNIEnv, _cls: jclass, on: jboolean)', jni)

    def test_log_bundle_takes_no_game_file(self):
        bundle = self.read('build/BuildLogBundle.java')
        for ext in ('.nsz', '.xcz', '.ncz', '.unpack'):
            self.assertIn(f'n.contains("{ext}")', bundle)


if __name__ == '__main__':
    unittest.main()
