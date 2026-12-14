package dev.peanuts.local;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/**
 * Peanuts Local without choosing first (a ready start, LocalStart.hold): a game that gets Play together, started the usual way, runs with a co-op node that
 * hosts when the game makes a room and finds rooms when the game looks for one, so the game's own local play works as it does on the console, and
 * choosing Host a room or Join a room before the start is no longer needed. In the game's process, once a second while the run lasts:
 * <ul>
 * <li>while the game looks for rooms, or the quick menu's Players tab shows: NsdManager browses for Peanuts Local's rooms (RoomBrowser). This game's
 *     open rooms, and the rooms typed as a code in the Players tab, go to the node (Bridge.localHosts), which links to them while the game looks; the
 *     game's own room list then shows them. Sent every second and at once when the list changes, and taken back when the game stops looking.
 *     A room the game has not opened yet is left out: nothing listens there, and each refused dial would hold the room back up to 5 s;</li>
 * <li>while this device hosts an open room: the room beacon (RoomBeacon), so the others find it; it stops when the room closes;</li>
 * <li>while it is in a room: the Wi-Fi lock (LocalStart.wifiLock).</li>
 * </ul>
 * All on the main thread. It ends with the game's process, as the beacon and the lock of an armed start do.
 */
public final class LocalGame {
    private LocalGame() {}

    static final long POLL_MS = 1000;
    private static final String TAG = LocalStart.TAG;

    private static Handler main;                      // made at the start: the class loads without Android (LocalGameJvmTest)
    private static Context app;
    private static LocalStart.Host host;              // what the beacon announces (this start's title, mods, nickname)
    private static RoomCompat.Local here;             // this start for the rooms' compatibility; null until read (the library, off this thread)
    private static RoomBrowser browser;
    private static List<RoomBrowser.Found> found = Collections.emptyList();
    private static final Set<RoomCode.Endpoint> typed = new LinkedHashSet<>();
    private static boolean tab, beacon, looking;
    private static final Runnable TICK = LocalGame::tick;   // one object: removeCallbacks finds it

    /** LocalStart.complete for a ready start: the run's poll */
    static void start(Context c, LocalStart.Host h) {
        if (app != null) return;
        app = c.getApplicationContext();
        host = h;
        main = new Handler(Looper.getMainLooper());
        new Thread(() -> {
            RoomCompat.Local l = RoomBrowser.local(app, h.titleId, false);   // build and display only; this start's own mods value is in h
            RoomCompat.Local mine = new RoomCompat.Local(h.titleId, l.build, l.display, h.mods, 0, l.built);
            main.post(() -> here = mine);
        }, "pn-local-here").start();
        Log.i(TAG, "ready: the game's own local play makes or finds rooms");
        main.post(TICK);
    }

    /** The run's title ID, null before the start */
    public static String titleId() { return host == null ? null : host.titleId; }

    /** The Players tab is in sight (true) or not: the rooms nearby are browsed while it shows */
    public static void tab(boolean shows) {
        tab = shows;
        if (main != null) { main.removeCallbacks(TICK); main.post(TICK); }
    }

    /** The rooms of this game nearby, in the order they were found */
    public static List<RoomBrowser.Found> rooms() { return host == null ? Collections.emptyList() : ours(found, host.titleId); }

    static List<RoomBrowser.Found> ours(List<RoomBrowser.Found> all, String titleId) {
        List<RoomBrowser.Found> out = new ArrayList<>();
        for (RoomBrowser.Found f : all) if (titleId.equalsIgnoreCase(f.txt.titleId)) out.add(f);
        return out;
    }

    /** Whether this device can join the room, null while it is not known yet */
    public static RoomCompat compat(RoomBrowser.Found f) { return here == null ? null : RoomCompat.of(f.txt, here); }

    /** This game's version as players know it, null when not known */
    public static String display() { return here == null ? null : here.display; }

    /** A room typed in the Players tab (a room code or an address): the node links to it from now on while the game looks for rooms (main thread) */
    public static void join(RoomCode.Endpoint at) {
        typed.add(at);
        Log.i(TAG, "a room code typed: the game finds it when it looks for rooms");
        if (looking) push();
    }

    private static void tick() {
        main.removeCallbacks(TICK);
        RoomState r = dev.peanuts.Bridge.localRoomSafe();
        boolean was = looking;
        looking = r.looking();
        if (looking != was) Log.i(TAG, looking ? "the game looks for rooms" : "the game stopped looking for rooms");
        if (was && !looking) dev.peanuts.Bridge.localHostsSafe("");   // the node forgets them: a later look starts from what is found then
        if ((looking || tab) && browser == null) {
            browser = new RoomBrowser(app, rooms -> { found = rooms; if (looking) push(); });   // a room found while the game looks goes to the node at once
            browser.start();
        } else if (!looking && !tab && browser != null) {
            browser.stop();
            browser = null;
            found = Collections.emptyList();
        }
        if (looking) push();
        boolean open = r.hosting();
        if (open && !beacon && here != null) {   // here: the build and version the beacon announces, read when the run started
            beacon = true;
            RoomBeacon.start(app, host.titleId, here.build, here.display, host.mods, host.nickname);
        } else if (!open && beacon) {
            beacon = false;
            RoomBeacon.stop();
        }
        if (r.inRoom()) LocalStart.wifiLock(app);
        else LocalStart.wifiRelease();
        main.postDelayed(TICK, POLL_MS);
    }

    private static void push() { dev.peanuts.Bridge.localHostsSafe(spec(rooms(), typed)); }

    /**
     * The node's host lines (Bridge.localHosts, peanuts_local.h): "&lt;name&gt;\t&lt;a.b.c.d&gt;\t&lt;port&gt;", first each typed room (named "code" and
     * its room code; whether it is open is not known), then each open room found. Typed first: the node keeps 16, and links a host listed twice under its
     * first name
     */
    static String spec(List<RoomBrowser.Found> rooms, Collection<RoomCode.Endpoint> codes) {
        StringBuilder s = new StringBuilder();
        for (RoomCode.Endpoint e : codes) s.append("code ").append(RoomCode.encode(e.ip, e.port)).append('\t').append(e.host()).append('\t').append(e.port).append('\n');
        for (RoomBrowser.Found f : rooms) if (f.txt.max > 0 && f.txt.port > 0) s.append(f.service).append('\t').append(f.host).append('\t').append(f.txt.port).append('\n');
        return s.toString();
    }
}
