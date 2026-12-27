"""Profile option rows and environment variable generation (Profile.java with app/src/jvmtest's
ProfileOptionsJvmTest, and build.gradle's optionsOf). The JVM part is skipped without a JDK."""
# omit the unused re import.
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/app/Profile.java'
SETTINGS = REPO / 'app/src/main/java/dev/peanuts/app/GameSettings.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/ProfileOptionsJvmTest.java'
GRADLE = REPO / 'app/build.gradle'
# Ocarina of Time (0400486024DEC000, four option rows with implies= / needs=) is a Switch 2 profile Peanuts Native does not carry: its rows are a
# fixture below, and the Switch 1 profiles' option rows (Persona 5 Royal, Luigi's Mansion 3) are checked as they are
OOT_ROWS = ('option\tDM_TEST_MAX_RES\tMax resolution\tKeeps the 3D scene at full size: sharper, more GPU work. Best with Resolution › Quality\trestart\t'
            'implies=DM_TEST_POOL_X2\tneeds=TEST_MARKER\n'
            'option\tDM_TEST_POOL_X2\tTexture pool ×2\tTwice the game\'s starting graphics memory. Max resolution needs it\trestart\tneeds=TEST_MARKER\n'
            'option\tDM_TEST_FPS_STEP\tUnlocked frame rate\tGame logic follows real time, so speed holds when fps changes. Does not raise fps\trestart\tneeds=TEST_MARKER\n'
            'option\tDM_VK_OQ_SPLIT_PASS\tKeep cave walls (Qualcomm)\tFixes walls and rocks that vanish on Death Mountain Trail with Qualcomm\'s driver.\trestart\n')

STUB = '''package dev.peanuts.app;
public final class BuildConfig {
    public static final String NX_PROFILES = "";
}
'''


class OptionTsv(unittest.TestCase):
    def test_switch1_options_in_game_tsv(self):   # the Switch 1 profiles' option rows
        for game, env, label in (('0100DCA0064A6000', 'DM_LM3_FIXED_RES', 'Fixed docked resolution'),):   # P5R's HD resolution option removed (owner 2026-11-26)
            rows = [l.split('\t') for l in (REPO / 'games' / game / 'game.tsv').read_text(encoding='utf-8').splitlines() if l.startswith('option\t')]
            self.assertEqual([(r[1].strip(), r[2].strip()) for r in rows], [(env, label)], game)
            self.assertIn('restart', [tok for col in rows[0][4:] for tok in col.split()], game)
        for p in (REPO / 'games').glob('*/game.tsv'):
            for r in (l.split('\t') for l in p.read_text(encoding='utf-8').splitlines() if l.startswith('option\t')):
                self.assertRegex(r[1].strip(), r'^DM_[A-Z0-9_]+$', p)
                for tok in (t for col in r[4:] for t in col.split()): self.assertRegex(tok, r'^(restart|live|implies=DM_[A-Z0-9_,]+|needs=[A-Z0-9_]+|group=[a-z0-9_]+|value=[A-Za-z0-9._:/+-]{1,64})$', f'{p}: {tok}')

    def test_oot_options_in_game_tsv(self):
        rows = [line.split('\t') for line in OOT_ROWS.splitlines() if line.startswith('option\t')]   # the fixture
        self.assertEqual(len(rows), 4, f'OoT must declare 4 options: {rows}')
        envs = [r[1].strip() for r in rows]
        self.assertEqual(envs, ['DM_TEST_MAX_RES', 'DM_TEST_POOL_X2', 'DM_TEST_FPS_STEP', 'DM_VK_OQ_SPLIT_PASS'])
        labels = [r[2].strip() for r in rows]
        self.assertEqual(labels, ['Max resolution', 'Texture pool ×2', 'Unlocked frame rate', 'Keep cave walls (Qualcomm)'])
        # Check attributes
        max_res_attrs = [tok for col in rows[0][4:] for tok in col.split()]
        self.assertIn('restart', max_res_attrs)
        self.assertIn('implies=DM_TEST_POOL_X2', max_res_attrs)
        self.assertIn('needs=TEST_MARKER', max_res_attrs)

        pool_attrs = [tok for col in rows[1][4:] for tok in col.split()]
        self.assertIn('restart', pool_attrs)
        self.assertIn('needs=TEST_MARKER', pool_attrs)

        fps_attrs = [tok for col in rows[2][4:] for tok in col.split()]
        self.assertIn('restart', fps_attrs)
        self.assertIn('needs=TEST_MARKER', fps_attrs)

    def test_gradle_options_of_parser(self):
        gradle = GRADLE.read_text(encoding='utf-8')
        self.assertIn("def optionsOf = { String game ->", gradle)
        self.assertIn("optionsOf(g)", gradle)
        self.assertIn("implies=", gradle)
        self.assertIn("needs=", gradle)
        # group= is written as a <key>=<value> token only when set, so an option without a group keeps the 7-field encoding
        self.assertIn("(group ? ['group=' + group] : [])", gradle)
        self.assertIn("((value && value != '1') ? ['value=' + value] : [])", gradle)
        self.assertIn("tsvRows(g, 'thermal_cap').isEmpty() ? '' : '1', optionGroupsOf(g), localPlayOf(g), androidThreadTuningOf(g), opModeOf(g), codeOf(g), ueMallocOf(g), screenModeFreeOf(g)", gradle)   # local_play after option groups, op_mode and code (47, 48), ue_malloc (49); later columns follow: test_android_screen_mode_facts


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class ProfileOptionsJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            stub = Path(d) / 'BuildConfig.java'
            stub.write_text(STUB)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST), str(stub)],
                           check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.ProfileOptionsJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class OptionValueValidation(unittest.TestCase):
    ID = '0100000000F0F000'
    TSV = ('title_id\t' + ID + '\nname\tTest\nprogram_id\t' + ID + '\nmodules\tmain\nromfs_marker\tromfs.img\n'
           'mem_reserve\t0x100000\nmem_alias\t0x100000\nmem_stack\t0x100000\napp_pool\t0x100000\n')

    def _run_header(self, extra_rows):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / self.ID
            p.mkdir()
            (p / 'game.tsv').write_text(self.TSV + extra_rows, encoding='utf-8', newline='\n')
            r = subprocess.run([sys.executable, str(REPO / 'games/game.py'), 'header', self.ID, str(p / 'game.h')],
                               env={**os.environ, 'DM_GAMES_DIR': d}, capture_output=True, text=True)
        return r.returncode, (r.stderr + r.stdout).strip()

    def test_valid_values(self):
        max64 = 'a' * 64
        for val in ('2', '0', 'device', '53', 'a:b/c+d-e_f.g', max64):
            with self.subTest(val=val):
                rc, out = self._run_header(f'option\tDM_TEST\tTest\tDesc.\trestart value={val}\n')
                self.assertEqual((rc, out), (0, ''), val)

    def test_rejected_values(self):
        cases = (
            ('restart value=', 'option value takes'),
            ('restart value=' + 'a' * 65, 'option value takes'),
            ('restart value=a;b', 'option value takes'),
            ('restart value=a|b', 'option value takes'),
            ('restart value=a$b', 'option value takes'),
            ('restart value=a\x01b', 'option value takes'),
            ('restart value=2 value=3', 'option repeats value='),
            ('restart value=2\tvalue=2', 'option repeats value='),
        )
        for attrs, msg in cases:
            with self.subTest(attrs=attrs):
                rc, out = self._run_header(f'option\tDM_TEST\tTest\tDesc.\t{attrs}\n')
                self.assertNotEqual(rc, 0, attrs)
                self.assertIn(msg, out, attrs)


class FillOpenedCard(unittest.TestCase):   # #701 review: the Display dialog and its row follow the opened card's build, not the card played last
    def test_dialog_and_row_take_the_opened_card(self):
        s = SETTINGS.read_text(encoding='utf-8')
        dialog = s[s.index('private static void display(MainActivity a, Game g, Runnable done) {'):]
        dialog = dialog[:dialog.index('\n    }\n')]
        self.assertIn('filling(a, g) ? 2', dialog, "the checked item: the opened card's Fill")
        self.assertIn('setDisplay(a, g, w)', dialog, "the choice stored and a stored Fill cleared as the opened card has it")
        self.assertNotIn('g.titleId) ? 2', dialog)
        self.assertIn('.value(displayLabel(a, g))', s, "the Display row's value: the opened card's")


if __name__ == '__main__':
    unittest.main()
