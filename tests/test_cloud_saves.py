"""JVM tests for the neutral Cloud saves system (3-way sync, ledger, WebDAV fake server, synced folder, UI rules)."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CLOUD = ROOT / 'app/src/main/java/dev/peanuts/cloud'
TEST_DIR = ROOT / 'app/src/jvmtest/java/dev/peanuts/cloud'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class CloudSavesJvm(unittest.TestCase):
    def test_download_larger_than_heap_and_streaming_limits(self):
        sources = [CLOUD / f for f in ('CloudDownload.java', 'CloudSaveEntry.java', 'CloudJson.java',
                                       'WebDavCloudClient.java', 'FolderCloudClient.java')]
        sources += [CLOUD.parent / 'online' / f for f in ('NextendoApi.java', 'NextendoJson.java')]
        sources += [TEST_DIR / 'CloudDownloadJvmTest.java', TEST_DIR.parent / 'online/SaveDownloadHttp.java']
        with tempfile.TemporaryDirectory() as d:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *sources], check=True)
            subprocess.run(['java', '-Xmx16m', '-cp', d, 'dev.peanuts.cloud.CloudDownloadJvmTest', d], check=True)

    def test_cloud_save_system(self):
        srcs = [
            CLOUD / 'CloudDownload.java',
            CLOUD / 'CloudJson.java',
            CLOUD / 'CloudSaveEntry.java',
            CLOUD / 'CloudSaveState.java',
            CLOUD / 'CloudSaveLedger.java',
            CLOUD / 'FolderCloudClient.java',
            CLOUD / 'WebDavCloudClient.java',
            CLOUD / 'CloudSaveText.java',
            TEST_DIR / 'CloudSaveSystemJvmTest.java',
        ]
        with tempfile.TemporaryDirectory() as d:
            cmd = ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in srcs]
            c = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.cloud.CloudSaveSystemJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
            self.assertEqual(r.stdout.strip(), 'ok')


class Wiring(unittest.TestCase):
    def test_download_cancel_stops_before_local_restore(self):
        sheet = (CLOUD / 'GameCloudSaveSheet.java').read_text(encoding='utf-8')
        download = sheet[sheet.index('    private static void doDownload('):sheet.index('    private static void doDelete(')]
        self.assertIn('setNegativeButton(CloudSaveText.CANCEL', download)
        self.assertIn('setOnClickListener(v -> wait.cancel())', download)
        self.assertIn('setOnCancelListener(d -> worker.interrupt())', download)
        guard = download.index('if (!beginRestore(a, wait)) return;')
        self.assertLess(download.index('backend.download('), guard)
        self.assertLess(guard, download.index('SaveCloudBridge.importZip('))
        self.assertLess(guard, download.index('CloudSaveLedger.recordSync('))
        transition = download[download.index('    private static boolean beginRestore('):]
        self.assertLess(transition.index('!wait.isShowing()'), transition.index('wait.setCancelable(false)'))

    def test_failed_listing_offers_consent_before_loading_save_rows(self):
        hub = (CLOUD / 'CloudSavesHubPage.java').read_text(encoding='utf-8')
        load = hub[hub.index('    private static void loadSaves('):]
        guard = load.index('if (remotes == null)')
        missing = load.index('"MISSING_PERMISSION".equals(lr.errorCode)', guard)
        card = load.index('permissionCard(a, backend, uid, redraw)', missing)
        self.assertLess(card, load.index('CloudSaveText.LIST_FAILED', guard))
        self.assertLess(card, load.index('CloudSaveLedger.load('))

    def test_restore_sheet_pins_the_copy_used_by_retention(self):
        ui = (CLOUD.parent / 'app/SaveUi.java').read_text(encoding='utf-8')
        bridge = (CLOUD.parent / 'app/SaveCloudBridge.java').read_text(encoding='utf-8')
        self.assertIn('kept ? "Unpin" : "Pin"', ui)
        self.assertIn('SaveBack.keep(a, g.titleId, copy.name, !kept)', ui)
        self.assertIn('SaveBack.kept(c, game.titleId)', bridge)


    def test_bulk_upload_exits_before_ledger_or_put_on_unknown_listing(self):
        hub = (CLOUD / 'CloudSavesHubPage.java').read_text(encoding='utf-8')
        bulk = hub[hub.index('    private static void uploadAllNewer('):]
        listing = bulk.index('CloudSaveState.listed(lr.ok, lr.value)')
        guard = bulk.index('if (remotes == null)', listing)
        stop = bulk.index('return;', guard)
        for action in ('CloudSaveLedger.load(', 'SaveCloudBridge.exportZip(', 'CloudUpload.publish('):
            self.assertLess(stop, bulk.index(action))

    def test_secondary_saves_use_the_game_lock(self):
        bridge = (CLOUD.parent / 'app/SaveCloudBridge.java').read_text(encoding='utf-8')
        self.assertIn('SaveStore.inUse(base)', bridge)
        self.assertLess(bridge.index('if (running || busy)'), bridge.index('SaveStore.parts(save)'))
        for call in ('SaveCloudArchive.stage', 'SaveStore.restore'):
            self.assertRegex(bridge, r'UserSaves\.locked\(base, save,\s*\(\) -> ' + call.replace('.', r'\.') + r'\(')

    def test_rustendo_rejects_unknown_listing(self):
        provider = (CLOUD.parent / 'online/RustendoProvider.java').read_text(encoding='utf-8')
        self.assertIn('if (saves == null) return new CloudResult<>(false,', provider)

    def test_provider_scoped_view_does_not_change_global_default(self):
        acc = (ROOT / 'app/src/main/java/dev/peanuts/online/AccountPage.java').read_text(encoding='utf-8')
        self.assertIn('CloudSavesHubPage.openProvider(a, provider.id(), uid, u.name)', acc)
        hub = (CLOUD / 'CloudSavesHubPage.java').read_text(encoding='utf-8')
        self.assertIn('public static void openProvider(', hub)
        self.assertIn('GameCloudSaveSheet.openForBackend(', hub)
        open_fn = hub[hub.index('    public static void open('):hub.index('    private static void draw(')]
        self.assertNotIn('CloudSaveStore.activeBackendId', open_fn, 'opening hub or provider view must not overwrite global default backend')
        sheet = (CLOUD / 'GameCloudSaveSheet.java').read_text(encoding='utf-8')
        self.assertIn('public static void openForBackend(', sheet)

    def test_all_uploads_protect_the_previous_version(self):
        for name in ('GameCloudSaveSheet', 'CloudSavesHubPage', 'CloudSaveAutoSync'):
            src = (CLOUD / (name + '.java')).read_text(encoding='utf-8')
            self.assertIn('CloudUpload.publish(', src)
            self.assertNotIn('backend.upload(', src)
        publish = (CLOUD / 'CloudUpload.java').read_text(encoding='utf-8')
        for check in ('if (!read.ok) return read;', 'SaveCloudBridge.keepPrevious(', 'CloudSaveState.sameRemote('):
            self.assertLess(publish.index(check), publish.index('backend.upload('))
        sheet = (CLOUD / 'GameCloudSaveSheet.java').read_text(encoding='utf-8')
        self.assertIn('boolean ask = conflict || status == CloudSaveState.Status.CLOUD_NEWER', sheet)
        self.assertIn('PUi.confirmDanger(a, CloudSaveText.REPLACE_TITLE', sheet)
        self.assertIn('preferCloud ? PUi.Kind.PRIMARY : PUi.Kind.TONAL', sheet)


if __name__ == '__main__':
    unittest.main()
