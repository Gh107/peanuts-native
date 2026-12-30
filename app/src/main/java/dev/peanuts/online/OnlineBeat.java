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
    private static final long PRESENCE_DEBOUNCE_MS = 5_000L;
    private static final ExecutorService ONE = Executors.newSingleThreadExecutor(r -> { Thread t = new Thread(r, "nextendo-beat"); t.setDaemon(true); return t; });
    private static long last;                 // elapsedRealtime of the last beat, 0 none (UI thread)
    private static long lastPresenceSeq;      // latest host presence sequence dispatched (UI thread)
    private static volatile boolean busy;
    private static String uid, title;         // what the last beat was for (UI thread)
    /** The game token and direct id_token the running host has: start's values, then each one handed over. */
    static volatile String given, givenIdToken;

    /** GameActivity's tick, twice a second on the UI thread: running while the game runs in front */
    public static void tick(Context c, String titleId, boolean running) {
        if (!running || busy || titleId == null || !dev.peanuts.play.PlayMode.online().on()) return;
        String u = dev.peanuts.play.PlayMode.user();
        long now = SystemClock.elapsedRealtime();
        if (!Nextendo.user(u) || (last != 0 && now - last < PRESENCE_DEBOUNCE_MS)) return;
        OnlineProvider active = dev.peanuts.play.PlayMode.provider();
        boolean hasInGameFriends = active != null && active.has(OnlineCapability.IN_GAME_FRIENDS);
        long seq = 0;
        String presDesc = null, presAppField = null;
        if (hasInGameFriends) {
            String pres = dev.peanuts.Bridge.onlinePresenceSafe();
            if (pres != null && !pres.isEmpty()) {
                String[] parts = pres.split("\t", 3);
                try {
                    long parsed = Long.parseUnsignedLong(parts[0].trim());
                    if (parsed != 0) {
                        seq = parsed;
                        if (parts.length > 1 && !parts[1].isEmpty()) presDesc = parts[1];
                        if (parts.length > 2 && !parts[2].isEmpty()) presAppField = parts[2];
                    }
                } catch (NumberFormatException ignored) {
                    seq = 0;
                }
            }
        }
        boolean presenceDue = hasInGameFriends && Long.compareUnsigned(seq, lastPresenceSeq) > 0 && last != 0 && now - last >= PRESENCE_DEBOUNCE_MS;
        if (!presenceDue && (last != 0 && now - last < NextendoSession.EVERY_MS)) return;
        last = now;
        if (hasInGameFriends && Long.compareUnsigned(seq, lastPresenceSeq) > 0) lastPresenceSeq = seq;
        uid = u;
        title = titleId;
        busy = true;
        Context app = c.getApplicationContext();
        String providerId = dev.peanuts.play.PlayMode.providerId();
        String sendDesc = presDesc, sendField = presAppField;
        ONE.execute(() -> { try { call(app, NextendoProvider.BEAT, titleId, u, providerId, sendDesc, sendField); } finally { busy = false; } });
    }

    /**
     * The game ends (GameActivity.onDestroy while finishing, and Stop, whose kill skips onDestroy): one "end" for the last beat's user, if there was a beat.
     * Here, not on the beats' thread: the process ends right after (Stop at once, a finish 300 ms later), and a beat may hold that thread for its whole call
     */
    public static void end(Context c) {
        if (last == 0) return;
        String u = uid, t = title;
        last = 0;
        lastPresenceSeq = 0;
        call(c.getApplicationContext(), NextendoProvider.END, t, u, dev.peanuts.play.PlayMode.providerId());
    }

    /**
     * Before a start decides (PlayMode.hold, off the UI thread): the account's pass renewed in the launcher's process when it is due, waited for up to ms. Every way a
     * game starts comes through there; only Home's Play renewed it before, so a front end or a shortcut read a pass that had run out
     */
    public static void renew(Context c, String titleId, String u, String providerId, long ms) {
        Bundle extras = new Bundle();
        extras.putString(NextendoProvider.UID, u);
        extras.putString(NextendoProvider.PROVIDER, providerId);
        extras.putLong(NextendoProvider.WAIT, ms);
        try {
            Bundle b = c.getContentResolver().call(NextendoProvider.uri(c), NextendoProvider.RENEW, titleId, extras);
            String o = b == null ? "no answer" : b.getString(NextendoProvider.OUTCOME, "");
            if (!"OK".equals(o)) Log.i(TAG, "renew: " + o);
        } catch (RuntimeException e) {
            Log.w(TAG, "renew: " + e.getClass().getSimpleName());
        }
    }

    private static void call(Context app, String method, String titleId, String u, String providerId) {
        call(app, method, titleId, u, providerId, null, null);
    }

    private static void call(Context app, String method, String titleId, String u, String providerId, String presenceDesc, String presenceAppField) {
        Bundle extras = new Bundle();
        extras.putString(NextendoProvider.UID, u);
        if (providerId != null && !providerId.isEmpty()) extras.putString(NextendoProvider.PROVIDER, providerId);
        if (NextendoProvider.BEAT.equals(method)) {
            extras.putString(NextendoProvider.GIVEN, given);
            if (givenIdToken != null) extras.putString(NextendoProvider.GIVEN_ID, givenIdToken);
            if (presenceDesc != null && !presenceDesc.isEmpty()) extras.putString(NextendoProvider.PRESENCE_DESC, presenceDesc);
            if (presenceAppField != null && !presenceAppField.isEmpty()) extras.putString(NextendoProvider.PRESENCE_APP_FIELD, presenceAppField);
        }
        try {
            Bundle b = app.getContentResolver().call(NextendoProvider.uri(app), method, titleId, extras);
            String o = b == null ? "no answer" : b.getString(NextendoProvider.OUTCOME, "");
            if (!"OK".equals(o)) Log.i(TAG, method + ": " + o);
            String renewed = b == null ? null : b.getString(NextendoProvider.NX2);
            if (renewed != null) { dev.peanuts.app.OnlineBridge.nextendoToken(renewed); given = renewed; }   // the host's next sign-in takes the renewed game token
            String renewedId = b == null ? null : b.getString(NextendoProvider.ID_TOKEN);
            if (renewedId != null) { dev.peanuts.app.OnlineBridge.onlineIdToken(renewedId); givenIdToken = renewedId; }
            String friendsSpec = b == null ? null : b.getString(NextendoProvider.FRIENDS_SPEC);
            if (friendsSpec != null) {
                long tid = 0L;
                if (titleId != null && titleId.matches("[0-9A-Fa-f]{16}")) {
                    try { tid = Long.parseUnsignedLong(titleId, 16); }
                    catch (NumberFormatException ignored) { tid = 0L; }
                }
                dev.peanuts.Bridge.onlineFriendsSetSafe(friendsSpec, tid);
            }
        } catch (RuntimeException e) {
            Log.w(TAG, method + ": " + e.getClass().getSimpleName());
        }
    }
}
