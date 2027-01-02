"""Source and contract checks for the .pnk Settings/Build kits UI, About link, and update badges."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
UI = REPO / 'app/src/main/java/dev/peanuts/ui'

OWNED_JAVA = (
    'KitsUi.java',
    'LibrarySettings.java',
    'AboutData.java',
    'AboutPage.java',
    'GamePage.java',
    'GameSheet.java',
    'Library.java',
    'KitImportUi.java',
    'BottomPanel.java',
)


def read_ui(name):
    return (UI / name).read_text(encoding='utf-8')


class SettingsAndFeedUi(unittest.TestCase):
    def test_build_kits_and_mod_kits_rows(self):
        lib = read_ui('LibrarySettings.java')
        self.assertIn('if (dev.peanuts.build.ModKits.fetches()) card.addView(KitsUi.modRow(a));', lib)
        self.assertIn('        card.addView(KitsUi.row(a));', lib)

    def test_kits_ui_wires_the_pnk_feed(self):
        kits = read_ui('KitsUi.java')
        for token in (
            'PnkFeedClient.feedAllowed(a)',
            'PnkFeedClient.readCachedSnapshot(app)',
            'PnkFeedClient.syncFeed(app,',
            'PnkFeedClient.entryFor(app, key)',
            'Sheet.message(d,',
            'static void invalidateFeedCache()',
            'private static void safeDismiss(Activity a, android.app.AlertDialog d)',
            'static View modRow(Activity a)',
        ):
            self.assertIn(token, kits, f'KitsUi.java missing {token}')
        self.assertNotIn('d.setTitle(', kits)
        self.assertNotIn('d.setMessage(', kits)
        self.assertNotIn('PnkFeedClient.readCachedSnapshot(a)', kits)
        self.assertNotIn('PnkStore.listInstalled(a)', kits)
        self.assertIn('inFlightEntries', kits)

    def test_a_kit_goes_in_one_way(self):
        """A signed kit goes in without a question, one from a file only after the player's word, and both through KitWork.put and its code check"""
        work, file = read_ui('KitWork.java'), read_ui('KitFile.java')
        put = work[work.index('static PnkStore.InstalledKit put('):]
        self.assertLess(put.index('Kits.pnkCodeProblem('), put.index('PnkStore.install('))
        kit = work[work.index('static void kit(Context c'):work.index('/** Keeps a version that waits')]
        self.assertIn('probe.tier.level >= 2) throw', kit, 'the feed brings signed kits only')
        self.assertIn('put(app, staged, probe, false)', kit)
        unsigned = file[file.index('private void unsigned('):]
        self.assertIn('.trust()', unsigned[:unsigned.index('.show(')])
        convert = file[file.index('private void convert('):]
        self.assertLess(convert.index('Kits.pnkCodeProblem('), convert.index('put(p, true, held)'))
        self.assertEqual(file.count('KitWork.put(app, f, p, unsigned)'), 1, 'both the .pnk and the one made from a .zip go through put')
        self.assertEqual(file.count('PnkStore.install('), 0)

    def test_a_kit_file_rescans_the_library_from_another_activity(self):
        page, file = read_ui('KitsPage.java'), read_ui('KitFile.java')
        self.assertIn('KitFile.pick(this, companions, null, this::load)', page)
        put = file.split('private void put(', 1)[1].split('\n        }', 1)[0]
        self.assertLess(put.index('KitWork.put('), put.index('kitInstalled('))
        convert = file.split('private void convert(', 1)[1].split('\n        }', 1)[0]
        self.assertIn('put(p, true, held)', convert)

        installed = file.split('private void kitInstalled(', 1)[1].split('\n        }', 1)[0]
        self.assertLess(installed.index('a.runOnUiThread('), installed.index('KitsUi.kitChanged('))
        after_scan = installed.split('KitsUi.kitChanged(() -> ui(() -> {', 1)[1].split('}));', 1)[0]
        self.assertIn('done(name, id, version, unsigned);', after_scan)
        self.assertIn('if (then != null) then.run();', after_scan)

    def test_kit_rescan_survives_home_recreation(self):
        library = read_ui('Library.java')
        changed = library.split('static void kitsChanged(Runnable after) {', 1)[1].split('\n    }', 1)[0]
        self.assertLess(changed.index('kitScanPending = true;'), changed.index('if (l == null'))
        self.assertRegex(library, r'if \(!l.scanning && !l.rescanQueued && \(kitScanPending \|\| .*\) l.scan\(\);')
        scan = library.split('private void scan() {', 1)[1]
        self.assertLess(scan.index('if (superseded()) return;'), scan.index('lastTitles = t;'))
        self.assertIn('if (!rescanQueued) kitScanPending = false;', scan)

    def test_kit_changes_rescan_live_home(self):
        kits = read_ui('KitsUi.java')
        changed = kits.split('static void kitChanged() {', 1)[1].split('}', 1)[0]
        self.assertIn('kitChanged(null);', changed)
        with_callback = kits.split('static void kitChanged(Runnable after) {', 1)[1].split('\n    }', 1)[0]
        self.assertIn('invalidateFeedCache();', with_callback)
        self.assertIn('Library.kitsChanged(after);', with_callback)
        library = read_ui('Library.java')
        changed = library.split('static void kitsChanged(Runnable after) {', 1)[1].split('\n    }', 1)[0]
        self.assertIn('Library l = current;', changed)
        self.assertRegex(changed, r'if \(l == null \|\| l.a == null \|\| l.a.isFinishing\(\) \|\| l.a.isDestroyed\(\)\) \{'
                                  r'\s+if \(after != null\) after.run\(\);\s+return;\s+\}\s+rescan\(l.a, after\);')

    def test_the_signed_kit_never_replaces_a_file_by_itself(self):
        kits, shelf = read_ui('KitsUi.java'), read_ui('KitShelf.java')
        get = kits[kits.index('static void downloadPnkUpdate('):]
        self.assertLess(get.index('if (entry.fromFile) {'), get.index('KitWork.kit('))
        self.assertIn('if (file) return e != null && e.hasUpdate ? State.SIGNED', shelf)
        page = read_ui('KitsPage.java')
        update = page[page.index('private void updateAll() {'):]
        self.assertIn('i.state == KitShelf.State.UPDATE)', update[:update.index('KitRow.start(')], 'Update all leaves a file\'s kit to its own question')

    def test_a_source_s_kit_is_asked_about_as_a_file(self):
        """A kit of a repository the player added takes the picked file's way: the same checks, the same question, never the signed kits' way"""
        file, shelf, page = read_ui('KitFile.java'), read_ui('KitShelf.java'), read_ui('KitsPage.java')
        fetch = file[file.index('        void download('):file.index('        private boolean another(')]
        self.assertIn('kit(f);', fetch)
        self.assertNotIn('put(', fetch)
        self.assertIn('return now == State.NONE ? !own : now == State.FILE', shelf, 'never offered over a signed kit or the app\'s own tables')
        self.assertIn('KitSourcesUi.open(this, this::load)', page)
        self.assertIn('KitSources.refresh(c)', page)
        self.assertNotIn('KitSources', read_ui('KitWork.java'), 'nothing brings a source\'s kit by itself')
        self.assertIn('KitSources.now(titleId)', read_ui('GameSheet.java'))

    def test_two_pages_of_the_same_parts(self):
        page = read_ui('KitsPage.java')
        for word in ('"Check now"', '"Download"', '"Import a file"', '"Update all"', '"My games"', '"From a file "', '"Waiting "'):
            self.assertIn(word, page)
        versions = read_ui('KitVersions.java')
        self.assertNotIn('"Remove', versions, 'the versions hold the changelog alone; the bin on the page removes')
        self.assertNotIn('.toggle(', versions)

    def test_a_game_only_home_knows_is_the_players(self):
        """Without file access the scan sees no games, and a build in the app's own folder is only in upstream's list: its kit and companion count as the player's"""
        shelf = read_ui('KitShelf.java')
        self.assertEqual(shelf.count('for (LibraryScanner.Title t : library(c))'), 2)   # Build kits and Companions
        self.assertIn('GamePictures.games(Library.titlesNow(), known)', shelf)
        self.assertIn('throw new IOException("cannot activate " + packageName', (REPO / 'app/src/main/java/dev/peanuts/companion/Installer.java').read_text(encoding='utf-8'))   # KitWork.words knows it by its start
        for f in ('KitRows.java', 'KitVersions.java', 'KitFile.java', 'KitAsk.java', 'KitWork.java'):
            self.assertIn('KitShelf.titleOf(', read_ui(f), f)
            self.assertNotIn('GameSheet.titleOf(', read_ui(f), f)

    def test_a_hardly_tried_kit_asks_wherever_it_is_taken(self):
        self.assertIn('KitAsk.get(a, i, i.says, i.next, () -> start(a, i, null))', read_ui('KitRow.java'))
        self.assertIn('KitAsk.get(a, i, entry.installed ? null : v.says(null, KitPhone.of(a, entry.titleId)), v.version', read_ui('KitsUi.java'))
        self.assertIn('i.have == null ? () -> KitAsk.get(', read_ui('KitVersions.java'))
        self.assertIn('(i.says == null || !i.says.asks())) kit(', read_ui('KitWork.java'))   # a download for all games does not put it in place

    def test_every_file_question_has_a_way_on(self):
        """A file that cannot be used is no dead end: another file, the app's update, peanuts-kits, or the wait for the running game"""
        f = read_ui('KitFile.java')
        for word in ('"Pick another file"', '"Try again"', '"Open peanuts-kits"', '"Add to the mod"', '"Install when it closes"', '"Update the app"'):
            self.assertIn(word, f)
        install = f[f.index('        private void install(File f'):]
        self.assertLess(install.index('Installer.gameRunning(app)'), install.index('CompanionPort.install('), 'a running game is waited for before anything is installed')
        self.assertIn('ask("folder", "This is a mod kit"', f)   # asked before it is added
        self.assertLess(f.index('ask("folder", "This is a mod kit"'), f.index('Kits.importFile(app, in)'))
        self.assertIn('w.stop = true', read_ui('KitAsk.java'))   # the switch to the signed kit can be stopped while it downloads


class AboutEntries(unittest.TestCase):
    def test_about_data_lists_peanuts_kits(self):
        data = read_ui('AboutData.java')
        self.assertIn('"https://github.com/davdxpx/peanuts-kits"', data)
        self.assertIn('"GPL-3.0-only"', data)
        self.assertIn('{"Build Kits", "peanuts-kits signed kit feed", "GPL-3.0-only", "https://github.com/davdxpx/peanuts-kits"}', data)

    def test_about_page_explains_signed_verification(self):
        page = read_ui('AboutPage.java')
        self.assertIn('Signed build kits', page)
        self.assertIn('root keys', page)
        self.assertIn('delegation', page)
        self.assertIn('revocation', page)


class UpdateBadges(unittest.TestCase):
    def test_impact_classification_states(self):
        kits = read_ui('KitsUi.java')
        for state in (
            'PLAY_ONLY',
            'META_ONLY',
            'REBUILD_CONTENT',
            'REBUILD_SHADERS',
            'REBUILD_CODE',
            'NEEDS_NEWER_APP',
        ):
            self.assertIn(state, kits, f'KitsUi.java missing impact {state}')
        self.assertIn('Update ready, no rebuild', kits)
        self.assertIn('Update available, rebuild', kits)
        self.assertIn('Requires app version', kits)

    def test_game_page_game_sheet_and_library_never_block_ui_thread(self):
        page = read_ui('GamePage.java')
        self.assertIn('KitsUi.cachedEntry(f.titleId)', page)
        self.assertIn('KitsUi.refreshFeedEntryAsync(a, f.titleId,', page)
        self.assertIn('KitsUi.downloadPnkUpdate(a, entry, f.again)', page)
        self.assertNotIn('PnkFeedClient.entryFor(', page)

        sheet = read_ui('GameSheet.java')
        self.assertIn('KitsUi.cachedEntry(titleId)', sheet)
        self.assertIn('KitsUi.refreshFeedEntryAsync(a, titleId,', sheet)
        self.assertNotIn('PnkFeedClient.entryFor(', sheet)

        lib = read_ui('Library.java')
        kits_fn = lib[lib.index('private void kits() {'):]
        bg = kits_fn[kits_fn.index('new Thread(() -> {'):kits_fn.index('}, "kits-fixes-home").start();')]
        self.assertIn('PnkFeedClient.readCachedSnapshot(a)', bg)
        self.assertIn('KitsUi.cacheSnapshot(snap)', bg)
        self.assertNotIn('PnkFeedClient.entryFor(', bg)
        self.assertIn('KitsUi.downloadPnkUpdate(a, fe, this::kits)', lib)
        self.assertIn('KitsUi.pnkImpactBadge(', lib)
        self.assertIn('KitsUi.pnkCanDownload(', lib)

    def test_feed_aware_no_support_discovery_and_get_kit(self):
        kits = read_ui('KitsUi.java')
        self.assertIn('static boolean pnkHasLibraryNotice(PnkFeedClient.FeedEntry e)', kits)
        self.assertIn('PnkFeedClient.UpdateImpact.FRESH_INSTALL && pnkCanDownload(e)', kits)
        lib = read_ui('Library.java')
        kits_changed = lib[lib.index('static void kitsChanged() {'):]
        kits_changed = kits_changed[:kits_changed.index('\n    }\n')]
        self.assertIn('if (l.everScannedHere) l.kits();', kits_changed)
        kits_fn = lib[lib.index('private void kits() {'):lib.index('static View[] kitButtons(')]
        self.assertIn('dev.peanuts.build.KitsAhead.schedule(a);', kits_fn)
        self.assertIn('dev.peanuts.build.KitsAhead.syncFeedOnce(a,', kits_fn)
        self.assertIn('KitsUi.pnkHasLibraryNotice(fe)', kits_fn)
        self.assertIn('pnkGen++;', kits_fn)
        same_fn = lib[lib.index('private static boolean samePnkUpdates('):]
        same_fn = same_fn[:same_fn.index('\n    }\n')]
        self.assertIn('java.util.Objects.equals(cur.downloadUrl, other.downloadUrl)', same_fn)
        self.assertIn('java.util.Objects.equals(cur.minAppVersion, other.minAppVersion)', same_fn)
        self.assertIn('if (!k.building && st == NO_PROFILE && !feedFresh)', lib)
        self.assertIn('if (!feedNewerApp)', lib)
        self.assertIn('private void askPnkInstall(Row r, dev.peanuts.build.PnkFeedClient.FeedEntry fe)', lib)
        self.assertIn('.setTitle("Kit available for " + r.name())', lib)
        self.assertIn('.setPositiveButton("Get kit", (x, w) -> KitsUi.downloadPnkUpdate(a, fe, this::kits))', lib)
        self.assertIn('if (feedFresh) return "Get kit";', lib)
        self.assertIn('k.primary = tap;', lib)
        self.assertIn('k.primaryLabel = "Get kit";', lib)

        sheet = read_ui('GameSheet.java')
        self.assertIn('if (KitsUi.pnkCanDownload(fe)) return "Kit available";', sheet)
        self.assertIn('p.label = "Get kit";', sheet)
        self.assertIn('p.run = () -> KitsUi.downloadPnkUpdate(a, fe, this::afterPnkImported);', sheet)

        page = read_ui('GamePage.java')
        self.assertIn('KitsUi.pnkHasLibraryNotice(entry)', page)
        self.assertIn('if ((f.sheet != null && f.sheet.unknown()) || !KitsUi.pnkCanDownload(entry))', page)
        self.assertIn('? "Get kit"', page)
        self.assertIn('entry.impact == dev.peanuts.build.PnkFeedClient.UpdateImpact.FRESH_INSTALL', page)

    def test_sync_icon_button_first_start_prompt_and_ui_polishes(self):
        import subprocess, sys
        chk = subprocess.run([sys.executable, str(REPO / 'scripts/icons.py'), '--check'], capture_output=True, text=True)
        self.assertEqual(chk.returncode, 0, f'scripts/icons.py --check failed: {chk.stdout}{chk.stderr}')
        icon = REPO / 'app/src/main/res/drawable/pi_sync.xml'
        self.assertTrue(icon.is_file(), 'pi_sync.xml missing')
        icon_raw = icon.read_bytes()
        self.assertNotIn(b'\r', icon_raw, 'pi_sync.xml contains CR bytes')
        icon_text = icon_raw.decode('utf-8')
        self.assertIn('written by scripts/icons.py', icon_text)
        self.assertIn('?attr/pnIconInk', icon_text)
        self.assertIn('?attr/pnIconKernel', icon_text)

        kits = read_ui('KitsUi.java')
        for token in (
            'static boolean asking()',
            'static void offerFeedOnFirstStart(Activity a)',
            'promptShownThisProcess || promptActive || LayoutChoice.asking() || SmallerApp.asking()',
            'PnkFeedClient.feedPromptNeeded(a)',
            'PnkFeedClient.markFeedPromptSeen(a)',
            '.setOnCancelListener(',
            '.setOnDismissListener(',
            'static void updateSyncButtons()',
            'isActivityGone(b.getContext())',
            'stopSyncSpinner(b, icon)',
            'syncSpinners.remove(b)',
            'static View syncButton(Activity a)',
            'Icons.get(a, "sync", Icons.Ink.NORMAL)',
            'ObjectAnimator.ofFloat(icon, "rotation", 0f, 360f)',
            'PnkFeedClient.syncFeedManual(app, null)',
            'WeakReference<Activity>',
            '} finally {',
            'UI.post(',
            'Build kit catalog synced',
            'Enable auto sync',
            'Build kit sync failed',
        ):
            self.assertIn(token, kits, f'KitsUi.java missing {token}')
        self.assertLess(kits.index('cacheSnapshot(snap);'), kits.index('Activity act = aRef.get();'))
        self.assertIn('syncPnkFeed(a, null);', kits)
        self.assertNotIn('PnkFeedClient.syncFeedManual(a,', kits)

        smaller = read_ui('SmallerApp.java')
        self.assertIn('KitsUi.asking()', smaller)

        lib = read_ui('Library.java')
        self.assertIn('bar.addView(KitsUi.syncButton(a));', lib)
        self.assertIn('box.post(() -> KitsUi.offerFeedOnFirstStart(a));', lib)
        self.assertIn('KitsUi.updateSyncButtons();', lib)

        panel = read_ui('BottomPanel.java')
        self.assertIn('!"Kit available".equals(k.state)', panel)

        sheet = read_ui('GameSheet.java')
        self.assertIn('private static boolean feedEntryChanged(', sheet)
        self.assertIn('if (box != null && box.isAttachedToWindow() && current == this) afterPnkImported();', sheet)
        self.assertNotIn('if (unknown() && feedEntryChanged(before, entry))', sheet)

    def test_sheet_only_and_hygiene(self):
        clean_whole = ('KitsUi.java', 'AboutData.java', 'AboutPage.java', 'GamePage.java', 'GameSheet.java', 'KitImportUi.java')
        for name in OWNED_JAVA:
            raw = (UI / name).read_bytes()
            self.assertNotIn(b'\r', raw, f'{name} contains CR bytes')
            text = raw.decode('utf-8')
            self.assertNotIn('AlertDialog.Builder(', text, f'{name} uses AlertDialog.Builder')
            self.assertNotIn('PadFocus.Builder(', text, f'{name} uses PadFocus.Builder')
            if name in clean_whole:
                for ch, label in (('\u2014', 'em dash'), ('\u2013', 'en dash'), ('\u2022', 'bullet')):
                    self.assertNotIn(ch, text, f'{name} contains {label}')
            for s in re.findall(r'"((?:[^"\\]|\\.)*)"', text):
                for ch, label in (('\u2014', 'em dash'), ('\u2013', 'en dash'), ('\u2022', 'bullet')):
                    self.assertNotIn(ch, s, f'{name} string literal contains {label}: {s}')


if __name__ == '__main__':
    unittest.main()
