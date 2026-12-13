package dev.peanuts.mods;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.IBinder;
import android.util.Log;

/**
 * Keeps the app's process in the foreground group while a mod is added ({@link ModImportUi}: a zip unpacked, a folder copied, a cloud zip copied). A 4 GB mod
 * is minutes of writes, and the page that started it may go meanwhile (Home, another app, Add mod's page relaunched by Android). Without a foreground
 * service Android ended the process at 19 % of CTGP Deluxe on the AYN Thor, under the memory pressure the writes bring (2026-12-05). The work stays on
 * ModImportUi's thread; this service only holds, with a quiet notification. hold and release on the main thread, one release for each hold.
 */
public final class ModImportHold extends Service {
    private static final String TAG = "peanuts", CHANNEL = "peanuts_mod_import";
    private static final int NOTE = 7111;

    // the main thread only. pending: started, onStartCommand not yet come; a stop before it would make Android end the process
    // (ForegroundServiceDidNotStartInTimeException, as GameHold found), so onStartCommand stops it when no hold is left by then
    private static int holds;
    private static boolean pending, up;

    static void hold(Context c) {
        holds++;
        if (pending || up) return;
        try {
            pending = c.getApplicationContext().startForegroundService(new Intent(c, ModImportHold.class)) != null;   // null: no such service here, the import runs unheld
        } catch (RuntimeException e) {   // not allowed from the background: the import runs unheld, as before
            Log.w(TAG, "mods: import hold not started: " + e);
        }
    }

    static void release(Context c) {
        if (holds > 0) holds--;
        if (holds > 0 || pending || !up) return;
        up = false;
        try { c.getApplicationContext().stopService(new Intent(c, ModImportHold.class)); } catch (RuntimeException e) { Log.w(TAG, "mods: import hold stop: " + e); }
    }

    @Override public int onStartCommand(Intent i, int flags, int startId) {
        pending = false;
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Adding mods", NotificationManager.IMPORTANCE_LOW));
        Notification.Builder b = new Notification.Builder(this, CHANNEL).setSmallIcon(android.R.drawable.stat_sys_download).setContentTitle("Adding a mod")
                .setContentText("It shows in the game's Mods & Cheats when it is done.").setOngoing(true).setOnlyAlertOnce(true).setProgress(0, 0, true);
        Intent open = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (open != null) b.setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
        try {
            startForeground(NOTE, b.build(), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } catch (RuntimeException e) {
            Log.w(TAG, "mods: import hold: " + e);
            stopSelf();
            return START_NOT_STICKY;
        }
        up = true;
        if (holds == 0) { up = false; stopSelf(); }   // the import ended before Android got here
        return START_NOT_STICKY;
    }

    /** Android 15+'s daily limit for dataSync: the hold ends in the seconds Android gives; the import goes on unheld */
    @Override public void onTimeout(int startId, int fgsType) {
        Log.w(TAG, "mods: import hold: Android's daily limit for background work was reached");
        up = false;
        stopSelf();
    }

    @Override public void onDestroy() {
        try { stopForeground(STOP_FOREGROUND_REMOVE); } catch (RuntimeException ignored) {}
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent i) { return null; }
}
