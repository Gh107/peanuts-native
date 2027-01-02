package dev.peanuts.ui;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.Enumeration;
import java.util.List;
import java.util.Locale;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;

import dev.peanuts.PeanutsPrefs;
import dev.peanuts.build.Kits;
import dev.peanuts.build.OldKit;
import dev.peanuts.build.PnkFeedClient;
import dev.peanuts.build.PnkImporter;
import dev.peanuts.build.PnkStore;
import dev.peanuts.companion.CompanionFile;
import dev.peanuts.companion.CompanionImport;

/**
 * Import a file: a .pnk kit, an older .zip kit or a companion's .dsmod.zip from this device. What the file is, is read from what it holds, never from its name,
 * so a companion picked on the Build kits page is still installed. Each way ends in a dialog that says what is true now: in place, already here, or why the file
 * cannot be used. A kit nobody signed asks each time, and a signed one of the same game is offered first.
 */
final class KitFile {
    static final int REQ = 97;
    private static final long MAX_BYTES = 512L << 20;   // the largest companion is a few MB, a kit is refused above 64 MB by its own reader
    private static final String PREFS = "kit_file", TITLE = "title_id";
    private static Runnable after;

    private KitFile() {}

    /** Opens Android's file picker. titleId: only a kit or companion of that game (null: any); then: runs once something changed */
    static void pick(Activity a, boolean companions, String titleId, Runnable then) {
        after = then;
        a.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(TITLE, titleId).apply();   // Android may end the app while its picker shows
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, companions ? new String[] {"application/zip", "application/x-zip-compressed", "application/x-zip", "application/octet-stream"}
                        : new String[] {"application/octet-stream", "application/zip", "*/*"});
        try { a.startActivityForResult(i, REQ); }
        catch (android.content.ActivityNotFoundException e) { Toasts.makeText(a, "This device has no file picker.", Toast.LENGTH_LONG).show(); }
    }

    /** An activity's onActivityResult: true when the request was this picker's */
    static boolean result(Activity a, int request, int result, Intent data) {
        if (request != REQ) return false;
        Runnable then = after;
        after = null;
        String id = a.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(TITLE, null);
        if (result == Activity.RESULT_OK && data != null && data.getData() != null) new Import(a, id, then, null).read(data.getData());
        return true;
    }

    /** A picked file whose picker was another's (Use a kit file). ended: once, whichever way it ends, also when nothing was taken: a mod's install waits for it (ModKitGet) */
    static void take(Activity a, Uri u, Runnable then, Runnable ended) { new Import(a, null, then, ended).read(u); }

    /** The kit of a source the player added (KitSources): downloaded, then checked and asked about as a picked file is */
    static void fetch(Activity a, dev.peanuts.build.KitSources.Kit k, Runnable then) { new Import(a, k.titleId, then, null).download(k); }

    /** What a file holds */
    enum What { PNK, OLD_KIT, MOD_KIT, COMPANION, DAMAGED, OTHER }

    static What what(File f) {
        try {
            if (PnkStore.isRawProfileMagic(f)) return What.OTHER;
            if (!zip(f)) return What.OTHER;
        } catch (IOException e) { return What.DAMAGED; }
        try (ZipFile z = new ZipFile(f)) {
            boolean pnk = false, tsv = false, companion = false;
            for (Enumeration<? extends ZipEntry> en = z.entries(); en.hasMoreElements(); ) {
                String n = en.nextElement().getName();
                if (n.equals("kit.toml")) pnk = true;
                else if (n.equals("kit.tsv")) tsv = true;
                else if (n.equals("dualscreen/manifest.json")) companion = true;
            }
            return pnk ? What.PNK : companion ? What.COMPANION : !tsv ? What.OTHER : OldKit.titleId(f) != null ? What.OLD_KIT : What.MOD_KIT;
        } catch (IOException | RuntimeException e) { return What.DAMAGED; }   // RuntimeException: an entry name that is not UTF-8
    }

    private static boolean zip(File f) throws IOException {
        try (InputStream in = new java.io.FileInputStream(f)) { return in.read() == 'P' && in.read() == 'K'; }
    }

    /** One file on its way in */
    private static final class Import {
        private final Activity a;
        private final Context app;
        private final String wanted;
        private final Runnable then;
        private String fileName = "";
        private dev.peanuts.build.KitSources.Kit listing;
        private File file;
        private Steps steps;
        private volatile boolean stopped;
        private boolean placing;   // the kit is on its way in: a Cancel tapped just before counts no more (main thread)
        private Runnable ended;

        Import(Activity a, String wanted, Runnable then, Runnable ended) { this.a = a; app = a.getApplicationContext(); this.wanted = wanted; this.then = then; this.ended = ended; }

        // ---- The parts every way shares ----

        /** A question about the file: whichever way it closes without a yes, the file is dropped */
        private KitAsk ask(String icon, String title, String sub) { return new KitAsk(a, icon, title, sub).gone(this::drop); }
        private void ui(Runnable r) { a.runOnUiThread(() -> { if (stopped || a.isFinishing() || a.isDestroyed()) drop(); else r.run(); }); }
        /** Every way ends here: the file goes, and whoever waits for the end hears of it */
        private synchronized void drop() {
            File f = file;
            Runnable e = ended;
            file = null;
            ended = null;
            if (f != null) new Thread(() -> PnkStore.deleteQuietly(f), "kit-file-drop").start();
            if (e != null) a.runOnUiThread(e);
        }
        private void step(int n) { ui(() -> { if (steps != null && !steps.closed()) steps.to(n); }); }
        private void work(Work w) {
            new Thread(() -> {
                try { w.run(); }
                catch (PnkImporter.PnkException e) { ui(() -> cannot(e)); }
                catch (IOException | RuntimeException | LinkageError e) {
                    android.util.Log.w("peanuts", "kit file " + fileName + ": " + e);
                    if (!stopped) ui(() -> { closeSteps(); drop(); Feel.refused(a); ask("warning", "The file was not used", fileName).say(KitWork.words(e)).note(NOTHING).show("OK", null, null, null, null, null); });
                }
            }, "kit-file").start();
        }
        private interface Work { void run() throws IOException, PnkImporter.PnkException; }
        private void closeSteps() { if (steps != null) steps.close(); steps = null; }
        private void open(String icon, String title, String sub, String note, boolean cancel, String... s) { closeSteps(); steps = new Steps(a, icon, title, sub, note, cancel ? () -> { if (placing) return; stopped = true; drop(); } : null, s); }

        private static final String NOTHING = "Nothing on this device was changed.";

        private void no(String title, String sub, String say) {
            closeSteps();
            drop();
            Feel.refused(a);
            ask("warning", title, sub).say(say).note(NOTHING).show("OK", null, null, null, null, null);
        }

        /** The file itself is no good: another one can be picked at once */
        private void pickAnother(String title, String say) {
            closeSteps();
            drop();
            Feel.refused(a);
            ask("warning", title, fileName).say(say).note(NOTHING).show("Pick another file", () -> pick(a, false, wanted, then), null, null, "OK", null);
        }

        private void cannot(PnkImporter.PnkException e) {
            android.util.Log.w("peanuts", "kit file " + fileName + " [" + e.code + "]: " + e.getMessage());
            if (stopped) return;
            if ("code".equals(e.code)) no("This kit cannot be used", fileName, "It holds code. A kit may only bring tables and settings.");
            else no("This file cannot be used", fileName, KitImportUi.userErrorMessage(e.code, e.getMessage(), e));
        }

        /** Refresh Home even if the activity that picked the file has closed */
        private void kitInstalled(String name, String id, String version, boolean unsigned) {
            a.runOnUiThread(() -> {
                // done() looks up the game in the library. A new profile may have made it visible.
                KitsUi.kitChanged(() -> ui(() -> {
                    closeSteps();
                    drop();
                    Feel.accepted(a);
                    done(name, id, version, unsigned);
                    if (then != null) then.run();
                }));
            });
        }

        // ---- Reading ----

        void read(Uri u) {
            String shown = CompanionImport.displayName(a, u);
            fileName = shown == null ? "The picked file" : shown;
            open("folder", "Checking the file", fileName, null, true, "Reading the file", "Checking every part of it", "Looking for a signed one of this game");
            work(() -> {
                File f = new File(PnkStore.stagingDir(app), "import-" + System.nanoTime() + ".tmp");
                file = f;
                try (InputStream in = app.getContentResolver().openInputStream(u)) {
                    if (in == null) throw new IOException("The file could not be opened.");
                    PnkStore.stageStream(in, f, MAX_BYTES);
                } catch (SecurityException e) { throw new IOException("The app may not read this file."); }
                if (stopped) { drop(); return; }
                step(1);
                What w = what(f);
                switch (w) {
                    case PNK: kit(f); break;
                    case OLD_KIT: older(f, OldKit.titleId(f)); break;
                    case MOD_KIT: mod(f); break;
                    case COMPANION: companion(f, false); break;
                    case DAMAGED: ui(() -> pickAnother("This file is damaged", "It cannot be read to its end. Copy or download it again.")); break;
                    default: ui(() -> pickAnother("This is not a kit or a companion", "Build kits end in .pnk, older ones in .zip, and companions in .dsmod.zip."));
                }
            });
        }

        void download(dev.peanuts.build.KitSources.Kit k) {
            fileName = k.fileName();
            listing = k;
            open("kit", "Getting the kit", fileName, "From " + k.source, true, "Downloading it", "Checking every part of it", "Looking for a signed one of this game");
            work(() -> {
                File f = dev.peanuts.build.KitSources.download(app, k, new PnkFeedClient.Progress() {
                    @Override public void at(long done, long total) {}
                    @Override public boolean stopped() { return stopped; }
                });
                file = f;
                if (stopped) { drop(); return; }
                step(1);
                if (what(f) != What.PNK) throw new IOException("It is not a .pnk kit.");
                kit(f);
            });
        }

        private boolean another(String id, String name) {
            if (wanted == null || wanted.equalsIgnoreCase(id)) return false;
            String want = name(wanted);
            ui(() -> no("This is for another game", fileName, "It is for " + name + ", not for " + want + "."));
            return true;
        }

        private static String name(String id) {
            String[] s = Library.scannedGame(id.toUpperCase(Locale.ROOT));
            return s != null && s.length > 0 && !s[0].isEmpty() ? s[0] : Upstream.profiles().getOrDefault(id.toUpperCase(Locale.ROOT), id);
        }

        // ---- A .pnk kit ----

        private void kit(File f) throws IOException, PnkImporter.PnkException {
            if (f.length() > PnkStore.MAX_PNK_BYTES) throw new IOException("It is larger than any kit can be.");
            dev.peanuts.build.PnkTrust.ensure(app);   // the project's keys and the revoked ones, when the app's start could not load them
            PnkImporter importer = new PnkImporter();
            PnkImporter.ProbeResult p = importer.probeKit(f);
            String id = p.titleId.toUpperCase(Locale.ROOT);
            if (another(id, p.name)) return;
            if (listing != null && !listing.version.equals(p.version))
                throw new IOException("The kit version does not match the version listed by " + listing.source + ".");
            boolean signed = p.tier.level < 2;
            String why = Kits.pnkCodeProblem(app, f, id, p.tier.level);
            if (why != null) {
                android.util.Log.w("peanuts", "kit file " + fileName + ": " + why);
                ui(() -> no("This kit cannot be used", p.name + ", build kit " + p.version, "It was not used because " + why + "."));
                return;
            }
            step(2);
            PnkStore.InstalledKit now = PnkStore.installedMeta(app, id);
            PnkFeedClient.FeedEntry e = PnkFeedClient.entryFor(app, id);
            String sha = PnkStore.sha256File(f);
            PnkImporter.DiffResult d = null;
            try { d = importer.diffKitImpact(f, PnkStore.kitDir(app, id)); }
            catch (PnkImporter.PnkException x) { /* the kit before does not read: the question goes without what changes */ }
            String details = KitDetails.of(p, d);
            ui(() -> { closeSteps(); ask(p, signed, now, e, sha, details); });
        }

        /** What a kit's question always has: a word when it was made for another app, and its details */
        private static KitAsk about(KitAsk q, PnkImporter.ProbeResult p, String details) {
            String misfit = KitDetails.misfit(p);
            if (misfit != null) q.note(misfit);
            return q.details(details);
        }

        private void ask(PnkImporter.ProbeResult p, boolean signed, PnkStore.InstalledKit now, PnkFeedClient.FeedEntry e, String sha, String details) {
            String sub = p.name + ", build kit " + p.version;
            if (now != null && sha.equalsIgnoreCase(now.archiveSha256)) {
                drop();
                ask("check", "You have this kit already", sub).say("The file is the same as the kit in use. Nothing was changed.").show("OK", null, null, null, null, null);
            } else if (!p.missing.isEmpty()) {
                PnkFeedClient.KitVersion w = e == null ? null : e.waiting();
                String app = w != null && w.version.equals(p.version) ? w.minAppVersion : null;
                boolean keep = w != null && w.version.equals(p.version);
                about(ask("warning", "This kit needs a newer app", sub), p, details).say(app == null || app.isEmpty() ? "It uses something this app does not have yet." : "It works with app " + app + " or newer.")
                        .note(keep ? "Kept for later, it waits on this device and is used after the app update." : NOTHING)
                        .show("Update the app", () -> { drop(); UpdatePage.open(a); }, keep ? "Keep it for later" : null, () -> { drop(); KitWork.ahead(a, e.titleId, w); if (then != null) then.run(); }, "Cancel", null);
            } else if (signed && now != null && now.tierLevel < 2 && PnkStore.compareVersions(p.version, now.version) < 0) {
                about(ask("kit", "This kit is older", p.name), p, details).say("You use " + now.version + ", the file is " + p.version + ".")
                        .note(now.version + " stays on this device, and you can go back to it under its versions.")
                        .show("Use " + p.version, () -> put(p, false, now.version), null, null, "Cancel", null);
            } else if (signed) {
                boolean project = p.tier == PnkImporter.Tier.OFFICIAL;
                about(ask("kit", p.name, "Build kit " + p.version).say("Its signature is right.")
                        .card(true, project ? "Signed by peanuts-kits" : "Signed by a creator the project trusts", project ? "Checked by the project, and unchanged since." : "Unchanged since that creator signed it."), p, details).show("Use this kit", () -> put(p, false, null), null, null, "Cancel", null);
            } else if (e != null && e.newest() != null) {
                PnkFeedClient.KitVersion v = e.newest();
                String[] signer = KitDetails.unknownSigner(p);
                about(ask("kit", "There is a signed kit", p.name + ", your file is " + p.version).say((signer == null ? "Your file is not signed." : signer[0] + ".") + " peanuts-kits has a signed kit " + v.version + " for the same game."), p, details)
                        .card(true, "Signed kit " + v.version, "Checked by the project, and it gets its updates by itself.")
                        .show("Get " + v.version, () -> signedInstead(p.name, e.titleId, v), "Use my file", () -> unsigned(p, "Use your file?", "The signed kit is the safer choice. You can change to it at any time.", v.version, details), "Cancel", null);
            } else unsigned(p, "This kit is not signed", e == null && nothingRead() ? "There is no internet, so the app cannot see whether a signed kit is there. Use the file only if you trust the person it is from."
                    : "There is no signed kit for this game yet, so nobody from the project has checked this file. Use it only if you trust the person it is from.", null, details);
        }

        /** Whether the feed was never read: a signed kit may be there all the same */
        private static boolean nothingRead() { return KitsUi.fetchedAt() <= 0; }

        private void unsigned(PnkImporter.ProbeResult p, String title, String say, String keepOver, String details) {
            String[] signer = KitDetails.unknownSigner(p);
            KitAsk q = ask("warning", signer == null ? title : signer[0], p.name + ", build kit " + p.version);
            if (signer != null) q.say(signer[1]);
            if (listing != null) q.say("It is from github.com/" + listing.source + ", a source you added.");
            about(q.say(say).card(false, "What it can do", KitAsk.UNSIGNED), p, details).trust()
                    .show("Use this kit", () -> put(p, true, keepOver), null, null, "Cancel", null);
        }

        private void signedInstead(String name, String id, PnkFeedClient.KitVersion v) {
            drop();
            KitWork.kit(a, id, v, x -> {
                if (a.isFinishing() || a.isDestroyed() || x instanceof KitWork.Stopped) return;
                if (x == null) done(name, id, v.version, false); else ask("warning", "The kit was not downloaded", name + ", build kit " + v.version).say(KitWork.words(x)).show("OK", null, null, null, null, null);
                if (then != null) then.run();
            });
            KitAsk.fetching(a, "Getting the signed kit", name + ", build kit " + v.version, "k:" + id);
        }

        /** held: the version that is not offered again now, because the player just chose this file over it */
        private void put(PnkImporter.ProbeResult p, boolean unsigned, String held) {
            File f = file;
            if (f == null) return;
            placing = true;
            open("kit", "Putting the kit in place", p.name + ", build kit " + p.version, "The kit you have now stays in use until this one is complete.", false, "Unpacking the kit", "Making its settings ready");
            work(() -> {
                String id = p.titleId.toUpperCase(Locale.ROOT);
                KitWork.put(app, f, p, unsigned);
                step(1);
                PnkFeedClient.hold(app, id, held);
                kitInstalled(p.name, id, p.version, unsigned);
            });
        }

        private void done(String name, String id, String version, boolean file) {
            LibraryScanner.Title t = KitShelf.titleOf(app, id);
            String sub = "0.0.0".equals(version) ? "Build kit from an older .zip" : "Build kit " + version + (file ? ", from a file" : "");
            if (t == null) {
                ask("check", "The kit waits for its game", name + ", " + sub.toLowerCase(Locale.ROOT)).say(name + " is not in your library yet. The kit is used once you add the game.").show("OK", null, null, null, null, null);
                return;
            }
            KitAsk q = ask("check", "The kit is ready", sub).say("The next build of " + name + (file ? " uses the kit from the file." : " uses kit " + version + "."));
            if (file) q.note("The app keeps looking for a signed kit and tells you when there is one. It never replaces your file without asking.");
            q.show("Build the game", () -> KitAsk.build(a, id), null, null, "Later", null);
        }

        // ---- An older .zip kit, and a mod kit ----

        private void older(File f, String id) {
            String name = name(id);
            if (another(id, name)) return;
            step(2);
            PnkFeedClient.FeedEntry e = PnkFeedClient.entryFor(app, id);
            PnkFeedClient.KitVersion v = e == null ? null : e.newest();
            ui(() -> {
                closeSteps();
                KitAsk q = ask("kit", "An older kit file", name);
                if (v != null) q.say("Peanuts Native uses .pnk kits now, and there is a signed one for this game.").card(true, "Better: the signed kit " + v.version, "Checked by the project, with the fixes made since.")
                        .show("Get " + v.version, () -> signedInstead(e.name, id, v), "Change the old file", () -> trust(f, name, v.version), "Cancel", null);
                else if (nothingRead()) q.say("There is no internet, so the app cannot see whether a signed kit is there. You can try again or change this file now.")
                        .show("Try again", () -> lookAgain(f, id, name), "Change the file", () -> trust(f, name, null), "Cancel", null);
                else q.say("There is no signed kit for this game yet. The app can change this file into a .pnk on this device.").card(false, "It is not signed then", KitAsk.UNSIGNED).trust()
                        .note("Your .zip stays where it is. The app tells you when a signed kit comes out.").show("Change and use it", () -> convert(f, name, null), null, null, "Cancel", null);
            });
        }

        private void lookAgain(File f, String id, String name) {
            open("folder", "An older kit file", name, null, true, "Looking for a signed kit of this game");
            work(() -> {
                PnkFeedClient.FeedSnapshot s = PnkFeedClient.syncFeedManual(app, null);
                if (s != null && s.signatureVerified) KitsUi.cacheSnapshot(s);
                if (stopped) { drop(); return; }
                older(f, id);
            });
        }

        private void trust(File f, String name, String held) {
            ask("warning", "Change the old file?", name).say("The app makes a .pnk from it on this device. Your .zip stays where it is.").card(false, "It is not signed then", KitAsk.UNSIGNED).trust()
                    .show("Change and use it", () -> convert(f, name, held), null, null, "Cancel", null);
        }

        private void convert(File zip, String name, String held) {
            open("folder", "Changing the older kit", name, null, true, "Reading its settings and shader lists", "Checking the new .pnk");
            work(() -> {
                File pnk;
                try { pnk = OldKit.toPnk(zip, PnkStore.stagingDir(app)); } finally { PnkStore.deleteQuietly(zip); }
                file = pnk;
                if (stopped) { drop(); return; }
                step(1);
                PnkImporter.ProbeResult p = new PnkImporter().probeKit(pnk);
                String id = p.titleId.toUpperCase(Locale.ROOT), why = Kits.pnkCodeProblem(app, pnk, id, p.tier.level);
                if (why != null) {
                    android.util.Log.w("peanuts", "kit file " + fileName + ": " + why);
                    ui(() -> {
                        closeSteps();
                        drop();
                        Feel.refused(a);
                        ask("warning", "This older kit cannot be used", name).say("It was not used because " + why + ".").note("On peanuts-kits you can ask for a signed kit. " + NOTHING)
                                .show("OK", null, "Open peanuts-kits", () -> page(), null, null);
                    });
                    return;
                }
                ui(() -> put(p, true, held));   // from here on it cannot be stopped
            });
        }

        private void page() {
            try { a.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/davdxpx/peanuts-kits"))); }
            catch (android.content.ActivityNotFoundException e) { Toasts.makeText(a, "No app on this device opens web pages.", Toast.LENGTH_LONG).show(); }
        }

        private void mod(File f) {
            ui(() -> {
                closeSteps();
                ask("folder", "This is a mod kit", fileName).say("It belongs to a mod, not to the game. The app puts it with the mod.")
                        .show("Add to the mod", () -> work(() -> addMod(f)), null, null, "Cancel", null);
            });
        }

        private void addMod(File f) throws IOException {
            Kits.Taken t;
            try (InputStream in = new java.io.FileInputStream(f)) { t = Kits.importFile(app, in); }
            ui(() -> {
                closeSteps();
                drop();
                if (t.mod == null) return;
                ask("check", "The mod kit is added", fileName).say("Version " + t.mod.version + " is with its mod now. The game's Mods & Cheats offers it.").show("OK", null, null, null, null, null);
                if (then != null) then.run();
            });
        }

        // ---- A companion ----

        private void companion(File f, boolean allowOlder) throws IOException {
            CompanionFile.Info info;
            try { info = CompanionFile.read(f, fileName); }
            catch (CompanionFile.Refused e) {
                boolean damaged = CompanionFile.Refused.DAMAGED.equals(e.code);
                ui(() -> { if (damaged) pickAnother("This file is damaged", e.getMessage()); else if (CompanionFile.Refused.NEEDS_NEWER_APP.equals(e.code)) newerApp(fileName, e.getMessage()); else no("This companion cannot be used", fileName, e.getMessage()); });
                return;
            }
            String id = info.titleId.toUpperCase(Locale.ROOT);
            CompanionImport.Target t = CompanionImport.target(app, id);
            String name = t.inLibrary ? t.name : name(id);
            if (another(id, name)) return;
            step(2);
            String sha = PnkStore.sha256File(f);
            java.util.Map<String, List<CompanionPort.Item>> all = KitShelf.catalog(false);
            List<CompanionPort.Item> releases = all == null ? null : all.get(id);
            CompanionPort.Item same = null;
            if (releases != null) for (CompanionPort.Item r : releases) if (sha.equalsIgnoreCase(r.sha256)) same = r;
            CompanionPort.Item known = same;
            String newest = releases == null || releases.isEmpty() ? null : releases.get(0).version;
            ui(() -> {
                closeSteps();
                String sub = name + ", companion " + info.version;
                if (known != null) ask("companion", name, "Companion " + info.version).say("The file is the same as the one in the catalog.").card(true, "Checked", "Every part matches the checksum of the catalog.")
                        .show("Install", () -> install(f, name, info.version, newest, false, known), null, null, "Cancel", null);
                else ask("warning", "This companion is not checked", sub).say("The catalog does not have this file. A companion runs as a part of the app, so install it only if you trust the person it is from.").trust()
                        .show("Install", () -> install(f, name, info.version, newest, false, null), null, null, "Cancel", null);
            });
        }

        private void newerApp(String sub, String say) {
            closeSteps();
            drop();
            Feel.refused(a);
            ask("warning", "This companion needs a newer app", sub).say(say).note(NOTHING).show("Update the app", () -> UpdatePage.open(a), null, null, "Cancel", null);
        }

        /** A running game keeps its companion's files open: installed as soon as it is closed */
        private void waitForGame(Runnable then) {
            ask("warning", "Close the game first", fileName).say("A game is running. The companion can change once it is closed.").show("Install when it closes", () -> {
                open("companion", "Close the game first", fileName, "Keep the app open until then.", true, "Waiting for the game to close");
                work(() -> {
                    while (!stopped && dev.peanuts.companion.Installer.gameRunning(app)) try { Thread.sleep(1000); } catch (InterruptedException e) { stopped = true; }
                    if (stopped) drop(); else ui(then);
                });
            }, null, null, "Cancel", null);
        }

        private void install(File f, String name, String version, String newest, boolean older, CompanionPort.Item known) {
            if (dev.peanuts.companion.Installer.gameRunning(app)) { waitForGame(() -> install(f, name, version, newest, older, known)); return; }
            open("companion", "Installing the companion", name + ", companion " + version, "The companion you have now stays until this one is complete.", false, "Checking every part", "Putting it beside the game");
            work(() -> {
                CompanionImport.Done d;
                if (known != null) {   // the catalog's own release: installed as the catalog does, so it counts as checked and gets its updates
                    CompanionImport.Target t = CompanionImport.target(app, known.titleId);
                    String warning = CompanionPort.install(known, t.root, app.getCacheDir(), (what, n, total) -> { if ("extract".equals(what)) step(1); }, CompanionPort.buildId(app, known.titleId), app);
                    ui(() -> installed(name, version, true, t));
                    CompanionPort.warned(a, version, warning);
                    return;
                }
                try { d = CompanionImport.install(app, f, fileName, wanted, older, (what, n, total) -> { if (!"verify".equals(what)) step(1); }); }
                catch (CompanionFile.Refused e) {
                    ui(() -> {
                        if (CompanionFile.Refused.OLDER.equals(e.code)) {
                            closeSteps();
                            ask("companion", "This companion is older", name).say(e.getMessage()).note("The one you have stays on this device, and you can go back to it under its versions.")
                                    .show("Install " + version, () -> install(f, name, version, newest, true, known), null, null, "Cancel", null);
                        } else if (CompanionFile.Refused.NEEDS_NEWER_APP.equals(e.code)) newerApp(name + ", companion " + version, e.getMessage());
                        else no("This companion cannot be used", name + ", companion " + version, e.getMessage());
                    });
                    return;
                }
                if (newest != null) PeanutsPrefs.companionKept(app, d.info.titleId.toUpperCase(Locale.ROOT), newest);   // the player just chose the file over it
                ui(() -> installed(name, version, d.result.changed(), d.target));
            });
        }

        private void installed(String name, String version, boolean changed, CompanionImport.Target t) {
            closeSteps();
            drop();
            Feel.accepted(a);
            if (then != null) then.run();
            ask("check", !changed ? "You have this companion already" : t.inLibrary && t.built ? "The companion is installed" : "The companion waits for its game", name + ", companion " + version)
                    .say(!changed ? "Nothing was changed." : !t.inLibrary ? "That game is not in your library yet. The companion shows once you add and build it."
                            : !t.built ? name + " is not built yet. The companion shows once you have built the game." : "It shows on the second screen the next time the game starts.")
                    .show("OK", null, null, null, null, null);
        }
    }
}
