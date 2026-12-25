package dev.peanuts.app;

import android.app.Activity;
import android.os.SystemClock;
import android.system.OsConstants;
import android.widget.Toast;

import dev.peanuts.ui.Toasts;

/** Tells the player that the game could not save, every 30 s at most: a game may try again and again. On the UI thread. */
final class SaveFailedNotice {
    private static long said = -60_000;

    static void show(Activity a, int err) {
        long now = SystemClock.elapsedRealtime();
        if (a.isFinishing() || now - said < 30_000) return;
        said = now;
        boolean full = err == OsConstants.ENOSPC || err == OsConstants.EDQUOT;
        Toasts.makeText(a, "The game could not save: " + (full ? "the storage is full. Free some space, then save again." : "the storage gave an error (" + err + ").")
            + " Your last save is kept.", Toast.LENGTH_LONG).show();
    }
}
