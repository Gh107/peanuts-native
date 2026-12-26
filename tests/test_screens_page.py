"""Settings › Screens that fits the device: the picture of the device as data on the JVM (DeviceScreensJvmTest), and against the sources: the card on
Screens' page, the second screen's rows only where there is one and named in a line elsewhere, the picture following the settings and a TV, a screen of
the picture leading to its group, Screens' icon by the kind of device, and the new text keeping UI-RULES.md."""
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
UI = ROOT / 'app/src/main/java/dev/peanuts/ui'
JVMTEST = ROOT / 'app/src/jvmtest/java/dev/peanuts/ui'


def read(name):
    return (UI / name).read_text(encoding='utf-8')


def body(src, head):
    b = src[src.index(head):]
    return b[:b.index('\n    }\n')]


class Picture(unittest.TestCase):
    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='devicescreens_') as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(UI / 'DeviceScreens.java'), str(JVMTEST / 'DeviceScreensJvmTest.java')],
                           check=True)
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.ui.DeviceScreensJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')

    def test_plain_java(self):
        self.assertNotRegex(read('DeviceScreens.java'), r'import android\.', 'the picture stays testable on the JVM')

    def test_groups_are_screens_groups(self):
        src = read('SettingsSections.java')
        groups = re.findall(r'new Group\("([^"]+)"', src[src.index('new Section("screens"'):src.index('new Section("users"')])
        self.assertEqual(groups, ['Second screen', 'Companion', 'TV', 'Display'])
        named = re.search(r'SECOND = "([^"]+)", COMPANION = "([^"]+)", TV = "([^"]+)", DISPLAY = "([^"]+)"', read('DeviceScreens.java'))
        self.assertEqual(list(named.groups()), groups, 'a screen of the picture leads to a group Screens has')


class Page(unittest.TestCase):
    def test_card_first_and_the_missing_rows_last(self):
        col = body(read('SettingsPage.java'), 'private static LinearLayout column(')
        self.assertIn('if (screens) PUi.add(col, ScreensCard.card(a, kind, paneDp(a) >= 520), 14);', col)
        self.assertLess(col.index('ScreensCard.card('), col.index('cards(a, s, groups, col, !screens'))   # the groups after the card (cards())
        self.assertGreater(col.index('ScreensCard.missing(a, kind)'), col.index('for (Item it : loose)'))

    def test_second_screen_rows_only_with_a_second_screen(self):
        add = body(read('LibrarySettings.java'), 'public static void add(Activity a, LinearLayout content)')
        for title in ('Swap screens', 'Bottom screen', 'Games without a companion'):
            at = add.index(f'"{title}"')
            small = ' || dev.peanuts.screens.Screens.smallOnCable(a)' if title == 'Swap screens' else ''   # a clip-on screen counts as one only once this row is on
            guard = add.rfind(f'if (dev.peanuts.companion.Companion.hasSecondDisplay(a){small}) {{', 0, at)
            self.assertGreater(guard, 0, f'{title} only with a second screen')
            self.assertEqual(add.count('\n        }\n', guard, at), 0, f'{title} inside the guard')
        self.assertIn('"Companion beside the game"', add[add.index('if (!dev.peanuts.companion.Companion.hasSecondDisplay(a)) {'):])

    def test_picture_follows_settings_and_a_tv(self):
        self.assertIn('ScreensCard.refresh();', body(read('LibrarySettings.java'), 'static void refreshRows() {'))
        card = read('ScreensCard.java')
        self.assertIn('dm.registerDisplayListener(displays', card)
        self.assertIn('dm.unregisterDisplayListener(displays)', card)
        self.assertIn('ScreensCard.forget(a);', body(read('SettingsPage.java'), 'static void forget(Activity a) {'))
        self.assertIn('public static boolean tvConnected(Activity a)', (ROOT / 'app/src/main/java/dev/peanuts/screens/Screens.java').read_text(encoding='utf-8'))

    def test_picture_matches_where_the_code_puts_things(self):
        """The companion's show() closes Peanuts' page on the second screen once it is up (also on a TV), so the picture says Android there; the black screen
        of Play on the TV is the built-in one; a clip-on screen is the one Android lists as on a cable"""
        companion = (ROOT / 'app/src/main/java/dev/peanuts/companion/CompanionDisplayController.java').read_text(encoding='utf-8')
        show = body(companion, 'private void show() {')
        self.assertRegex(show, r'shown\.show\(\);[^}]*wanted = -1;\s+GameScreen\.closeSoon\(\);')
        self.assertIn('listenerDm.getDisplay(Display.DEFAULT_DISPLAY)', body(companion, 'private void cover() {'))
        self.assertNotRegex(read('DeviceScreens.java'), r'"(Stats|Cover)"')
        screens = (ROOT / 'app/src/main/java/dev/peanuts/screens/Screens.java').read_text(encoding='utf-8')
        self.assertIn('type(d) == ScreenRole.EXTERNAL', body(screens, 'public static boolean clipOn(Context c) {'))
        self.assertIn('s.clipOn = dev.peanuts.screens.Screens.clipOn(a);', read('ScreensCard.java'))

    def test_a_screen_leads_to_its_group(self):
        card = read('ScreensCard.java')
        self.assertIn('SettingsPage.toGroup(b.group)', card)
        self.assertIn('t.setFocusable(true);', card, 'a controller reaches each screen')
        self.assertIn('t.setContentDescription(b.says', card)
        to = body(read('SettingsPage.java'), 'static void toGroup(String group) {')
        self.assertIn('flash(card);', to)
        self.assertIn('firstClickable(card)', to)

    def test_screens_icon_by_kind(self):
        page = read('SettingsPage.java')
        self.assertIn('kind = ScreensCard.kind(a);', page)
        self.assertIn('SettingsSections.icon(s, kind)', page)
        self.assertNotIn('twoScreens', page)
        kind = body(read('ScreensCard.java'), 'static DeviceScreens.Kind kind(Activity a) {')
        self.assertIn('FEATURE_SENSOR_HINGE_ANGLE', kind)
        self.assertIn('!d.isExternal()', kind, 'a controller plugged in or paired does not make a phone a handheld')

    def test_text_keeps_ui_rules(self):
        for name in ('DeviceScreens.java', 'ScreensCard.java'):
            strings = ' '.join(re.findall(r'"((?:[^"\\]|\\.)*)"', read(name)))
            for bad in ('·', '•', '—', '–', ' - ', '!'):
                self.assertNotIn(bad, strings, f'{name}: {bad!r} (UI-RULES.md)')


if __name__ == '__main__':
    unittest.main()
