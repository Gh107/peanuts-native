"""TV and monitors (GitHub issue #358): which display is a screen of the device and which a TV (ScreenRole, on the JVM with app/src/jvmtest's
ScreenRoleJvmTest), and that Peanuts' pages only ever use the device's own screens while a game may play on the TV."""
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
JAVA = ROOT / 'app/src/main/java'
PEANUTS = JAVA / 'dev/peanuts'
JVMTEST = ROOT / 'app/src/jvmtest/java/dev/peanuts'


def read(rel):
    return (JAVA / rel).read_text(encoding='utf-8')


class ScreenRoleJvm(unittest.TestCase):
    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(PEANUTS / 'screens/ScreenRole.java'), str(JVMTEST / 'screens/ScreenRoleJvmTest.java')], check=True)
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.screens.ScreenRoleJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')

    def test_types_match_android(self):
        # android.view.Display.TYPE_INTERNAL .. TYPE_VIRTUAL (hidden, unchanged since Android 4.2)
        self.assertIn('UNKNOWN = 0, INTERNAL = 1, EXTERNAL = 2, WIFI = 3, OVERLAY = 4, VIRTUAL = 5', (PEANUTS / 'screens/ScreenRole.java').read_text(encoding='utf-8'))


class OnlyTheDevicesScreens(unittest.TestCase):
    def test_no_first_other_display_rule_left(self):
        # the old rule (any valid display besides the default one) took a TV for the second screen
        for rel in ('dev/peanuts/companion/Companion.java', 'dev/peanuts/ui/BottomScreen.java', 'dev/peanuts/screens/Screens.java'):
            src = read(rel)
            self.assertNotRegex(src, r'if \(d\.getDisplayId\(\) != own && d\.getDisplayId\(\) != Display\.DEFAULT_DISPLAY && d\.isValid\(\)\) return d;', rel)

    def test_bottom_screen_and_companion_use_device_screens(self):
        bottom = read('dev/peanuts/ui/BottomScreen.java')
        second = bottom[bottom.index('static Display secondDisplay(Activity a)'):]
        self.assertIn('dev.peanuts.screens.Screens.deviceScreen(a, m, own)', second[:second.index('\n    }')])
        pages = read('dev/peanuts/users/Bottom.java')   # the second half of Users, the Mii editor, Picture and Who's playing
        pages = pages[pages.index('private static Display second(Activity a, DisplayManager dm)'):]
        self.assertIn('d.isValid() && dev.peanuts.screens.Screens.ownScreen(a, d)) return d;', pages[:pages.index('\n    }')])
        comp = read('dev/peanuts/companion/Companion.java')
        has = comp[comp.index('public static boolean hasSecondDisplay'):comp.index('public static void env(')]
        self.assertIn('Screens.deviceScreen(c, dm, Display.DEFAULT_DISPLAY) != null', has)

    def test_device_screen_is_a_device_role(self):
        src = read('dev/peanuts/screens/Screens.java')
        dev = src[src.index('public static Display deviceScreen('):src.index('static Display tv(')]
        self.assertIn('role(c, d) == ScreenRole.DEVICE', dev)
        self.assertIn('id != Display.DEFAULT_DISPLAY && id != not', dev)
        role = src[src.index('static int role(Context c, Display d)'):src.index('private static Method getType')]
        self.assertIn('if (d.getDisplayId() == Display.DEFAULT_DISPLAY) return ScreenRole.DEVICE;', role)
        self.assertIn('Display.FLAG_PRIVATE', role)
        # a copy of the default display (the AYN Odin 2's display 4, #774 and #1049) is left alone, before the role is read
        self.assertLess(role.index('if (copyOfDefault(c, d, type)) return ScreenRole.NONE;'), role.index('return ScreenRole.of('))

    def test_screens_off_covers_only_device_screens(self):
        src = read('dev/peanuts/ui/ScreensOff.java')
        self.assertIn('!dev.peanuts.screens.Screens.ownScreen(a, d)) continue;', src)


class PlayOnTheTv(unittest.TestCase):
    def test_tv_first_then_swap_then_plain(self):
        src = read('dev/peanuts/screens/Screens.java')
        start = src[src.index('public static void startGame'):src.index('static boolean startOn')]
        tv, swap, plain = start.index('PeanutsPrefs.TV_GAME.equals(shows(launcher, tv))'), start.index('PeanutsPrefs.swapScreens(launcher)'), start.index('launcher.startActivity(intent);')
        self.assertLess(tv, swap)
        self.assertLess(swap, plain)
        # a launcher already on a TV (Samsung DeX) starts the game where it is
        self.assertIn("role(launcher, launcher.getDisplay()) != ScreenRole.TV", start)
        # the game knows it was started on the TV (Companion makes the screen it left black), and the app's icon brings it back there
        self.assertIn('new Intent(intent).putExtra(TV, true), tv.getDisplayId())', start)
        self.assertIn('GameReturn.startedOn(launcher, tv.getDisplayId());', start)

    def test_a_new_screen_is_asked_about(self):
        # a screen's size does not tell what it is (a projector reports its panel, 6.9 inches): the player says it once for each, Settings can say it for all
        prefs, screens = read('dev/peanuts/PeanutsPrefs.java'), read('dev/peanuts/screens/Screens.java')
        self.assertIn('getBoolean("tv_companion", false) ? TV_COMPANION : TV_ASK;', prefs, 'the two old switches count, else it is asked')
        self.assertIn('tvPrefs(c).edit().clear().putString("shows", what)', prefs, "Settings' choice for all replaces the answers")
        shows = screens[screens.index('public static String shows(Context c, Display d)'):]
        self.assertLess(shows.index('PeanutsPrefs.tvAnswer(c, key(d))'), shows.index('PeanutsPrefs.tvShows(c)'), "the screen's own answer first")
        ctrl = read('dev/peanuts/companion/CompanionDisplayController.java')
        came = ctrl[ctrl.index('private void outside()'):ctrl.index('private void ask(')]
        self.assertLess(came.index('shows(PeanutsPrefs.TV_ASK)) ask(d, true);'), came.index('moveTo(d.getDisplayId())'))
        for where in ('public void away() {', 'public void stop() {'):
            body = ctrl[ctrl.index(where):]
            self.assertIn('closeAsk();', body[:body.index('\n    }')], where)

    def test_the_question_ends_by_itself_and_is_kept_only_when_answered(self):
        ask = read('dev/peanuts/ui/ScreenAsk.java')
        self.assertIn('if (left == 0) { finish(PeanutsPrefs.TV_GAME, false); return; }', ask)
        self.assertIn('finish(what, true)', ask)
        self.assertIn('FLAG_NOT_FOCUSABLE', ask, 'the other screen never takes the controller')
        self.assertIn('Screens.answer(game, d, what, picked);', read('dev/peanuts/companion/CompanionDisplayController.java'))

    def test_no_black_screen_over_one_the_system_turned_off(self):
        comp = read('dev/peanuts/companion/CompanionDisplayController.java')
        cover = comp[comp.index('private void cover()'):comp.index('private boolean shows(')]
        self.assertLess(cover.index('if (isOff(builtIn))'), cover.index('startScreen(game, gameName)'))

    def test_built_in_screen_black_while_on_the_tv(self):
        comp = read('dev/peanuts/companion/CompanionDisplayController.java')
        cover = comp[comp.index('private void cover()'):comp.index('private boolean shows(')]
        self.assertIn('tvRun && Screens.onTv(game)', cover)
        self.assertIn('screenPage = false;', cover)
        # the black screen goes as soon as the TV does, before Android moves the game under it
        removed = comp[comp.index('public void onDisplayRemoved(int id)'):comp.index('public void onDisplayChanged(int id)')]
        self.assertLess(removed.index('CompanionScreen.close()'), removed.index('if (id == home) home = Display.INVALID_DISPLAY;'))
        place = comp[comp.index('private void place()'):comp.index('private void placeCompanion()')]
        self.assertIn('cover();', place)
        # a companion takes the black screen's place on a phone
        show = comp[comp.index('private void show()'):comp.index('static Display secondDisplay(')]
        self.assertIn('screenUp && screenPage', show)

    def test_black_screen_never_takes_the_controller(self):
        src = (PEANUTS / 'companion/CompanionScreen.java').read_text(encoding='utf-8')
        content = src[src.index('private void content('):src.index('protected void onNewIntent(')]
        self.assertIn('FLAG_NOT_FOCUSABLE', content)
        self.assertIn('Color.BLACK', content)

    def test_a_running_game_moves_to_a_tv_that_came(self):
        # Android moves a task, so the game has one of its own; in Home's, a start on the TV made a second game activity
        manifest = (ROOT / 'app/src/main/AndroidManifest.xml').read_text(encoding='utf-8')
        game = manifest[manifest.index('android:name=".GameActivity"'):]
        self.assertIn('android:taskAffinity="dev.peanuts.game"', game[:game.index('/>')])
        comp = read('dev/peanuts/companion/CompanionDisplayController.java')
        # not before the host runs: the activity made again on the TV would start a second time
        self.assertIn('if (!hostRuns ||', comp[comp.index('private void outside()'):comp.index('private void ask(')])
        activity = read('dev/peanuts/app/GameActivity.java')
        self.assertLess(activity.index('hostRunning = true;'), activity.index('Companion.hostUp(this)'))
        # a game the player moved in Recents stays there, unless the TV or Swap screens put it where it was
        self.assertIn('tvRun || PeanutsPrefs.swapScreens(game), allowed', comp)
        self.assertIn('|| home == movedTo;', comp, 'the activity made again on the TV knows it was moved there')

    def test_a_tv_already_there_takes_the_game_at_its_start(self):
        comp = read('dev/peanuts/companion/CompanionDisplayController.java')
        start = comp[comp.index('public void start()'):comp.index('public void stop()')]
        self.assertLess(start.index('        cover();'), start.rindex('        outside();'))

    def test_hold_never_stopped_before_it_is_in_the_foreground(self):
        # two screen rebuilds in a row (a TV off and another on) stopped it early, and Android ended the game for it
        hold = (PEANUTS / 'GameHold.java').read_text(encoding='utf-8')
        stop = hold[hold.index('public static void stop(Context c)'):hold.index('public int onStartCommand(')]
        self.assertLess(stop.index('if (pending || !up) return;'), stop.index('c.stopService('))
        command = hold[hold.index('public int onStartCommand('):hold.index('public void onDestroy()')]
        self.assertLess(command.index('startForeground(NOTE, n'), command.index('if (!wanted) { stopping = true; stopSelf(); }'))
        start = hold[hold.index('public static void start(Context c, String gameName)'):hold.index('public static void stop(Context c)')]
        self.assertLess(start.index('if (pending || up && !stopping) return;'), start.index('startForegroundService('))

    def test_picture_hooks(self):
        game = read('dev/peanuts/app/GameActivity.java')
        self.assertRegex(game, r'setContentView\(root\);\s+dev\.peanuts\.screens\.TvPicture\.fit\(this\);')
        changed = game[game.index('public void onConfigurationChanged(Configuration c)'):]
        self.assertRegex(changed[:changed.index('\n    }')], r'dev\.peanuts\.screens\.TvPicture\.fit\(this\);')
        pic = (PEANUTS / 'screens/TvPicture.java').read_text(encoding='utf-8')
        self.assertIn('setPreferMinimalPostProcessing(tv)', pic)
        self.assertIn('setSizeFromLayout()', pic)

    def test_row_text_follows_the_ui_rules(self):
        src = read('dev/peanuts/ui/LibrarySettings.java')
        row = src[src.index('if (tvRow != null) {'):]
        row = row[:row.index('; }') + 1]
        texts = ''.join(re.findall(r'"([^"]*)"', row))
        self.assertIn('Play on the TV', texts)
        self.assertIn('System:', texts)
        self.assertIn('Ask:', texts)
        for bad in ('—', '–', '·', '•', '!'):
            self.assertNotIn(bad, texts)
        self.assertIn('new PUi.Setting(a, "", "TV and monitors"', src)   # no emoji: the tile is an icon of Peanuts' set
        self.assertTrue((ROOT / 'app/src/main/res/drawable/pi_tv.xml').is_file())
        sections = read('dev/peanuts/ui/SettingsSections.java')
        self.assertIn('new Group("TV", r("TV and monitors", "tv"))', sections)   # Settings › Screens
        self.assertIn('put(m, "TV and monitors",', read('dev/peanuts/ui/SettingsHelp.java'))


class CompanionsWithoutASecondScreen(unittest.TestCase):
    """#1013: the companion loads on every device; TV and monitors' Companion (#1087); the in-game menu's Companion row on one screen"""

    def test_one_choice_for_the_tv(self):
        # one row in Settings for all screens, one in the in-game menu for the screen that is there
        prefs, src, menu = read('dev/peanuts/PeanutsPrefs.java'), read('dev/peanuts/ui/LibrarySettings.java'), read('dev/peanuts/app/InGamePanel.java')
        self.assertIn('PeanutsPrefs.tvShows(a, PeanutsPrefs.tvNext(PeanutsPrefs.tvShows(a)));', src)
        self.assertNotIn('Companion on a TV', src)
        self.assertIn('new GameMenu.Item("display", "TV"', menu)
        self.assertIn('dev.peanuts.companion.Companion.askScreen(a)', menu)
        # both processes write it: a file of its own, read again when it changed
        self.assertIn('c.getSharedPreferences("peanuts_tv", Context.MODE_MULTI_PROCESS)', prefs)

    def test_a_change_applies_to_the_running_game(self):
        ctrl = read('dev/peanuts/companion/CompanionDisplayController.java')
        back = ctrl[ctrl.index('public void back()'):ctrl.index('public void gameOnTop()')]
        self.assertLess(back.index('retarget();'), back.index('place();'))
        change = ctrl[ctrl.index('void tvChanged()'):ctrl.index('private void moveTo(')]
        self.assertLess(change.index('retarget();'), change.index('show();'))

    def test_companion_goes_to_the_tv_only_while_the_game_is_on_the_device(self):
        ctrl = read('dev/peanuts/companion/CompanionDisplayController.java')
        facade = read('dev/peanuts/companion/Companion.java')
        self.assertIn('Display tv = PeanutsPrefs.TV_COMPANION.equals(Screens.shows(game)) && !Screens.onOutside(game) ? Screens.outside(game) : null;', ctrl)
        show = ctrl[ctrl.index('private void show()'):]
        self.assertIn('Display d = companionDisplay(game, dm);', show[:show.index('\n    }')])
        self.assertIn('return CompanionDisplayController.secondDisplay(game, dm);', facade[facade.index('public static Display second('):], "the bottom screen's menu stays on the device")

    def test_companion_loads_on_every_device_and_installs_by_default_with_a_second_display(self):
        self.assertIn('return v != null ? v : PHYSICAL;', read('dev/peanuts/settings/CompanionSection.java'))
        self.assertIn('return of(c).contains(k) ? of(c).getBoolean(k, true) : companionsAuto(c) || Companion.hasSecondDisplay(c);', read('dev/peanuts/PeanutsPrefs.java'),
                      'not chosen: a phone downloads no companion it did not ask for')
        self.assertNotIn('scrplay', read('dev/peanuts/settings/CompanionSection.java'))

    def test_page_over_the_game_keeps_the_game_running(self):
        # the runtime does not tick while the game is suspended (rt_thread): over a paused game the page would stand still
        dlg = read('dev/peanuts/companion/CompanionDialog.java')
        self.assertNotRegex(dlg, r'pause\(|lifecycle\(')
        self.assertIn('clearFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM)', dlg)
        self.assertIn('KeyEvent.KEYCODE_BUTTON_B', dlg)
        ctrl = read('dev/peanuts/companion/CompanionDisplayController.java')
        for where in ('public void away() {', 'public void stop() {'):
            body = ctrl[ctrl.index(where):]
            self.assertIn('closeHere();', body[:body.index('\n    }')], where)
        facade = read('dev/peanuts/companion/Companion.java')
        in_menu = facade[facade.index('public static boolean inMenu(Activity game)'):facade.index('public static String notHere')]
        self.assertIn('!hasSecondDisplay(game)', in_menu)
        self.assertIn('!CompanionSection.secondScreen(game, id).equals(CompanionSection.OFF)', in_menu)
        self.assertIn('CompanionDisplayController.companionInstalled(game, id)', in_menu)

    def test_the_games_own_task(self):
        # its card in Recents would start the stopped game again past Home's checks
        manifest = (ROOT / 'app/src/main/AndroidManifest.xml').read_text(encoding='utf-8')
        game = manifest[manifest.index('android:name=".GameActivity"'):]
        self.assertIn('android:autoRemoveFromRecents="true"', game[:game.index('/>')])
        restart = read('dev/peanuts/app/ModsPanel.java')
        restart = restart[restart.index('static void restart(Activity a)'):]
        self.assertLess(restart.index('backToFrontend();'), restart.index('killProcess('), 'Home under it: Android lets a visible app start the game again')

    def test_back_on_the_question_changes_nothing(self):
        ask = read('dev/peanuts/ui/ScreenAsk.java')
        self.assertIn('if (fresh) finish(PeanutsPrefs.TV_GAME, false); else close();', ask)


if __name__ == '__main__':
    unittest.main()
