package dev.peanuts.app;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Bitmap;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

import dev.peanuts.ingame.SaveTimeline;

/**
 * The app's side of the Save timeline (dev.peanuts.ingame.SaveTimeline, the quick menu's Peanuts tab): the running save's backups with the game's picture of that
 * moment (SaveGuard takes both), and the way back to one. A running game holds its save, so going back leaves a request in a file and starts the game again: the
 * new process carries it out before it opens the save (GameActivity.saveDir), through SaveStore.restore, which backs the save up first, checks each file and
 * survives a stop at any point. A request counts once and for FRESH_MS only: it is deleted before anything else happens, so no later start goes back again.
 */
final class SaveBack {
    private SaveBack() {}

    static final long FRESH_MS = 120_000;
    static final int PICTURE_SIDE = 640;

    private static File request(Context c) { return new File(c.getFilesDir(), "save-back.txt"); }
    private static File pictures(Context c, String id) { return new File(c.getFilesDir(), "save-pictures/" + (EditorBackdrop.titleId(id) ? id.toUpperCase(Locale.ROOT) : "other")); }
    private static SharedPreferences prefs(Context c) { return c.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE); }

    /** The backups the player keeps for good: SaveGuard.prune leaves them */
    static Set<String> kept(Context c, String id) { return new HashSet<>(prefs(c).getStringSet("save_keep_" + id, java.util.Collections.emptySet())); }
    static void keep(Context c, String id, String name, boolean on) {
        Set<String> s = kept(c, id);
        if (on) s.add(name); else s.remove(name);
        prefs(c).edit().putStringSet("save_keep_" + id, s).apply();
    }

    /** The game's picture for a backup (off the UI thread); it stays in the app's own storage, out of the gallery */
    static void picture(Context c, String id, String name, Bitmap b) {
        File f = new File(pictures(c, id), name + ".jpg");
        if (b == null || !f.getParentFile().isDirectory() && !f.getParentFile().mkdirs()) return;
        try (FileOutputStream out = new FileOutputStream(f)) {
            if (!b.compress(Bitmap.CompressFormat.JPEG, 82, out)) throw new IOException("not written");
        } catch (IOException e) { f.delete(); }
    }
    static void forget(Context c, String id, String name) { new File(pictures(c, id), name + ".jpg").delete(); }

    /** The backups of the save this game runs on, newest first (off the UI thread): another user's or another save folder's are not offered */
    static List<SaveTimeline.Save> list(Activity a, String id) {
        List<SaveTimeline.Save> out = new ArrayList<>();
        File save = GameActivity.runSave();
        if (save == null) return out;
        Set<String> kept = kept(a, id);
        for (SaveStore.Backup b : SaveStore.list(SaveUi.target(a, InGamePanel.game(a)))) {
            if (b.source.isEmpty() || !SaveStore.same(new File(b.source), save)) continue;
            out.add(new SaveTimeline.Save(b.name, new File(pictures(a, id), b.name + ".jpg"), kept.contains(b.name)));
        }
        return out;
    }

    /** Starts the game again on this backup; what stands in the way, null when it is on its way */
    static String go(Activity a, String name) {
        File save = GameActivity.runSave();
        if (save == null) return "This game has no save open.";
        if (InGamePanel.backingUp || SaveStore.pending(save)) return "The game is saving right now. Try again in a moment.";
        File from = new File(SaveUi.target(a, InGamePanel.game(a)), name), to = request(a), tmp = new File(to.getPath() + ".tmp");
        String why = SaveStore.refuseSource(from, save);
        if (why != null || !from.isDirectory()) return "This save is not there any more.";
        try {
            Files.write(tmp.toPath(), String.join("\n", from.getAbsolutePath(), save.getAbsolutePath(), String.valueOf(System.currentTimeMillis())).getBytes(StandardCharsets.UTF_8));
            if (!tmp.renameTo(to)) throw new IOException("not renamed");
        } catch (IOException e) {
            tmp.delete();
            return "The game could not be started again. Your save is as it was.";
        }
        Native.note("save timeline: starts again from " + name);
        dev.peanuts.ingame.Session.save();
        ModsPanel.restart(a);
        return null;
    }

    /**
     * GameActivity.saveDir, before the save's lock: carries out the request for save, the started user's, if there is a fresh one. game is the game's save folder,
     * whose lock another user's restore holds too (as UserSaves.locked). What to tell the player, null for nothing
     */
    static String apply(Context c, File game, File save) {
        File f = request(c);
        if (!f.isFile()) return null;
        String[] r;
        try { r = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8).split("\n"); } catch (IOException e) { r = new String[0]; }
        if (!f.delete()) return null;   // never twice: a request that stays would go back again at every start
        long age;
        try { age = r.length == 3 ? System.currentTimeMillis() - Long.parseLong(r[2]) : -1; } catch (NumberFormatException e) { age = -1; }
        if (age < 0 || !SaveStore.same(new File(r[1]), save)) return null;
        if (age > FRESH_MS) return "Your save is as it was: the start took too long to go back. Pick the save again.";   // a notice before the start was left open
        File from = new File(r[0]);
        try (SaveStore.Lock l = SaveStore.same(game, save) ? null : SaveStore.lock(game)) {
            SaveStore.Restored x = SaveStore.restore(from, save, from.getParentFile(), SaveUi.stamp());
            Native.note("save timeline: back at " + from.getName() + " (" + x.now.files + " files)" + (x.before != null ? ", the save before is " + x.before.name : ""));
            java.time.LocalDateTime t = dev.peanuts.ingame.SaveNames.at(from.getName());
            return "You are back at your save" + (t == null ? "" : " of " + dev.peanuts.ingame.SaveNames.time(t)) + ". The one before is in the Save timeline.";
        } catch (IOException | RuntimeException e) {
            Native.note("[RED] [peanuts] save timeline: not restored: " + e.getMessage());
            return "Your save is as it was. That one could not be brought back.";
        }
    }
}
