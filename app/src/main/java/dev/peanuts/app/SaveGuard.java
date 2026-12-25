package dev.peanuts.app;

import android.app.Activity;
import android.content.Context;
import android.os.FileObserver;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.stream.Stream;

/**
 * Save guard (the quick menu's Peanuts tab, Save timeline): a backup each time the game saves, for a game whose own saving is not stable yet. The host writes a save
 * only at the game's Commit, by a swap journalled beside the save (SaveStore.pending: the .pend markers and the set file, named after the save), so a change
 * in the save's parent folder to a name that starts with the save's is a save. QUIET_MS after the last such change (and at least MIN_GAP_MS after the last
 * guard backup, for a game that saves every few seconds) the save is copied as the game menu's Back up the save copies it (SaveStore.backupRunning, under this
 * process's lock: InGamePanel.backup), named "<time>-guard" in the backups folder Restore saves reads, so a guard backup comes back the usual way. Only the
 * newest KEEP guard backups are kept, and a save that holds what its newest backup holds makes none (a Commit that changed nothing would push the older ones out); a backup the player made is never touched. It never fills the storage the game saves to: without room for two copies
 * of the save and SPARE_BYTES it skips. One backup at a time with the game menu's (InGamePanel.backingUp). Off by default, per game.
 * <p>
 * Watching starts once the game's start has locked its save (GameActivity, after saveDir), again when its screen is made anew (InGamePeanuts.attach) and
 * when the switch is turned on; a preparation boot locks no save, so it is never guarded.
 */
final class SaveGuard {
    private SaveGuard() {}

    static final int KEEP = 10;
    static final String SUFFIX = "-guard";
    static final long QUIET_MS = 3000, MIN_GAP_MS = 60_000;
    static final long SPARE_BYTES = 256L << 20;
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static FileObserver watch;
    private static File watched;
    private static int thisSession;
    private static long lastAt, triedAt;   // the last guard backup, and the last look at the save (also one that failed or found nothing new)
    private static String problem;
    private static Activity act;
    private static Runnable changed;
    private static android.graphics.Bitmap shot;   // the game when it saved, for the Save timeline (SaveBack)
    private static long shotAt;

    static boolean on(Context c, String titleId) { return c.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE).getBoolean("guard_" + titleId, false); }

    static void on(Activity a, String titleId, boolean on) {
        a.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE).edit().putBoolean("guard_" + titleId, on).apply();
        if (on) start(a); else stop(a);
    }

    static int thisSession() { return thisSession; }
    static long lastAt() { return lastAt; }
    /** Why the last guard backup did not finish (the tab's line), null when it did or none was tried */
    static String problem() { return problem; }

    /** The tab's line again after a backup */
    static void listen(Runnable r) { changed = r; }

    /** The save's folder watched, when the switch is on for this game and its save is locked (UI thread) */
    static void start(Activity a) {
        act = a;
        String tid = String.valueOf(a.getIntent().getStringExtra("title_id"));
        File save = GameActivity.runSave();
        if (!on(a, tid) || save == null || save.getParentFile() == null) return;
        if (watch != null && save.equals(watched)) return;   // the same save: the screen made anew
        if (watch != null) { watch.stopWatching(); thisSession = 0; lastAt = triedAt = 0; problem = null; }   // another game's save in this process
        watched = save;
        String name = save.getName();
        watch = new FileObserver(save.getParentFile(), FileObserver.MOVED_TO | FileObserver.CREATE | FileObserver.CLOSE_WRITE | FileObserver.DELETE) {
            @Override public void onEvent(int event, String path) {
                if (path != null && path.startsWith(name)) UI.post(SaveGuard::saved);
            }
        };
        watch.startWatching();
    }

    /** The switch turned off, or this screen went (a newer screen of the game keeps the watch) */
    static void stop(Activity a) {
        if (act != a) return;
        if (watch != null) { watch.stopWatching(); watch = null; watched = null; }
        UI.removeCallbacks(BACKUP);
    }

    /** The game wrote its save: a backup once it has been quiet for QUIET_MS, and not sooner than MIN_GAP_MS after the last one */
    private static void saved() {
        if (watch == null) return;
        if (SystemClock.elapsedRealtime() - shotAt > 1000 && act instanceof GameActivity) {   // one save is several changes in the folder
            shotAt = SystemClock.elapsedRealtime();
            ((GameActivity) act).look(SaveBack.PICTURE_SIDE, b -> { if (b != null) shot = b; });
        }
        UI.removeCallbacks(BACKUP);
        long wait = triedAt == 0 ? QUIET_MS : Math.max(QUIET_MS, triedAt + MIN_GAP_MS - SystemClock.elapsedRealtime());
        UI.postDelayed(BACKUP, wait);
    }

    private static final Runnable BACKUP = () -> {
        Activity a = act;
        File save = GameActivity.runSave();
        if (a == null || save == null || !save.equals(watched)) return;
        if (InGamePanel.backingUp) { UI.postDelayed(SaveGuard.BACKUP, QUIET_MS); return; }   // the game menu's backup runs: after it
        InGamePanel.backingUp = true;
        File to = SaveUi.target(a, InGamePanel.game(a));
        String id = String.valueOf(a.getIntent().getStringExtra("title_id"));
        android.graphics.Bitmap picture = shot;
        shot = null;
        new Thread(() -> {
            SaveStore.Backup b = null;
            String err = null, why = null;
            long need = size(save) * 2 + SPARE_BYTES, free = usable(to);
            boolean same = SaveStore.backedUp(save, to);
            if (same) {   // nothing new in it: nothing to do, and nothing to say
            } else if (free >= 0 && free < need) {
                err = "not enough free space: " + free + " bytes free, " + need + " wanted";
                why = "there is not enough free space for a copy of the save.";
            } else {
                for (int i = 0; i < 3 && b == null; i++) {
                    try { b = SaveStore.backupRunning(save, to, SaveUi.stamp() + SUFFIX); err = null; }
                    catch (IOException | RuntimeException e) {
                        err = String.valueOf(e.getMessage());
                        if (err.contains("no save folder")) break;
                        try { Thread.sleep(400); } catch (InterruptedException ie) { break; }   // the game saved again during the copy (it only reads): again
                    }
                }
                if (b == null) why = err != null && err.contains("changed while") ? "the game kept saving while it was copied. It is tried again at its next save." : "the save was only read, never changed.";
            }
            if (b != null) {
                SaveBack.picture(a, id, b.name, picture);
                for (String gone : prune(to, b.user, SaveBack.kept(a, id))) SaveBack.forget(a, id, gone);
                Native.note("save guard: the game saved, backed up (" + b.files + " files, " + b.bytes + " bytes)");
            } else if (!same) {
                Native.note("[RED] [peanuts] save guard: " + err);
            }
            boolean done = b != null;
            String note = why;
            UI.post(() -> {
                InGamePanel.backingUp = false;
                triedAt = SystemClock.elapsedRealtime();   // a failed try also waits MIN_GAP_MS: no retry storm on a full storage
                if (done) { thisSession++; lastAt = triedAt; }
                problem = done ? null : note;
                if (changed != null) changed.run();
            });
        }, "peanuts-save-guard").start();
    };

    /** The save's bytes (its device part beside it too); 0 when it cannot be read */
    static long size(File save) {
        long n = 0;
        for (File f : new File[] {save, new File(save.getPath() + SaveStore.DEVICE_SUFFIX)}) {
            if (!f.exists()) continue;
            try (Stream<Path> s = Files.walk(f.toPath())) {
                n += s.filter(Files::isRegularFile).mapToLong(p -> p.toFile().length()).sum();
            } catch (IOException | RuntimeException e) { /* counted as far as read */ }
        }
        return n;
    }

    /** The free bytes where the backups go (its nearest folder that exists); -1 unknown */
    private static long usable(File dir) {
        for (File d = dir; d != null; d = d.getParentFile()) if (d.isDirectory()) return d.getUsableSpace();
        return -1;
    }

    /** The newest KEEP guard backups of this user's save stay (the users' backups share the folder); older guard backups go, their names returned (the player's own backups and those kept for good never) */
    static List<String> prune(File dir, String user, java.util.Set<String> kept) {
        List<String> gone = new ArrayList<>();
        List<SaveStore.Backup> guard = new ArrayList<>();
        for (SaveStore.Backup b : SaveStore.list(dir)) if (b.name.endsWith(SUFFIX) && b.user.equals(user) && !kept.contains(b.name)) guard.add(b);   // newest first
        for (int i = KEEP; i < guard.size(); i++) {
            File d = guard.get(i).dir;
            SaveStore.deleteTree(d);
            new File(d.getParentFile(), d.getName() + SaveStore.MANIFEST).delete();
            gone.add(d.getName());
        }
        return gone;
    }
}
