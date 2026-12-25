"""The launcher's picked save folder at a start (SavePick.java with app/src/jvmtest's SavePickJvmTest; GameActivity.saveDir reads it): the pick Folders keeps
under the game card's title ID is found for a program of a collection, whose save is the application's (Super Mario Sunshine in 3D All-Stars).
The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/app/SavePick.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/SavePickJvmTest.java'
ACT = REPO / 'app/src/main/java/dev/peanuts/app/GameActivity.java'


class SavePickWiring(unittest.TestCase):
    def test_start_reads_the_card_pick(self):
        src = ACT.read_text(encoding='utf-8')
        self.assertIn('SavePick.picked(', src)
        self.assertNotIn('Prefs.folder(this, "save_" + id)', src)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class SavePickJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST)], check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.SavePickJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')

    def test_a_collections_save(self):
        app = SRC.parent
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / 'BuildConfig.java'
            stub.write_text('package dev.peanuts.app;\npublic final class BuildConfig {\n    public static final String NX_PROFILES = "0100AA0000000000\\tGame\\t0\\tunknown\\t0 main=aa";\n'
                            '    public static final String NX_DMSH_VK_CHAIN = "c0ffee000001", NX_DMSH_VK_ABI = "abc123abc123", NX_DMSH_VK_ABI_COMPAT = "";\n}\n')
            names = ('SavePick', 'SaveStore', 'BuildCheck', 'DumpLayout', 'RomfsCheck', 'Nup', 'Nsp', 'Zstd', 'Pack', 'Profile', 'ShaderLibs')
            r = subprocess.run(['javac', '-Xlint:all,-try', '-Werror', '-encoding', 'UTF-8', '-d', d, *(str(app / f'{n}.java') for n in names), str(TEST.parent / 'CollectionSaveJvmTest.java'),
                                str(stub)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.CollectionSaveJvmTest', str(Path(d) / 'work')], capture_output=True, text=True)
            self.assertEqual((r.returncode, r.stdout.strip()), (0, 'ok'), r.stderr)


class CollectionSaves(unittest.TestCase):
    """Every place of the launcher that names a game's save goes through Folders.save, which takes the ID a start takes (SavePick.saveId)"""
    def test_one_rule(self):
        folders, ui, users = ((SRC.parent / f'{n}.java').read_text(encoding='utf-8') for n in ('Folders', 'SaveUi', 'UserSaves'))
        self.assertIn('String saveId = SavePick.saveId(id, pack.application);', ACT.read_text(encoding='utf-8'))
        self.assertIn('return SavePick.saveId(titleId, Pack.read(new File(packDir)).application);', folders)
        self.assertIn('File app = AppStorage.save(a, id), old = Prefs.oldSaveDefault(new File(gameDir), id);', folders)
        for name in ('AppStorage.save(a, g.titleId)', 'AppStorage.appSave(a, g.titleId)', 'AppStorage.saveFolderProblem(a, g.titleId)'): self.assertNotIn(name, folders)
        self.assertNotIn('EmulatorSave.look(from, g.titleId)', ui)

    def test_the_other_games_are_named_before_their_save_changes(self):
        ui, users = ((SRC.parent / f'{n}.java').read_text(encoding='utf-8') for n in ('SaveUi', 'UserSaves'))
        for src, start, end in ((ui, 'private static void confirm(', '"Restore", () -> {'), (ui, 'static void delete(', '"Delete", () -> {'), (users, 'private static void confirmCopy(', '"Copy", body')):
            i = src.index(start); j = src.find(end, i)
            self.assertIn('Folders.sharedNote(a, g)', src[i:j if j > 0 else i + 2600], start)

    def test_an_empty_backup(self):
        ui = (SRC.parent / 'SaveUi.java').read_text(encoding='utf-8')
        self.assertIn('if (SaveStore.hasFiles(p)) return true;', ui[ui.index('private static boolean hasSave('):][:260])
        self.assertIn('else if (l.get(w).files == 0) a.error("This backup is empty', ui)


if __name__ == '__main__':
    unittest.main()
