"""What goes into a build (GitHub issue #867): the player picks the update (or none) and leaves DLC out on the game page's Build area, also when one file holds the
game, its update and its DLC. The choice is dev.peanuts.build.FileChoice (plain Java: FileChoiceJvmTest); the importer's half is package.rs (tests/native/import/
take_test.c). The source checks say that every way to a build carries it: the page, Build all, Resume, the control interface, Import again and the queue's file."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
PN = APP / 'main/java/dev/peanuts'
BUILD, UI = PN / 'build', PN / 'ui'
SRC = [BUILD / n for n in ('FileChoice.java', 'Reimport.java', 'BuildRequest.java')]
TEST = APP / 'jvmtest/java/dev/peanuts/build/FileChoiceJvmTest.java'
IMPORT = REPO / 'crates/archives/src/import'


def read(p):
    return Path(p).read_text(encoding='utf-8')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, SRC), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.build.FileChoiceJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class Wiring(unittest.TestCase):
    def test_the_importer(self):
        c = read(IMPORT / 'package.rs')
        self.assertEqual(c.count('chosen(&all, app, &r.take)'), 2, 'what unpacking takes and the packages; and the other programs\' updates (peanuts-docs/development/android/NUP.md, Programs)')
        jni = read(REPO / 'crates/android-pack-jni/src/importer.rs')
        self.assertIn('take: Take::new(update, without.iter()', jni)
        self.assertIn('String[] inputs, String baseTitleId, long update, String[] without, Progress cb)', read(PN / 'importer/Native.java'))
        self.assertIn('"take_test"', read(REPO / 'tests/test_importer_old_c.py'))

    def test_dlc_data_record_reaches_file_choice(self):
        self.assertIn('has_data: !t.data.is_empty()', read(IMPORT / 'mod.rs'))
        self.assertIn('"has_data": t.has_data', read(REPO / 'crates/android-pack-jni/src/importer.rs'))
        self.assertIn('o.optBoolean("has_data", true)', read(BUILD / 'Importer.java'))

    def test_the_build(self):
        svc = read(BUILD / 'BuildService.java')
        self.assertIn('Importer.writeNup(tmp, inputs, importId(r), r.take, (step, done, total)', svc)
        self.assertIn('Importer.sizes(inputs, importId(r), r.take)', svc, 'what stays out takes no room')
        self.assertIn('out.lastModified() >= newest && holds(out, r, inputs))', svc, 'a .nup made with another choice is not taken for this one')
        self.assertIn('for (File f : r.leftOut()) log("import: left out, a dump folder takes in only what it holds: " + f);', svc, 'a dump folder: the files it leaves out in the log (#2494)')
        self.assertIn('shadersLeftOut(r, dump) + r.leftOutNote()', svc, 'and on the ready message')
        q = read(BUILD / 'BuildQueue.java')
        self.assertIn('r.take = FileChoice.parse(flag[1]);', q)
        self.assertIn('append(r.take.all() ? "" : " " + r.take)', q)
        self.assertIn('r.take = s.take;', read(UI / 'Library.java'), 'the request from the page, Build all, Resume, Try anyway and the control interface')

    def test_a_picked_update_of_another_title(self):
        """GitHub issue #2816: another region's update was taken as the game's choice, and the build stopped at the importer"""
        g = read(UI / 'GameSheet.java')
        picked = g[g.index('    void picked(int request, File f) {'):g.index('    private void takePicked(')]
        self.assertNotIn('PeanutsPrefs.', picked[:picked.index('} else if (request == REQ_DLC)')], 'nothing is kept before the file is read: the choice before it stays')
        refuse = picked[picked.index('if (wrong != null) {'):picked.index('LibraryScanner.Source known = null;')]
        self.assertIn('FileChoice.otherGames(f.getName(), name, titleId, updatesOf)', picked)
        self.assertIn('setMessage(wrong)', refuse)
        self.assertIn('return;', refuse.rstrip().rstrip('}').rstrip())
        self.assertNotIn('takePicked', refuse)
        self.assertEqual(picked.count('takePicked(f, '), 2, 'a file the scan knows, and one read now')
        keep = g[g.index('    private void takePicked('):]
        self.assertIn('PeanutsPrefs.takeUpdate(a, titleId, version > 0 ? version : FileChoice.ANY);', keep[:600])

    def test_a_picked_dlc_of_another_title(self):
        """A picked DLC file for another title or non-DLC content is refused before saving; unreadable files still fall back to the build"""
        g = read(UI / 'GameSheet.java')
        picked = g[g.index('} else if (request == REQ_DLC)'):g.index('    private void takePicked(')]
        self.assertIn('FileChoice.otherGamesDlc(f.getName(), name, titleId, dlcsOf)', picked)
        self.assertIn('FileChoice.notDlcFile(f.getName(), actual, name + " (" + titleId + ")")', picked)
        refuse = picked[picked.index('if (refuse != null) {'):picked.index('if (!extraDlc.contains(f)) extraDlc.add(f);')]
        self.assertIn('setMessage(refuse)', refuse)
        self.assertIn('return;', refuse.rstrip().rstrip('}').rstrip())
        self.assertNotIn('saveDlc()', refuse)
        self.assertLess(picked.index('if (s.size < 0) continue;'), picked.index('dlcsOf.add(s.appId)'), 'a kind and title guessed from the file name refuse nothing')
        self.assertIn('probingDlc > 0', g, 'Build waits while a picked DLC file is being probed')

    def test_the_build_area(self):
        g = read(UI / 'GameSheet.java')
        for words in ('"No update" + "\\nThe base game, "', '"Pick a file…"', '"DLC that goes in"', '"Add a file…"', '"Left out by you"', '"Imports the game files again first"'):
            self.assertIn(words, g, words)
        self.assertIn('setMultiChoiceItems(labels, in, (d, w, on) -> in[w] = on)', g)
        self.assertIn('s.take = p.take;', g, 'Import again takes what its plan says')
        self.assertIn('choice(a, t), PeanutsPrefs.roots(a)', g, "Import again's plan knows the choice")
        self.assertIn('if (title.status != LibraryScanner.Status.READY && differs(a, title))', g, 'Build: the .nup that is there does not hold the choice')
        self.assertIn('return GameSheet.found(a, r.title);', read(UI / 'Library.java'), "what was left out is not offered as found")
        self.assertIn('FileChoice.NONE : newest || u.version <= 0 ? FileChoice.ANY : u.version', g, 'the newest found stays automatic')

    def test_a_nup_made_with_another_choice(self):
        """Build asks for the import first; what cannot ask does not build the old .nup instead"""
        lib = read(UI / 'Library.java')
        self.assertIn('|| GameSheet.wouldAsk(a, t) || GameSheet.differs(a, t);', lib, 'Build all leaves it to its page')
        self.assertIn('if (GameSheet.differs(a, t)) { GameSheet.importAgain(', lib, 'Resume')
        self.assertIn('if (GameSheet.differs(a, t)) return new String[] {"refused",', read(UI / 'CtlPort.java'))
        s = read(UI / 'LibraryScanner.java')
        self.assertIn('for (Source u : t.updates) if (u.version == take) return take;', s, 'a version that is not found any more is no choice')

    def test_the_cover(self):
        s = read(UI / 'LibraryScanner.java')
        self.assertIn('Source up = update(c, t);', s, "the cover's version state is the chosen version's")
        self.assertEqual(len(re.findall(r'static Source update\(Context c, Title t\)', s)), 1)
        self.assertIn('return LibraryScanner.update(a, t);', read(UI / 'GameSheet.java'), 'one rule for which update a build takes')


if __name__ == '__main__':
    unittest.main()
