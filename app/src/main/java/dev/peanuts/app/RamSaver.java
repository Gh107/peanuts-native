package dev.peanuts.app;

import android.app.ActivityManager;
import android.content.Context;

import java.io.File;
import java.util.List;

/** An offer at Play, before the host decides which memory pools to back with files. */
final class RamSaver {
    private RamSaver() {}

    static boolean offer(Context c, String id) {
        // Both an explicit Off and an explicit On are decisions for this game.
        if (Prefs.of(c).contains(Prefs.gameKey("ram_saver", id))) return false;
        ActivityManager am = c.getSystemService(ActivityManager.class);
        if (am == null) return false;
        ActivityManager.MemoryInfo m = new ActivityManager.MemoryInfo();
        am.getMemoryInfo(m);
        if (!GameLaunchPolicy.lowAvailableRam(m.availMem)) return false;

        // The host uses TMPDIR, even when the game is on removable storage.
        File cache = c.getCacheDir();
        List<String> lines = AdvancedSettings.lines(c, id, GameActivity.PROTECTED);
        GameLaunchPolicy.appendUserOverrides(lines, c.getExternalFilesDir(null), id, Prefs.gameEnv(c, id));
        return GameLaunchPolicy.canOfferRamSaver(cache == null ? 0 : cache.getUsableSpace(), lines);
    }
}
