package dev.peanuts.ui;

import android.animation.ObjectAnimator;
import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.Context;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.view.animation.LinearInterpolator;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.lang.ref.WeakReference;
import java.text.DateFormat;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.Date;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.WeakHashMap;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Consumer;

import dev.peanuts.PeanutsPrefs;
import dev.peanuts.app.R;
import dev.peanuts.build.BuildLogBundle;
import dev.peanuts.build.KitNotes;
import dev.peanuts.build.Kits;
import dev.peanuts.build.KitsAhead;
import dev.peanuts.build.ModKits;
import dev.peanuts.build.PnkFeedClient;
import dev.peanuts.build.PnkMigration;
import dev.peanuts.build.PnkStore;
import dev.peanuts.build.PnkTrust;

/**
 * Settings › App › Updates › Build kits (peanuts-docs/development/BUILD-KITS.md): remote .pnk kit feed controls, trust status,
 * legacy migration, local .pnk import, and (on APKs with legacy remote kits) KitsAhead controls.
 */
final class KitsUi {
    private KitsUi() {}

    private static final String[] MODES = {"mine", "all", "build"};
    private static final String[] LABELS = {"For my games", "For all games", "Only when I build"};
    private static final Object CACHE_LOCK = new Object();
    private static volatile Map<String, PnkFeedClient.FeedEntry> cachedEntries = Collections.emptyMap();
    private static volatile Map<String, Long> cachedAt = Collections.emptyMap();
    private static final Map<String, List<Consumer<PnkFeedClient.FeedEntry>>> inFlightEntries = new HashMap<>();
    private static volatile PnkFeedClient.FeedSnapshot cachedSnapshot, lastFetched;   // lastFetched stays when a kit changes: only its time is read
    private static volatile int cachedInstalledCount = -1;
    private static volatile java.util.Set<String> cachedMine = java.util.Collections.emptySet();   // the library's title IDs, also of games the scan did not see
    private static volatile boolean cachedPendingMigration;
    private static volatile PnkTrust.TrustStatus cachedTrustStatus;
    private static final long ENTRY_CACHE_TTL_MS = 15_000L;
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final List<WeakReference<HomeBar.Item>> syncButtons = new ArrayList<>();
    private static final WeakHashMap<HomeBar.Item, ObjectAnimator> syncSpinners = new WeakHashMap<>();
    private static final AtomicBoolean manualSyncing = new AtomicBoolean();
    private static boolean promptShownThisProcess;
    private static boolean promptActive;

    /** Whether the first-start kit feed prompt is currently on screen. */
    static boolean asking() { return promptActive; }

    /** The setup's last question, for an app that was set up before the setup asked it (shown at most once per process, never stacked over LayoutChoice or SmallerApp). */
    static void offerFeedOnFirstStart(Activity a) {
        if (a == null || a.isFinishing() || a.isDestroyed()) return;
        if (!PeanutsPrefs.setupDone(a)) return;
        if (promptShownThisProcess || promptActive || LayoutChoice.asking() || SmallerApp.asking()) return;
        if (!PnkFeedClient.feedPromptNeeded(a)) return;
        promptShownThisProcess = true;
        promptActive = true;
        new Sheet(a)
                .setTitle("Keep your games up to date?")
                .setMessage("New games and fixes come as small build kits, without an app update: once a day on Wi-Fi, from peanuts-kits on GitHub. Every kit is signed, and the app asks before it changes a game.")
                .setPositiveButton("Look for new kits", (d, w) -> {
                    PnkFeedClient.allowFeed(a, true);
                    KitsAhead.schedule(a);
                    updateSyncButtons();
                    syncPnkFeed(a, null);
                })
                .setNegativeButton("Not now", (d, w) -> {
                    PnkFeedClient.markFeedPromptSeen(a);
                    updateSyncButtons();
                })
                .setOnCancelListener(d -> {
                    PnkFeedClient.markFeedPromptSeen(a);
                    updateSyncButtons();
                })
                .setOnDismissListener(d -> promptActive = false)
                .show();
    }

    /** Updates visibility of every live Home top-right Sync button based on whether automatic feed sync is off. */
    static void updateSyncButtons() {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            UI.post(KitsUi::updateSyncButtons);
            return;
        }
        synchronized (syncButtons) {
            Iterator<WeakReference<HomeBar.Item>> it = syncButtons.iterator();
            while (it.hasNext()) {
                HomeBar.Item b = it.next().get();
                if (b == null || isActivityGone(b.getContext())) {
                    it.remove();
                    continue;
                }
                b.setVisibility(PnkFeedClient.feedAllowed(b.getContext()) ? View.GONE : View.VISIBLE);
            }
        }
    }

    private static boolean isActivityGone(Context c) {
        if (!(c instanceof Activity)) return false;
        Activity a = (Activity) c;
        return a.isFinishing() || a.isDestroyed();
    }

    private static void stopSyncSpinner(HomeBar.Item b, ImageView icon) {
        if (b != null) {
            ObjectAnimator spin = syncSpinners.remove(b);
            if (spin != null) spin.cancel();
            b.setEnabled(true);
        }
        if (icon != null) icon.setRotation(0f);
    }

    /** Home bar button (visible only while automatic feed sync is off): runs an explicit HTTPS kit catalog sync. */
    static View syncButton(Activity a) {
        HomeBar.Item b = HomeBar.item(a, R.drawable.ic_build, "Sync build kits", "Sync build kits", null, null);
        Drawable d = Icons.get(a, "sync", Icons.Ink.NORMAL);
        ImageView icon = (ImageView) b.getChildAt(0);
        if (d != null) icon.setImageDrawable(d);
        android.content.res.Configuration cf = a.getResources().getConfiguration();
        b.word.setVisibility(HomeViews.dock(cf.screenWidthDp, cf.screenHeightDp, cf.smallestScreenWidthDp) ? View.GONE : View.VISIBLE);
        b.word.setText("Sync");
        b.setVisibility(PnkFeedClient.feedAllowed(a) ? View.GONE : View.VISIBLE);
        b.setEnabled(!manualSyncing.get());
        synchronized (syncButtons) {
            syncButtons.add(new WeakReference<>(b));
        }
        b.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override public void onViewAttachedToWindow(View v) {
                v.setVisibility(PnkFeedClient.feedAllowed(v.getContext()) ? View.GONE : View.VISIBLE);
                v.setEnabled(!manualSyncing.get());
            }
            @Override public void onViewDetachedFromWindow(View v) {
                stopSyncSpinner(b, icon);
            }
        });
        b.setOnClickListener(Haptics.on(Haptics.Word.CLICK, v -> startManualSync(a, b, icon)));
        return b;
    }

    private static void startManualSync(Activity a, HomeBar.Item b, ImageView icon) {
        if (a == null || a.isFinishing() || a.isDestroyed()) return;
        if (!manualSyncing.compareAndSet(false, true)) return;
        stopSyncSpinner(b, icon);
        b.setEnabled(false);
        ObjectAnimator spin = ObjectAnimator.ofFloat(icon, "rotation", 0f, 360f);
        spin.setDuration(800L);
        spin.setRepeatCount(ValueAnimator.INFINITE);
        spin.setInterpolator(new LinearInterpolator());
        syncSpinners.put(b, spin);
        spin.start();
        Context app = a.getApplicationContext();
        WeakReference<Activity> aRef = new WeakReference<>(a);
        WeakReference<HomeBar.Item> bRef = new WeakReference<>(b);
        WeakReference<ImageView> iconRef = new WeakReference<>(icon);
        new Thread(() -> {
            PnkFeedClient.FeedSnapshot res = null;
            try {
                res = PnkFeedClient.syncFeedManual(app, null);
            } catch (RuntimeException e) {
                res = new PnkFeedClient.FeedSnapshot(false, "", "", 0L, 0L, Collections.emptyList(),
                        e.getMessage() != null ? e.getMessage() : "Could not reach peanuts-kits.");
            } finally {
                PnkFeedClient.FeedSnapshot snap = res;
                UI.post(() -> {
                    manualSyncing.set(false);
                    stopSyncSpinner(bRef.get(), iconRef.get());
                    synchronized (syncButtons) {
                        Iterator<WeakReference<HomeBar.Item>> it = syncButtons.iterator();
                        while (it.hasNext()) {
                            HomeBar.Item item = it.next().get();
                            if (item == null || isActivityGone(item.getContext())) {
                                it.remove();
                            } else {
                                item.setEnabled(true);
                            }
                        }
                    }
                    if (snap != null && snap.signatureVerified && snap.error == null) {
                        cacheSnapshot(snap);
                        Library.kitsChanged();
                    }
                    Activity act = aRef.get();
                    if (act == null || act.isFinishing() || act.isDestroyed()) return;
                    if (snap != null && snap.signatureVerified && snap.error == null) {
                        int total = snap.entries.size();
                        int ready = 0;
                        int newerApp = 0;
                        for (PnkFeedClient.FeedEntry e : snap.entries) {
                            if (!e.compatible) {
                                newerApp++;
                            } else if (e.hasUpdate || (e.impact == PnkFeedClient.UpdateImpact.FRESH_INSTALL && pnkCanDownload(e))) {
                                ready++;
                            }
                        }
                        StringBuilder msg = new StringBuilder();
                        msg.append("Checked ").append(total).append(total == 1 ? " kit." : " kits.");
                        if (ready > 0) {
                            msg.append(" ").append(ready).append(ready == 1 ? " kit is ready to install or update." : " kits are ready to install or update.");
                        } else {
                            msg.append(" Everything is up to date.");
                        }
                        if (newerApp > 0) {
                            msg.append(" ").append(newerApp).append(newerApp == 1 ? " requires a newer app version." : " require a newer app version.");
                        }
                        new Sheet(act)
                                .setTitle("Build kit catalog synced")
                                .setMessage(msg.toString())
                                .setPositiveButton("OK", null)
                                .setNegativeButton("Enable auto sync", (d, w) -> {
                                    PnkFeedClient.allowFeed(act, true);
                                    KitsAhead.schedule(act);
                                    updateSyncButtons();
                                    Library.kitsChanged();
                                })
                                .show();
                    } else {
                        String err = (snap != null && snap.error != null) ? snap.error : "Could not reach peanuts-kits.";
                        new Sheet(act)
                                .setTitle("Build kit sync failed")
                                .setMessage(err)
                                .setPositiveButton("OK", null)
                                .show();
                    }
                });
            }
        }, "pnk-manual-sync").start();
    }

    static View row(Activity a) {
        PUi.Setting r = new PUi.Setting(a, "", "Build kits", null).chevron(a);
        r.value(cachedRowLine(a));
        r.view.setMinimumHeight(PUi.dp(a, 48));
        r.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> { if (Kits.remote()) sheet(a, () -> r.value(cachedRowLine(a))); else KitsPage.open(a, false); }));
        if (!Kits.remote()) {
            refreshSummaryAsync(a, () -> {
                if (r.view.isAttachedToWindow()) r.value(cachedRowLine(a));
            });
        }
        return r.view;
    }

    /** In-memory row text (zero disk I/O or JSON parsing on the UI thread). */
    private static String cachedRowLine(Activity a) {
        if (!Kits.remote()) {
            PnkFeedClient.FeedSnapshot snap = cachedSnapshot;
            int updates = 0, signed = 0;
            if (snap != null) for (PnkFeedClient.FeedEntry e : snap.entries)
                if (e.hasUpdate && (GameSheet.titleOf(e.titleId) != null || cachedMine.contains(e.titleId))) { if (e.fromFile) signed++; else updates++; }
            String s = updates == 0 ? "" : updates == 1 ? "1 update" : updates + " updates";
            if (signed > 0) s += (s.isEmpty() ? "" : ", and ") + (signed == 1 ? "a signed kit for a file of yours" : signed + " signed kits for files of yours");
            if (!s.isEmpty()) return s;
            return PnkFeedClient.feedAllowed(a) ? "What builds your games, up to date" : "What builds your games. New ones are not looked for";
        }
        if (!Kits.allowed(a)) return "Off, nothing is downloaded";
        String m = PeanutsPrefs.kitsAhead(a);
        if (m.equals("build")) return "Each game's kit when you build it";
        return LABELS[m.equals("all") ? 1 : 0] + (PeanutsPrefs.kitsMobile(a) ? ", on Wi-Fi or mobile data" : ", on Wi-Fi");
    }

    // ---- In-memory .pnk feed cache (zero UI-thread disk/JSON I/O) ----

    static PnkFeedClient.FeedEntry cachedEntry(String titleId) {
        if (titleId == null || titleId.isEmpty()) return null;
        return cachedEntries.get(titleId.toUpperCase(Locale.ROOT));
    }

    static void cacheFeedEntry(String titleId, PnkFeedClient.FeedEntry entry) {
        if (titleId == null || titleId.isEmpty()) return;
        String key = titleId.toUpperCase(Locale.ROOT);
        synchronized (CACHE_LOCK) {
            Map<String, PnkFeedClient.FeedEntry> nextEntries = new HashMap<>(cachedEntries);
            Map<String, Long> nextAt = new HashMap<>(cachedAt);
            if (entry == null) {
                nextEntries.remove(key);
            } else {
                nextEntries.put(key, entry);
            }
            nextAt.put(key, System.currentTimeMillis());
            cachedEntries = Collections.unmodifiableMap(nextEntries);
            cachedAt = Collections.unmodifiableMap(nextAt);
        }
    }

    static void cacheSnapshot(PnkFeedClient.FeedSnapshot snap) {
        if (snap == null) return;
        long now = System.currentTimeMillis();
        Map<String, PnkFeedClient.FeedEntry> nextEntries = new HashMap<>();
        Map<String, Long> nextAt = new HashMap<>();
        for (PnkFeedClient.FeedEntry e : snap.entries) {
            if (e.titleId == null || e.titleId.isEmpty() || "fixes".equalsIgnoreCase(e.titleId)) continue;
            String key = e.titleId.toUpperCase(Locale.ROOT);
            nextEntries.put(key, e);
            nextAt.put(key, now);
        }
        synchronized (CACHE_LOCK) {
            cachedSnapshot = snap;
            lastFetched = snap;
            cachedEntries = Collections.unmodifiableMap(nextEntries);
            cachedAt = Collections.unmodifiableMap(nextAt);
        }
    }

    static void invalidateFeedCache() {
        synchronized (CACHE_LOCK) {
            cachedEntries = Collections.emptyMap();
            cachedAt = Collections.emptyMap();
            cachedSnapshot = null;
            cachedInstalledCount = -1;
            cachedTrustStatus = null;
        }
    }

    private static void refreshSummaryAsync(Activity a, Runnable onDone) {
        Context app = a.getApplicationContext();
        new Thread(() -> {
            PnkFeedClient.FeedSnapshot snap = PnkFeedClient.readCachedSnapshot(app);
            int installed = PnkStore.listInstalled(app).size();
            PnkTrust.TrustStatus trust = PnkTrust.trustStatus(app);
            boolean pendingMig = PnkMigration.hasPendingLegacyMigration(app);
            cacheSnapshot(snap);
            cachedInstalledCount = installed;
            java.util.Set<String> mine = new java.util.HashSet<>();
            for (LibraryScanner.Title t : KitShelf.library(app)) mine.add(t.titleId.toUpperCase(Locale.ROOT));
            cachedMine = mine;
            cachedTrustStatus = trust;
            cachedPendingMigration = pendingMig;
            if (onDone != null) {
                a.runOnUiThread(() -> {
                    if (a.isFinishing() || a.isDestroyed()) return;
                    onDone.run();
                });
            }
        }, "pnk-ui-summary").start();
    }

    /** Coalesces concurrent refreshes for the same titleId off the UI thread and delivers back on the UI thread. */
    static void refreshFeedEntryAsync(Activity a, String titleId, Consumer<PnkFeedClient.FeedEntry> onReady) {
        if (a == null || titleId == null || titleId.isEmpty()) return;
        String key = titleId.toUpperCase(Locale.ROOT);
        Long at;
        PnkFeedClient.FeedEntry existing;
        boolean startWorker = false;
        synchronized (CACHE_LOCK) {
            at = cachedAt.get(key);
            existing = cachedEntries.get(key);
            if (at == null || (System.currentTimeMillis() - at) >= ENTRY_CACHE_TTL_MS) {
                List<Consumer<PnkFeedClient.FeedEntry>> waiters = inFlightEntries.get(key);
                if (waiters == null) {
                    waiters = new ArrayList<>();
                    inFlightEntries.put(key, waiters);
                    startWorker = true;
                }
                if (onReady != null) waiters.add(onReady);
            }
        }
        if (at != null && (System.currentTimeMillis() - at) < ENTRY_CACHE_TTL_MS) {
            if (onReady != null) onReady.accept(existing);
            return;
        }
        if (!startWorker) return;
        Context app = a.getApplicationContext();
        new Thread(() -> {
            PnkFeedClient.FeedEntry entry = PnkFeedClient.entryFor(app, key);
            List<Consumer<PnkFeedClient.FeedEntry>> waiters;
            synchronized (CACHE_LOCK) {
                cacheFeedEntry(key, entry);
                waiters = inFlightEntries.remove(key);
            }
            if (waiters != null && !waiters.isEmpty()) {
                a.runOnUiThread(() -> {
                    if (a.isFinishing() || a.isDestroyed()) return;
                    for (Consumer<PnkFeedClient.FeedEntry> w : waiters) w.accept(entry);
                });
            }
        }, "pnk-entry").start();
    }

    private static void safeDismiss(Activity a, android.app.AlertDialog d) {
        if (d == null || a.isFinishing() || a.isDestroyed()) return;
        try {
            if (d.isShowing()) d.dismiss();
        } catch (IllegalArgumentException ignored) {
        }
    }

    static boolean pnkHasUpdateNotice(PnkFeedClient.FeedEntry e) {
        return e != null && (e.hasUpdate || !e.compatible || e.impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP);
    }

    static boolean pnkHasLibraryNotice(PnkFeedClient.FeedEntry e) {
        return e != null && (pnkHasUpdateNotice(e)
                || (e.impact == PnkFeedClient.UpdateImpact.FRESH_INSTALL && pnkCanDownload(e)));
    }

    static boolean pnkCanDownload(PnkFeedClient.FeedEntry e) {
        return e != null
                && e.compatible
                && e.impact != PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP
                && (e.hasUpdate || e.impact == PnkFeedClient.UpdateImpact.FRESH_INSTALL)
                && e.downloadUrl != null
                && !e.downloadUrl.isEmpty();
    }

    static boolean pnkIsPlayOnly(PnkFeedClient.FeedEntry e) {
        return e != null && (e.impact == PnkFeedClient.UpdateImpact.PLAY_ONLY
                || e.impact == PnkFeedClient.UpdateImpact.META_ONLY);
    }

    static String pnkImpactBadge(PnkFeedClient.FeedEntry e) {
        if (e == null) return null;
        if (!e.compatible || e.impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP) {
            String app = appFor(e);
            return app == null ? "Needs newer app" : "Needs app " + app;
        }
        if (e.fromFile && e.hasUpdate) return "The signed kit is here";
        switch (e.impact) {
            case PLAY_ONLY:
            case META_ONLY:
                return "Update ready, no rebuild";
            case REBUILD_CONTENT:
            case REBUILD_SHADERS:
            case REBUILD_CODE:
                return "Update available, rebuild";
            case FRESH_INSTALL:
                return "Kit available";
            default:
                return null;
        }
    }

    static String pnkImpactDetail(PnkFeedClient.FeedEntry e) {
        if (e == null) return "No kit update found.";
        String ver = (e.version == null || e.version.isEmpty()) ? "New version" : "Version " + e.version;
        if (!e.compatible || e.impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP) {
            String app = appFor(e);
            return app == null ? "Requires a newer app version." : "Requires app version " + app + " or newer.";
        }
        if (e.fromFile && e.hasUpdate) return "You use a kit from a file. The signed one is here now.";
        switch (e.impact) {
            case PLAY_ONLY:
                return ver + " is ready. No rebuild required.";
            case META_ONLY:
                return ver + " updates metadata only. No rebuild required.";
            case REBUILD_SHADERS:
                return ver + " is available. Rebuilding shaders is required.";
            case REBUILD_CODE:
                return ver + " is available. Rebuilding game code is required.";
            case REBUILD_CONTENT:
                return ver + " is available. A rebuild is required.";
            case FRESH_INSTALL:
                return ver + " is available to install.";
            default:
                return "Up to date.";
        }
    }

    /** The release the waiting version needs, or null when the feed does not say */
    private static String appFor(PnkFeedClient.FeedEntry e) {
        PnkFeedClient.KitVersion w = e.waiting();
        return w == null || w.minAppVersion == null || w.minAppVersion.isEmpty() ? null : w.minAppVersion;
    }

    /** Takes the newest signed kit this app can use, with its progress in a dialog; afterInstalled runs once it is in place */
    static void downloadPnkUpdate(Activity a, PnkFeedClient.FeedEntry entry, Runnable afterInstalled) {
        if (a == null || entry == null) return;
        PnkFeedClient.KitVersion v = entry.newest();
        if (!entry.compatible || v == null) {
            new Sheet(a).setTitle("Newer app required")
                    .setMessage(pnkImpactDetail(entry))
                    .setPositiveButton("OK", null)
                    .show();
            return;
        }
        if (!pnkCanDownload(entry)) return;
        if (entry.fromFile) {   // the player's own file is in use: it never goes without a question
            KitShelf.Item i = new KitShelf.Item(false, entry.titleId, entry.name, true);
            i.entry = entry;
            i.have = entry.installedVersion;
            i.next = v.version;
            i.state = KitShelf.State.SIGNED;
            KitAsk.signed(a, i, afterInstalled);
            return;
        }
        String key = "k:" + entry.titleId;
        Sheet.Body box = new Sheet.Body(a);
        box.group(PUi.small(a, entry.name + ", build kit " + v.version));
        TextView line = box.text("");
        android.widget.ProgressBar bar = Strip.card(a);
        bar.setMax(1000);
        box.add(bar, 10);
        android.app.AlertDialog d = new Sheet(a).icon("kit").setTitle("Getting the kit").setView(box)
                .setNegativeButton("Cancel", (x, w) -> { KitWork.Step s = KitWork.of(key); if (s != null) s.stop = true; }).show();
        d.setCanceledOnTouchOutside(false);
        Runnable tick = () -> {
            KitWork.Step s = KitWork.of(key);
            if (s == null) { safeDismiss(a, d); return; }   // another place had asked for the same kit, and it is in place
            if (!s.runs()) return;
            line.setText(s.waiting ? "Next in line" : s.checking ? "Checking the signature" : "Downloading, " + BuildLogBundle.size(s.done) + " of " + BuildLogBundle.size(Math.max(s.total, v.sizeBytes)));
            bar.setProgress(s.permille());
        };
        KitWork.listen(tick);
        d.setOnDismissListener(x -> KitWork.unlisten(tick));
        KitWork.kit(a, entry.titleId, v, e -> {
            if (a.isFinishing() || a.isDestroyed()) return;
            safeDismiss(a, d);
            if (e instanceof KitWork.Stopped) return;
            if (e != null) {
                Feel.refused(a);
                new Sheet(a).setTitle("Kit download failed").setMessage(KitWork.words(e)).setPositiveButton("OK", null).show();
                return;
            }
            Feel.accepted(a);
            Library.rescan(a, () -> { if (!a.isFinishing() && !a.isDestroyed() && afterInstalled != null) afterInstalled.run(); });
        });
        tick.run();
    }

    /** A game's kit was installed, removed or changed: what was read of the feed is read again, and Home with it */
    static void kitChanged() {
        invalidateFeedCache();
        Library.kitsChanged();
    }

    /** When the feed was fetched last, 0 for never */
    static long fetchedAt() { PnkFeedClient.FeedSnapshot s = lastFetched; return s == null ? 0 : s.fetchedAtMs; }

    /**
     * The game sheet's row (GameSheet): which build kit the game builds with and, when its pack was built with an older one, that a newer one is there;
     * a tap shows What's new. null in a bundled APK and for a game with no kit
     */
    static View sheetRow(Activity a, String titleId, String name, java.io.File pack) {
        if (!Kits.remote()) return null;
        String now = Kits.version(a, titleId);
        String mark = Kits.mark(a, titleId, pack);
        if (mark != null) {   // an unsigned kit: no release names it, so no version and no What's new
            PUi.Setting r = new PUi.Setting(a, "", "Build kit", null).value(mark.equals(Kits.MARK)
                    ? "Unsigned kit, not checked by the project" : "Built with an unsigned kit. Allow unsigned build kits is off: rebuild with a signed kit");
            Icons.tile((TextView) r.view.getChildAt(0), "kit");
            return r.view;
        }
        if (now.isEmpty()) return null;
        String built = Kits.keptVersion(pack);
        java.util.List<KitNotes.Version> h = Kits.history(a, titleId);
        String date = h.isEmpty() || !h.get(0).version.equals(now) ? null : day(h.get(0).date);
        String value = !built.isEmpty() && KitNotes.compare(built, now) < 0 ? "Built with " + built + ". Version " + now + " is ready, rebuild to use it."
                : Kits.isUnchecked(a, titleId) ? "Not checked, your own file" : now + (date == null ? "" : ", " + date) + (h.isEmpty() ? "" : ". What's new");
        PUi.Setting r = new PUi.Setting(a, "", "Build kit", null).value(value);
        if (!h.isEmpty()) { r.chevron(a); r.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> history(a, titleId, name, built))); }
        Icons.tile((TextView) r.view.getChildAt(0), "kit");
        return r.view;
    }

    /** What's new in the build kit: the game's versions, newest first, the one its pack was built with marked in use. Three show, the older ones on a tap */
    static void history(Activity a, String titleId, String name, String inUse) {
        java.util.List<KitNotes.Version> h = Kits.history(a, titleId);
        String now = Kits.version(a, titleId);
        Sheet.Body wrap = new Sheet.Body(a);
        wrap.text(name);
        Sheet.Body older = new Sheet.Body(a);
        int n = 0;
        for (KitNotes.Version v : h) {
            String d = day(v.date);
            View e = version(a, v.version + (v.version.equals(inUse) ? ", in use" : v.version.equals(now) && !inUse.isEmpty() && KitNotes.compare(inUse, now) < 0 ? ", ready" : ""),
                    (d == null ? "" : d + ", ") + "since " + v.app, v.notes, false);
            (n++ < SHOWN ? wrap : older).group(e);
        }
        if (n > SHOWN) {
            android.widget.Button more = PUi.button(a, n == SHOWN + 1 ? "Show the older version" : "Show " + (n - SHOWN) + " older versions", PUi.Kind.QUIET, null);
            more.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> {
                more.setVisibility(View.GONE);
                older.setVisibility(View.VISIBLE);
                older.requestFocus();   // a controller goes on reading where the button was
            }));
            more.setLayoutParams(PUi.wrap());
            wrap.add(more, Sheet.NOTE);   // a quiet line of the list above
            older.setVisibility(View.GONE);
            older.setFocusable(true);
            wrap.group(older);
        }
        if (h.isEmpty()) wrap.text("No history for this game's build kit yet.");
        PUi.sheet(a, "What's new in the build kit", wrap).setPositiveButton("Close", null).show();
    }

    private static final int SHOWN = 3;

    /**
     * A version as What's new shows it, of a build kit or a mod kit: its number and the line below it (null: without), where it comes from, then each kind's heading
     * with its sentences, and who made it, once below the sentences of the same people
     */
    static LinearLayout version(Activity a, String title, String below, java.util.List<KitNotes.Note> notes, boolean mod) {
        LinearLayout e = new LinearLayout(a);
        e.setOrientation(LinearLayout.VERTICAL);
        e.setBackground(PUi.round(PUi.col(a, dev.peanuts.app.R.color.pn_tint), PUi.dp(a, 16), 0, 0));
        e.setPadding(PUi.dp(a, 16), PUi.dp(a, 12), PUi.dp(a, 16), PUi.dp(a, 12));
        if (title != null) e.addView(PUi.text(a, title, 15, dev.peanuts.app.R.color.pn_text, 700), PUi.wrap());
        if (below != null) e.addView(PUi.small(a, below), PUi.wrap());
        java.util.List<KitNotes.Note> told = new java.util.ArrayList<>();
        for (KitNotes.Note n : notes) if (n.kind.equals(KitNotes.ABOUT)) PUi.add(e, PUi.text(a, n.text, 15, dev.peanuts.app.R.color.pn_text_2, 400), 3); else told.add(n);
        String kind = "";
        for (int i = 0; i < told.size(); i++) {
            KitNotes.Note n = told.get(i);
            String head = heading(n.kind, mod);
            if (!n.kind.equals(kind) && !head.isEmpty()) PUi.add(e, PUi.text(a, head, 13, dev.peanuts.app.R.color.pn_accent, 700), 8);
            kind = n.kind;
            PUi.add(e, PUi.body(a, n.text), head.isEmpty() ? 8 : 3);
            String by = KitNotes.by(n.authors);
            if (!by.isEmpty() && (i + 1 == told.size() || !told.get(i + 1).authors.equals(n.authors))) PUi.add(e, PUi.small(a, by), 3);
        }
        return e;
    }

    /** A kind's heading; "" for a kind this app does not know: its sentences stand without one */
    private static String heading(String kind, boolean mod) {
        switch (kind) {
            case KitNotes.NEW: return "New";
            case KitNotes.GAME: return "Game version";
            case KitNotes.FIXED: return "Fixed";
            case KitNotes.CHANGED: return "Changed";
            case KitNotes.SHADERS: return "Shaders";
            case KitNotes.NOT: return mod ? "Not in it" : "No longer in it";
            default: return "";
        }
    }

    /** "2026-11-30" as "30 November" (this year) or "30 November 2025" */
    static String day(String iso) {
        try {
            java.time.LocalDate d = java.time.LocalDate.parse(iso);
            String f = d.getYear() == java.time.LocalDate.now().getYear() ? "d MMMM" : "d MMMM yyyy";
            return d.format(java.time.format.DateTimeFormatter.ofPattern(f, java.util.Locale.ENGLISH));
        } catch (RuntimeException e) { return null; }
    }

    /** Settings › App › Updates › Mod kits, in an APK that brings its build kits: downloads of newer mod kits, a check now, and Use a kit file… */
    static View modRow(Activity a) {
        PUi.Setting r = new PUi.Setting(a, "", "Mod kits", null).chevron(a);
        Runnable line = () -> r.value(Kits.allowed(a) ? "Newer ones are downloaded on Wi-Fi" : "Off, nothing is downloaded");
        line.run();
        r.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> modSheet(a, line)));
        return r.view;
    }

    private static void modSheet(Activity a, Runnable changed) {
        Sheet.Body wrap = new Sheet.Body(a);
        wrap.text("A mod kit converts a whole mod, such as CTGP Deluxe, for your version of the game. The app brings mod kits. Newer versions are downloaded "
                + "only when you allow it, and an installed mod changes only when you update it in the game's Mods & Cheats.");
        android.widget.Switch allow = new android.widget.Switch(a);
        allow.setText(PUi.joined("Download mod kits", "From Peanuts Native's releases on GitHub. Off, nothing is downloaded"));
        allow.setChecked(Kits.allowed(a));
        allow.setMinHeight(PUi.dp(a, 48));
        wrap.group(allow);
        TextView state = PUi.body(a, "");
        state.setVisibility(View.GONE);
        wrap.add(state, Sheet.NOTE);
        PUi.Setting check = new PUi.Setting(a, "", "Check now", null).chevron(a);
        Runnable show = () -> { boolean on = Kits.allowed(a); check.view.setEnabled(on); check.view.setAlpha(on ? 1f : 0.4f); };
        Runnable look = () -> {
            state.setText("Checking.");
            state.setVisibility(View.VISIBLE);
            android.content.Context app = a.getApplicationContext();
            new Thread(() -> {
                int before = ModKits.count(app);
                boolean ok = ModKits.refresh(app, s -> android.util.Log.i("peanuts", s));
                boolean more = ModKits.count(app) > before;
                a.runOnUiThread(() -> state.setText(!ok ? "The list of mod kits could not be downloaded. The mod kits on this device stay as they are."
                        : more ? "Checked. There is a newer mod kit. The game's Mods & Cheats shows it." : "Checked. There is no newer mod kit."));
            }, "mod-kits").start();
        };
        check.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> look.run()));
        show.run();
        allow.setOnCheckedChangeListener((x, on) -> {
            Haptics.play(x, Haptics.Word.CLICK);
            boolean now = Kits.allow(a, on);
            KitsAhead.schedule(a);   // off: cancels the checks
            if (now) look.run(); else state.setVisibility(View.GONE);
            show.run(); changed.run();
        });
        Icons.tile((TextView) check.view.getChildAt(0), "update");
        wrap.row(check.view);
        PUi.Setting file = new PUi.Setting(a, "", "Use a kit file…", Haptics.on(Haptics.Word.TICK, v -> KitImportUi.pick(a, null)))
                .value("A mod kit downloaded on another device").chevron(a);
        Icons.tile((TextView) file.view.getChildAt(0), "folder");
        wrap.row(file.view);
        PUi.sheet(a, "Mod kits", wrap).setPositiveButton("Done", null).show();
    }

    private static void sheet(Activity a, Runnable changed) {
        Sheet.Body wrap = new Sheet.Body(a);
        wrap.text("A game's build kit holds its shader list and fixes. Signed .pnk kits are verified against bundled root keys before installation. "
                + "Mod kits, which convert a whole mod such as CTGP Deluxe, stay available separately.");
        android.app.AlertDialog[] dialogRef = new android.app.AlertDialog[1];
        pnkFeedRows(a, wrap, dialogRef, changed);
        Runnable[] after = new Runnable[1];
        if (Kits.remote()) {
            legacyRemoteRows(a, wrap, changed, after);
        } else {
            PUi.Setting file = new PUi.Setting(a, "", "Use a legacy .zip kit", Haptics.on(Haptics.Word.TICK, v -> KitImportUi.pick(a, null)))
                    .value("A legacy .zip kit downloaded on another device").chevron(a);
            file.view.setMinimumHeight(PUi.dp(a, 48));
            Icons.tile((TextView) file.view.getChildAt(0), "folder");
            wrap.row(file.view);
        }
        dialogRef[0] = PUi.sheet(a, "Build kits", wrap).setPositiveButton("Done", null).show();
        if (Kits.remote()) {
            if (KitsAhead.running()) progress(a, after[0]);   // a download goes on: its dialog again, as it is now
        }
    }

    private static void pnkFeedRows(Activity a, Sheet.Body wrap, android.app.AlertDialog[] dialogRef, Runnable changed) {
        android.widget.Switch feedAllow = new android.widget.Switch(a);
        feedAllow.setText(PUi.joined("Allow .pnk kit feed", "Check peanuts-kits releases over HTTPS for signed .pnk updates. Off, nothing is downloaded automatically."));
        feedAllow.setChecked(PnkFeedClient.feedAllowed(a));
        feedAllow.setMinHeight(PUi.dp(a, 48));
        wrap.group(feedAllow);

        TextView feedSummary = PUi.body(a, "");
        wrap.add(feedSummary, Sheet.NOTE);

        TextView trustLine = PUi.small(a, "");
        wrap.add(trustLine, Sheet.NOTE);

        PUi.Setting checkFeed = new PUi.Setting(a, "", "Check now", null).chevron(a);
        checkFeed.view.setMinimumHeight(PUi.dp(a, 48));
        Icons.tile((TextView) checkFeed.view.getChildAt(0), "update");

        PUi.Setting migrate = new PUi.Setting(a, "", "Migrate legacy kits", null).chevron(a)
                .value("Check older kit data. Saves, mods, custom controls, and Mod kits are preserved.");
        migrate.view.setMinimumHeight(PUi.dp(a, 48));
        Icons.tile((TextView) migrate.view.getChildAt(0), "update");
        migrate.view.setVisibility(cachedPendingMigration ? View.VISIBLE : View.GONE);

        Runnable renderCachedPnk = () -> {
            PnkFeedClient.FeedSnapshot snap = cachedSnapshot;
            int installed = cachedInstalledCount;
            feedSummary.setText(snap == null && installed < 0
                    ? "Checking feed status."
                    : formatFeedSummary(snap, Math.max(0, installed)));
            PnkTrust.TrustStatus trust = cachedTrustStatus;
            trustLine.setText(trust == null
                    ? "Trust root: bundled."
                    : formatTrustStatus(trust));
            boolean on = PnkFeedClient.feedAllowed(a);
            checkFeed.view.setEnabled(on);
            checkFeed.view.setAlpha(on ? 1f : 0.4f);
            migrate.view.setVisibility(cachedPendingMigration ? View.VISIBLE : View.GONE);
        };

        Runnable refreshPnk = () -> {
            renderCachedPnk.run();
            refreshSummaryAsync(a, () -> {
                if (dialogRef[0] != null && !dialogRef[0].isShowing()) return;
                renderCachedPnk.run();
                changed.run();
            });
        };
        refreshPnk.run();

        feedAllow.setOnCheckedChangeListener((x, on) -> {
            Haptics.play(x, Haptics.Word.CLICK);
            PnkFeedClient.allowFeed(a, on);
            KitsAhead.schedule(a);
            updateSyncButtons();
            renderCachedPnk.run();
            changed.run();
            if (on) {
                syncPnkFeed(a, () -> {
                    refreshPnk.run();
                    changed.run();
                });
            }
        });

        checkFeed.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> syncPnkFeed(a, () -> {
            refreshPnk.run();
            changed.run();
        })));
        wrap.row(checkFeed.view);

        PUi.Setting importPnk = new PUi.Setting(a, "", "Import .pnk file",
                Haptics.on(Haptics.Word.TICK, v -> KitImportUi.pickPnk(a, null, () -> {
                    invalidateFeedCache();
                    refreshPnk.run();
                    changed.run();
                })))
                .value("Install a signed or local .pnk kit file from storage").chevron(a);
        importPnk.view.setMinimumHeight(PUi.dp(a, 48));
        Icons.tile((TextView) importPnk.view.getChildAt(0), "folder");
        wrap.row(importPnk.view);

        migrate.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> runMigration(a, () -> {
            invalidateFeedCache();
            refreshPnk.run();
            changed.run();
        })));
        wrap.row(migrate.view);
    }

    private static String formatFeedSummary(PnkFeedClient.FeedSnapshot snap, int installedCount) {
        int playOnly = 0;
        int rebuild = 0;
        int newerApp = 0;
        if (snap != null) {
            for (PnkFeedClient.FeedEntry e : snap.entries) {
                if (!e.compatible || e.impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP) {
                    newerApp++;
                } else if (e.hasUpdate) {
                    if (pnkIsPlayOnly(e)) playOnly++;
                    else rebuild++;
                }
            }
        }
        StringBuilder sb = new StringBuilder();
        if (snap != null && snap.feedSerial > 0) sb.append("Feed serial ").append(snap.feedSerial);
        else sb.append("No feed cached yet");
        if (snap != null && snap.fetchedAtMs > 0) sb.append(", checked ").append(formatTimestamp(snap.fetchedAtMs));
        sb.append(". ").append(installedCount).append(installedCount == 1 ? " kit installed." : " kits installed.");
        int totalUpdates = playOnly + rebuild;
        if (totalUpdates > 0) {
            sb.append(" ").append(totalUpdates).append(totalUpdates == 1 ? " update available" : " updates available");
            sb.append(" (").append(playOnly).append(" play only, ").append(rebuild).append(" rebuild).");
        }
        if (newerApp > 0) {
            sb.append(" ").append(newerApp).append(newerApp == 1 ? " requires newer app." : " require newer app.");
        }
        if (snap != null && snap.error != null && !snap.error.isEmpty()) {
            sb.append(" Last check note: ").append(snap.error);
        }
        return sb.toString();
    }

    private static String formatTrustStatus(PnkTrust.TrustStatus st) {
        String key = (st.rootKeyId == null || st.rootKeyId.isEmpty()) ? "bundled" : st.rootKeyId;
        if (key.length() > 16) key = key.substring(0, 16);
        String line = "Trust root: " + key + ", delegations serial " + st.delegationsSerial + ", revocations serial " + st.revocationsSerial + ".";
        if (st.lastError != null && !st.lastError.isEmpty()) {
            line = line + " Note: " + st.lastError;
        }
        return line;
    }

    private static String formatTimestamp(long ms) {
        try {
            return DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT, Locale.getDefault()).format(new Date(ms));
        } catch (RuntimeException e) {
            return String.valueOf(ms);
        }
    }

    private static void syncPnkFeed(Activity a, Runnable onDone) {
        AtomicBoolean cancelled = new AtomicBoolean(false);
        android.app.AlertDialog d = new Sheet(a)
                .setTitle("Checking kit feed")
                .setMessage("Contacting the signed .pnk kit feed.")
                .setNegativeButton("Cancel", (x, w) -> cancelled.set(true))
                .setOnCancelListener(x -> cancelled.set(true))
                .show();
        Context app = a.getApplicationContext();
        new Thread(() -> {
            PnkFeedClient.FeedSnapshot snap = PnkFeedClient.syncFeed(app, new PnkFeedClient.Progress() {
                @Override public void at(long done, long total) {
                    a.runOnUiThread(() -> {
                        if (a.isFinishing() || a.isDestroyed() || !d.isShowing()) return;
                        String msg = total > 0
                                ? "Downloaded " + BuildLogBundle.size(done) + " of " + BuildLogBundle.size(total) + "."
                                : "Downloaded " + BuildLogBundle.size(done) + ".";
                        Sheet.message(d, msg);
                    });
                }

                @Override public boolean stopped() {
                    return cancelled.get();
                }
            });
            if (snap.signatureVerified) {
                cacheSnapshot(snap);
            } else {
                invalidateFeedCache();
            }
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                safeDismiss(a, d);
                if (cancelled.get()) return;
                Library.kitsChanged();
                if (snap.signatureVerified && snap.error == null) {
                    Toasts.makeText(a, "Kit feed updated (serial " + snap.feedSerial + ").", Toast.LENGTH_SHORT).show();
                } else {
                    new Sheet(a).setTitle("Kit feed check")
                            .setMessage(snap.error != null ? snap.error : "The feed could not be verified.")
                            .setPositiveButton("OK", null)
                            .show();
                }
                if (onDone != null) onDone.run();
            });
        }, "pnk-feed-sync").start();
    }

    private static void runMigration(Activity a, Runnable onDone) {
        AtomicBoolean cancelled = new AtomicBoolean(false);
        android.app.AlertDialog d = new Sheet(a)
                .setTitle("Migrating legacy kits")
                .setMessage("Checking legacy kit entries. Saves, mods, custom controls, and Mod kits stay untouched.")
                .setNegativeButton("Cancel", (x, w) -> cancelled.set(true))
                .setOnCancelListener(x -> cancelled.set(true))
                .show();
        Context app = a.getApplicationContext();
        new Thread(() -> {
            PnkMigration.MigrationSummary sum = PnkMigration.migrateLegacyIfNeeded(app, new PnkFeedClient.Progress() {
                @Override public void at(long done, long total) {
                    a.runOnUiThread(() -> {
                        if (a.isFinishing() || a.isDestroyed() || !d.isShowing()) return;
                        Sheet.message(d, "Checked " + done + " of " + total + " legacy kit entries.");
                    });
                }

                @Override public boolean stopped() {
                    return cancelled.get();
                }
            });
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                safeDismiss(a, d);
                Library.kitsChanged();
                String msg = sum.detail + " Saves, mods, custom controls, and Mod kits were kept untouched.";
                new Sheet(a).setTitle("Legacy kit migration")
                        .setMessage(msg)
                        .setPositiveButton("OK", null)
                        .show();
                if (onDone != null) onDone.run();
            });
        }, "pnk-migrate").start();
    }

    private static void legacyRemoteRows(Activity a, Sheet.Body wrap, Runnable changed, Runnable[] after) {
        android.widget.Switch allow = new android.widget.Switch(a);
        allow.setText(PUi.joined("Download build kits", "From Peanuts Native's releases on GitHub. Off, nothing is downloaded, and a game builds only with a kit already here or a kit file"));
        allow.setChecked(Kits.allowed(a));
        allow.setMinHeight(PUi.dp(a, 48));
        wrap.group(allow);
        long[] every = Kits.status(a, Kits.all(a));
        String[] hints = {"The games in your library, kept up to date", "All " + every[1] + " games, " + BuildLogBundle.size(every[3]) + " once", "A game's kit downloads when you build it"};
        android.widget.RadioGroup g = new android.widget.RadioGroup(a);
        String cur = PeanutsPrefs.kitsAhead(a);
        for (int i = 0; i < MODES.length; i++) {
            android.widget.RadioButton rb = new android.widget.RadioButton(a);
            rb.setId(View.generateViewId());
            rb.setText(PUi.joined(LABELS[i], hints[i]));
            rb.setMinHeight(PUi.dp(a, 48));
            rb.setTag(MODES[i]);
            g.addView(rb);
            if (MODES[i].equals(cur)) rb.setChecked(true);
        }
        wrap.group(g);
        android.widget.Switch mobile = new android.widget.Switch(a);
        mobile.setText("Use mobile data");
        mobile.setChecked(PeanutsPrefs.kitsMobile(a));
        mobile.setMinHeight(PUi.dp(a, 48));
        wrap.group(mobile);
        TextView state = PUi.body(a, "");
        wrap.add(state, Sheet.NOTE);
        PUi.Setting check = new PUi.Setting(a, "", "Check legacy kits", Haptics.on(Haptics.Word.TICK, v -> { KitsAhead.now(a); download(a, after[0]); })).chevron(a);
        check.view.setMinimumHeight(PUi.dp(a, 48));
        Runnable show = () -> {
            boolean on = Kits.allowed(a);
            Collection<String> want = KitsAhead.wanted(a);
            long[] s = Kits.status(a, want);
            state.setText(!on ? "Nothing is downloaded until you turn on Download build kits." : PeanutsPrefs.kitsAhead(a).equals("build") || s[1] == 0 ? ""
                    : s[0] == 0 ? "None of these " + s[1] + " build kits is on this phone yet." : s[0] + " of " + s[1] + " build kits on this phone, " + BuildLogBundle.size(s[2]) + ".");
            state.setVisibility(state.length() == 0 ? View.GONE : View.VISIBLE);
            for (int i = 0; i < g.getChildCount(); i++) g.getChildAt(i).setEnabled(on);
            boolean ahead = on && !PeanutsPrefs.kitsAhead(a).equals("build");   // Only when I build: nothing to download now
            mobile.setEnabled(ahead);
            check.view.setEnabled(ahead);
            check.view.setAlpha(ahead ? 1f : 0.4f);
        };
        after[0] = () -> { show.run(); changed.run(); };
        show.run();
        allow.setOnCheckedChangeListener((x, on) -> {
            Haptics.play(x, Haptics.Word.CLICK);
            if (Kits.allow(a, on)) { KitsAhead.schedule(a); KitsAhead.now(a); if (!PeanutsPrefs.kitsAhead(a).equals("build")) download(a, after[0]); }
            else KitsAhead.schedule(a);   // off: schedule cancels the checks, and a run stops before its next kit (Kits.ahead)
            show.run(); changed.run();
        });
        g.setOnCheckedChangeListener((x, id) -> {
            View v = g.findViewById(id);
            if (v == null) return;
            Haptics.play(v, Haptics.Word.CLICK);
            PeanutsPrefs.kitsAhead(a, (String) v.getTag());
            KitsAhead.schedule(a);
            KitsAhead.now(a);
            if (v.getTag().equals("build")) KitsAhead.stop(a); else download(a, after[0]);
            show.run(); changed.run();
        });
        mobile.setOnCheckedChangeListener((x, on) -> {
            Haptics.play(x, Haptics.Word.CLICK);
            PeanutsPrefs.kitsMobile(a, on);
            KitsAhead.schedule(a);
            KitsAhead.now(a);
            if (on) download(a, after[0]);   // off: a run goes on only on Wi-Fi from its next kit (KitsAhead's network)
            show.run(); changed.run();
        });
        Icons.tile((TextView) check.view.getChildAt(0), "update");
        wrap.row(check.view);
        PUi.Setting file = new PUi.Setting(a, "", "Use a kit file…", Haptics.on(Haptics.Word.TICK, v -> KitImportUi.pick(a, show)))
                .value("A .pnk or .zip kit downloaded on another device").chevron(a);
        file.view.setMinimumHeight(PUi.dp(a, 48));
        Icons.tile((TextView) file.view.getChildAt(0), "folder");
        wrap.row(file.view);
        if (Kits.uncheckedCount(a) > 0) {
            PUi.Setting stop = new PUi.Setting(a, "", "Stop using kit files that are not checked", null).chevron(a)
                    .value(Kits.uncheckedCount(a) == 1 ? "1 game builds with one" : Kits.uncheckedCount(a) + " games build with one");
            stop.view.setMinimumHeight(PUi.dp(a, 48));
            Icons.tile((TextView) stop.view.getChildAt(0), "close");
            stop.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> { Kits.removeUnchecked(a); stop.view.setVisibility(View.GONE); show.run(); }));
            wrap.row(stop.view);
        }
        unsignedRows(a, wrap, changed);
    }

    /** Allow unsigned build kits' words: what it means, under the switch and in the question before it turns on */
    static final String UNSIGNED_WARNING = "An unsigned build kit is a kit file no Peanuts Native release names, from someone else or made by you. The project has not checked it. "
            + "It can make that game build or play wrongly. It cannot bring code or code patches, but it can change where the app's own hooks sit in that game's code, "
            + "for that game only. Each kit file asks before it is used, "
            + "and games that use one say Unsigned kit on their card, their page and in their logs.";

    /**
     * Allow unsigned build kits (BUILD-KITS.md, "Unsigned kits"): off by default; on asks once more with the warning. Off again deletes nothing: the kits stay,
     * unused. Remove unsigned kits when there are any. Only here and in Use a kit file…'s question: the control interface has no way to either
     */
    private static void unsignedRows(Activity a, Sheet.Body wrap, Runnable changed) {
        android.widget.Switch sw = new android.widget.Switch(a);
        sw.setText(PUi.joined("Allow unsigned build kits", "Off: only kits a release names. " + UNSIGNED_WARNING));
        sw.setChecked(Kits.unsignedAllowed(a));
        sw.setMinHeight(PUi.dp(a, 48));
        wrap.group(sw);
        java.util.List<String> games = Kits.unsignedGames(a);
        PUi.Setting remove = new PUi.Setting(a, "", "Remove unsigned kits", null).chevron(a)
                .value(games.size() == 1 ? "1 game has one" : games.size() + " games have one");
        Icons.tile((TextView) remove.view.getChildAt(0), "close");
        remove.view.setVisibility(games.isEmpty() ? View.GONE : View.VISIBLE);
        remove.view.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> new Sheet(a).setTitle("Remove unsigned kits?")
                .setMessage("Games that build with one take their signed kit again. A game only an unsigned kit adds is no longer listed from the next start. Builds stay.")
                .setPositiveButton("Remove", (d, w) -> { Kits.removeUnsigned(a); remove.view.setVisibility(View.GONE); changed.run(); Library.kitsChanged(); })
                .setNegativeButton("Cancel", null).show()));
        wrap.row(remove.view);
        boolean[] quiet = {false};
        sw.setOnCheckedChangeListener((x, on) -> {
            if (quiet[0]) return;
            Haptics.play(x, Haptics.Word.CLICK);
            if (!on) {
                Kits.allowUnsigned(a, false);
                if (!Kits.unsignedGames(a).isEmpty())
                    new Sheet(a).setTitle("Unsigned build kits off")
                            .setMessage("The unsigned kits stay on this phone, unused. Games that built with one need a signed kit: rebuild them. A game only an unsigned kit "
                                    + "adds is not supported from the next start of the app.").setPositiveButton("OK", null).show();
                changed.run();
                Library.kitsChanged();
                return;
            }
            new Sheet(a).setTitle("Allow unsigned build kits?").setMessage(UNSIGNED_WARNING)
                    .setPositiveButton("Allow", (d, w) -> { Kits.allowUnsigned(a, true); changed.run(); Library.kitsChanged(); })
                    .setNegativeButton("Cancel", null)
                    .setOnDismissListener(d -> { quiet[0] = true; sw.setChecked(Kits.unsignedAllowed(a)); quiet[0] = false; })
                    .show();
        });
    }

    /** The player's download (KitsAhead.start; the run going on when there is one), in its dialog; after (or null): when the dialog closes. Every tap that starts
     * kit downloads comes here (this sheet, SmallerApp's yes); the daily check and a library scan stay in the background */
    static void download(Activity a, Runnable after) {
        KitsAhead.start(a, false);
        progress(a, after);
    }

    private static android.app.AlertDialog shown;   // the download's dialog while it shows: one at a time

    /**
     * The download as it is: the kits on the phone of the kits wanted, their megabytes, the game whose kit downloads now. Hide leaves it running (Build kits
     * shows it again while it runs), Cancel stops it. At its end what came, or what stopped it and the way on. after: when it closes
     */
    static void progress(Activity a, Runnable after) {
        if (shown != null && shown.isShowing() && shown.getWindow().getDecorView().isAttachedToWindow()) return;   // (not one of an activity Android made again)
        Sheet.Body box = new Sheet.Body(a);
        TextView head = box.text("");
        head.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        android.widget.ProgressBar bar = PUi.progress(a);
        bar.setMax(1000);
        box.group(bar);
        TextView amount = box.note(""), game = box.note("");
        android.app.AlertDialog d = PUi.sheet(a, "Downloading build kits", box).setPositiveButton("Hide", null).setNegativeButton("Cancel", null).show();
        shown = d;
        android.widget.Button yes = d.getButton(android.app.AlertDialog.BUTTON_POSITIVE), no = d.getButton(android.app.AlertDialog.BUTTON_NEGATIVE);
        Runnable[] fill = new Runnable[1];
        fill[0] = () -> {
            Kits.Tally t = KitsAhead.run();
            if (a.isDestroyed() || t == null) { KitsAhead.unlisten(fill[0]); return; }
            boolean on = t.end == null;
            Sheet.title(d, on ? "Downloading build kits" : "Build kits");
            amount.setVisibility(on && t.of > 0 ? View.VISIBLE : View.GONE);
            game.setVisibility(on && t.now != null ? View.VISIBLE : View.GONE);
            bar.setIndeterminate(on && t.of == 0);
            bar.setProgress(t.permille());
            bar.setVisibility(on || t.end != Kits.Tally.End.OFF && t.of > 0 ? View.VISIBLE : View.GONE);
            if (on) {
                head.setText(t.stop ? "Stopping." : t.of == 0 ? "Checking which build kits are missing." : t.have + " of " + t.of + " build kits on this phone");
                amount.setText(BuildLogBundle.size(t.bytes()) + " of " + BuildLogBundle.size(t.ofBytes));
                if (t.now != null) game.setText("Downloading " + Upstream.profiles().getOrDefault(t.now, t.now));
                button(yes, "Hide", d::dismiss);
                button(no, "Cancel", t.stop ? null : () -> { KitsAhead.stop(a); fill[0].run(); });
            } else {
                long[] s = t.of > 0 ? new long[] {t.have, t.of, t.haveBytes, t.ofBytes} : Kits.status(a, KitsAhead.wanted(a));
                String here = s[0] + " of " + s[1] + " build kits are on this phone.";
                Runnable again = () -> { KitsAhead.start(a, false); fill[0].run(); };
                switch (t.end) {
                    case ALL:
                        head.setText(s[1] == 0 ? "None of your games has a build kit to download yet." : "All " + s[1] + " build kits are on this phone (" + BuildLogBundle.size(s[2]) + ").");
                        button(yes, "Done", d::dismiss); button(no, null, null);
                        break;
                    case METERED:
                        head.setText("There is no Wi-Fi, and Use mobile data is off, so the build kits wait for Wi-Fi. " + here);
                        button(yes, "Use mobile data this time", () -> { KitsAhead.start(a, true); fill[0].run(); });
                        button(no, "Wait for Wi-Fi", () -> { KitsAhead.now(a); d.dismiss(); });
                        break;
                    case OFFLINE:
                        head.setText("GitHub could not be reached, so nothing more was downloaded. Check the connection, then try again. " + here);
                        button(yes, "Try again", again); button(no, "Close", d::dismiss);
                        break;
                    case STOPPED:
                        head.setText("Stopped. " + here + " The one that was downloading was not kept.");
                        button(yes, "Go on", again); button(no, "Close", d::dismiss);
                        break;
                    case SPACE:
                        head.setText("Not enough space: the kits need " + BuildLogBundle.size(t.ofBytes - t.haveBytes) + " more. " + here);
                        button(yes, "Close", d::dismiss); button(no, null, null);
                        break;
                    case OFF:
                        head.setText("Download build kits is off, so nothing is downloaded.");
                        button(yes, "Close", d::dismiss); button(no, null, null);
                        break;
                    default:
                        head.setText((t.failed == 1 ? "1 build kit" : t.failed + " build kits") + " could not be downloaded. " + here);
                        button(yes, "Retry", again); button(no, "Close", d::dismiss);
                        break;
                }
            }
            View f = d.getCurrentFocus();
            if (f == null || !f.isShown() || !f.isEnabled()) yes.requestFocus();   // a controller keeps a button to press
        };
        KitsAhead.listen(fill[0]);
        d.setOnDismissListener(x -> { KitsAhead.unlisten(fill[0]); if (shown == d) shown = null; if (after != null) after.run(); });
        fill[0].run();
    }

    /** One of the dialog's buttons as the state wants it: its word and what it does; label null: hidden, r null: shown, not pressable */
    private static void button(android.widget.Button b, String label, Runnable r) {
        b.setVisibility(label == null ? View.GONE : View.VISIBLE);
        if (label != null) b.setText(label);
        b.setEnabled(r != null);
        b.setOnClickListener(r == null ? null : Haptics.on(Haptics.Word.TICK, v -> r.run()));
    }
}
