"""Nextendo, one provider of Peanuts Online, parked behind -PnxNextendo (app/build.gradle, BuildConfig.NEXTENDO): off unless a build sets it. Peanuts
Online stays the umbrella its providers show up in; Peanuts Local and the players' stored sign-ins stay as they are.

- The property is off by default; off, the build carries no client ID and a release needs none.
- Every Nextendo way in asks Nextendo.on(): Settings › Users' Nextendo account row, its question after adding a user and the removal's revoke, its offer of a
  game (Nextendo.offered), the token renewal, catalog and status fetch (PlayMode.renew, Nextendo.prepare) and its online start (PlayMode.hold takes
  OnlineRun.NONE, so complete adds no PN_ONLINE line and the beat never runs). Sign-in, consent, friends and history open only from the row and the area.
- Peanuts Online's surfaces (the game page's part, the quick menu's and the Players tab's Online card) ask one check, OnlineArea.anyProvider(): hidden while
  no provider is available, which a second provider (Peanuts' own rooms) joins.
- No other file outside dev.peanuts.online reaches into it, so a new way in has to come through here.
- NextendoSwitchJvmTest: off, no status is available, no start goes online and no card is wanted; on, every status and start decides as before.
The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / 'app/src'
JAVA = APP / 'main/java'
ONLINE = JAVA / 'dev/peanuts/online'


def src(p):
    return p.read_text(encoding='utf-8')


def method(text, head):
    body = text[text.index(head):]
    return body[:body.index('\n    }\n')]


class Switch(unittest.TestCase):
    def test_off_unless_set(self):
        g = src(ROOT / 'app/build.gradle')
        self.assertIn("def nxNextendo = providers.gradleProperty('nxNextendo').getOrElse('false').toBoolean()", g)
        self.assertIn("def nxNextendoClientId = nxNextendo ? providers.gradleProperty('nxNextendoClientId')", g, 'off: no client ID in the build')
        self.assertTrue(re.search(r"def nxNextendoClientId = nxNextendo \?.*\.trim\(\) : ''\n", g.replace('\r\n', '\n')))
        self.assertIn("if (nxNextendo && nxRelease && !nxNextendoClientId", g, 'a release with Nextendo off needs no client ID')
        self.assertIn("buildConfigField 'boolean', 'NEXTENDO', \"$nxNextendo\"", g)
        self.assertIn('public static boolean on() { return dev.peanuts.app.BuildConfig.NEXTENDO; }', src(ONLINE / 'Nextendo.java'))

    def test_every_way_in_asks(self):
        n = src(ONLINE / 'Nextendo.java')
        self.assertIn('public static boolean offered(String titleId) { if (!on()) return false;', n, "the game page's Peanuts Online (OnlineArea.offered)")
        self.assertIn('if (!on() || !launcherProcess(app) ||', method(n, '    public static void prepare('), 'no catalog fetch, token renewal or recheck')
        p = src(JAVA / 'dev/peanuts/play/PlayMode.java')
        self.assertIn('renew(c, ANY_TITLE);', method(p, '    public static void renew(Context c) {'))
        self.assertIn('List<OnlineProvider> enabled = OnlineProviders.enabled();', method(p, '    private static void renew(Context c, String titleId) {'))
        self.assertIn('activeProvider = OnlineProviders.selectedForTitle(a, titleId);', p, 'multi-provider selection')
        self.assertIn('online = activeProvider != null ? OnlineRun.decide(activeProvider.status(a, uid, titleId), false, off) : OnlineRun.NONE;', p, 'no online start when no provider')
        self.assertIn('if (held != a || !online.on() || activeProvider == null) return;', method(p, '    public static void complete('), 'so no PN_ONLINE line')
        self.assertIn('!dev.peanuts.play.PlayMode.online().on()) return;', src(ONLINE / 'OnlineBeat.java'), 'so no presence beat')
        u = src(JAVA / 'dev/peanuts/users/UsersPage.java')
        self.assertIn('if (dev.peanuts.online.OnlineArea.anyProvider()) PUi.add(b, dev.peanuts.online.OnlineAccount.row(', u)
        self.assertIn('if (dev.peanuts.online.OnlineArea.anyProvider()) dev.peanuts.online.OnlineAccount.removed(a, u.uid);', u)
        self.assertIn('if (added != null && dev.peanuts.online.OnlineArea.anyProvider()) dev.peanuts.online.OnlineAccount.askAfterAdd(', u)

    def test_surfaces_ask_for_any_provider(self):
        a = src(ONLINE / 'OnlineArea.java')
        self.assertIn('public static boolean anyProvider() { return OnlineProviders.any(); }', a, 'multi-provider registry')
        self.assertIn('public static boolean offered(String titleId) { return anyProvider() && !OnlineProviders.forTitle(titleId).isEmpty(); }', a)
        self.assertIn('case GameAreas.ONLINE: return dev.peanuts.online.OnlineArea.offered(f.titleId);', src(JAVA / 'dev/peanuts/ui/GamePage.java'), "the game page's part")
        self.assertIn('static boolean wanted() { return OnlineArea.anyProvider() && PlayMode.online().offered(); }', src(JAVA / 'dev/peanuts/ingame/OnlineCard.java'),
                      "the quick menu's and the Players tab's card")

    def test_no_other_way_in(self):
        known = {'dev/peanuts/app/GameActivity.java', 'dev/peanuts/app/InGamePanel.java', 'dev/peanuts/app/ModsPanel.java', 'dev/peanuts/app/OnlineBridge.java',
                 'dev/peanuts/app/Profile.java', 'dev/peanuts/app/Readiness.java', 'dev/peanuts/cloud/RustendoCloudBackend.java',
                 'dev/peanuts/ingame/OnlineCard.java', 'dev/peanuts/play/OnlineRun.java', 'dev/peanuts/play/PlayMode.java', 'dev/peanuts/ui/GameAreas.java',
                 'dev/peanuts/ui/GamePage.java', 'dev/peanuts/users/UsersPage.java'}
        found = {f.relative_to(JAVA).as_posix() for f in JAVA.rglob('*.java')
                 if ONLINE not in f.parents and 'dev.peanuts.online' in src(f)}
        self.assertEqual(found, known, 'a new way into dev.peanuts.online asks Nextendo.on() and joins this list')
        for f in ('dev/peanuts/app/GameActivity.java', 'dev/peanuts/app/InGamePanel.java', 'dev/peanuts/app/ModsPanel.java',
                  'dev/peanuts/app/Readiness.java'):
            calls = set(re.findall(r'dev\.peanuts\.online\.(\w+\.\w+)\(', src(JAVA / f)))
            self.assertLessEqual(calls, {'OnlineBeat.tick', 'OnlineBeat.end', 'OnlineEnv.launcherOnly'}, f + ': only the beat (needs an online start) and the key guard')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_switch(self):
        with tempfile.TemporaryDirectory() as d:
            srcs = [ONLINE / 'OnlinePlayRow.java', ONLINE / 'OnlineStatus.java', JAVA / 'dev/peanuts/play/OnlineRun.java', APP / 'jvmtest/java/dev/peanuts/play/NextendoSwitchJvmTest.java']
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.play.NextendoSwitchJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
