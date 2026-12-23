"""ModStore's enable/order/remove contract (DESIGN-MODS.md "Mods"): plain-Java, javac/java only, same pattern as test_runtime_shader_map.py."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SRC = REPO / 'app/src/main/java/dev/peanuts/mods/ModStore.java'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class ModStoreTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix='mod_store_')
        cls.root = Path(cls.tmp.name)
        cls.classes = cls.root / 'classes'
        cls.classes.mkdir()
        runner = cls.root / 'ModStoreTest.java'
        runner.write_text('''package dev.peanuts.mods;
import java.io.File;
import java.util.List;
public final class ModStoreTest {
    public static void main(String[] args) throws Exception {
        File modsRoot = new File(args[0]);
        String titleId = args[1];
        String cmd = args[2];
        switch (cmd) {
            case "make": {
                // make <modsRoot> <titleId> <name> <kind> <enabled>
                File dir = new File(ModStore.gameDir(modsRoot, titleId), args[3]);
                dir.mkdirs();
                File romfs = new File(dir, "romfs");
                romfs.mkdirs();
                new File(romfs, "placeholder.bin").createNewFile();
                if ("code".equals(args[4])) {
                    new File(dir, "exefs").mkdirs();
                    new File(new File(dir, "exefs"), "main").createNewFile();
                }
                ModStore.Mod m = new ModStore.Mod(dir);
                m.name = args[3]; m.version = "1"; m.enabled = Boolean.parseBoolean(args[5]);
                m.order = ModStore.list(modsRoot, titleId).size();
                m.kind = args[4];
                ModStore.save(m);
                break;
            }
            case "list": {
                for (ModStore.Mod m : ModStore.list(modsRoot, titleId))
                    System.out.println(m.dir.getName() + " " + m.order + " " + m.enabled + " " + m.kind);
                break;
            }
            case "setEnabled": ModStore.setEnabled(modsRoot, titleId, args[3], Boolean.parseBoolean(args[4])); break;
            case "setAddOn": ModStore.setAddOn(modsRoot, titleId, args[3], Integer.parseInt(args[4])); break;
            case "addOnOverlay": {
                List<ModStore.Mod> mods = ModStore.contributing(ModStore.list(modsRoot, titleId), false);
                StringBuilder b = new StringBuilder();
                for (java.util.Map.Entry<Integer, List<File>> e : ModStore.enabledAddOnRomfsDirs(mods).entrySet()) {
                    b.append(b.length() > 0 ? " " : "").append(e.getKey()).append('=');
                    for (int i = 0; i < e.getValue().size(); i++) b.append(i > 0 ? ":" : "").append(modsRoot.toPath().relativize(e.getValue().get(i).toPath()).toString().replace('\\\\', '/'));
                }
                System.out.println(b);
                break;
            }
            case "misplaced": for (ModStore.Mod m : ModStore.list(modsRoot, titleId)) System.out.println(m.dir.getName() + " " + m.misplaced()); break;
            case "takePlace": ModStore.takePlace(modsRoot, titleId, args[3], args[4], args[5], null); break;
            case "addOnTitleId": {
                String id = ModStore.addOnTitleId(titleId, Integer.parseInt(args[3]));
                System.out.println(id + " " + ModStore.addOnIndex(id, titleId));
                break;
            }
            case "remove": ModStore.remove(modsRoot, titleId, args[3]); break;
            case "needsBuild": System.out.println(ModStore.needsBuild(ModStore.list(modsRoot, titleId))); break;
            case "overlay": {
                List<File> dirs = ModStore.enabledRomfsDirs(ModStore.list(modsRoot, titleId));
                StringBuilder b = new StringBuilder();
                for (File f : dirs) { if (b.length() > 0) b.append(':'); b.append(f.getParentFile().getName()); }
                System.out.println(b);
                break;
            }
            case "freeName": System.out.println(ModStore.freeName(modsRoot, titleId, args[3])); break;
            default: throw new IllegalArgumentException(cmd);
        }
    }
}
''')
        subprocess.run(['javac', '-d', str(cls.classes), str(SRC), str(runner)], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def setUp(self):
        self.mods_root = Path(tempfile.mkdtemp(dir=self.root, prefix='mods_'))
        self.title = '0100000000000000'

    def run_cmd(self, *args):
        r = subprocess.run(['java', '-cp', str(self.classes), 'dev.peanuts.mods.ModStoreTest',
                             str(self.mods_root), self.title, *args], check=True, capture_output=True, text=True)
        return r.stdout.strip()

    def test_order_and_priority_after_import(self):
        self.run_cmd('make', 'Alpha', 'files', 'true')
        self.run_cmd('make', 'Beta', 'files', 'true')
        self.run_cmd('make', 'Gamma', 'files', 'false')
        lines = self.run_cmd('list').splitlines()
        self.assertEqual(lines, ['Alpha 0 true files', 'Beta 1 true files', 'Gamma 2 false files'])
        # First-enabled-wins order: Alpha then Beta (Gamma disabled, not in the overlay list)
        self.assertEqual(self.run_cmd('overlay'), 'Alpha:Beta')

    def manifest(self, mod):
        return (self.mods_root / mod / 'mod.json').read_text(encoding='utf-8')

    def test_add_on_untouched_is_the_game(self):
        self.run_cmd('make', 'Alpha', 'files', 'true')
        self.assertNotIn('add_on', self.manifest('Alpha'))
        self.assertEqual(self.run_cmd('overlay'), 'Alpha')
        self.assertEqual(self.run_cmd('addOnOverlay'), '')

    def test_add_on_moves_the_files_there_and_back(self):
        for m in ('Alpha', 'Beta', 'Gamma'):
            self.run_cmd('make', m, 'files', 'true')
        before = self.manifest('Beta')
        own = self.mods_root / 'Gamma/aoc/2/romfs'   # files packed for add-on 2 beside the game's
        own.mkdir(parents=True)
        (own / 'x.bin').write_bytes(b'x')
        self.run_cmd('setAddOn', 'Beta', '2')
        self.assertEqual(self.run_cmd('overlay'), 'Alpha:Gamma')
        self.assertEqual(self.run_cmd('addOnOverlay'), '2=Beta/romfs:Gamma/aoc/2/romfs')
        self.run_cmd('setEnabled', 'Beta', 'false')   # another save keeps the choice
        self.assertEqual(self.run_cmd('addOnOverlay'), '2=Gamma/aoc/2/romfs')
        self.run_cmd('setEnabled', 'Beta', 'true')
        self.assertIn('"add_on": 2', self.manifest('Beta'))
        self.run_cmd('setAddOn', 'Beta', '0')
        self.assertEqual(self.manifest('Beta'), before)
        self.assertEqual(self.run_cmd('overlay'), 'Alpha:Beta:Gamma')

    def test_add_on_never_takes_a_code_mods_files(self):
        self.run_cmd('make', 'Code', 'code', 'true')
        self.run_cmd('setAddOn', 'Code', '2')
        self.assertEqual(self.run_cmd('overlay'), 'Code')
        self.assertEqual(self.run_cmd('addOnOverlay'), '')

    def test_add_on_makes_a_misplaced_add_on_folder_readable(self):
        self.run_cmd('make', '0100000000001002', 'files', 'true')   # the add-on's folder picked on its own (#2569)
        self.assertEqual(self.run_cmd('misplaced'), '0100000000001002 true')
        self.run_cmd('setAddOn', '0100000000001002', '2')
        self.assertEqual(self.run_cmd('misplaced'), '0100000000001002 false')
        self.assertEqual(self.run_cmd('addOnOverlay'), '2=0100000000001002/romfs')

    def test_add_on_is_kept_by_a_new_copy_of_the_mod(self):
        self.run_cmd('make', 'Alpha', 'files', 'true')
        self.run_cmd('setAddOn', 'Alpha', '3')
        self.run_cmd('make', 'Alpha (2)', 'files', 'true')
        self.run_cmd('takePlace', 'Alpha (2)', 'Alpha', 'Alpha')
        self.assertEqual(self.run_cmd('addOnOverlay'), '3=Alpha/romfs')

    def test_add_on_title_id(self):
        self.title = '010055D009F78000'
        self.assertEqual(self.run_cmd('addOnTitleId', '2'), '010055D009F79002 2')

    def test_disable_removes_from_overlay_but_keeps_order_slot(self):
        self.run_cmd('make', 'Alpha', 'files', 'true')
        self.run_cmd('make', 'Beta', 'files', 'true')
        self.run_cmd('setEnabled', 'Alpha', 'false')
        self.assertEqual(self.run_cmd('overlay'), 'Beta')
        self.assertEqual(self.run_cmd('list').splitlines(), ['Alpha 0 false files', 'Beta 1 true files'])

    def test_remove_deletes_the_folder_and_renumbers_the_rest(self):
        self.run_cmd('make', 'Alpha', 'files', 'true')
        self.run_cmd('make', 'Beta', 'files', 'true')
        self.run_cmd('make', 'Gamma', 'files', 'true')
        self.run_cmd('remove', 'Beta')
        self.assertFalse((self.mods_root / self.title / 'Beta').exists())
        self.assertEqual(self.run_cmd('list').splitlines(), ['Alpha 0 true files', 'Gamma 1 true files'])

    def test_code_mod_needs_build_and_lists_its_romfs(self):
        self.run_cmd('make', 'CodeMod', 'code', 'true')
        self.assertEqual(self.run_cmd('needsBuild'), 'true')
        self.assertEqual(self.run_cmd('overlay'), 'CodeMod')

    def test_disabled_code_mod_does_not_need_build(self):
        self.run_cmd('make', 'CodeMod', 'code', 'false')
        self.assertEqual(self.run_cmd('needsBuild'), 'false')

    def test_free_name_avoids_collision(self):
        self.run_cmd('make', 'Retexture', 'files', 'true')
        self.assertEqual(self.run_cmd('freeName', 'Retexture'), 'Retexture (2)')
        self.assertEqual(self.run_cmd('freeName', 'Something else'), 'Something else')


if __name__ == '__main__':
    unittest.main()
