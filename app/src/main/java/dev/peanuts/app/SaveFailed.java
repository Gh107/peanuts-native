// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import android.os.SystemClock;
import android.system.OsConstants;
import android.widget.Toast;

import dev.peanuts.ui.Toasts;

/** The player told, over the game, that it could not save (nxlaunch.c save_failed, from host_os/fs.rs front_save_failed) */
final class SaveFailed {
    private SaveFailed() { }

    private static final long QUIET_MS = 30_000;   // a game may try again and again
    private static long said = -QUIET_MS;
    // A save opened read-only is told of when it is opened and at each Commit after it. The first two are QUIET_MS apart, so the first save the player makes is told of
    // too; then every RO_QUIET_MS
    private static final long RO_QUIET_MS = 300_000;
    private static long roSaid;
    private static int roTimes;

    /** On a plain thread; err: the errno of the first write that failed, negative for a save that stays read-only until the game is started again */
    static void say(int err) {
        final GameActivity a = GameActivity.activeInstance;
        if (a == null) return;
        a.runOnUiThread(() -> {
            long now = SystemClock.elapsedRealtime();
            if (a.isFinishing()) return;
            if (err < 0) {
                if (roTimes > 0 && now - roSaid < (roTimes > 1 ? RO_QUIET_MS : QUIET_MS)) return;
                roSaid = now; roTimes++;
            } else {
                if (now - said < QUIET_MS) return;
                said = now;
            }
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
