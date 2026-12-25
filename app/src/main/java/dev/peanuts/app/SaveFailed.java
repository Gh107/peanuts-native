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

    /** On a plain thread; err: the errno of the first write that failed */
    static void say(int err) {
        final GameActivity a = GameActivity.activeInstance;
        if (a == null) return;
        a.runOnUiThread(() -> {
            long now = SystemClock.elapsedRealtime();
            if (a.isFinishing() || now - said < QUIET_MS) return;
            said = now;
            boolean full = err == OsConstants.ENOSPC || err == OsConstants.EDQUOT;
            Toasts.makeText(a, "The game could not save: " + (full ? "the storage is full. Free some space, then save again." : "the storage gave an error (" + err + ").")
                + " Nothing saved before is lost.", Toast.LENGTH_LONG).show();
        });
    }
}
