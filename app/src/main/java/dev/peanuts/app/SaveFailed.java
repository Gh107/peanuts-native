// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import android.os.SystemClock;
import android.system.OsConstants;
import android.widget.Toast;

import dev.peanuts.ui.Toasts;

/** The player told, over the game, that it could not save (nxlaunch.c save_failed, from hle_fs.c front_save_failed) */
final class SaveFailed {
    private SaveFailed() { }

    private static final long QUIET_MS = 30_000;   // a game may try again and again
    private static long said = -QUIET_MS;

    /** On a plain thread; err: the errno of the first write that failed, negative for a save that stays read-only until the game is started again */
    static void say(int err) {
        final GameActivity a = GameActivity.activeInstance;
        if (a == null) return;
        a.runOnUiThread(() -> {
            long now = SystemClock.elapsedRealtime();
            if (a.isFinishing() || now - said < QUIET_MS) return;
            said = now;
            int e = Math.abs(err);
            boolean full = e == OsConstants.ENOSPC || e == OsConstants.EDQUOT;
            // Android cuts a note after two lines (about 90 characters): what matters comes first
            String text = err < 0
                ? (full ? "Storage full: nothing you play now is saved. Free some space, then start the game again."
                        : "The game cannot save (error " + e + "): nothing you play now is saved. Start the game again.")
                : (full ? "Storage full: the game could not save. Free some space, then save again."
                        : "The game could not save (error " + e + "). Nothing saved before is lost.");
            Toasts.makeText(a, text, Toast.LENGTH_LONG).show();
        });
    }
}
