"""Settings › Users and online play on Nextendo Network (SPEC 3.6): each user connects their own account.

- NextendoTextJvmTest: every string against the UI text rules, the sign-in's failure lines for each of Nextendo.signIn's answers.
- The failure lines know exactly Nextendo.signIn's answers (the backend's constants), so a new answer cannot fall through unnoticed.
- Settings › Users: the chosen user's box ends with the Online account row, Add a user asks once (only in a build that can sign in), removing a user
  signs their account out, Nextendo's notice comes once on a device before the first sign-in, a sign-in the player leaves (back in Peanuts while it still
  waits for the browser) ends with nothing shown, and no screen has a password field.
- PlayMode starts online as the user the game starts as. The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / 'app/src'
ONLINE = APP / 'main/java/dev/peanuts/online'
USERS = APP / 'main/java/dev/peanuts/users/UsersPage.java'
MAIN = APP / 'main/java/dev/peanuts/app/MainActivity.java'
PLAY = APP / 'main/java/dev/peanuts/play/PlayMode.java'


def src(p):
    return p.read_text(encoding='utf-8')


class Wiring(unittest.TestCase):
    def test_fail_lines_know_every_answer(self):
        n = src(ONLINE / 'Nextendo.java')
        answers = dict(re.findall(r'\b([A-Z_]+) = "([a-z_]+)"', n[n.index('public static final String CANCELLED'):n.index('// ---- What the frontend asks')]))
        self.assertEqual(set(answers), {'CANCELLED', 'NO_APPLICATION', 'BUSY', 'TIMEOUT', 'DENIED', 'MISMATCH', 'NO_TOKENS', 'NO_GAME_TOKEN', 'NETWORK', 'WAIT'})
        t = src(ONLINE / 'NextendoText.java')
        fail = t[t.index('    public static String failLine(String why) {'):]
        for name, word in answers.items():
            if name in ('CANCELLED', 'NETWORK'):
                continue   # cancelled shows nothing (OnlineAccount); network is the last line
            self.assertIn('"' + word + '"', fail, name)
        self.assertIn('if (Nextendo.CANCELLED.equals(why)) { changed.run(); return; }', src(ONLINE / 'OnlineAccount.java'))

    def test_a_sign_in_survives_peanuts_coming_back(self):
        self.assertNotIn('OnlineAccount.resumed', src(APP / 'main/java/dev/peanuts/app/MainActivity.java'), 'coming back to Peanuts ends no sign-in')
        a = src(ONLINE / 'OnlineAccount.java')
        self.assertIn('Feel.button(v -> p.cancelSignIn())', a, "the row's Cancel while the browser has the sign-in: the player's own way out")
        self.assertEqual(sum(src(f).count('cancelSignIn()') for f in (APP / 'main/java').rglob('*.java')), 11, "cancelSignIn definitions and Cancel buttons across providers/UI")

    def test_the_account_page(self):
        acc = src(ONLINE / 'OnlineAccount.java')
        self.assertIn('card.setOnClickListener(Feel.row(v -> AccountPage.open(a, p, u, index, sink, changed)));', acc, "connected, the row opens the account's page")
        row = acc[acc.index('    private static View providerRow('):acc.index('    static final class State')]
        self.assertNotIn('signOut', row, 'no Disconnect on the row: it lives on the page')
        page = src(ONLINE / 'AccountPage.java')
        self.assertIn('PUi.action(a, 0, OnlineText.DISCONNECT, PUi.Kind.DANGER,', page, 'Disconnect in the danger style')
        self.assertIn('Icons.get(a, "unlink", Icons.Ink.NORMAL)', page, "with its icon")
        self.assertIn('.onBack(changed).secondScreen().themed();', page, "second screen stays lit; themed backdrop")
        self.assertIn('if (wide) page.width(1100);', page, 'wide screen width')
        for row in ('OnlineText.USERNAME', 'OnlineText.FRIEND_CODE', 'OnlineText.FLAG_PICK', 'OnlineText.GAMES', 'OnlineText.FRIENDS_AND_ACTIVITY'):
            self.assertIn(row, page, 'account page row ' + row)
        self.assertIn('page.press("Y", phone);', page, "second screen Y")
        self.assertIn('SignInPage.picture(c, u, index, 100, true, false)', page, 'second screen ring, no badge')
        confirm = page[page.index('PUi.confirmDanger('):]
        self.assertLess(confirm.index('OnlineText.disconnectTitle('), confirm.index('provider.signOut(a, uid, '), 'asked first, then signed out')
        self.assertIn('provider.sharedAccount(a, uid)', page, 'mentions shared account')
        self.assertIn('SignInPage.pickFlag(a, provider, uid, picked[0])', page, 'the flag row')
        self.assertIn('provider.country(a, u.uid, null); picked.run();', page, "second screen Use the phone's own")
        wide = page[page.index('        if (wide) {\n            passport.addView(PUi.spacer(a)'):]
        self.assertLess(wide.index('PUi.spacer(a)'), wide.index('PUi.add(passport, disconnect, 12);'), "wide: Disconnect pinned at passport foot")
        self.assertIn('PUi.add(page.main, disconnect, 24);', page, 'phone: Disconnect at bottom')
        self.assertIn('page.fixed(row);', page, 'wide: independent scroll panes inside fixed container')
        self.assertIn('LocalPage.scroll(a, list)', page, 'wide: right column scrolls independently')
        self.assertIn('new FrameLayout.LayoutParams(px, px,', page, 'square avatar layout params')
        self.assertIn('new FrameLayout.LayoutParams(px, px,', src(ONLINE / 'SignInPage.java'), 'square avatar layout params on SignInPage / second screen')
        for ui_path in (APP / 'main/java/dev/peanuts/ui/PUi.java', APP / 'main/java/dev/peanuts/app/Ui.java'):
            hdr = src(ui_path)
            hdr = hdr[hdr.index('CharSequence subtitle, View trailing)'):]
            hdr = hdr[:hdr.index('\n    }\n')]
            self.assertNotIn('setTextIsSelectable(true)', hdr, ui_path.name + ' header subtitle must not be selectable/focusable')
            self.assertIn('s.setFocusable(false);', hdr, ui_path.name + ' header subtitle must not take focus')
        for line in page.splitlines():
            if 'Log.' in line:
                self.assertNotRegex(re.sub(r'"(?:[^"\\]|\\.)*"', '""', line), r'\b(cc|country|code|account)\b', 'nothing of the account in the log: ' + line.strip())
        self.assertIn('"unlink":', src(ROOT / 'scripts/icons.py'), "Disconnect's icon is a Peanuts icon")

    def test_a_phone_has_peanuts_online_as_one_more_button(self):
        acc = src(ONLINE / 'OnlineAccount.java')
        self.assertIn('if (!wide) return phoneRow(a, p, u, index, sink, changed);', acc)
        phone = acc[acc.index('    private static View phoneRow('):acc.index('    static final class State')]
        self.assertIn('Icons.get(a, "peanuts_online",', phone, "Peanuts Online's own icon")
        self.assertIn('OnlineText.ROW', phone)
        self.assertIn('Feel.button(v -> connect(a, p, u, index, sink, changed))', phone, 'not connected: Connect on its right')
        self.assertIn('r.setOnClickListener(Feel.button(v -> AccountPage.open(a, p, u, index, sink, changed)));', phone, "connected: opens account page")
        self.assertIn('Feel.button(v -> p.cancelSignIn())', phone, 'running sign-in: Cancel there too')
        self.assertNotIn('signOut', phone, 'Disconnect lives on the page')

    def test_a_page_with_its_own_second_screen_keeps_it_lit(self):
        lp = src(APP / 'main/java/dev/peanuts/local/LocalPage.java')
        themed = lp[lp.index('    public LocalPage themed() {'):]
        self.assertIn('new dev.peanuts.app.PeanutBackgroundView(a)', themed[:600], "the theme's backdrop, the view Update and Who's playing use")
        show = lp[lp.index('    public void show(View first) {'):]
        self.assertLess(show.index('BottomScreen.pageFocus(a, true);'), show.index('d.show();'), 'lit before the owner loses the focus to the page')
        self.assertIn('d.setOnDismissListener(x -> BottomScreen.pageClosed(a));', show)
        bs = src(APP / 'main/java/dev/peanuts/ui/BottomScreen.java')
        self.assertIn('panel.dim(!f && !pageFocused && resumed);', bs, "the owner losing the focus to such a page: not dimmed")
        self.assertIn('panel.dim(!ownerFocused && !f && resumed);', bs, 'a dialog over the page: dimmed again')
        self.assertEqual(bs.count('!pageFocused'), 3, 'every place that dims the panel knows the page')

    def test_users_page(self):
        u = src(USERS)
        box = u[u.index('    private View box(UsersPort.User u) {'):]
        box = box[:box.index('\n    }\n')]
        self.assertTrue(box.rstrip().endswith('if (dev.peanuts.online.OnlineArea.anyProvider()) PUi.add(b, dev.peanuts.online.OnlineAccount.row(a, u, index, wide, sink, this::refresh), wide ? 12 : 8);\n        return b;'.rstrip()))
        add = u[u.index('    private void addUser() {'):]
        self.assertLess(add.index('refresh();'), add.index('OnlineAccount.askAfterAdd('))
        rm = u[u.index('    private void remove(UsersPort.User u) {'):]
        self.assertLess(rm.index('UsersPort.remove(a, u.uid);'), rm.index('OnlineAccount.removed(a, u.uid);'))
        acc = src(ONLINE / 'OnlineAccount.java')
        self.assertIn('OnlineServicesPage.open(a, u, index, sink, changed)', acc)
        self.assertIn('new LocalPage(a, OnlineText.ONLINE_SERVICES, u.name, false)', src(ONLINE / 'OnlineServicesPage.java'))
        self.assertIn('if (p == null || !p.configured(a)) return;', acc[acc.index('public static void askAfterAdd('):])
        self.assertIn('noticeKey(p)', acc[acc.index('static void connect('):])
        for f in ONLINE.glob('*.java'):
            if f.name == 'CredentialsSignInSheet.java':
                s = src(f)
                self.assertIn('pass.setText("")', s, 'password field cleared immediately')
                self.assertIn("Arrays.fill(pwd, '\\0')", s, 'password char array zeroed')
            else:
                self.assertNotIn('TYPE_TEXT_VARIATION_PASSWORD', src(f), f.name)

    def test_page_after_the_sign_in(self):
        s = src(ONLINE / 'SignInPage.java')
        ready = s[s.index('    static List<String[]> ready(Context c, OnlineProvider p) {'):]
        self.assertIn('RoomBrowser.library(c)', ready[:500])
        self.assertIn('p.offered(', ready[:500])
        self.assertNotIn('static void done(', s, 'no page of its own after a sign-in: the account page is that page')
        acc = src(ONLINE / 'AccountPage.java')
        self.assertLess(acc.index('new Thread(() -> {'), acc.index('SignInPage.ready(a, provider)'))
        o = src(ONLINE / 'OnlineAccount.java')
        cb = o[o.index('    private static void signIn(Activity a, OnlineProvider p'):]
        cb = cb[:cb.index('\n    }\n')]
        self.assertIn('if (why == null || p.signedIn(a, u.uid)) {', cb, 'held back account stays connected')
        self.assertLess(cb.index('OnlineText.connectedNote('), cb.index('AccountPage.open(a, p, u, index, sink, changed);'), 'short note, then account page')
        self.assertIn('if (OnlineText.fixedOnProviderSite(refused)) {', acc, "way out of a refusal fixed on provider site")

    def test_second_screen_flag_on_focus(self):
        acc = src(ONLINE / 'AccountPage.java')
        self.assertIn('flagRow.setOnFocusChangeListener((v, has) -> second.flag(has));', acc)
        self.assertIn('card.setVisibility(second.flag ? View.VISIBLE : View.GONE);', acc)
        self.assertIn('if (second.flag) SignInPage.pickFlag(a, provider, u.uid, picked)', acc)
        self.assertIn('root.setLayoutTransition(t);', acc)
        bp = src(APP / 'main/java/dev/peanuts/ui/BottomPanel.java')
        self.assertIn('viewBox.setClipChildren(false);', bp, 'scaled second-screen head must not clip inside viewBox')

    def test_no_local_page_keys_after_on_show_listener(self):
        for f in ONLINE.glob('*.java'):
            text = src(f)
            if 'setOnShowListener(' in text:
                self.assertNotIn('LocalPage.keys(', text, f.name + ' must not call LocalPage.keys after setOnShowListener (it overwrites the listener)')
        cred = src(ONLINE / 'CredentialsSignInSheet.java')
        self.assertIn('new LocalPage(', cred, 'full-page credentials sign-in flow')
        self.assertIn('errorBox.setVisibility(View.VISIBLE);', cred, 'inline error banner')
        self.assertIn('SHOW_PASSWORD', cred, 'password visibility toggle')
        self.assertIn('pass.setText("")', cred, 'password field cleared immediately')
        self.assertIn("Arrays.fill(pwd, '\\0')", cred, 'password char array zeroed')

    def test_provider_icons(self):
        drawable = ROOT / 'app/src/main/res/drawable'
        for name in ('pi_rustendo.xml', 'pi_openpak.xml'):
            self.assertTrue((drawable / name).is_file(), name + ' missing')
        self.assertIn('Icons.tile(tile, p.iconName());', src(ONLINE / 'OnlineServicesPage.java'))
        self.assertIn('catalogGameCount(', src(ONLINE / 'OnlineServicesPage.java'))
        self.assertIn('OnlineText.supportedGames(', src(ONLINE / 'OnlineServicesPage.java'))
        self.assertIn('public String iconName() { return "rustendo"; }', src(ONLINE / 'RustendoProvider.java'))
        self.assertIn('public String iconName() { return "openpak"; }', src(ONLINE / 'OpenPakProvider.java'))

    def test_starts_as_its_user(self):
        p = src(PLAY)
        self.assertIn('uid = WhoPlaysActivity.startUser(a, a.getIntent(), UsersPort.defaultUid(a));', p)
        self.assertIn('activeProvider.envLines(a, uid, title)', p)
        self.assertIn('if (p.signedIn(c, u.uid)) uids.add(u.uid);', p)

    def test_incremental_consent_wiring(self):
        oa = src(ONLINE / 'OnlineAccount.java')
        self.assertIn('public static void upgradePermissions(', oa)
        self.assertIn('static void showPermissionsSheet(', oa)
        self.assertNotIn('new AlertDialog.Builder', oa, 'use Sheet, never AlertDialog.Builder')
        rp = src(ONLINE / 'RustendoProvider.java')
        self.assertIn('public boolean supportsIncrementalConsent() { return true; }', rp)
        self.assertIn('exchangeInFront(acct, uid, started, answer.code, si.redirect, si.verifier, true)', rp)
        upgrade = rp[rp.index('    private String runUpgrade('):rp.index('    private static NextendoAccount.Answer exchangeInFront(')]
        self.assertNotIn('revoke', upgrade, 'upgrade path must never call /oauth/revoke')
        self.assertIn('missingPermissionCard(', src(ONLINE / 'FriendsPage.java'))
        self.assertIn('FriendsPage.missingPermissionCard(', src(ONLINE / 'HistoryPage.java'))
        self.assertIn('OnlineAccount.showPermissionsSheet(', src(ONLINE / 'AccountPage.java'))
        self.assertIn('OnlineText.PERMISSIONS_AVAILABLE', src(ONLINE / 'OnlineServicesPage.java'))
        self.assertIn('permissionCard(', src(APP / 'main/java/dev/peanuts/cloud/CloudSavesHubPage.java'))
        self.assertNotIn('dev.peanuts.online', src(APP / 'main/java/dev/peanuts/cloud/CloudSavesHubPage.java'), 'CloudSavesHubPage stays decoupled via CloudSaveBackend')
        for f in ONLINE.glob('*.java'):
            self.assertNotIn('new AlertDialog.Builder', src(f), f.name + ' must use Sheet')

    def test_clean_attribution_and_feed_online_play(self):
        for rel in ('OnlineServicesPage.java', 'FriendsPage.java', 'AccountPage.java'):
            self.assertNotIn('attributionLine()', src(ONLINE / rel), rel + ' already names the provider')
        hub = src(APP / 'main/java/dev/peanuts/cloud/CloudSavesHubPage.java')
        self.assertNotIn('attributionLine()', hub, 'CloudSavesHubPage already names the backend')
        self.assertIn('PnkFeedClient.cachedOnlinePlayRows(c)', src(ONLINE / 'OnlineProviders.java'))
        self.assertIn('if (c != null) Nextendo.rememberContext(c);', src(ONLINE / 'OnlineProviders.java')[src(ONLINE / 'OnlineProviders.java').index('public static OnlineProvider selectedForTitle('):][:200])
        self.assertIn('Nextendo.rememberContext(c);', src(ONLINE / 'NextendoStore.java')[src(ONLINE / 'NextendoStore.java').index('static Map<String, Object> read('):][:160])
        self.assertIn('if (c != null) Nextendo.rememberContext(c);', src(ONLINE / 'OnlineArea.java')[src(ONLINE / 'OnlineArea.java').index('public static boolean on('):][:160])
        self.assertIn('PnkFeedClient.cachedOnlinePlay(c, tid)', src(ONLINE / 'Nextendo.java'))
        self.assertNotIn('Games in this app:', src(MAIN))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_text(self):
        with tempfile.TemporaryDirectory() as d:
            srcs = [ONLINE / 'OnlinePlayRow.java', ONLINE / 'OnlineStatus.java', ONLINE / 'NextendoText.java', APP / 'jvmtest/java/dev/peanuts/online/NextendoTextJvmTest.java']
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.online.NextendoTextJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
