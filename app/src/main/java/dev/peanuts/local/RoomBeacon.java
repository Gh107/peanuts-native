package dev.peanuts.local;

import android.content.Context;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.net.wifi.WifiManager;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;

import java.util.Map;

/**
 * Peanuts Local: the room beacon (CONTRACT C3), in the :game process of a run started with "Host a room": registers the room as _peanuts-local._tcp
 * through NsdManager while the run lasts, so "Rooms nearby" on other devices lists it before the game opens its room. Once a second it reads the room
 * from the host (Bridge.localRoomSafe) and registers again when the record changes (players, the port): NsdManager cannot change a registered record.
 * stop() unregisters; when the process ends without it, the system drops the registration with the process's connection to NsdService.
 * Log tag pn-local-rooms.
 */
public final class RoomBeacon {
    private static final String TAG = RoomBrowser.TAG;
    private static final long POLL_MS = 1000;   // C3: c at most once a second

    private static NsdManager nsd;
    private static HandlerThread thread;
    private static Handler handler;
    private static WifiManager.MulticastLock lock;
    private static String service, titleId, build, display, mods, nickname;
    private static Map<String, String> registered;   // the record of the registration in place (or under way), null when none
    private static Map<String, String> failed;       // the record whose registration failed last
    private static NsdManager.RegistrationListener reg;
    private static int failures;   // registrations of this record that failed in a row; tried again at the next poll, three times at most

    private RoomBeacon() {}

    /**
     * Starts the beacon for this run (any thread; a beacon already running is stopped first). titleId and mods: 16 hex digits; build: main's build ID, or
     * null when not known; display: the game's version as players know it ("4.0.1"), or null; nickname: the host's name as games see it. Values that do
     * not fit leave the run without a beacon (a log line), never crash it.
     */
    public static synchronized void start(Context c, String titleId, String build, String display, String mods, String nickname) {
        stop();
        try {
            RoomTxt.encode(titleId, build, display, mods, nickname, RoomState.NONE);   // checks the values once, before anything runs
        } catch (IllegalArgumentException e) {
            Log.w(TAG, "no room beacon: " + e.getMessage());
            return;
        }
        Context app = c.getApplicationContext();
        nsd = app.getSystemService(NsdManager.class);
        RoomBeacon.titleId = titleId; RoomBeacon.build = build; RoomBeacon.display = display; RoomBeacon.mods = mods; RoomBeacon.nickname = nickname;
        service = RoomTxt.newServiceName();
        failures = 0;
        failed = null;
        lock = RoomBrowser.multicastLock(app, TAG);
        thread = new HandlerThread("peanuts-room-beacon");
        thread.start();
        handler = new Handler(thread.getLooper());
        handler.post(RoomBeacon::poll);
    }

    /** Unregisters and ends the beacon (any thread); safe to call when none runs */
    public static synchronized void stop() {
        if (thread == null) return;
        handler.removeCallbacksAndMessages(null);
        thread.quitSafely();
        thread = null;
        handler = null;
        unregister();
        if (lock != null) { lock.release(); lock = null; }
        Log.i(TAG, "beacon \"" + service + "\" stopped");
    }

    private static synchronized void poll() {
        if (handler == null) return;
        Map<String, String> txt = RoomTxt.encode(titleId, build, display, mods, nickname, dev.peanuts.Bridge.localRoomSafe());
        if (!txt.equals(registered) && (failures < 3 || !txt.equals(failed))) register(txt);
        handler.postDelayed(RoomBeacon::poll, POLL_MS);
    }

    private static void register(Map<String, String> txt) {
        unregister();
        NsdServiceInfo si = new NsdServiceInfo();
        si.setServiceName(service);
        si.setServiceType(RoomTxt.TYPE);
        si.setPort(Integer.parseInt(txt.get("p")));
        for (Map.Entry<String, String> e : txt.entrySet()) si.setAttribute(e.getKey(), e.getValue());
        NsdManager.RegistrationListener l = new NsdManager.RegistrationListener() {
            @Override public void onServiceRegistered(NsdServiceInfo s) {
                Log.i(TAG, "beacon \"" + s.getServiceName() + "\" registered: c=" + txt.get("c") + " p=" + txt.get("p"));
                synchronized (RoomBeacon.class) { if (reg == this) failures = 0; }
            }
            @Override public void onRegistrationFailed(NsdServiceInfo s, int error) {
                Log.w(TAG, "beacon \"" + service + "\" not registered: " + error);
                synchronized (RoomBeacon.class) {
                    if (reg != this) return;
                    reg = null;
                    registered = null;
                    failures = txt.equals(failed) ? failures + 1 : 1;
                    failed = txt;
                }
            }
            @Override public void onServiceUnregistered(NsdServiceInfo s) { }
            @Override public void onUnregistrationFailed(NsdServiceInfo s, int error) { Log.w(TAG, "beacon \"" + service + "\" not unregistered: " + error); }
        };
        try {
            nsd.registerService(si, NsdManager.PROTOCOL_DNS_SD, l);
            reg = l;
            registered = txt;
        } catch (RuntimeException e) {
            Log.w(TAG, "beacon \"" + service + "\" not registered: " + e);
        }
    }

    private static void unregister() {
        if (reg == null) return;
        try { nsd.unregisterService(reg); } catch (RuntimeException e) { /* already gone */ }
        reg = null;
        registered = null;
    }
}
