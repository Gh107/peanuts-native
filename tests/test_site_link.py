"""The peanuts-native.dev device link and reports (BuildConfig.NX_SITE_LINK, off unless -PnxSiteLink=true).

The pure half runs on the JVM (app/src/jvmtest/java/dev/peanuts/app/SiteJvmTest.java: the signed text and its header against a real EC P-256
signature, the request target, the site's answers mapped to what the sender does, the device profile hash and RAM class, the report JSON, the log's
privacy pass, the outbox's atomic write, claim and cap of three, My reports' badges, change detection and retest eligibility); skipped without a JDK. The source checks hold the switch off by default, keep the sender
unexported and the link's files out of backups, and make every entry point ask SiteSend.can first."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src/main/java/dev/peanuts/app'
SRC = [APP / 'SiteRules.java', APP / 'SiteOutbox.java', APP / 'Json.java']
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/SiteJvmTest.java'


def read(p):
    return Path(p).read_text(encoding='utf-8')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class SiteJvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all,-serial', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in SRC] + [str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.SiteJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class Wiring(unittest.TestCase):
    def test_off_by_default(self):
        g = read(REPO / 'app/build.gradle')
        self.assertIn("def nxSiteLink = providers.gradleProperty('nxSiteLink').getOrElse('false').toBoolean()", g)
        self.assertIn("buildConfigField 'boolean', 'NX_SITE_LINK', \"$nxSiteLink\"", g)
        self.assertIn('static boolean on() { return BuildConfig.NX_SITE_LINK; }', read(APP / 'SiteLink.java'))
        self.assertIn('if (!on() || !user(uid) ||', read(APP / 'SiteLink.java'), 'linked() is false when the build has no site link')
        self.assertIn('ks.containsAlias(alias(uid))', read(APP / 'SiteLink.java'), 'a token without its key is no link')
        self.assertIn('if (!SiteLink.on()) return;', read(APP / 'SiteUpload.java'))
        self.assertIn('if (SiteLink.on()) {', read(APP / 'MainActivity.java'))

    def test_pure(self):
        for s in SRC[:2]:
            src = read(s)
            self.assertNotIn('import android', src, s.name)
            self.assertNotIn('org.json', src, s.name)

    def test_private(self):
        m = read(REPO / 'app/src/main/AndroidManifest.xml')
        self.assertIn('<service android:name="dev.peanuts.app.SiteUpload" android:permission="android.permission.BIND_JOB_SERVICE" android:exported="false" />', m)
        rules = read(REPO / 'app/src/main/res/xml/data_extraction_rules.xml')
        self.assertIn('<include ', rules, 'only what is named goes into a cloud backup or a device transfer')
        self.assertNotRegex(rules, r'path="(site|\.|peanuts_site[a-z_]*\.xml)"')
        link = read(APP / 'SiteLink.java')
        self.assertIn('.setAttestationChallenge(', link)
        self.assertNotIn('setIsStrongBoxBacked', link)
        self.assertNotIn('Log.', read(APP / 'SiteApi.java'), 'the API logs nothing (a token or signature could reach a line)')

    def test_entry_points_ask(self):
        tab = read(REPO / 'app/src/main/java/dev/peanuts/ingame/PeanutsTab.java')
        self.assertIn('dev.peanuts.app.SiteSend.offered(uid)', tab)
        self.assertIn('dev.peanuts.app.SiteSend.open(a, d);', tab)
        self.assertIn('SiteSend.offered(siteUid)', read(APP / 'ExitWatch.java'))
        self.assertIn('SiteSend.open(a, sd);', read(APP / 'ExitWatch.java'))
        self.assertIn('dev.peanuts.app.SiteSend.can(this, dev.peanuts.app.SiteSend.uidFor(this, titleId))', read(REPO / 'app/src/main/java/dev/peanuts/build/BuildService.java'))
        main = read(APP / 'MainActivity.java')
        self.assertIn('if (!SiteSend.offered(uid)) return;', main)
        self.assertIn('SiteSend.open(this, d)', main)
        self.assertIn('never from the intent', main, 'the build summary comes from the app\'s own history')
        self.assertIn('!SiteSend.takeBuildNonce(this, tid, nonce)', main, 'only the app\'s own notification opens the sheet, once')
        self.assertIn('SiteUpload.kickIfWaiting(this);', main, 'a waiting report goes when the launcher starts')

    def test_not_linked_links_first(self):
        send, link, main = read(APP / 'SiteSend.java'), read(APP / 'SiteLink.java'), read(APP / 'MainActivity.java')
        self.assertIn('if (can(a, d.uid)) sheet(a, d);', send, 'a linked user gets the sheet as before')
        self.assertIn('else SiteLink.link(a, d.uid, LINK_FIRST, () -> { if (!a.isFinishing() && !a.isDestroyed()) sheet(a, d); });', send,
                      'an unlinked one links, then the sheet opens for the same draft')
        self.assertIn('"Link this user to peanuts-native.dev to send reports. It takes one sign-in."', send)
        self.assertIn('static void link(Activity a, String uid, String intro, Runnable done)', link)
        self.assertIn('UI.post(() -> { if (!Ui.gone(a)) d.dismiss(); done.run();', link, 'done runs only when the token came')
        body = link[link.index('static void link(Activity a, String uid, String intro, Runnable done)'):]
        self.assertEqual(body.count('forget(a, uid)'), body.count('ATTEMPTS.run(uid, mine, () -> forget(a, uid))'), 'an older attempt never removes the key of a newer one')
        self.assertLess(body.index('ATTEMPTS.start(uid)'), body.index('"/api/v1/device/start"'), 'the order of the taps, not of the answers')
        self.assertIn('if (!ATTEMPTS.run(uid, mine, () -> proof.putAll(attest(', body, 'nor replaces its key')
        self.assertIn('if (!ATTEMPTS.run(uid, mine, () -> write(a, uid, rec))) return;', body, 'nor writes over its token')
        self.assertNotIn('Link this user to peanuts-native.dev first', main, 'no dead end in Send log')
        for f in ('SiteReports.java', 'ExitWatch.java', 'MainActivity.java'):
            self.assertNotIn('SiteSend.sheet(', read(APP / f), f + ' opens Send report through SiteSend.open')
        self.assertNotIn('SiteSend.sheet(', read(REPO / 'app/src/main/java/dev/peanuts/ingame/PeanutsTab.java'))
        self.assertIn('fill(c, d);', send, 'game_version and fps are filled before the report is queued')
        self.assertIn('fill(a, d);', send, 'and before What is sent shows them')

    def test_log_limits(self):
        send, up = read(APP / 'SiteSend.java'), read(APP / 'SiteUpload.java')
        self.assertIn('for (long cap = SiteRules.LOG_UNPACKED_MAX, n = 0; n++ < 4; )', send, 'the text cap, then smaller until the gzip fits')
        self.assertIn('preview(a, d, attach.isChecked())', send, 'What is sent follows Attach the log')
        self.assertIn('if (r.code == 413 && report.optInt("rating") < 3)', up, 'a log too large keeps a report that needs it')
        self.assertIn('if (r.code == 413) {   // Perfect needs no log', up)
        self.assertIn('if (!can(a, d.uid) || d.titleId == null) return;', read(APP / 'SiteSend.java'))

    def test_my_reports(self):
        rep, up = read(APP / 'SiteReports.java'), read(APP / 'SiteUpload.java')
        self.assertIn('<service android:name="dev.peanuts.app.SiteReports" android:permission="android.permission.BIND_JOB_SERVICE" android:exported="false" />',
                      read(REPO / 'app/src/main/AndroidManifest.xml'))
        self.assertIn('static final int JOB = 0x73697402;', rep, 'its own job id (SiteUpload has 0x73697401)')
        self.assertIn('return prefs(c).getBoolean("daily", false);', rep, 'Report updates is off until the player turns it on')
        self.assertIn('if (!SiteLink.on() || !daily(c)) { js.cancel(JOB); return; }', rep)
        self.assertIn('setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setPeriodic(24 * 3600_000L)', rep)
        self.assertEqual(rep.count('POST_NOTIFICATIONS}'), 1, 'the permission is asked in one place only')
        self.assertIn('if (on && android.os.Build.VERSION.SDK_INT >= 33', rep, 'asked only when the player turns it on')
        self.assertIn('BuildConfig.VERSION_NAME, skip)', rep, 'retests match the exact version string')
        self.assertIn('new SiteOutbox(SiteUpload.retests(a), SiteUpload.RETESTS_MAX).put(', rep, 'answers wait in a box of their own: they never push a report out')
        self.assertIn('if (!SiteLink.on()) { schedule(this); return false; }', rep, 'a build without the site link drops the job')
        self.assertNotIn('seen_', rep, 'what was seen lives in the site folder (no backup), not in the preferences')
        self.assertNotIn('answered_', rep)
        self.assertIn('(a == SiteRules.Act.DONE || r.code == 409)', up, 'answered only once the site took it')
        self.assertIn('retest.remove("device_id");', up, 'a stale device id: once more without it')
        self.assertIn('"/api/v1/me/retests/" + job.getLong("report_id")', up, 'the report id is a number in the path')
        self.assertIn('if (!SiteLink.on() || opened) return;', rep)


if __name__ == '__main__':
    unittest.main()
