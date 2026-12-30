package dev.peanuts.build;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.atomic.AtomicBoolean;

import dev.peanuts.PeanutsPrefs;

/**
 * Build kits ready ahead (Settings › App › Build kits): a daily check, on Wi-Fi unless Use mobile data is on, downloads the kits the phone lacks, so a build
 * starts at once and works without internet. "For my games" takes the library's games (the newest scan's, kept in files/peanuts/kits/library.txt), "For all
 * games" every game of the manifest, "Only when I build" none. A scan that finds a new game asks for one check now.
 */
public final class KitsAhead extends JobService {
    private static final String TAG = "PeanutsKits";
    static final int DAILY = 0x6b697401, NOW = 0x6b697402;

    /** Whether the daily check has something of the player's to do: new signed kits, or companions kept up to date */
    private static boolean wantFeed(Context c) { return PnkFeedClient.feedAllowed(c) || PeanutsPrefs.companionsAuto(c); }

    /** The daily check as the setting says (an app start, a scan, a change of the setting); a pending daily check keeps its time */
    public static void schedule(Context c) {
        JobScheduler js = c.getSystemService(JobScheduler.class);
        if (js == null) return;
        if (!wantFeed(c) && (!Kits.allowed(c) || PeanutsPrefs.kitsAhead(c).equals("build"))) { js.cancel(DAILY); js.cancel(NOW); return; }   // nothing before the player allows downloads
        JobInfo pending = js.getPendingJob(DAILY);
        int net = network(c);
        if (pending != null && pending.getNetworkType() == net) return;
        js.schedule(job(c, DAILY).setPeriodic(24 * 3600_000L).build());
    }

    /** The player's one answer to downloads of build kits: the signed .pnk ones, and in an APK that carries no tables the releases' own, which a build falls back on */
    public static void allow(Context c, boolean on) {
        PnkFeedClient.allowFeed(c, on);
        if (Kits.remote()) Kits.allow(c, on);
        schedule(c);
    }

    /** One check as soon as the network allows (a new game in the library, Check now) */
    public static void now(Context c) {
        JobScheduler js = c.getSystemService(JobScheduler.class);
        if (js == null || (!wantFeed(c) && (!Kits.allowed(c) || PeanutsPrefs.kitsAhead(c).equals("build")))) return;
        js.schedule(job(c, NOW).build());
    }

    private static int network(Context c) { return PeanutsPrefs.kitsMobile(c) ? JobInfo.NETWORK_TYPE_ANY : JobInfo.NETWORK_TYPE_UNMETERED; }

    private static JobInfo.Builder job(Context c, int id) {
        return new JobInfo.Builder(id, new ComponentName(c, KitsAhead.class)).setRequiredNetworkType(network(c));
    }

    private static boolean fixesChecked, pruned;   // once per process: the manifest at the app's start, the kits of an earlier version

    /**
     * The newest scan's games (Library): kept for the check, and a game not seen before asks for a check now. packs: the built games' pack folders. Once
     * per process, when a game is built, this version's newest manifest is fetched (one small file): a fix that changes no step of a build (Kits.fix: the play
     * files, or files no step's key covers) is applied at once (its kit downloaded when the network may be used, &lt;pack&gt;/kit/ replaced); a fix that needs
     * a step shows on the cover at the next scan (Library).
     */
    public static void library(Context c, List<String> titleIds, Map<String, File> packs) {
        if (Kits.remote() && !pruned) {
            pruned = true;
            Context app = c.getApplicationContext();
            new Thread(() -> {
                try { int n = Kits.prune(app); if (n > 0) Log.i(TAG, "build kits: " + n + " of an earlier app version removed"); }
                catch (RuntimeException e) { Log.w(TAG, "build kits: prune: " + e); }
            }, "kits-prune").start();
        }
        if (Kits.allowed(c) && !fixesChecked && !packs.isEmpty() && !PeanutsPrefs.kitsAhead(c).equals("build")) {   // Only when I build: no check at the start
            fixesChecked = true;
            Context app = c.getApplicationContext();
            new Thread(() -> {
                try { fixes(app, packs); } catch (RuntimeException e) { Log.w(TAG, "build kits: fixes not checked: " + e); }   // background work never ends the app
            }, "kits-fixes").start();
        }
        library(c, titleIds);
    }

    static void fixes(Context c, Map<String, File> packs) {
        Kits.Log log = s -> Log.i(TAG, s);
        Kits.refresh(c, log);
        boolean mayDownload = mayDownload(c);
        for (Map.Entry<String, File> e : packs.entrySet()) {
            String fix = judged(c, e.getKey(), e.getValue(), log);   // one that needs no step is applied below, without asking
            if (fix == null) continue;
            log.line("build kits: a fix for " + e.getKey() + " (" + fix + ")");
            if (!Kits.FIX_PLAY.equals(fix) || !mayDownload) continue;
            try {
                if (Kits.ensure(c, e.getKey(), log)) Kits.keep(c, e.getKey(), e.getValue());
            } catch (IOException x) { log.line("build kits: the fix for " + e.getKey() + " waits: " + x.getMessage()); }
        }
    }

    /**
     * Kits.fix, with the newer kit brought when only it is missing to tell the steps (FIX_PENDING) and a check may download now (mayDownload); otherwise the
     * fix waits, and the cover does not ask meanwhile. With Only when I build the app brings no kit by itself: such a fix asks as before (FIX_BUILD), so it is
     * never hidden for good (Kits.fix: so too while downloads are not allowed)
     */
    public static String judged(Context c, String titleId, File pack, Kits.Log log) {
        String fix = Kits.fix(c, titleId, pack);
        if (!Kits.FIX_PENDING.equals(fix)) return fix;
        if (PeanutsPrefs.kitsAhead(c).equals("build")) return Kits.FIX_BUILD;
        if (!mayDownload(c)) return fix;
        try { Kits.bring(c, titleId, log); }
        catch (IOException x) { log.line("build kits: the kit of the fix for " + titleId + " waits: " + x.getMessage()); return fix; }
        return Kits.fix(c, titleId, pack);
    }

    /**
     * Whether an older app made the game's code (OldCode), and one log line for each answer. Slow on the first look after an app update, as it hashes the game's
     * modules; the answer is kept (PackCheck.code)
     */
    public static boolean oldCode(Context c, String titleId, File pack, File game, Kits.Log log) {
        Object p = Upstream.packRead(pack);
        if (p == null) return false;
        String v;
        try {
            boolean profile = GenericProfile.current(c, titleId, pack), kit = PnkStore.installedMeta(c, titleId) != null, own = Upstream.str(Upstream.get(p, "madeBy")).startsWith("app ");
            boolean variant = ModdedBuild.isVariantPack(pack) || !profile && "none".equals(PnkStore.builtWith(pack));   // no kit wrote that profile, so mods did
            v = !variant && own && Upstream.packLacks(c, p) ? OldCode.OLD   // also a kit's build: its kit does not know
                    : OldCode.verdict(variant, profile, kit, own, variant || kit || !own ? null : Upstream.packCode(c, p, game));
        } catch (ReflectiveOperationException | RuntimeException e) { v = "cannot be told: " + e; }
        if (!v.equals(told.put(pack.getPath(), v))) log.line("game code of " + titleId + ": " + v + " (" + pack + ")");
        return v.equals(OldCode.OLD);
    }
    private static final Map<String, String> told = new java.util.concurrent.ConcurrentHashMap<>();

    /** Whether a check the player did not ask for may download now: on Wi-Fi, or with Use mobile data */
    public static boolean mayDownload(Context c) {
        android.net.ConnectivityManager cm = c.getSystemService(android.net.ConnectivityManager.class);
        try { return PeanutsPrefs.kitsMobile(c) || cm == null || !cm.isActiveNetworkMetered(); }
        catch (SecurityException e) { return false; }   // no ACCESS_NETWORK_STATE (an APK without it): the daily check on Wi-Fi does it
    }

    /** The games of the library, kept for the check; a game not seen before asks for one now */
    public static void library(Context c, List<String> titleIds) {
        File f = new File(Kits.dir(c), "library.txt");
        Set<String> before = new LinkedHashSet<>(read(f));
        Set<String> now = new LinkedHashSet<>(titleIds);
        if (!now.equals(before)) {
            try {
                File d = f.getParentFile();
                if (!d.isDirectory() && !d.mkdirs()) throw new IOException("cannot make " + d);
                Files.write(f.toPath(), String.join("\n", now).getBytes(StandardCharsets.UTF_8));
            } catch (IOException e) { Log.w(TAG, "library: " + e); }
        }
        schedule(c);
        if (!before.containsAll(now)) now(c);
    }

    /** The games whose kits this phone keeps, as the setting says */
    public static Collection<String> wanted(Context c) {
        switch (PeanutsPrefs.kitsAhead(c)) {
            case "all": return Kits.all(c);
            case "build": return new ArrayList<>();
            default: return read(new File(Kits.dir(c), "library.txt"));
        }
    }

    /**
     * The feed's signed kits kept on this device as the setting says: the newest this app can use of each game wanted, and the one that waits for the next app
     * (Kits for the next app too). Only their files come; no game changes until the player updates or builds it
     */
    private static void signed(Context c, PnkFeedClient.FeedSnapshot feed, Kits.Tally t, Kits.Log log) {
        String mode = PeanutsPrefs.kitsAhead(c);
        if (mode.equals("build")) { t.end(Kits.Tally.End.ALL); return; }
        Set<String> mine = mode.equals("all") ? null : new LinkedHashSet<>(read(new File(Kits.dir(c), "library.txt")));
        List<PnkFeedClient.FeedEntry> games = new ArrayList<>();
        List<PnkFeedClient.KitVersion> todo = new ArrayList<>();
        long[] plan = new long[4];   // have, of, their bytes, all bytes
        for (PnkFeedClient.FeedEntry e : feed.entries) {
            if ("fixes".equals(e.titleId) || mine != null && !mine.contains(e.titleId)) continue;
            for (PnkFeedClient.KitVersion v : new PnkFeedClient.KitVersion[] {e.newest(), PeanutsPrefs.kitsNext(c) ? e.waiting() : null}) {
                if (v == null) continue;
                boolean here = !e.fromFile && v.version.equals(e.installedVersion) || PnkFeedClient.isAhead(c, e.titleId, v);
                plan[1]++;
                plan[3] += v.sizeBytes;
                if (here) { plan[0]++; plan[2] += v.sizeBytes; } else { games.add(e); todo.add(v); }
            }
        }
        t.plan(plan);
        if (!todo.isEmpty() && c.getFilesDir().getUsableSpace() < plan[3] - plan[2] + SPARE) { t.end(Kits.Tally.End.SPACE); return; }
        for (int i = 0; i < todo.size(); i++) {
            Kits.Tally.End end = t.stop ? Kits.Tally.End.STOPPED : !PnkFeedClient.feedAllowed(c) ? Kits.Tally.End.OFF : !t.network() ? Kits.Tally.End.METERED : null;
            if (end != null) { t.end(end); return; }
            String id = games.get(i).titleId;
            t.now = id;
            t.at(0, todo.get(i).sizeBytes);
            try {
                PnkFeedClient.fetchAhead(c, id, todo.get(i), new PnkFeedClient.Progress() {
                    @Override public void at(long done, long total) { t.at(done, total); }
                    @Override public boolean stopped() { return t.stop; }
                });
                t.got(todo.get(i).sizeBytes);
            } catch (IOException | RuntimeException e) {
                if (t.stop) { t.end(Kits.Tally.End.STOPPED); return; }
                t.missed();
                log.line("pnk kit of " + id + " not downloaded: " + e.getMessage());
                if (Kits.offline(e)) { t.end(Kits.Tally.End.OFFLINE); return; }   // the network went: the others wait for the next check, not a timeout each
            }
        }
        t.end(t.failed > 0 ? Kits.Tally.End.FAILED : Kits.Tally.End.ALL);
    }

    /** Brings the installed companions to the catalog's newest. One from a file stays: the player chose it. One that was removed is not brought back */
    private static void companions(Context c, Kits.Tally t, Kits.Log log) {
        List<Companions.Item> catalog;
        try { catalog = Companions.fetch(); } catch (IOException e) { log.line("companions: " + e.getMessage()); return; }
        for (dev.peanuts.ui.CtlPort.Row r : dev.peanuts.ui.CtlPort.rows(c)) {
            Companions.Item i = r.companionRoot == null || r.titleId == null ? null : Companions.find(catalog, r.titleId);
            if (i == null || t.stop || !t.network()) continue;
            String have = Companions.installedVersion(r.companionRoot, i.packageName);
            if (have == null || !Companions.installedVerified(r.companionRoot, i.packageName) || Companions.compareVersions(i.version, have) <= 0) continue;
            try { Companions.install(i, r.companionRoot, c.getCacheDir(), null, c); log.line("companion of " + r.titleId + ": " + have + " to " + i.version); }
            catch (IOException e) { log.line("companion of " + r.titleId + " not updated: " + e.getMessage()); }   // the game runs, or no network: the next check
        }
    }

    private static final long SPARE = 64L << 20;   // free space a run of kit downloads leaves on the device

    private static List<String> read(File f) {
        try { return new ArrayList<>(Arrays.asList(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8).split("\n"))); }
        catch (IOException e) { return new ArrayList<>(); }
    }

    // The one run of Kits.ahead in this process, a job's or the player's (Settings' Build kits dialog shows it): never two at once
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final CopyOnWriteArrayList<Runnable> LISTENERS = new CopyOnWriteArrayList<>();
    private static final AtomicBoolean posted = new AtomicBoolean();
    private static final AtomicBoolean feedSyncedOnce = new AtomicBoolean();
    private static volatile Kits.Tally run;   // the run going on, or the last one of this process; null: none yet
    private static Thread worker;             // while it runs (KitsAhead.class)
    private static int by;                    // the job that started it; 0: the player
    private static final List<Runnable> ended = new ArrayList<>();   // jobs that came while it ran: they end with it

    /** The run going on, or the last one since the app started; null: none */
    public static Kits.Tally run() { return run; }

    public static synchronized boolean running() { return worker != null; }

    /** r runs on the main thread after a change of the run (at most one waiting: a fast download does not flood it) */
    public static void listen(Runnable r) { LISTENERS.addIfAbsent(r); }
    public static void unlisten(Runnable r) { LISTENERS.remove(r); }

    private static void changed() {
        if (posted.compareAndSet(false, true)) UI.post(() -> { posted.set(false); for (Runnable r : LISTENERS) r.run(); });
    }

    /** Syncs the remote `.pnk` feed once per process when allowed and on an allowed network. */
    public static void syncFeedOnce(Context c, Runnable onUpdated) {
        if (!PnkFeedClient.feedAllowed(c) || !mayDownload(c)) return;
        if (!feedSyncedOnce.compareAndSet(false, true)) return;
        Context app = c.getApplicationContext();
        new Thread(() -> {
            try {
                PnkFeedClient.FeedSnapshot snap = PnkFeedClient.syncFeed(app, null);
                if (snap.signatureVerified && !snap.entries.isEmpty() && onUpdated != null) {
                    UI.post(onUpdated);
                }
            } catch (RuntimeException e) {
                Log.w(TAG, "pnk feed: boot sync: " + e);
            }
        }, "pnk-feed-boot").start();
    }

    /** The player's download (Settings › App › Build kits): now, in this process, or the run going on. mobile: Use mobile data this time */
    public static Kits.Tally start(Context c, boolean mobile) { return start(c, mobile, null); }

    /** end (or null): off the main thread, once the run has ended */
    public static Kits.Tally start(Context c, boolean mobile, Runnable end) { return go(c, 0, mobile, end); }

    /** Cancel: the kit downloading now is dropped and the run ends; a check now that waits for the network goes too (the daily one stays) */
    public static void stop(Context c) {
        Kits.Tally t = run;
        if (t != null) t.stop = true;
        JobScheduler js = c.getSystemService(JobScheduler.class);
        if (js != null) js.cancel(NOW);
    }

    private static synchronized Kits.Tally go(Context c, int job, boolean mobile, Runnable end) {
        if (end != null) ended.add(end);
        if (worker != null) return run;
        Context app = c.getApplicationContext();
        Kits.Tally t = new Kits.Tally() {
            @Override protected void changed() { KitsAhead.changed(); }
            @Override protected boolean network() { return mobile || mayDownload(app); }   // the Wi-Fi rule, also when the network changes mid-way
        };
        run = t;
        by = job;
        worker = new Thread(() -> {
            Kits.Log log = s -> Log.i(TAG, s);
            try {
                if (!t.network()) t.end(Kits.Tally.End.METERED);
                else {
                    ModKits.refresh(app, log);
                    if (PeanutsPrefs.companionsAuto(app)) companions(app, t, log);
                    boolean feedTried = false;
                    boolean feedOk = false;
                    if (PnkFeedClient.feedAllowed(app)) {
                        feedTried = true;
                        PnkFeedClient.FeedSnapshot snap = PnkFeedClient.syncFeed(app, new PnkFeedClient.Progress() {
                            @Override public void at(long done, long total) {}
                            @Override public boolean stopped() { return t.stop; }
                        });
                        if (snap.error != null && !snap.error.isEmpty()) {
                            log.line("pnk feed: " + snap.error);
                        }
                        feedOk = snap.signatureVerified;
                    }
                    if (!feedTried && Kits.remote() && Kits.allowed(app) && !PeanutsPrefs.kitsAhead(app).equals("build")) {   // allowed in an earlier app version, and not asked about the signed ones yet
                        Kits.ahead(app, wanted(app), log, t);
                    } else if (!feedTried) {
                        t.end(Kits.Tally.End.OFF);
                    } else if (t.stop) {
                        t.end(Kits.Tally.End.STOPPED);
                    } else if (feedOk) {
                        signed(app, PnkFeedClient.readCachedSnapshot(app), t, log);
                    } else {
                        t.failed = Math.max(1, t.failed);
                        t.end(Kits.Tally.End.FAILED);
                    }
                }
            } catch (RuntimeException e) { Log.w(TAG, "build kits ahead: " + e); }   // background work never ends the app
            if (t.end == null) t.end(Kits.Tally.End.FAILED);
            List<Runnable> l;
            synchronized (KitsAhead.class) { worker = null; l = new ArrayList<>(ended); ended.clear(); }
            for (Runnable r : l) r.run();
        }, "kits-ahead");
        worker.start();
        return t;
    }

    @Override public boolean onStartJob(JobParameters p) {
        go(this, p.getJobId(), false, () -> jobFinished(p, false));   // the player's run going on does the job's work: the job keeps the app up until it ends
        return true;
    }

    @Override public boolean onStopJob(JobParameters p) {
        synchronized (KitsAhead.class) { if (worker != null && by == p.getJobId()) run.stop = true; }   // the player's own run goes on
        return true;   // the network went or Android needs the time: again later
    }
}
