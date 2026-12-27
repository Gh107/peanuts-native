package dev.peanuts.ui;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

import dev.peanuts.build.PnkFeedClient;
import dev.peanuts.build.PnkImporter;
import dev.peanuts.build.PnkStore;

/**
 * The downloads and installs of build kits and companions the player asked for: one after the other, off the main thread, going on when the page that shows
 * them closes. A row, a tile and a versions sheet of the same game read the same step ({@link #of}), so each shows the same progress. Keys: "k:" and the title
 * ID for a kit, "c:" and the title ID for a companion.
 */
public final class KitWork {
    private KitWork() {}

    /** One download and install: waiting for its turn, then its bytes, then the checks and the move into place */
    static final class Step {
        final String key, version;
        volatile long done, total;
        volatile boolean waiting = true, checking, stop;
        volatile String failed;   // why it did not work, kept until it is tried again
        Step(String key, String version) { this.key = key; this.version = version; }

        void at(long done, long total) { this.done = done; if (total > 0) this.total = total; changed(); }
        void checks() { checking = true; changed(); }
        boolean runs() { return failed == null; }
        /** 0 to 1000; the last part is the check's */
        int permille() { return checking ? 1000 : total <= 0 ? 0 : (int) Math.min(1000, done * 1000 / total); }
    }

    interface Job { void run(Step s) throws Exception; }

    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final Map<String, Step> STEPS = new ConcurrentHashMap<>();
    private static final CopyOnWriteArrayList<Runnable> LISTENERS = new CopyOnWriteArrayList<>();
    private static final AtomicBoolean posted = new AtomicBoolean();
    private static final ExecutorService ONE = Executors.newSingleThreadExecutor(r -> new Thread(r, "kit-work"));
    private static final int[] asked = new int[2], ended = new int[2];   // of the run going on: kits, companions

    /** The step of a key while it waits, runs or has failed, else null */
    static Step of(String key) { return STEPS.get(key); }

    /** r runs on the main thread after a change (at most one waiting: a fast download does not flood it) */
    static void listen(Runnable r) { LISTENERS.addIfAbsent(r); }
    static void unlisten(Runnable r) { LISTENERS.remove(r); }

    private static void changed() {
        if (posted.compareAndSet(false, true)) UI.postDelayed(() -> { posted.set(false); for (Runnable r : LISTENERS) r.run(); }, 40);
    }

    private static int kind(String key) { return key.startsWith("c:") ? 1 : 0; }

    /** {the one that runs (from 1), of how many, 0 to 1000 of them all}, or null while none of that kind runs */
    static synchronized int[] run(boolean companions) {
        int k = companions ? 1 : 0;
        if (asked[k] == ended[k]) return null;
        int now = 0;
        for (Step s : STEPS.values()) if (kind(s.key) == k && s.runs() && !s.waiting) now = s.permille();
        return new int[] {ended[k] + 1, asked[k], (ended[k] * 1000 + now) / asked[k]};
    }

    /** Asks for one; a key that waits or runs already is left alone. end: on the main thread, with the failure or null */
    static void add(Context c, String key, String version, Job j, java.util.function.Consumer<Exception> end) {
        Step s = new Step(key, version);
        synchronized (KitWork.class) {
            Step had = STEPS.get(key);
            if (had != null && had.runs()) return;
            STEPS.put(key, s);
            int k = kind(key);
            if (asked[k] == ended[k]) asked[k] = ended[k] = 0;
            asked[k]++;
        }
        changed();
        ONE.execute(() -> {
            Exception failed = null;
            try {
                if (s.stop) throw new Stopped();
                s.waiting = false;
                changed();
                j.run(s);
            } catch (Exception | LinkageError e) { failed = e instanceof Exception ? (Exception) e : new IOException(e.toString()); }
            Exception why = failed;
            synchronized (KitWork.class) {
                ended[kind(key)]++;
                if (why == null || s.stop) STEPS.remove(key, s); else s.failed = words(why);
            }
            if (why != null && !s.stop) Log.w("peanuts", key + " " + version + ": " + why);
            UI.post(() -> {
                for (Runnable r : LISTENERS) r.run();
                if (end != null) end.accept(why != null && s.stop ? new Stopped() : why);
            });
        });
    }

    /** Stops the kits or the companions that wait and the one that runs: what is half downloaded goes, what is in place stays */
    static void stop(boolean companions) {
        for (Step s : STEPS.values()) if (kind(s.key) == (companions ? 1 : 0) && s.runs()) s.stop = true;
        changed();
    }

    /** The failures of a kind are read: Try again and Check now start without them */
    static void forget(boolean companions) {
        STEPS.values().removeIf(s -> !s.runs() && kind(s.key) == (companions ? 1 : 0));
        changed();
    }

    static final class Stopped extends IOException { Stopped() { super("Stopped."); } }

    /** Why it did not work, in the player's words */
    static String words(Throwable e) {
        for (Throwable t = e; t != null; t = t.getCause())
            if (t instanceof java.net.UnknownHostException || t instanceof java.net.ConnectException || t instanceof java.net.SocketTimeoutException) return "No internet";
        String m = e.getMessage();
        if (m != null && m.startsWith("cannot activate ") && !android.os.Environment.isExternalStorageManager()) return "The app may not change the game's folder. Allow file access on Home, then try again";   // Installer.swap
        return m == null || m.isEmpty() ? "It did not work" : m;
    }

    // ---- Build kits ----

    /** Downloads a signed version of the game's kit and puts it in place; the game is built again by the player */
    static void kit(Context c, String titleId, PnkFeedClient.KitVersion v, java.util.function.Consumer<Exception> end) {
        Context app = c.getApplicationContext();
        String id = PnkStore.requireTitleId(titleId);
        add(app, "k:" + id, v.version, s -> bring(app, id, v, progress(s), s::checks), x -> {
            if (x == null) {
                KitsUi.kitChanged(end == null ? null : () -> end.accept(null));
            } else {
                KitsUi.feedChanged();
                if (end != null) end.accept(x);
            }
        });
    }

    private static void bring(Context app, String id, PnkFeedClient.KitVersion v, PnkFeedClient.Progress p, Runnable checks) throws IOException, PnkImporter.PnkException {
        File staged = PnkFeedClient.fetchVersionToStage(app, id, v, p);
        try {
            checks.run();
            dev.peanuts.build.PnkTrust.ensure(app);
            PnkImporter.ProbeResult probe = new PnkImporter().probeKit(staged);
            if (!id.equalsIgnoreCase(probe.titleId) || probe.tier.level >= 2) throw new IOException("This is not the signed kit of the game.");
            PnkFeedClient.FeedEntry e = PnkFeedClient.entryFor(app, id);
            put(app, staged, probe, false);
            PnkFeedClient.KitVersion newest = e == null ? null : e.newest();
            PnkFeedClient.hold(app, id, newest != null && PnkStore.compareVersions(v.version, newest.version) < 0 ? newest.version : null);   // an earlier one the player chose
        } finally { PnkStore.deleteQuietly(staged); }
    }

    /** A build's first step (BuildService): the newest signed kit this app can use, for a game that has none in place; the feed is read first when it does not name the game. Off the main thread */
    public static void get(Context c, String titleId, PnkFeedClient.Progress p) throws IOException, PnkImporter.PnkException {
        Context app = c.getApplicationContext();
        String id = PnkStore.requireTitleId(titleId);
        PnkFeedClient.FeedEntry e = PnkFeedClient.entryFor(app, id);
        if (e == null) {
            PnkFeedClient.FeedSnapshot s = PnkFeedClient.syncFeed(app, p);
            if (s != null && s.signatureVerified) KitsUi.cacheSnapshot(s);
            e = PnkFeedClient.entryFor(app, id);
        }
        String left = e == null ? PnkFeedClient.skipped(app, id) : null;
        if (e == null || e.newest() == null) throw new IOException(left == null ? "the feed has no kit of it for this app" : "this app cannot read its entry in the feed: " + left);
        bring(app, id, e.newest(), p, () -> { });
        UI.post(KitsUi::kitChanged);
    }

    /** After a download the player asked for: the kits that came for games of the library that have none are put in place. An update stays the player's, and so does a kit that was hardly tried (KitStage.asks): its row says so and asks. Reads files */
    static void place(Context app) {
        dev.peanuts.build.Kits.Tally t = dev.peanuts.build.KitsAhead.run();
        if (t == null || t.end == dev.peanuts.build.Kits.Tally.End.STOPPED) return;
        for (KitShelf.Item i : KitShelf.kits(app)) if (i.mine && i.here && i.state == KitShelf.State.GET && (i.says == null || !i.says.asks())) kit(app, i.titleId, i.entry.newest(), null);
    }

    /** Keeps a version that waits for the next app on this device */
    static void ahead(Context c, String titleId, PnkFeedClient.KitVersion v) {
        Context app = c.getApplicationContext();
        add(app, "k:" + titleId, v.version, s -> PnkFeedClient.fetchAhead(app, titleId, v, progress(s)), null);
    }

    private static PnkFeedClient.Progress progress(Step s) {
        return new PnkFeedClient.Progress() {
            @Override public void at(long done, long total) { s.at(done, total); }
            @Override public boolean stopped() { return s.stop; }
        };
    }

    /**
     * Puts a read kit file in place as the game's kit and does what an install brings with it: the game table is read again and the kit's controller layouts
     * are kept. A kit that builds the same as the one before (a file kit the project signed as it was, one that only says it was tested now) asks for no build: the pack is recorded as built with it
     */
    static PnkStore.InstalledKit put(Context app, File staged, PnkImporter.ProbeResult probe, boolean allowUnsigned) throws IOException, PnkImporter.PnkException {
        String id = PnkStore.requireTitleId(probe.titleId);
        String why = dev.peanuts.build.Kits.pnkCodeProblem(app, staged, id, probe.tier.level);   // the packer's own check, before anything is replaced
        if (why != null) throw new IOException("This kit cannot be used: " + why + ".");
        PnkImporter importer = new PnkImporter();
        File dir = PnkStore.kitDir(app, id), root = PnkStore.dir(app);
        boolean same = false;
        try {
            PnkImporter.DiffResult d = importer.diffKitImpact(staged, dir);
            same = d.installedVersion != null && ("none".equals(d.impact) || "meta".equals(d.impact)) && !probe.modules.isEmpty();
        } catch (PnkImporter.PnkException e) { /* nothing readable before: it is a new kit */ }
        String was = PnkStore.identity(root, id);
        PnkStore.InstalledKit kit = PnkStore.install(app, importer, probe, staged, allowUnsigned);
        LibraryScanner.Title t = KitShelf.titleOf(app, id);
        if (same && t != null && t.packDir != null && was.equals(PnkStore.builtWith(t.packDir))) PnkStore.recordBuilt(t.packDir, PnkStore.identity(root, id));
        try { Upstream.reloadProfiles(); }
        catch (RuntimeException | LinkageError e) { Log.w("peanuts", "pnk " + id + ": the game table was not read again: " + e); }
        try {   // its ux/*.pnc: layouts the game's page offers
            String controls = dev.peanuts.app.TouchPage.keepKitControls(app, dir, id, probe.name);
            if (controls != null) Log.i("peanuts", "pnk " + id + ": " + controls);
        }
        catch (RuntimeException | LinkageError e) { Log.w("peanuts", "pnk " + id + ": controller layout failed: " + e); }   // never in the way of the install's end
        return kit;
    }

    /** The kit the game had before the one it has now, back in place; a version above it is not offered again. Off the main thread */
    static void back(Context app, String titleId) throws IOException {
        PnkStore.InstalledKit now = PnkStore.installedMeta(app, titleId), then = PnkStore.goBack(app, titleId);
        if (then == null) throw new IOException("The previous kit is no longer available.");
        PnkFeedClient.hold(app, titleId, now != null && PnkStore.compareVersions(then.version, now.version) < 0 ? now.version : null);
        Upstream.reloadProfiles();
    }

    /** Removes the game's kit and its controller layouts. Off the main thread */
    static boolean remove(Context app, String titleId) {
        boolean gone = PnkStore.remove(app, titleId);
        try { dev.peanuts.app.TouchPage.dropKitControls(app, titleId); }
        catch (RuntimeException e) { Log.w("peanuts", "pnk " + titleId + ": the kit's controller layouts were not removed: " + e); }
        Upstream.reloadProfiles();
        return gone;
    }
}
