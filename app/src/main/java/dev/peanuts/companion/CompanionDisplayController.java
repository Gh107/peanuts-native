// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native Companion.java by igawa6.

package dev.peanuts.companion;

import dev.peanuts.Bridge;
import dev.peanuts.GameHold;
import dev.peanuts.GameReturn;
import dev.peanuts.PeanutsPrefs;
import dev.peanuts.screens.Screens;
import dev.peanuts.screens.TvPicture;

import android.app.Activity;
import android.content.Context;
import android.hardware.display.DisplayManager;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.Display;
import android.view.WindowManager;

import dev.peanuts.settings.CompanionSection;
import dev.peanuts.ui.GameScreen;

/**
 * Activity-scoped display controller for one running game's companion screen, owning the Presentation,
 * secondary-display listener, built-in CompanionScreen lifecycle, TV cover mode, and in-game CompanionDialog.
 *
 * All lifecycle, display, and presentation state lives per {@link Activity} session instead of in process-wide
 * static fields so a stale callback or Activity teardown cannot clobber a newer game Activity.
 */
public final class CompanionDisplayController {
    private static final int DECIDE_POLL_MS = 200;
    private static final long LOADING_MAX_MS = 60000;
    /** After a display went away, the time Android takes to move its tasks to the built-in display */
    private static final long DISPLAY_SETTLE_MS = 700;
    /** How long the game may take to get home after it was sent there: still elsewhere then, Android refused the move */
    private static final long MOVE_HOME_MS = 3000;
    private static final long SCREEN_OPENING_MS = 1500;
    private static final long DETACH_TIMEOUT_MS = 5000;

    private Activity game;
    private final String gameName;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final Runnable detachTimeout = () -> { if (isDetached()) Companion.stopIfDetached(this); };

    private CompanionPresentation shown;
    private DisplayManager.DisplayListener listener;
    private DisplayManager listenerDm;   // where the listener is registered: DisplayManager's listeners are process-wide, stop() must unregister it
    private Context held;   // the game hold's context while it runs (GameHold)
    private boolean stopped;
    private boolean detached;   // detached for a configuration-change relaunch: GameHold stays up until rebind or final stop
    /** Set once decide() resolves: whether this run is allowed to take the second display at all. Until then, a hot-plugged display is ignored. */
    private boolean allowed;
    /** Set while the game's activity is stopped (Home or another app is in front, or the screen is off): the companion's window is off the second display
     * then, which goes back to whatever Android shows there. A Presentation is not closed by its activity stopping, so without this the companion stayed
     * on the bottom screen over the home screen or the other app (seen on the AYN Thor, 2026-11-15). */
    private boolean away;
    /** The player hid the second display's companion or page with a four-finger tap on the game ({@link Companion#toggleScreen}): Android's own screen there until the
     *  next one (or the next run). Nothing shows it again meanwhile: not the game's return to the front, a display that comes, or the companion loading late */
    private boolean hidden;
    private DualScreenMode mode = DualScreenMode.COMPANION;
    private boolean liveCropAvailable = false;
    /** Peanuts' page on the second display meanwhile (GameScreen.LOADING / PLAYING), -1 none */
    private int wanted = -1;
    private boolean preparedSeen;
    private volatile boolean preparing;
    private boolean screenUp;
    /** CompanionScreen shows the companion's page; false: it is only black, the screen a game on the TV left ({@link #cover}) */
    private boolean screenPage;
    /** This run plays on a TV or monitor: Play on the TV started it there (Screens.TV), or moved it there when the TV came ({@link #moveTo}) */
    private boolean tvRun;
    /** The question what a new screen shows, null: not open */
    private dev.peanuts.ui.ScreenAsk asking;
    /** The host of this process runs: it goes on when the activity is made again */
    private static boolean hostRuns;
    /** The TV this process moved the game to ({@link #moveTo}): Android makes the game's activity again there, and the new one has the first start's intent */
    private static int movedTo = Display.INVALID_DISPLAY;
    /** The system had the device's own screen off when something was to go there */
    private boolean builtInOff;
    /** The display the game was started on (ScreenPlace), INVALID_DISPLAY once it is gone or refused the game */
    private int home = Display.INVALID_DISPLAY;
    /** When the game was last sent home (uptime), 0: not in this round */
    private long movedHomeAt;
    /** When CompanionScreen was last started (uptime): until it is resumed it is not in front yet, and needs no second start */
    private long screenOpenedAt;
    /** Each display keeps a focused window of its own (perDisplayFocus), read at the start */
    private boolean perDisplay = true;
    private long startedAt;
    /** The companion's page over the game (CompanionDialog), from the in-game menu's Companion row; null while it is closed */
    private CompanionDialog here;
    /** Waiting for the second display while another window of Peanuts' still has it (#3405) */
    private final ScreenTurn turn = new ScreenTurn();
    private final Runnable showAgain = () -> { if (allowed && !stopped) show(); };
    private final Runnable pageAgain = () -> { if (!stopped && !away) { openPage(); if (GameScreen.mode() >= 0) tellPage("none"); } };

    /**
     * The start page's limit (LOADING_MAX_MS). It counts from the end of the preparing step: while the host prepares shaders before the game starts
     * (GameActivity.prewarmTick, minutes for a large game) no companion can come up, and the page closed a minute in, the second screen dark for the rest.
     */
    private final Runnable loadingLimit = new Runnable() {
        @Override public void run() {
            if (allowed || stopped) return;
            boolean isPreparing = preparing;
            if (isPreparing) ui.postDelayed(this, 1000);
            else if (!preparedSeen) settle();
            else { preparedSeen = false; ui.postDelayed(this, LOADING_MAX_MS); }
            if (isPreparing) preparedSeen = true;
        }
    };

    public CompanionDisplayController(Activity game, String gameName) {
        this.game = game;
        this.gameName = gameName;
    }

    /** Rebinds session state from a controller detached during a configuration-change relaunch, keeping GameHold alive. */
    public CompanionDisplayController(Activity game, String gameName, CompanionDisplayController prev) {
        this.game = game;
        this.gameName = gameName;
        prev.cancelDetachTimeout();
        this.held = prev.held;
        prev.held = null;
        prev.detached = false;
        this.startedAt = prev.startedAt;
        this.allowed = prev.allowed;
        this.wanted = prev.wanted;
        this.away = prev.away;
        this.liveCropAvailable = prev.liveCropAvailable;
        this.builtInOff = prev.builtInOff;
        this.mode = prev.mode;
        this.hidden = prev.hidden;
        this.preparedSeen = prev.preparedSeen;
        this.preparing = prev.preparing;
        this.tvRun = prev.tvRun;
        this.home = prev.home;
        this.perDisplay = prev.perDisplay;
    }

    private void cancelDetachTimeout() {
        ui.removeCallbacks(detachTimeout);
    }

    boolean owns(Activity candidate) { return candidate != null && candidate == game; }
    boolean isStopped() { return stopped; }
    boolean isDetached() { return detached; }

    /** GameActivity.prewarmTick: the host is preparing shaders before the game starts (or has not said yet) */
    void preparing(boolean on) { preparing = on; if (on) preparedSeen = true; }   // (seen even when it ends before the limit first looks)

    /** The running game's title ID (null between games): CompanionPage asks it for the game's CRT filter */
    String runningTitleId() { return stopped ? null : titleId(game); }

    /** When this run started (SystemClock.elapsedRealtime): the stats page's run clock (GameScreen) */
    long startedAt() { return startedAt; }

    /** Whether the built-in display's companion activity (CompanionScreen, Swap screens or a game on the TV) should be up now */
    boolean screenWanted() { return screenUp && !stopped && !away; }
    boolean screenPage() { return screenPage; }

    private static void tell(Context c, String state) {
        if (c == null) return;
        Display d = c instanceof Activity ? ((Activity) c).getDisplay() : null;
        try {
            c.sendBroadcast(new android.content.Intent(Companion.STATE).setPackage(c.getPackageName()).putExtra("state", state)
                    .putExtra("game_display", d == null ? Display.INVALID_DISPLAY : d.getDisplayId()));
        } catch (RuntimeException ignored) {}
    }

    /** Until decide(): the start page if a companion is installed, the game's cover if Settings keep one, else nothing */
    private static int firstPage(Activity game) {
        if (!PeanutsPrefs.bottomScreen(game)) return -1;
        String id = titleId(game);
        boolean off = CompanionSection.secondScreen(game, id).equals(CompanionSection.OFF);
        if (!off && companionInstalled(game, id)) return GameScreen.LOADING;
        return PeanutsPrefs.bottomScreenInGames(game) ? GameScreen.PLAYING : -1;
    }

    /** As the runtime finds it: a package beside the pack whose manifest names this title */
    static boolean companionInstalled(Activity game, String id) {
        String pack = game.getIntent().getStringExtra("pack");
        java.io.File parent = pack == null ? null : new java.io.File(pack).getAbsoluteFile().getParentFile();
        return parent != null && CompanionSection.packageFor(new java.io.File(parent, "peanuts"), id) != null;
    }

    /** No companion after all: the game's cover if Settings keep one, else the display goes back to Android */
    private void settle() {
        wanted = PeanutsPrefs.bottomScreen(game) && PeanutsPrefs.bottomScreenInGames(game) ? GameScreen.PLAYING : -1;
        if (wanted < 0) GameScreen.close(); else if (!away) openPage();
        tellPage("none");
    }

    private void openPage() {
        if (hidden || wanted < 0 || listenerDm == null) return;
        Display d = secondDisplay(game, listenerDm);
        // The built-in display only accepts an activity, which opens when the companion is ready.
        if (d == null || d.getDisplayId() == Display.DEFAULT_DISPLAY) return;
        RuntimeException no = GameScreen.open(game, d, titleId(game), gameName, wanted);
        if (no == null) { turn.done(); return; }
        if (turn.first()) Log.w(Companion.TAG, "game screen not shown on display " + d.getDisplayId() + ": " + no);
        // Android 17 takes one Presentation a display, and Home's bottom screen can still have it as the game comes to the front. Only the game's own page
        // waits for it: the start page would then be in the companion's way
        if (wanted == GameScreen.PLAYING && turn.again(taken(no, d))) { ui.removeCallbacks(pageAgain); ui.postDelayed(pageAgain, ScreenTurn.GAP_MS); }
    }

    /** Android refused a window on d though the display is there: another one has it (ScreenTurn) */
    private static boolean taken(RuntimeException e, Display d) { return e instanceof WindowManager.InvalidDisplayException && d.isValid(); }

    /** What is really on the second display now; nothing: {@code otherwise} */
    private void tellPage(String otherwise) {
        int m = GameScreen.mode();
        tell(game, m == GameScreen.LOADING ? "loading" : m == GameScreen.PLAYING ? "playing" : otherwise);
    }

    static String titleId(Activity game) { return String.valueOf(game.getIntent().getStringExtra("title_id")); }

    /** The game left the foreground (GameActivity.onStop): the companion's window is taken off the second display until {@link #back}. */
    public void away() {
        if (stopped || away) return;
        away = true;
        closeHere();   // back to the game when it is in front again
        closeAsk();   // asked again then
        CompanionBeside.update();   // not beside a game in the background
        tell(game, "away");
        if (screenUp) { screenUp = false; CompanionScreen.close(); Log.i(Companion.TAG, "the game left the foreground: the companion's screen is closed until it is back"); }
        turn.done();
        if (ScreenTurn.windowsGo(Build.VERSION.SDK_INT)) {   // Android takes the windows off by itself, and showing one again brings nothing back: they are made again (back)
            GameScreen.close();
            if (shown != null) { closeWindows(); Log.i(Companion.TAG, "the game left the foreground: the companion is closed until it is back"); }
            return;
        }
        GameScreen.away();
        if (hidePresentation()) {
            // Hidden, not dismissed: a window made again came back black until the companion drew something new (its page is only sent when it changes)
            Log.i(Companion.TAG, "the game left the foreground: the companion is off the second display until it is back");
        }
    }

    /** The game is in front again (GameActivity.onStart): the companion is shown again when this run had it. */
    public void back() {
        if (!away) return;
        away = false;
        if (stopped) return;
        tellPage("free");
        if (wanted >= 0 && !hidden) { if (GameScreen.mode() < 0) openPage(); else GameScreen.back(); }
        if (!allowed && wanted == GameScreen.LOADING) {
            ui.removeCallbacks(loadingLimit);
            ui.postDelayed(loadingLimit, LOADING_MAX_MS);
            decide();
        }
        retarget();   // Settings › TV and monitors may have changed meanwhile
        place();   // the game may come back on another display (Recents): it goes home first, the companion is shown after that
        outside();   // a screen that came, or another choice in Settings meanwhile
    }

    /** The game is the top activity again (GameActivity.onTopResumedActivityChanged): back from Recents, or a tap on its display. See {@link #place} */
    public void gameOnTop() {
        if (stopped || away) return;
        place();
    }

    /** The game's display: Android moves the game's task without telling the activity (Recents starts it on the display Recents runs on) */
    private static int displayOf(Activity game) {
        Display d = game.getDisplay();
        return d != null ? d.getDisplayId() : Display.DEFAULT_DISPLAY;
    }

    /** The game back on its home display, the companion where it belongs (ScreenPlace), and the built-in screen black while the game is on the TV ({@link #cover}):
     *  after the background, on each return to the front, and when a display comes or goes. Before, a game that Recents had moved to the companion's display
     *  stayed there, and the companion was gone or on the other screen (#183) */
    private void place() {
        placeCompanion();
        cover();
        TvPicture.fit(game);   // a move between displays with the same configuration calls no onConfigurationChanged
        CompanionBeside.update();   // beside the game when the companion shows nowhere else
    }

    @SuppressWarnings("fallthrough")
    private void placeCompanion() {
        DisplayManager dm = listenerDm;
        if (dm == null || stopped || away || game.isFinishing() || game.isDestroyed()) return;
        int g = displayOf(game);
        if (home != Display.INVALID_DISPLAY) { Display h = dm.getDisplay(home); if (h == null || !h.isValid()) home = Display.INVALID_DISPLAY; }
        boolean tried = false;
        if (movedHomeAt != 0) {   // the game was sent home: it got there, it is still on its way (wait for the check below), or Android refused
            if (home == Display.INVALID_DISPLAY || g == home) movedHomeAt = 0;
            else if (SystemClock.uptimeMillis() - movedHomeAt < MOVE_HOME_MS) return;
            else tried = true;
        }
        Display sd = shown != null ? shown.getDisplay() : null;
        int on = sd != null ? sd.getDisplayId() : Display.INVALID_DISPLAY;
        switch (ScreenPlace.decide(g, home, tried, tvRun || PeanutsPrefs.swapScreens(game), allowed, screenUp, on)) {   // a plain start: the player may move it (Recents)
            case ScreenPlace.MOVE_BACK:
                movedHomeAt = SystemClock.uptimeMillis();
                if (moveHome(game, home)) {
                    Log.i(Companion.TAG, "the game came to the front on display " + g + ", not on display " + home + " where it was started: it goes back there");
                    ui.postDelayed(() -> { if (!stopped) place(); }, MOVE_HOME_MS + 100);   // a move Android ignored: the companion follows then
                    return;
                }
                // fall through: refused
            case ScreenPlace.FOLLOW:
                Log.i(Companion.TAG, "the game stays on display " + g + " (display " + home + " refused it or is gone, or the player moved it): the companion takes the other display");
                home = Display.INVALID_DISPLAY;
                movedHomeAt = 0;
                if (allowed) { closeWindows(); show(); }
                return;
            case ScreenPlace.RESHOW:
                Log.i(Companion.TAG, "the companion was on the game's display " + g + ": it moves to the other one");
                closeWindows();
                show();
                return;
            case ScreenPlace.SHOW:
                if (hidden) return;   // a four-finger tap hid it (toggleScreen)
                if (shown != null) {
                    if (resumePresentation()) return;
                }
                if (!screenUp || !screenPage) show();   // nothing up (back from the background, or Android closed CompanionScreen: Recents, Home), or only the black screen of a game on the TV
                else if (!CompanionScreen.inFront() && SystemClock.uptimeMillis() - screenOpenedAt > SCREEN_OPENING_MS) { Log.i(Companion.TAG, "the companion's screen was behind another one on its display: it comes to the front"); screenToFront(); }   // the AYN Thor's Recents and Home can leave it paused behind them
                return;
            default:
        }
    }

    /** Starts the game's activity on display id: singleTask, so Android moves its task there and brings it to the front (an intent with no title ID is a
     *  no-op in GameActivity.onNewIntent; GameReturn goes this way too) */
    private static boolean moveHome(Activity game, int id) {
        try {
            game.startActivity(new android.content.Intent(game, game.getClass()).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK
                            | android.content.Intent.FLAG_ACTIVITY_REORDER_TO_FRONT | android.content.Intent.FLAG_ACTIVITY_NO_ANIMATION),
                    android.app.ActivityOptions.makeBasic().setLaunchDisplayId(id).toBundle());
            return true;
        } catch (RuntimeException e) { Log.w(Companion.TAG, "the game could not go back to display " + id + ": " + e); return false; }
    }

    /** Hides the Presentation and pauses polling without unregistering window observers (so brightnessObserver survives hide/show). */
    private boolean hidePresentation() {
        if (shown == null) return false;
        try { shown.hide(); } catch (RuntimeException ignored) {}
        try { shown.pausePage(); } catch (RuntimeException ignored) {}   // hide() runs no onStop: pause polling and tell the runtime here
        return true;
    }

    /** Shows a hidden Presentation again and resumes polling with an immediate frame refresh. */
    private boolean resumePresentation() {
        if (shown == null) return false;
        if (shown.isShowing() && !shown.isPaused()) return true;
        try {
            shown.show();
            shown.resumePage();
            return true;
        } catch (RuntimeException e) {
            Log.w(Companion.TAG, "companion not shown again: " + e);
            dismissPresentation();   // its display went away meanwhile
            return false;
        }
    }

    /** Dismisses the Presentation and runs full page teardown (including brightnessObserver cleanup). */
    private void dismissPresentation() {
        CompanionPresentation p = shown;
        shown = null;
        if (p == null) return;
        try { p.dismiss(); } catch (RuntimeException ignored) {}
        finally { p.stopPage(); }
    }

    /** The companion's windows closed, to be shown again on another display */
    private void closeWindows() {
        if (screenUp) { screenUp = false; CompanionScreen.close(); }
        dismissPresentation();
    }

    /** CompanionScreen on the built-in, default display (singleInstance: when it is up already, its onNewIntent takes the new mode) */
    private static void startScreen(Activity game, String gameName) {
        game.startActivity(new android.content.Intent(game, CompanionScreen.class).putExtra("name", gameName)
                        .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK | android.content.Intent.FLAG_ACTIVITY_NO_ANIMATION),
                android.app.ActivityOptions.makeBasic().setLaunchDisplayId(Display.DEFAULT_DISPLAY).toBundle());
    }

    /**
     * Play on the TV (#358): while the game is on the TV, the device's screen it left is black, as if it were off (the AYN Thor's top screen; a phone's own
     * screen the same), unless the system has turned that screen off itself (a handheld's own TV mode comes first). Nothing there to tap by mistake, and Home does not stay up behind the game: a tap on Home took the controller from it. A companion goes
     * on as before: on the Thor's Screen-2, or on this screen on a phone (CompanionScreen takes its page then). Back on a screen of the device (the TV came off
     * and Android moved the game to the built-in one), the black screen goes.
     */
    private void cover() {
        if (stopped || away || game.isFinishing() || game.isDestroyed()) return;
        if (!(tvRun && Screens.onTv(game))) {
            if (screenUp && !screenPage) { screenUp = false; CompanionScreen.close(); Log.i(Companion.TAG, "the game is on a screen of the device again: the black screen goes"); }
            return;
        }
        if (screenUp) {   // the page or the black screen is up: in front again after Home or Recents on its display
            if (!screenPage && !CompanionScreen.inFront() && SystemClock.uptimeMillis() - screenOpenedAt > SCREEN_OPENING_MS) screenToFront();
            return;
        }
        Display builtIn = listenerDm != null ? listenerDm.getDisplay(Display.DEFAULT_DISPLAY) : null;
        if (builtIn == null || !builtIn.isValid()) return;
        if (isOff(builtIn)) { builtInOff = true; Log.i(Companion.TAG, "the game is on the TV and the system has turned the built-in screen off: nothing of Peanuts goes there"); return; }   // a handheld's own TV mode (the AYN firmware turns its screens off on HDMI)
        try {
            screenUp = true;
            screenPage = false;
            screenOpenedAt = SystemClock.uptimeMillis();
            startScreen(game, gameName);
            Log.i(Companion.TAG, "the game is on the TV: the built-in screen is black meanwhile");
        } catch (RuntimeException e) {
            screenUp = false;
            Log.w(Companion.TAG, "the built-in screen was not made black: " + e);
        }
    }

    /** What the connected TV, monitor or projector shows (PeanutsPrefs.TV_*) */
    private boolean shows(String what) { return what.equals(Screens.shows(game)); }

    /** The host runs (GameActivity.start): before, a move to another display makes the activity again with no game to attach to, and the start ends in an error */
    void hostUp() { hostRuns = true; outside(); }

    /** An outside screen and the game each where the player's answer puts them; without an answer yet it is asked */
    private void outside() {
        if (!hostRuns || listenerDm == null || stopped || away || game.isFinishing() || game.isDestroyed()) return;
        Display d = Screens.outside(game);
        if (d == null || asking != null && asking.on(d.getDisplayId())) return;   // being asked: another display that comes does not start its time again
        boolean onIt = Screens.onOutside(game);
        if (!onIt && shows(PeanutsPrefs.TV_ASK)) ask(d, true);
        else if (!onIt && shows(PeanutsPrefs.TV_GAME)) moveTo(d.getDisplayId());
        else if (onIt && tvRun && !shows(PeanutsPrefs.TV_GAME) && !shows(PeanutsPrefs.TV_ASK)) moveTo(Display.DEFAULT_DISPLAY);   // tvRun: not a launcher that is on the TV itself (DeX)
    }

    /** The question on the screens (dev.peanuts.ui.ScreenAsk), always on the device. fresh: a screen without an answer, where the game goes to it by itself after a while */
    private void ask(Display d, boolean fresh) {
        closeAsk();
        Log.i(Companion.TAG, "what the screen shows is asked: " + Screens.describe(game, d));
        boolean onIt = Screens.onOutside(game);
        CompanionScreen s = onIt ? CompanionScreen.current : null;   // with the game on the TV, over the companion's screen on the device
        dev.peanuts.ui.ScreenAsk q = new dev.peanuts.ui.ScreenAsk(d, fresh, (what, picked) -> {
            asking = null;
            if (stopped || !d.isValid()) return;
            Screens.answer(game, d, what, picked);
            tvChanged();
        });
        asking = q;
        q.show(s != null && !s.isFinishing() ? s : game, !onIt, Companion.forTv(game), Screens.shows(game));
    }

    /** The in-game menu's TV row: the same question, for the screen connected now */
    void askAgain() {
        Display d = stopped || away || listenerDm == null ? null : Screens.outside(game);
        if (d != null) ask(d, false);
    }

    private void closeAsk() {
        dev.peanuts.ui.ScreenAsk q = asking;
        asking = null;
        if (q != null) q.close();
    }

    /** The player said what the outside screen shows: it applies now */
    private void tvChanged() {
        if (stopped || away || game.isFinishing() || game.isDestroyed()) return;
        Log.i(Companion.TAG, "the TV shows: " + Screens.shows(game));
        if (shows(PeanutsPrefs.TV_COMPANION)) hidden = false;   // asked for: a four-finger tap before no longer hides it
        retarget();
        Display d = Screens.outside(game);
        boolean onIt = Screens.onOutside(game);
        if (d != null && onIt != shows(PeanutsPrefs.TV_GAME)) { moveTo(onIt ? Display.DEFAULT_DISPLAY : d.getDisplayId()); return; }   // place() shows the companion once the game is there
        if (allowed && !hidden && !resumePresentation()) show();
        CompanionBeside.update();
    }

    /**
     * The running game goes to the TV, as a console does when it is docked, or back to the device. Its activity is in a task of its own (the manifest's
     * taskAffinity), which Android moves to another display and makes again there; the game runs on
     */
    private void moveTo(int id) {
        boolean toTv = id != Display.DEFAULT_DISPLAY;
        if (!toTv) closeWindows();   // what is up there (the companion's page, or black) goes first
        if (!moveHome(game, id)) { place(); return; }
        Log.i(Companion.TAG, "the game moves to " + (toTv ? "the TV or monitor, display " + id : "the device's screen"));
        tvRun = toTv;
        movedTo = toTv ? id : Display.INVALID_DISPLAY;   // for the activity made again there (start)
        home = id;
        movedHomeAt = SystemClock.uptimeMillis();
        GameReturn.startedOn(game, id);   // the app's icon brings it back there
        ui.postDelayed(() -> { if (!stopped) place(); }, MOVE_HOME_MS + 100);
    }

    /** The companion's window closed when it belongs on another screen now: the next {@link #show} opens it there */
    private void retarget() {
        if (shown == null || listenerDm == null) return;
        Display to = companionDisplay(game, listenerDm);
        if (to == null || shown.getDisplay() == null || to.getDisplayId() != shown.getDisplay().getDisplayId()) closeWindows();
    }

    /** CompanionScreen is up: its start made the built-in display the top one, which would hand the controller to its window (gameKey passes the keys on, but
     *  the game's own window should have them). The game's activity is started again on its own display: it is singleTask, so that only brings it to the front, and an intent with no title ID
     *  is a no-op in its onNewIntent. Its display, and the controller, are the game's again. */
    void refocusGame() {
        if (!perDisplay || stopped || away || game == null || game.isFinishing()) return;   // without per-display focus the built-in display stays on top (screenTouched)
        Display d = game.getDisplay();
        if (d == null) return;
        try {
            game.startActivity(new android.content.Intent(game, game.getClass()).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK
                            | android.content.Intent.FLAG_ACTIVITY_REORDER_TO_FRONT | android.content.Intent.FLAG_ACTIVITY_NO_ANIMATION),
                    android.app.ActivityOptions.makeBasic().setLaunchDisplayId(d.getDisplayId()).toBundle());
        } catch (RuntimeException e) { Log.w(Companion.TAG, "the game's display did not take the focus back: " + e); }
    }

    /** CompanionScreen went away without {@link #away} or {@link #stop}: Home or Recents on its display finished it (noHistory). It is opened again when the game
     *  comes back to the front ({@link #back}); before, screenUp stayed set and the companion never came back in this run. */
    void screenGone() {
        if (!screenUp) return;
        screenUp = false;
        closeAsk();   // it was over that screen, or is asked again from the menu
        Log.i(Companion.TAG, "the companion's screen was closed on its display: it opens again when the game is back in front");
    }

    /** A controller's key that reached CompanionScreen (its window has the built-in display's focus; ScreenKeys): the game's, as from its own window */
    boolean gameKey(android.view.KeyEvent e) {
        return !stopped && !game.isFinishing() && game.dispatchKeyEvent(e);
    }

    /** A controller's stick or trigger that reached CompanionScreen: the game's, as {@link #gameKey} */
    boolean gameMotion(android.view.MotionEvent e) {
        return !stopped && !game.isFinishing() && game.dispatchGenericMotionEvent(e);
    }

    /** A touch on the companion's page on the built-in display. Without per-display focus only the top display has a focused window, and Android hands Back
     *  from the built-in display's navigation bar to that display's focused window: with the game's display on top there is none, and Back waited 5 s and
     *  ended in "isn't responding" (the AYN Thor keeps a focused window per display, a phone may not). A tap on the game's screen puts its display on top;
     *  a touch here (the edge swipe that shows the navigation bar starts here too) puts the built-in one back on top before Back can come. The controller
     *  then reaches CompanionScreen, which hands it to the game (gameKey, gameMotion) */
    void screenTouched() {
        CompanionScreen s = CompanionScreen.current;
        if (perDisplay || !screenWanted() || s == null || CompanionScreen.onTop() || s.isFinishing()) return;
        screenToFront();
    }

    /** CompanionScreen to the front of the built-in display, and that display to the top (singleInstance: the activity there is brought forward) */
    private static void screenToFront() {
        CompanionScreen s = CompanionScreen.current;
        if (s == null || s.isFinishing()) return;
        try {
            s.startActivity(new android.content.Intent(s, CompanionScreen.class).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK
                            | android.content.Intent.FLAG_ACTIVITY_REORDER_TO_FRONT | android.content.Intent.FLAG_ACTIVITY_NO_ANIMATION),
                    android.app.ActivityOptions.makeBasic().setLaunchDisplayId(Display.DEFAULT_DISPLAY).toBundle());
        } catch (RuntimeException e) { Log.w(Companion.TAG, "the built-in display did not come to the top: " + e); }
    }

    /** Back on CompanionScreen's display (its navigation bar): what Back does in the game, the in-game panel */
    @SuppressWarnings("deprecation")
    void gameBack() {
        if (!stopped && !game.isFinishing()) game.onBackPressed();
    }

    /** Whether each display keeps a focused window of its own (config_perDisplayFocusEnabled; the AYN Thor: yes). Without it only the top display has one, and Back
     *  from the built-in display's navigation bar finds no window there while the game's display is on top: logged with the companion's start for reports. */
    private static boolean perDisplayFocus() {
        try {
            android.content.res.Resources r = android.content.res.Resources.getSystem();
            int id = r.getIdentifier("config_perDisplayFocusEnabled", "bool", "android");
            return id != 0 && r.getBoolean(id);
        } catch (RuntimeException e) { return false; }
    }

    public void setLiveCropAvailable(boolean available) {
        liveCropAvailable = available;
        if (!available && mode == DualScreenMode.LIVE_CROP) {
            mode = DualScreenMode.APPS;
            if (canToggle()) tell(game, "none");
            Log.i(Companion.TAG, "live crop unavailable: dual-screen mode LIVE_CROP -> APPS");
        }
    }
    public boolean isLiveCropAvailable() { return liveCropAvailable; }
    public DualScreenMode currentMode() { return mode; }

    /** The active dual-screen mode name ({@code "companion"}, {@code "live_crop"}, {@code "apps"}), or {@code null} when unavailable. */
    public String screenModeName() {
        if (!canToggle()) return null;
        switch (mode.effective(liveCropAvailable)) {
            case LIVE_CROP: return "live_crop";
            case APPS: return "apps";
            default: return "companion";
        }
    }

    /** Transitions the secondary display to {@code target}; returns whether Peanuts owns the screen, or {@code null} when unavailable. */
    public Boolean setMode(DualScreenMode target) {
        if (!canToggle() || target == null) return null;
        if (target == DualScreenMode.LIVE_CROP) {
            if (!liveCropAvailable) return null;
            hidden = true;
            mode = DualScreenMode.LIVE_CROP;
            GameScreen.away();
            hidePresentation();
            if (screenUp && screenPage) { screenUp = false; screenPage = false; CompanionScreen.close(); }
            tell(game, "live_crop");
            Log.i(Companion.TAG, "dual-screen mode -> LIVE_CROP (present hook pending C-ceiling-free wiring)");
            return true;
        }
        if (target == DualScreenMode.APPS) {
            hidden = true;
            mode = DualScreenMode.APPS;
            GameScreen.away();
            hidePresentation();
            if (screenUp && screenPage) { screenUp = false; screenPage = false; CompanionScreen.close(); }
            tell(game, "none");
            Log.i(Companion.TAG, "dual-screen mode -> APPS");
            return false;
        }
        if (!allowed && wanted < 0) wanted = GameScreen.PLAYING;
        hidden = false;
        mode = DualScreenMode.COMPANION;
        Log.i(Companion.TAG, "dual-screen mode -> COMPANION");
        if (allowed) place();
        else { if (GameScreen.mode() < 0) openPage(); else GameScreen.back(); tellPage("none"); }
        return true;
    }

    /**
     * A four-finger tap on the game's screen (GameActivity.fourFingerTap): the second display's companion or Peanuts' page is hidden, and Android's own screen is
     * there (the AYN Thor's launcher on Screen-2) until the next four-finger tap, which shows it again. With nothing of Peanuts' there (no companion, Settings ›
     * Games without a companion off), the tap brings the game's page for this run. Hidden the way {@link #away} hides it: the windows stay, so the companion
     * comes back with its page as it was. When live crop is available, cycles {@code COMPANION -> LIVE_CROP -> APPS -> COMPANION}.
     * → whether something is shown now; null: nothing to do (no second display, the game in the background or stopping)
     */
    public Boolean toggleScreen() {
        if (!canToggle()) return null;
        if (liveCropAvailable) {
            DualScreenMode prev = mode;
            DualScreenMode next = prev.next(true, true);
            Log.i(Companion.TAG, "four-finger tap: dual-screen mode " + prev + " -> " + next);
            return setMode(next);
        }
        if (!hidden) {
            if (screenIsUp()) {
                hidden = true;
                mode = DualScreenMode.APPS;
                GameScreen.away();
                hidePresentation();
                if (screenUp && screenPage) { screenUp = false; screenPage = false; CompanionScreen.close(); }   // the companion on the built-in display (Swap screens, the TV)
                tell(game, "none");
                Log.i(Companion.TAG, "four-finger tap: the second screen is Android's until the next one");
                return false;
            }
            if (!allowed && wanted < 0) wanted = GameScreen.PLAYING;   // nothing of Peanuts' there: the game's page for this run
        }
        hidden = false;
        mode = DualScreenMode.COMPANION;
        Log.i(Companion.TAG, "four-finger tap: the " + (allowed ? "companion" : "game's page") + " is back on the second screen");
        if (allowed) place();
        else { if (GameScreen.mode() < 0) openPage(); else GameScreen.back(); tellPage("none"); }
        return true;
    }

    private boolean canToggle() { return !stopped && !away && listenerDm != null && secondDisplay(game, listenerDm) != null; }
    private boolean screenIsUp() { return (shown != null && shown.isShowing() && !shown.isPaused()) || GameScreen.mode() >= 0 || screenUp && screenPage; }

    /** Whether the second display shows the companion or Peanuts' page now (what {@link #toggleScreen} would hide); null when toggleScreen could do nothing. The adb control's game command */
    Boolean screenShown() {
        if (!canToggle()) return null;
        if (liveCropAvailable && mode == DualScreenMode.LIVE_CROP) return true;
        return !hidden && screenIsUp();
    }

    /** Starts the game hold and, once the host has decided whether a companion loaded, shows it (or leaves the display alone). Keeps trying as displays come and go. */
    public void start() {
        if (listener != null) return;
        // A pack from before main.orig.bin gets the file now, on a thread of its own, before the host starts: the runtime waits for it (dev.peanuts.pack.PackUpgrade)
        try { dev.peanuts.pack.PackUpgrade.atGameStart(game); } catch (RuntimeException e) { Log.w(Companion.TAG, "pack upgrade: " + e); }
        stopped = false;
        detached = false;
        startedAt = SystemClock.elapsedRealtime();
        preparedSeen = false;
        allowed = false;
        away = false;
        hidden = false;
        mode = DualScreenMode.COMPANION;
        turn.done();
        screenUp = false;
        screenPage = false;
        home = displayOf(game);
        tvRun = game.getIntent().getBooleanExtra(Screens.TV, false) || home == movedTo;
        movedHomeAt = 0;
        perDisplay = perDisplayFocus();
        Screens.log(game, "the game starts on display " + home);
        registerDisplayListener();
        wanted = firstPage(game);
        openPage();
        tellPage("free");
        if (wanted == GameScreen.LOADING) ui.postDelayed(loadingLimit, LOADING_MAX_MS);
        decide();
        cover();   // Play on the TV: the built-in screen black while the game is there
        // A TV that is there already: Android makes the game's screen again when it moves between displays, and a TV that came meanwhile reached no listener
        // (seen on the AYN Thor, 2026-11-23: one simulated TV taken off and another put on at once left the game on the built-in screen)
        outside();
        GameHold.start(game, gameName);
        held = game.getApplicationContext();
    }

    /** Reattaches on the recreated Activity after a configuration change without stopping/restarting GameHold or resetting session state. */
    public void rebindStart() {
        if (listener != null) return;
        stopped = false;
        detached = false;
        turn.done();
        movedHomeAt = 0;
        registerDisplayListener();
        if (!away) {
            if (allowed) {
                show();
                CompanionBeside.update();
            } else {
                if (wanted >= 0 && !hidden) openPage();
                tellPage("free");
                if (wanted == GameScreen.LOADING) ui.postDelayed(loadingLimit, LOADING_MAX_MS);
                decide();
            }
            cover();
            outside();
        } else {
            tellPage("away");
        }
        if (held == null) {
            GameHold.start(game, gameName);
            held = game.getApplicationContext();
        }
    }

    private void registerDisplayListener() {
        DisplayManager dm = (DisplayManager) game.getSystemService(Activity.DISPLAY_SERVICE);
        listener = new DisplayManager.DisplayListener() {
            @Override public void onDisplayAdded(int id) {
                if (stopped) return;
                Screens.log(game, "display " + id + " came");
                outside();
                retarget();   // the companion on another screen moves to the TV that shows it
                if (allowed) show(); else if (!away) openPage();
                CompanionBeside.update();   // a TV that took the companion: no longer beside the game
            }
            @Override public void onDisplayRemoved(int id) {
                if (stopped) return;
                Log.i(Companion.TAG, "display " + id + " went away");
                if (asking != null && asking.on(id)) closeAsk();
                if (id == movedTo) movedTo = Display.INVALID_DISPLAY;
                if (id == home && screenUp) { screenUp = false; CompanionScreen.close(); Log.i(Companion.TAG, "the game's display went away: the built-in screen is cleared before Android moves the game there"); }   // the black screen, or the page (shown again where it belongs, below)
                if (id == home) home = Display.INVALID_DISPLAY;   // the clip-on screen or the TV came off: the game stays where Android puts it (the built-in display)
                if (allowed && shown != null && shown.getDisplay() != null && shown.getDisplay().getDisplayId() == id) { dismissPresentation(); show(); }
                if (!allowed && id == GameScreen.displayId()) { GameScreen.close(); if (!away) openPage(); }
                CompanionBeside.update();   // the TV that had the companion went: beside the game again at once
                ui.postDelayed(() -> { if (!stopped) place(); }, DISPLAY_SETTLE_MS);   // Android moves the game's task off that display: CompanionScreen must not stay under it
            }
            /** The device's own screen, off while the game was on the TV, is on again; pause or resume GameScreen when its display changes state. */
            @Override public void onDisplayChanged(int id) {
                if (stopped) return;
                if (id == Display.DEFAULT_DISPLAY && builtInOff && !away && !isOff(dm.getDisplay(id))) { builtInOff = false; place(); }
                if (id == GameScreen.displayId() && !away) {
                    Display d = dm.getDisplay(id);
                    GameScreen.setActive(d != null && !isOff(d));
                }
            }
        };
        if (dm != null) {
            dm.registerDisplayListener(listener, null);
            listenerDm = dm;
        }
    }

    /** Detaches Activity-bound windows and listeners for a configuration-change relaunch while keeping GameHold running. */
    public void detachForConfigChange() {
        if (stopped) return;
        closeHere();
        closeAsk();
        stopped = true;
        detached = true;
        ui.removeCallbacksAndMessages(null);
        GameScreen.close();
        dismissPresentation();
        screenUp = false; screenPage = false;
        if (listenerDm != null && listener != null) { try { listenerDm.unregisterDisplayListener(listener); } catch (RuntimeException ignored) {} }
        listener = null; listenerDm = null;
        game = null;   // release destroyed Activity immediately while waiting for rebind or timeout
        ui.postDelayed(detachTimeout, DETACH_TIMEOUT_MS);
    }

    public void stop() {
        if (stopped && !detached) return;
        cancelDetachTimeout();
        tell(held, "stopped");
        closeHere();
        closeAsk();
        CompanionBeside.stop();
        stopped = true;
        detached = false;
        wanted = -1;
        GameScreen.close();
        ui.removeCallbacksAndMessages(null);
        if (held != null) { GameHold.stop(held); held = null; }
        dismissPresentation();
        screenUp = false; screenPage = false; tvRun = false; CompanionScreen.close();
        if (listenerDm != null && listener != null) { try { listenerDm.unregisterDisplayListener(listener); } catch (RuntimeException ignored) {} }
        listener = null; listenerDm = null;   // unregistered: the listener holds the game activity, and DisplayManager's listeners outlive it
        game = null;
    }

    /** Polls Bridge.rtState() until it leaves RT_PENDING, then decides once whether to take the display. A title update/reinstall never changes this mid-run,
     * so one decision for the game's whole life is enough - onDisplayAdded/Removed above keep tracking the physical display after that. */
    private void decide() {
        if (stopped || game.isFinishing() || game.isDestroyed()) return;
        int state = Bridge.rtStateSafe();
        boolean developerReadout = PeanutsPrefs.developerReadout(game);
        if (state == Bridge.RT_PENDING && !developerReadout) {
            ui.postDelayed(this::decide, DECIDE_POLL_MS);
            return;
        }
        if (CompanionSection.secondScreen(game, titleId(game)).equals(CompanionSection.OFF)) {
            Log.i(Companion.TAG, "second screen is Off in this title's settings: companion not shown");
            settle();
            return;
        }
        if (state != Bridge.RT_LOADED && !developerReadout) {
            Log.i(Companion.TAG, "no companion loaded for this title (state=" + state + "): the second display is left to Android, not taken over");
            settle();
            return;
        }
        if (state == Bridge.RT_FAILED) Log.w(Companion.TAG, "a companion package was found but the runtime refused it (see earlier \"peanuts\" logs); " +
                (developerReadout ? "showing the developer readout instead" : "second display left to Android"));
        allowed = true;
        show();
        CompanionBeside.update();   // no screen took it: beside the game, with a controller
    }

    private void show() {
        DisplayManager dm = listenerDm;
        if (dm == null || shown != null || screenUp && screenPage || away || hidden || stopped || game.isFinishing() || game.isDestroyed()) return;   // away: shown again by back(); hidden: by toggleScreen
        Display d = companionDisplay(game, dm);
        if (d == null) { Log.i(Companion.TAG, "no second display: companion not shown"); tell(game, "none"); return; }
        if (d.getDisplayId() == Display.DEFAULT_DISPLAY) {   // Swap screens or the TV: Android takes no Presentation there, the page gets an activity (CompanionScreen)
            if (isOff(d)) { builtInOff = true; Log.i(Companion.TAG, "the built-in screen is off: the companion is not shown there"); tell(game, "none"); return; }
            try {
                boolean wasBlack = screenUp;
                screenUp = true;
                screenPage = true;
                screenOpenedAt = SystemClock.uptimeMillis();
                startScreen(game, gameName);   // over the black screen of a game on the TV: the same activity takes the page (CompanionScreen.onNewIntent)
                Log.i(Companion.TAG, "companion on the built-in display (the game is on another one" + (wasBlack ? ", the black screen gives way" : "") + "; per-display focus "
                        + (perDisplay ? "on" : "off: this display stays on top, the controller goes to the game through it") + ")");
                wanted = -1;
                GameScreen.close();
                tell(game, "shown");
            } catch (RuntimeException e) {
                screenUp = false;
                Log.w(Companion.TAG, "companion not shown on the built-in display: " + e);
                settle();
            }
            return;
        }
        try {
            shown = new CompanionPresentation(game, d, gameName);
            shown.show();
            Log.i(Companion.TAG, "companion on display " + d.getDisplayId() + " \"" + d.getName() + "\"");
            turn.done();
            wanted = -1;
            GameScreen.closeSoon();
            tell(game, "shown");
        } catch (RuntimeException e) {   // another window has the display, it refuses app windows, or it went away between the query and show()
            dismissPresentation();   // Android started the dialog before it refused the window, and does not stop it: its page would go on polling with no window
            boolean first = turn.first();
            if (turn.again(taken(e, d))) {
                // Android 17 takes one Presentation a display (#3405): Peanuts' page gives way first there, and Home's bottom screen may still be going
                if (first) Log.i(Companion.TAG, "display " + d.getDisplayId() + " takes no second window: the page there gives way to the companion");
                wanted = -1;
                GameScreen.close();
                ui.removeCallbacks(showAgain);
                ui.postDelayed(showAgain, ScreenTurn.GAP_MS);   // Android takes a closed window off the display a moment later
                return;
            }
            Log.w(Companion.TAG, "companion not shown on display " + d.getDisplayId() + ": " + e);
            settle();
        }
    }

    /** The companion's display: one of the device's own screens that the game is not on, never a TV (dev.peanuts.Screens, #358). With the game on the built-in,
     *  default display: the device's second screen (the Thor's Screen-2). With the game elsewhere (on the TV, or the other screen with Swap screens): the device's
     *  second screen when the game is not on it, else the built-in, default display */
    static Display secondDisplay(Activity game, DisplayManager dm) {
        int own = displayOf(game);
        Display second = Screens.deviceScreen(game, dm, own);
        if (own == Display.DEFAULT_DISPLAY || second != null) return second;
        Display builtIn = dm.getDisplay(Display.DEFAULT_DISPLAY);
        return builtIn != null && builtIn.isValid() ? builtIn : null;
    }

    /** Where the companion goes: with the companion picked for the TV (#1087) a TV or monitor while the game is on a screen of the device, else {@link #secondDisplay} */
    private static Display companionDisplay(Activity game, DisplayManager dm) {
        Display tv = PeanutsPrefs.TV_COMPANION.equals(Screens.shows(game)) && !Screens.onOutside(game) ? Screens.outside(game) : null;
        return tv != null ? tv : secondDisplay(game, dm);
    }

    private static boolean isOff(Display d) { return d != null && d.getState() == Display.STATE_OFF; }

    /** Whether the companion may show beside the game (CompanionBeside): it has loaded, the game is in front on a device without a second screen of its own and
     *  not on a TV, and no other screen shows the companion (a TV that shows it, the device's screen while the game is on a TV) */
    boolean besideFree() {
        return allowed && !stopped && !away && shown == null && !(screenUp && screenPage) && !Screens.onTv(game) && !Companion.hasSecondDisplay(game);
    }

    /** Why the in-game menu's Companion row cannot open the page now, for the row to show; null: it can ({@link #openHere}) */
    String notHere() {
        if (stopped || away || game.isFinishing()) return "Not now";
        if (shown != null) return "On the TV";
        if (CompanionBeside.on()) return "Beside the game";
        if (screenUp && screenPage) return "On the device's screen";   // the game is on the TV
        if (!allowed) return Bridge.rtStateSafe() == Bridge.RT_PENDING ? "Still loading" : "Did not load";
        return null;
    }

    /** The in-game menu's Companion row, once its menu is closed: the page over the game until Back or B */
    void openHere() {
        if (here != null || notHere() != null) return;
        here = new CompanionDialog(game, gameName);
        here.setOnDismissListener(d -> here = null);
        try { here.show(); } catch (RuntimeException e) { Log.w(Companion.TAG, "the companion's page did not open over the game: " + e); here = null; return; }
        Log.i(Companion.TAG, "the companion's page is open over the game (in-game menu)");
    }

    private void closeHere() {
        if (here == null) return;
        try { here.dismiss(); } catch (RuntimeException ignored) {}
        here = null;
    }
}
