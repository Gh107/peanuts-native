package dev.peanuts.online;

import android.content.Context;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * The game's process, for a start that went online (PlayMode.online().on()): GameActivity's tick hands in whether the game runs in front, and this asks the
 * launcher's process (NextendoProvider) for a beat once a minute while it does: nothing while the game is paused, stopped or the screen is off, at once again
 * when it runs after a minute or more. The game's end sends "end" on the caller's thread before the process ends (the launcher answers at once and sends offline
 * itself). The beats go one at a time, on a thread of their own; a beat that fails waits for the next minute.
 * A beat that finds a newer game token kept (renewed by the beat, or by the launcher) hands it to the running host (OnlineBridge.nextendoToken), so a long
 * session signs in again with a valid one.
 */
public final class OnlineBeat {
    private OnlineBeat() {}

    private static final String TAG = "peanuts-online";
    private static final ExecutorService ONE = Executors.newSingleThreadExecutor(r -> { Thread t = new Thread(r, "nextendo-beat"); t.setDaemon(true); return t; });
    private static long last;                 // elapsedRealtime of the last beat, 0 none (UI thread)
    private static volatile boolean busy;
    private static String uid, title;         // what the last beat was for (UI thread)
    /** The game token and direct id_token the running host has: start's values, then each one handed over. */
    static volatile String given, givenIdToken;

    /** GameActivity's tick, twice a second on the UI thread: running while the game runs in front */
    public static void tick(Context c, String titleId, boolean running) {
        if (!running || busy || titleId == null || !dev.peanuts.play.PlayMode.online().on()) return;
        String u = dev.peanuts.play.PlayMode.user();
        long now = SystemClock.elapsedRealtime();
        if (!Nextendo.user(u) || (last != 0 && now - last < NextendoSession.EVERY_MS)) return;
        last = now;
        uid = u;
        title = titleId;
        busy = true;
        Context app = c.getApplicationContext();
        String providerId = dev.peanuts.play.PlayMode.providerId();
        ONE.execute(() -> { try { call(app, NextendoProvider.BEAT, titleId, u, providerId); } finally { busy = false; } });
    }

    /**
     * The game ends (GameActivity.onDestroy while finishing, and Stop, whose kill skips onDestroy): one "end" for the last beat's user, if there was a beat.
     * Here, not on the beats' thread: the process ends right after (Stop at once, a finish 300 ms later), and a beat may hold that thread for its whole call
     */
    public static void end(Context c) {
        if (last == 0) return;
        String u = uid, t = title;
        last = 0;
        call(c.getApplicationContext(), NextendoProvider.END, t, u, dev.peanuts.play.PlayMode.providerId());
    }

    private static void call(Context app, String method, String titleId, String u, String providerId) {
        Bundle extras = new Bundle();
        extras.putString(NextendoProvider.UID, u);
        if (providerId != null && !providerId.isEmpty()) extras.putString(NextendoProvider.PROVIDER, providerId);
        if (NextendoProvider.BEAT.equals(method)) {
            extras.putString(NextendoProvider.GIVEN, given);
            if (givenIdToken != null) extras.putString(NextendoProvider.GIVEN_ID, givenIdToken);
        }
        try {
            Bundle b = app.getContentResolver().call(NextendoProvider.uri(app), method, titleId, extras);
            String o = b == null ? "no answer" : b.getString(NextendoProvider.OUTCOME, "");
            if (!"OK".equals(o)) Log.i(TAG, method + ": " + o);
            String renewed = b == null ? null : b.getString(NextendoProvider.NX2);
            if (renewed != null) { dev.peanuts.app.OnlineBridge.nextendoToken(renewed); given = renewed; }   // the host's next sign-in takes the renewed game token
            String renewedId = b == null ? null : b.getString(NextendoProvider.ID_TOKEN);
            if (renewedId != null) { dev.peanuts.app.OnlineBridge.onlineIdToken(renewedId); givenIdToken = renewedId; }
        } catch (RuntimeException e) {
            Log.w(TAG, method + ": " + e.getClass().getSimpleName());
        }
    }
}
