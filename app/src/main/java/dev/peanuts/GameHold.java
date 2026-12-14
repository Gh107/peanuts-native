package dev.peanuts;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;

import java.util.Objects;

import dev.peanuts.ingame.PlayersList;
import dev.peanuts.ingame.PlayersTab;
import dev.peanuts.local.RoomState;

/**
 * Keeps the game's process at its normal priority while the Thor's lid is closed. With the lid closed the AYN Thor puts Android to sleep (the lid is its sleep button)
 * while its own shell keeps both panels running, so the player plays on, but Android sees the top activity as "top-sleeping" and moves its process to the background
 * cpuset: the three 2.0 GHz cores, none of the 2.8 and 3.2 GHz ones. Fire Emblem: Three Houses' battle map fell from 60 to 50 fps that way, with the host's replay and
 * encoder threads waiting for a core. A process with a foreground service stays in the foreground group whether Android is awake or not, so this service runs in the
 * game's process (":game") from the game's start to its end: a media-playback service, which is what a game with sound is, with a quiet notification.
 * While this device hosts an open Peanuts Local room the notification says so, with the players and the room code (P8, {@link #room}).
 */
public final class GameHold extends Service {
    private static final String TAG = Companion.TAG, CHANNEL = "peanuts_game";
    private static final int NOTE = 7101;
    private static final long ROOM_MS = 1000;   // P8: the notification changes at most once a second (CONTRACT C2 allows two reads)

    /**
     * Companion starts and stops the hold with the game's screen, and Android makes that screen again when the game moves between displays (Recents, a TV that
     * comes or goes). Two moves in a row stopped the service before it had called startForeground, and Android ended the game's process for it
     * (ForegroundServiceDidNotStartInTimeException, seen on the AYN Thor, 2026-11-23, a TV taken off and another put on at once). So a stop that comes before
     * startForeground waits for it (the service then goes by itself, onStartCommand), and a start while one is on its way, or up and not being stopped, starts
     * nothing more.
     */
    private static boolean wanted, pending, up, stopping;   // the main thread of ":game" only

    public static void start(Context c, String gameName) {
        wanted = true;
        if (pending || up && !stopping) return;
        try {
            c.startForegroundService(new Intent(c, GameHold.class).putExtra("name", gameName));
            pending = true;
            stopping = false;
        } catch (RuntimeException e) {   // not allowed from the background, or the manifest lacks the service
            Log.w(TAG, "game hold not started: " + e);
        }
    }

    public static void stop(Context c) {
        wanted = false;
        if (pending || !up) return;   // on its way: onStartCommand stops it once it is in the foreground
        try { c.stopService(new Intent(c, GameHold.class)); stopping = true; } catch (RuntimeException e) { Log.w(TAG, "game hold stop: " + e); }
    }

    private final Handler ui = new Handler(Looper.getMainLooper());
    private final Runnable room = this::room;
    private String name;       // the game's
    private String hosting;    // the room line the notification shows (PlayersList.hosting), null: the normal text

    @Override public int onStartCommand(Intent i, int flags, int startId) {
        pending = false;
        up = true;
        name = i == null ? null : i.getStringExtra("name");
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Game running", NotificationManager.IMPORTANCE_MIN));
        hosting = null;
        Notification n = note();
        try {
            if (Build.VERSION.SDK_INT >= 29) startForeground(NOTE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
            else startForeground(NOTE, n);
        } catch (RuntimeException e) {
            Log.w(TAG, "game hold: " + e);
            stopSelf();
            return START_NOT_STICKY;
        }
        if (!wanted) { stopping = true; stopSelf(); }   // the game's screen stopped it meanwhile (stop above)
        ui.removeCallbacks(room);
        if (wanted) ui.postDelayed(room, ROOM_MS);
        return START_NOT_STICKY;
    }

    /** The normal text (the game's name, Playing), or while this device hosts an open room: Hosting, the players and the room code, and Keep this screen on */
    private Notification note() {
        Notification.Builder b = new Notification.Builder(this, CHANNEL).setSmallIcon(android.R.drawable.ic_media_play).setOngoing(true);   // (the channel's importance is MIN: no sound, no peek)
        boolean named = name != null && !name.isEmpty();
        if (hosting == null) return b.setContentTitle(named ? name : "Game running").setContentText("Playing").build();
        return b.setContentTitle(named ? "Hosting " + name : "Hosting a room").setContentText(hosting)
                .setStyle(new Notification.BigTextStyle().bigText(hosting + "\n" + PlayersList.KEEP_ON)).build();
    }

    /**
     * Peanuts Local (P8): once a second for the whole run, the room as the host reports it. Its text changes only while this device hosts an open room and
     * goes back to the normal text when the room is gone; a station's stays as it is. Every run reads it: a Local host start is known only to LocalStart,
     * and the co-op node shows only once the game first touches local wireless or a socket. A run without one reads an empty line (no node is made by it).
     * The read also notes when each player was first seen, for the Players tab's "Joined 4 min ago" (PlayersList.seen).
     */
    private void room() {
        RoomState r = Bridge.localRoomSafe();
        PlayersList.seen(r, SystemClock.elapsedRealtime());
        String line = PlayersList.hosting(r, r.host && r.inRoom() ? PlayersTab.roomCode(this, r) : null);
        if (!Objects.equals(line, hosting)) {
            hosting = line;
            NotificationManager nm = getSystemService(NotificationManager.class);
            try { if (nm != null) nm.notify(NOTE, note()); } catch (RuntimeException e) { Log.w(TAG, "game hold note: " + e); }
        }
        ui.postDelayed(room, ROOM_MS);
    }

    @Override public void onDestroy() {
        ui.removeCallbacks(room);
        if (!pending) up = false;   // a start after the stop is on its way: its onStartCommand comes after this
        stopping = false;
        try { stopForeground(STOP_FOREGROUND_REMOVE); } catch (RuntimeException ignored) {}
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent i) { return null; }
}
