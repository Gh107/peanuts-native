package dev.peanuts.play;

import android.app.Activity;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.widget.TextView;

import dev.peanuts.local.LocalStart;
import dev.peanuts.local.ModsFingerprint;
import dev.peanuts.online.Nextendo;
import dev.peanuts.online.OnlineProvider;
import dev.peanuts.online.OnlineProviders;
import dev.peanuts.users.UsersPort;
import dev.peanuts.users.WhoPlaysActivity;

import java.io.File;
import java.util.ArrayList;
import java.util.List;

/**
 * What one start of a game plays (peanuts-docs/multiplayer/PLAY-TOGETHER.md, contract 1): Peanuts Local through {@link LocalStart} (Play together's Host or Join, or the
 * ready start that lets the game's own local play make and find rooms) and online play on Nextendo Network ({@link Nextendo}) on top, in the same start, with
 * nothing to choose before Play. The game decides by what it does: its local play reaches the co-op module, its online mode Nextendo (the online
 * host, engine/peanuts/net, shares the socket calls with the co-op module).
 * <ul>
 * <li>The only writer of DM_COOP*, DM_UID, PN_ONLINE* and PN_NEXTENDO_*: GameActivity.start calls {@link #hold}, {@link #lines} and {@link #complete} where
 *     Link Play's lines go, and GameActivity.guard refuses the online keys from every file and setting.</li>
 * <li>A start goes online as the user it starts as (Settings › Users; each user has an account of their own), and only when Nextendo.status is available
 *     for it (the build has a Nextendo application, the game's profile has online play, the account is signed in, the installed version is one Nextendo's
 *     signed catalog accepts, a game token with 4 hours left) and it runs without mods and cheats (contract 4: its mods value, the one Local compares, is
 *     ModsFingerprint.NONE). Otherwise it plays as it would without online, and {@link #online} says why, for the quick menu.</li>
 * <li>The game token is renewed in the launcher's process (Nextendo.prepare): when the launcher comes to the front ({@link #renew}) and at each Play
 *     ({@link #launching}). A start waits for it ({@link #hold}), so one from a front end or a shortcut has a fresh one too. The game's process only reads it.</li>
 * </ul>
 */
public final class PlayMode {
    private PlayMode() {}

    static final String TAG = "peanuts-play";
    private static final String ANY_TITLE = "0000000000000000";   // prepare's status needs a title; renewing the token needs none

    // ---- The launcher ----

    /** MainActivity.launch, before every start: Local's player ID, and fresh game tokens in the background (each renews only below 12 hours left) */
    public static void launching(Activity a, String titleId) {
        LocalStart.launching(a);
        renew(a, titleId);
    }

    /**
     * MainActivity.onResume: each signed-in user's tokens renewed in the background for every enabled provider, so a Play right after reads fresh ones.
     */
    public static void renew(Context c) {
        renew(c, ANY_TITLE);
    }

    private static void renew(Context c, String titleId) {
        List<OnlineProvider> enabled = OnlineProviders.enabled();
        if (enabled.isEmpty()) return;
        List<UsersPort.User> users = UsersPort.list(c);
        for (OnlineProvider p : enabled) {
            List<String> uids = new ArrayList<>();
            for (UsersPort.User u : users) if (p.signedIn(c, u.uid)) uids.add(u.uid);
            renew(c, p, uids, 0, titleId);
        }
    }
    private static void renew(Context c, OnlineProvider p, List<String> uids, int i, String titleId) {
        if (i < uids.size()) p.prepare(c, uids.get(i), titleId, s -> renew(c, p, uids, i + 1, titleId));
    }

    // ---- The game's process: GameActivity.start's hooks ----

    private static Activity held;                    // the game screen whose start this is
    private static String title, uid;                // its title ID, and the user it starts as (WhoPlaysActivity.startUser, as GameActivity's DM_USER)
    private static OnlineProvider activeProvider;    // the provider selected for this start
    private static OnlineRun online = OnlineRun.NONE;
    private static List<String> modLines;            // its mods' lines, read here for the online check when no Local start reads them; null: none or unreadable
    private static boolean modsRead;                 // modLines was read (a failed read leaves it null: refused, as Local refuses an unreadable value)

    /**
     * Before start() sets anything up: Local's hold (which reads the mods of a Local start), then, for a game whose profile has online play, the installed
     * version (its pack and profile) and, without a Local start, this start's mods, read here off the UI thread. true:
     * start() waits and again runs it once more on the UI thread
     */
    public static boolean hold(Activity a, String titleId, TextView note, Runnable again) {
        if (LocalStart.hold(a, titleId, note, again)) return true;   // Local reads its mods first; start() comes back here
        if (held == a || dev.peanuts.build.ShaderCapture.active(a)) return false;
        held = a;
        title = titleId;
        uid = WhoPlaysActivity.startUser(a, a.getIntent(), UsersPort.defaultUid(a));
        modLines = null;
        modsRead = false;
        boolean off = !dev.peanuts.online.OnlineArea.on(a, titleId);   // the player turned Online play off on the game's page
        activeProvider = OnlineProviders.selectedForTitle(a, titleId);
        online = activeProvider != null ? OnlineRun.decide(activeProvider.status(a, uid, titleId), false, off) : OnlineRun.NONE;
        if (!online.offered() || off || online.status.reason == dev.peanuts.online.OnlineStatus.Reason.NO_APPLICATION) {
            Log.i(TAG, "online for this start: " + online);
            return false;   // a game Peanuts does not play online, turned off, or a build that cannot sign in: nothing to read
        }
        if (online.status.reason == dev.peanuts.online.OnlineStatus.Reason.SIGNED_OUT) {   // nobody to go online as: the start does not wait and no mods are read
            Log.i(TAG, "online for this start: " + online);
            new Thread(() -> {   // the installed version still noted, for the game page once this user connects
                try { Nextendo.installed(a, titleId, dev.peanuts.local.RoomBrowser.local(a, titleId, false).display); }
                catch (RuntimeException e) { Log.w(TAG, "the installed version could not be read: " + e); }
            }, "peanuts-play-version").start();
            return false;
        }
        File game = new File(a.getIntent().getStringExtra("game")), pack = new File(a.getIntent().getStringExtra("pack"));
        boolean mods = !LocalStart.on();   // with a Local start, Local reads the same mods
        Handler ui = new Handler(Looper.getMainLooper());
        OnlineProvider p = activeProvider;
        dev.peanuts.online.OnlineStatus.Reason why = online.status.reason;
        boolean renew = p != null && (online.on() || why == dev.peanuts.online.OnlineStatus.Reason.NO_GAME_TOKEN || why == dev.peanuts.online.OnlineStatus.Reason.BUILD_UNKNOWN);   // any other reason stays with a fresh pass
        long wait = online.on() ? 3_000 : 8_000;   // a pass that is still good: only what is due soon, not worth a long wait
        new Thread(() -> {
            if (renew) dev.peanuts.online.OnlineBeat.renew(a.getApplicationContext(), titleId, uid, p.id(), wait);
            try { Nextendo.installed(a, titleId, dev.peanuts.local.RoomBrowser.local(a, titleId, false).display); }
            catch (RuntimeException e) { Log.w(TAG, "the installed version could not be read: " + e); }
            List<String> l = null;
            if (mods) {
                try { l = LocalStart.modLines(a, titleId, game, pack); }
                catch (RuntimeException e) { Log.w(TAG, "[RED] the mods could not be read: " + e); }   // refused: online only with mods known to be off
            }
            List<String> read = l;
            ui.post(() -> {
                if (a.isFinishing()) return;
                modLines = read;
                modsRead = mods;
                online = p != null ? OnlineRun.decide(p.status(a, uid, titleId), false) : OnlineRun.NONE;   // with the version just read; the mods are known in complete
                Log.i(TAG, "online for this start: " + online);
                again.run();
            });
        }, "peanuts-play-online").start();
        return true;
    }

    /** At the Link Play line: a Local start's lines in place of Link Play's (LocalStart.lines); for any other start Link Play's own */
    public static List<String> lines(Activity a, String titleId, List<String> linkPlay) {
        return LocalStart.lines(a, titleId, linkPlay);
    }

    /**
     * Just before the player's lines join env: Local's own completion (its mods value, Wi-Fi lock, beacon), then the online lines into env when this start goes
     * online. env is the launcher's list (no guard): the online keys come from here alone
     */
    public static void complete(Activity a, List<String> env, List<String> user) {
        LocalStart.complete(a, env, user);
        if (held != a || !online.on() || activeProvider == null) return;
        String mods = LocalStart.mods();
        if (mods == null && modsRead && modLines != null) {
            List<String> all = new ArrayList<>(env);
            all.addAll(user);
            mods = LocalStart.modsValue(modLines, all);
        }
        online = OnlineRun.decide(online.status, mods == null || !ModsFingerprint.NONE.equals(mods));
        if (!online.on()) { Log.i(TAG, "online for this start: " + online); return; }
        List<String> l = activeProvider.envLines(a, uid, title);   // empty when the status changed meanwhile (a sign-out, the token ran out)
        if (l.isEmpty()) { online = OnlineRun.decide(activeProvider.status(a, uid, title), false); Log.i(TAG, "online for this start: " + online); return; }
        env.addAll(l);
        Log.i(TAG, "online for this start: on (" + activeProvider.id() + ")" + (LocalStart.on() ? ", with Peanuts Local" : ""));
    }

    /** This run's online play: on, or why not (OnlineRun.NONE before a start, and in a run PlayMode did not start) */
    public static OnlineRun online() { return online; }

    /** The provider selected for this run, or null when offline / not offered. */
    public static OnlineProvider provider() { return activeProvider; }

    /** The provider ID selected for this run, or null when none. */
    public static String providerId() { return activeProvider == null ? null : activeProvider.id(); }

    /** The user this run started as (its online account is theirs); null before a start */
    public static String user() { return uid; }
}
