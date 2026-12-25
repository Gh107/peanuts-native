"""Settings › Library › Saves folder (DefaultSaves, AppStorage): the reviews of #1770, against the spec in #1270. Each game's folder is named after its title ID
alone, so its device and user saves sit beside it under the same name on every device. A game whose new place holds a save already has the two compared file by
file (SaveCompare, on the JVM: SaveCompareJvmTest with SaveStore): the same one is just said, two that differ are always asked about, whatever their file times
(#571), the newer one's button first, the save a copy goes over backed up first. A saves folder that is out of reach (no All files access, the folder gone, or a
game's folder in it gone once the game played from there) stops a game's start, Turn off and Pick another, and the launcher's card says it before Play, instead
of the app's older save playing. Any part of a save counts (the device save, another user's). Copies are checked by SHA-256 and keep each file's time.
The JVM half is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SRC = REPO / 'app/src/main/java/dev/peanuts/app'
PEANUTS = REPO / 'app/src/main/java/dev/peanuts'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/SaveCompareJvmTest.java'
RULES_TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/SavesFolderJvmTest.java'


def read(name):
    return (SRC / name).read_text(encoding='utf-8')


def between(text, start, end):
    i = text.index(start)
    return text[i:text.index(end, i)]


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class SaveCompareJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            srcs = [SRC / 'SaveStore.java', SRC / 'SaveCompare.java', TEST]
            r = subprocess.run(['javac', '-Xlint:all,-try', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, srcs)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.SaveCompareJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-3000:])
            self.assertIn('PASS', r.stdout)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class SavesFolderJvm(unittest.TestCase):
    """SavesFolder on the JVM: which save plays (path choice), a 0.1.x save beside the game copied straight into the saves folder (migration), the folder
    or a game's folder in it out of reach, and the checked copy that never goes over a save"""

    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            srcs = [SRC / 'SaveStore.java', SRC / 'SaveMigrate.java', SRC / 'UserSaveDirs.java', SRC / 'SaveCompare.java', SRC / 'SavesFolder.java', RULES_TEST]
            r = subprocess.run(['javac', '-Xlint:all,-try', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, srcs)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.SavesFolderJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-3000:])
            self.assertIn('PASS', r.stdout)

    def test_no_android(self):
        self.assertNotIn('import android', read('SavesFolder.java'), 'the rules stay testable on the JVM')


class FolderNames(unittest.TestCase):
    def test_title_id_alone(self):
        s = read('DefaultSaves.java') + read('SavesFolder.java')
        self.assertIn('static File folderIn(File root, String id) { return new File(root, id.toUpperCase(Locale.ROOT)); }', s)
        self.assertNotIn('NAMED', s, 'no "Name [ID]" folders: a rename would lose the device and user saves beside them, and two devices could name one game twice')
        self.assertNotIn('folderName(', s)
        self.assertIn('return SavesFolder.folderIn(new File(root), titleId);', read('AppStorage.java'))


class DifferentSavesAreAsked(unittest.TestCase):
    def setUp(self):
        self.s = read('DefaultSaves.java')

    def test_compare_never_chooses_by_time(self):
        cmp = between(self.s, 'private static void compare(', 'private static AlertDialog.Builder summary(')
        self.assertIn('SaveCompare.same(src, dst)', cmp)
        self.assertIn('SaveCompare.sameUser(', cmp)
        self.assertIn('r.differ.add(d)', cmp)
        self.assertNotIn('kept', cmp, 'a save there is never kept without a question')
        self.assertNotIn('Which', read('SaveCompare.java'), 'no newer or older call from file times (#571)')

    def test_question(self):
        ask = between(self.s, 'private static void ask(', 'private static void copyChosen(')
        self.assertIn('setPositiveButton("Keep the newer one", (x, w) -> (fromNewer ? keepFrom : keepThere).run())', ask, 'the newer one first')
        self.assertIn('" stays as it is."', ask, 'the other one stays as it is')
        self.assertIn('when(d.from)', ask)
        self.assertIn('when(d.there)', ask)
        self.assertIn('if (ok && !r.differ.isEmpty()) ask(', self.s)

    def test_backup_before_a_copy_over(self):
        chosen = between(self.s, 'private static void copyChosen(', 'private static File backupsFor')
        self.assertIn('SaveStore.restore(p[0], p[1], bk, st)', chosen, 'SaveStore.restore: the save there backed up first, the copy checked, then swapped')
        self.assertIn('SaveStore.lock(o.base)', chosen, "another user's save under the game's lock too")


class OutOfReach(unittest.TestCase):
    def test_problem(self):
        s = read('DefaultSaves.java')
        u = between(s, 'static String unreachable(', 'static String gameGone(')
        self.assertIn('SavesFolder.unreachable(root, android.os.Environment.isExternalStorageManager(), AppStorage.root(c))', u)
        g = between(s, 'static String gameGone(', 'public static String outOfReach(')
        self.assertIn('Prefs.folder(c, "save_" + id) != null) return null;', g, 'a game with a save folder of its own keeps that one')
        self.assertIn('SavesFolder.gameGone(new File(root), id, lives(c, id, root), () -> nameOf(c, id))', g, 'only a game that played from the folder (or was copied into it)')
        r = read('SavesFolder.java')
        u = between(r, 'static String unreachable(', 'static String gameGone(')
        self.assertIn('!r.isDirectory()', u)
        self.assertNotRegex(u, r'turn the save', 'no advice to turn it off without the access: Turn off needs it too')
        self.assertIn('if (d.isDirectory()) return null;', between(r, 'static String gameGone(', 'static void copyPart('))

    def test_game_start_refuses(self):
        g = read('GameActivity.java')
        d = between(g, 'private File saveDir(', 'holdLock(dir, played);')
        self.assertIn('String why = AppStorage.saveFolderProblem(this, id); if (why != null) throw new IOException(why + " " + DefaultSaves.NOT_STARTED);', d)
        self.assertLess(g.index('SavesFolder.copyPart(seed, dir)'), g.index('DefaultSaves.played(this, id, dir);'), 'a game that played from the saves folder is remembered')

    def test_turn_off_and_pick_another_refuse(self):
        s = read('DefaultSaves.java')
        copy = between(s, 'private static Result copyAll(', 'private static void compare(')
        self.assertIn('if (from != null) { String why = outOfReach(a, from); if (why != null) { r.stop = why + " " + NOT_CHANGED; return r; } }', copy)
        kinds = (PEANUTS / 'folders/FolderKinds.java').read_text(encoding='utf-8')
        removing = between(kinds, 'public void removing(', 'public CharSequence state(')
        self.assertLess(removing.index('DefaultSaves.outOfReach(a, path)'), removing.index('DefaultSaves.changed(a, path, null'))

    def test_folders_save_is_never_the_older_copy(self):
        a = read('AppStorage.java')
        save = between(a, 'static File save(Context c, String titleId) {', '\n    }\n')
        self.assertIn('if (DefaultSaves.unreachable(c, root) != null) return def;', save)
        self.assertIn('SavesFolder.pick(app, def, DefaultSaves.lives(c, titleId, root))', save)

    def test_launcher_card(self):
        m = read('MainActivity.java')
        problem = between(m, 'private Problem problem(Game g) {', 'String gone = gone(g);')
        self.assertIn('Folders.savesFolderProblem(this, g)', problem)
        self.assertIn('play.setText("Fix the saves folder");', m)
        self.assertIn('if (savesFolder != null) { Folders.savesFolderDialog(this, g, savesFolder); return; }', m)


class ThirdReview(unittest.TestCase):
    """The third review of #1770: the same folder picked again keeps where each game plays, the change takes effect only after the last answer, Turn off
    anyway only for a folder that is out of reach, a lock check does not make a gone folder again, a failed chosen copy keeps the setting"""

    def test_same_folder_keeps_from(self):
        s = read('DefaultSaves.java')
        changed = between(s, 'public static void changed(', '/** The launcher')
        self.assertNotIn('from0', changed, 'no from dropped for the same folder')
        self.assertIn('Result r = copyAll(a, from, to);', changed)

    def test_change_after_the_last_answer(self):
        s = read('DefaultSaves.java')
        copy = between(s, 'private static Result copyAll(', 'private static void compare(')
        self.assertNotIn('lives(a, id,', copy, 'copyAll writes no record of where a game lives')
        self.assertIn('r.ids.addAll(ids.keySet());', copy)
        changed = between(s, 'public static void changed(', '/** The launcher')
        self.assertIn('java.util.function.Consumer<Boolean> fin = ok -> { if (ok) finish(a, from, to, r, after); else after.accept(false); };', changed)
        self.assertLess(copy.index('r.newest.put(e.getKey(), SavesFolder.newest(src));'), copy.index('SavesFolder.copySave(src, dst);'), 'noted before the copy')
        finish = between(s, 'private static void finish(', '/** The launcher')
        self.assertIn('if (SaveStore.inUse(src) || SavesFolder.newest(src) != e.getValue())', finish, 'a game played meanwhile has newer progress than its copy')
        self.assertIn('if (name == null) { commit(a, from, to, r.ids); after.accept(true); return; }', finish, 'only then does the change take effect')
        self.assertIn('if (gone(a)) { fin.accept(false); return; }', changed, 'a screen that went away changes nothing')
        ask = between(s, 'private static void ask(', 'private static void copyChosen(')
        self.assertIn('if (gone(a)) { after.accept(false); return; }', ask)
        commit = between(s, 'private static void commit(', 'private static void ask(') if 'private static void commit(' in s else ''
        self.assertIn('if (from != null) lives(c, id, from, false);', commit)
        self.assertLess(commit.index('if (!SavesFolder.holds(there)) continue;'), commit.index('lives(c, id, to, true);'))
        self.assertIn('!SaveStore.hasFiles(targetFor(c, from, id))', commit, 'an empty folder never hides the save played until now')
        k = (PEANUTS / 'folders/FolderKinds.java').read_text(encoding='utf-8')
        added = between(k, '@Override public void added(Activity a, String path, Runnable done) {', '@Override public void removing(')
        self.assertLess(added.index('PeanutsPrefs.saveDir(a, before);'), added.index('DefaultSaves.changed(a, before, path'), 'the old folder stays stored until the answer')
        self.assertIn('ok -> { PeanutsPrefs.saveDir(a, ok ? path : before); done.run(); }', added)

    def test_turn_off_anyway_only_when_unreachable(self):
        k = (PEANUTS / 'folders/FolderKinds.java').read_text(encoding='utf-8')
        removing = between(k, '@Override public void removing(', '@Override public CharSequence state(')
        self.assertIn('boolean folder = dev.peanuts.app.DefaultSaves.unreachable(a, path) != null;', removing)
        self.assertIn('if (folder) b.setNeutralButton("Turn off anyway"', removing)
        self.assertIn('Fix the saves folder', removing, "one game's missing folder is fixed from its card")
        self.assertIn('public static String unreachable(Context c, String root)', read('DefaultSaves.java'))

    def test_lock_check_makes_no_folder(self):
        s = read('SaveStore.java')
        inuse = between(s, 'static boolean inUse(File save) {', 'try (Lock l = tryLock(save))')
        self.assertIn('if (p != null && !p.isDirectory()) return false;', inuse)

    def test_failed_chosen_copy_keeps_the_setting(self):
        s = read('DefaultSaves.java')
        chosen = between(s, 'private static void copyChosen(', "/** Where a game's backups go")
        self.assertIn('boolean ok = failed.isEmpty();', chosen)
        self.assertIn('.setOnDismissListener(x -> after.accept(ok))', chosen)
        self.assertNotIn('after.accept(true)', chosen)

    def test_card_title_and_no_private_fallback(self):
        m = read('MainActivity.java')
        self.assertIn('DefaultSaves.unreachable(this, dev.peanuts.PeanutsPrefs.saveDir(this)) != null ? "Saves folder out of reach" : "Game\'s save folder gone"', m)
        g = read('GameActivity.java')
        i = g.index("using the app's private folder")
        self.assertIn('throw new IOException("The save folder " + dir + " in the saves folder cannot be used', g[i - 900:i])

    def test_readme_names_what_a_sync_app_leaves_out(self):
        r = (REPO / 'README.md').read_text(encoding='utf-8')
        for f in ('`*.lock`', '`*.work`', '`*.new`', '`*.pend1`', '`.*.copying`'):
            self.assertIn(f, r)


class AnyPartCounts(unittest.TestCase):
    def test_pick(self):
        s = read('SavesFolder.java')
        holds = between(s, 'static boolean holds(File save) {', '\n    }\n')
        self.assertIn('SaveMigrate.hasSave(save)', holds, 'the device save')
        self.assertIn('UserSaveDirs.others(save)', holds, "another user's save")
        pick = between(s, 'static File pick(', '\n    }\n')
        self.assertIn('if (lives || holds(def)) return def;', pick)


class Copies(unittest.TestCase):
    def test_sha256_and_time(self):
        s = read('SavesFolder.java')
        part = between(s, 'static void copyPart', 'private static void copyTree')
        self.assertIn('SaveStore.scan(from).diff(SaveStore.scan(stage))', part)
        self.assertIn('to.setLastModified(from.lastModified())', s)

    def test_every_whole_copy_is_the_same_one(self):
        """copySave: both locks, a stopped commit or restore finished first, the device save and the other users' too. Folders › Save folder copied the main folder
        alone, and a copy that failed half way counted as the save when the folder was picked again"""
        ds, folders = read('DefaultSaves.java'), read('Folders.java')
        self.assertIn('SavesFolder.copySave(app, dst, true);', between(ds, 'static void refill(', '// ---- a change of the saves folder'))
        self.assertIn('SavesFolder.copySave(src, dst);', between(ds, 'private static Result copyAll(', 'private static void compare('))
        self.assertIn('SavesFolder.copySave(old, dir);', folders)
        self.assertNotIn('copyTree', folders)
        picked = between(folders, 'private static void savePicked(', 'private static boolean isEmpty(')
        self.assertIn('holds another save. Pick another folder', read('SavesFolder.java'), 'never beside parts of another save; the parts of a copy that stopped are the same ones')
        self.assertIn('SavesFolder.insidePart(dir, old)', picked)
        cmp = between(ds, 'private static void compare(', 'private static AlertDialog.Builder summary(')
        self.assertLess(cmp.index('SaveStore.pending(u.getValue())'), cmp.index('SavesFolder.copyPart(u.getValue(), du)'))


class Words(unittest.TestCase):
    def test_saves_folder(self):
        kinds = (PEANUTS / 'folders/FolderKinds.java').read_text(encoding='utf-8')
        self.assertIn('new FolderKind("saves", "Saves folder", "Saves", "folder-saves",', kinds, '"Saves folder", apart from a game\'s own "Save folder"')
        self.assertIn('DefaultSaves.refuse(a, path)', kinds, 'checks overlap with library folders when picking the saves folder')
        self.assertIn('DefaultSaves.refuseLibraryDir(a, path, label)', kinds, 'checks overlap with saves folder when adding library folders')
        self.assertIn('put(m, "Saves folder", ', (PEANUTS / 'ui/SettingsHelp.java').read_text(encoding='utf-8'))
        folders = read('Folders.java')
        self.assertIn('" (default: in the saves folder set in Settings › Library)"', folders)
        picked = between(folders, 'private static void savePicked(', 'private static boolean isEmpty(')
        self.assertIn('SavesFolder.gameOverlap(dir, gameFile)', picked, 'per-game save picker refuses overlapping game files')
        self.assertIn('SavesFolder.gameOverlap(dir, packFile)', picked, 'per-game save picker refuses overlapping pack folder')
        self.assertIn('SavesFolder.holdsGameFiles(old)', picked, 'per-game save picker never offers to copy an overlapping game folder')
        self.assertIn('File old = save(a, g);', picked, "the save offered to copy is the one the game plays (save: a collection's for its games)")
        self.assertIn('static String saveOverlap(', folders, 'launcher helper detects overlapping save folders')
        ga = read('GameActivity.java')
        sd = between(ga, 'private File saveDir(', 'holdLock(dir, played);')
        self.assertNotIn('SavesFolder.gameOverlap(', sd, 'existing overlapping save folders are still allowed to launch')
        ma = read('MainActivity.java')
        self.assertIn('String saveOverlap = Folders.saveOverlap(this, g);', ma, 'launcher checks save folder overlap on the card')
        self.assertIn('Ui.warnChip(this, "Save folder overlaps game"', ma, 'launcher warns about overlapping save folder without blocking Play')
        ds = read('DefaultSaves.java')
        self.assertIn('if (SavesFolder.holdsGameFiles(src)) { r.overlapped.add(label(e)); continue; }', ds, 'copyAll records overlapping game folders in Result instead of skipping silently')
        self.assertIn('if (!r.overlapped.isEmpty())', ds, 'summary names games skipped due to overlapping game files')


if __name__ == '__main__':
    unittest.main()
