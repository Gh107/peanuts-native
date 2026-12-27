package dev.peanuts.ui;

import android.app.Activity;
import android.app.Presentation;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Display;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.FrameLayout;

import java.io.File;

import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.R;
import dev.peanuts.PeanutsPrefs;

/**
 * The game's side of the second display (game process, Companion): the start page until its companion is up,
 * or the game's cover in place of one (Settings › Screens › Games without a companion).
 */
public final class GameScreen extends Presentation {
    public static final int LOADING = 0, PLAYING = 1;
    private static final Handler UI = new Handler(Looper.getMainLooper());

    private static GameScreen shown;
    private static int mode = -1;
    private static String name = "", iconOf = "";
    private static Bitmap icon;

    private PeanutBackgroundView bg;
    private StartView start;
    private StatsView stats;
    private android.view.View grip;   // the in-game menu's grip on the Now playing page (the stats page has its own)
    private FrameLayout root;
    private boolean displayActive = true;

    private GameScreen(Activity game, Display d) { super(game, d, R.style.Theme_Peanuts); }

    /** Opens it on d, or switches it to mode → why Android gave it no window there, null when it has one (or the game is going) */
    public static RuntimeException open(Activity game, Display d, String titleId, String gameName, int m) {
        if (d == null || game.isFinishing() || game.isDestroyed()) return null;
        name = gameName == null ? "" : gameName;
        if (!iconOf.equals(titleId)) { iconOf = titleId; icon = null; }   // another game in this process
        if (shown != null && shown.getDisplay() != null && shown.getDisplay().getDisplayId() != d.getDisplayId()) close();
        mode = m;
        if (shown == null) {
            Motion.refresh(game);
            try { shown = new GameScreen(game, d); shown.show(); }
            catch (RuntimeException e) { shown = null; return e; }
            shown.displayActive = d.getState() != Display.STATE_OFF;
            BackgroundFlow.field(game.getDisplay(), d);
            if (icon == null) loadIcon(game, titleId);
        }
        shown.apply();
        return null;
    }

    /** The display ID this screen is attached to, or {@link Display#INVALID_DISPLAY} when closed. */
    public static int displayId() {
        GameScreen s = shown;
        Display d = s != null ? s.getDisplay() : null;
        return d != null ? d.getDisplayId() : Display.INVALID_DISPLAY;
    }

    /** Pauses or resumes the screen when its display turns off or on. */
    public static void setActive(boolean on) {
        GameScreen s = shown;
        if (s == null || s.displayActive == on) return;
        s.displayActive = on;
        if (on) s.apply();
        else s.pause();
    }

    public static int mode() { return shown != null ? mode : -1; }

    /** The game is playing with this screen up (the quick menu's Peanuts tab offers its page then) */
    public static boolean playing() { return shown != null && mode == PLAYING; }
    /** The page it shows for the running game (PeanutsPrefs.gamePage: Stats, Cover or Off) */
    public static String page(android.content.Context c) { return PeanutsPrefs.gamePage(c, iconOf); }
    /** Another page for this game, at once and from now on */
    public static void page(android.content.Context c, String page) { PeanutsPrefs.gamePage(c, iconOf, page); if (shown != null) shown.apply(); }

    /** The game left the foreground */
    public static void away() { if (shown != null) { shown.pause(); try { shown.hide(); } catch (RuntimeException ignored) { } } }

    /** The game is back */
    public static void back() {
        if (shown != null) {
            try { shown.show(); } catch (RuntimeException e) { shown = null; return; }
            Display d = shown.getDisplay();
            shown.displayActive = d != null && d.getState() != Display.STATE_OFF;
            shown.apply();
        }
    }

    public static void close() {
        if (shown == null) return;
        GameScreen s = shown;
        shown = null;
        mode = -1;
        BackgroundFlow.clear();
        try { s.dismiss(); } catch (RuntimeException ignored) { }
    }

    /** The stats page is up on the second display (GameStats.hidesTop's inputs but the setting); false with a companion, the cover, while loading, away or with that display off */
    public static boolean statsShowing() {
        GameScreen s = shown;
        if (s == null || s.stats == null) return false;
        Display d = s.getDisplay();
        return GameStats.hidesTop(true, mode == PLAYING, s.stats.getVisibility() == android.view.View.VISIBLE, s.isShowing(), d != null && d.getState() != Display.STATE_OFF);
    }

    /** The overlay over the game hides now (GameActivity.fpsTick): Overlay › With bottom stats is on (Hud.hideForStats) and the stats page is up */
    public static boolean hidesOverlay(android.content.Context c) { return dev.peanuts.overlay.Hud.hideForStats(c) && statsShowing(); }

    /** The build tag (GameActivity.fpsTick), always shown small on the stats page; null: none */
    public static void buildTag(CharSequence tag) { if (shown != null && shown.stats != null) shown.stats.buildTag(tag); }

    /** The top screen's start screen went at the game's first frame (StartCover): the start page gives way with it */
    static void refresh() { if (shown != null) shown.apply(); }

    /** After the companion's window is up, so the display never shows Android's launcher between the two */
    public static void closeSoon() { UI.postDelayed(GameScreen::close, 250); }

    private static void loadIcon(Activity game, String titleId) {
        File f = new File(PeanutsPrefs.iconsDir(game), titleId + ".png");
        if (!f.isFile()) return;
        new Thread(() -> {
            Bitmap b = BitmapFactory.decodeFile(f.getPath());
            if (b != null) UI.post(() -> { if (!titleId.equals(iconOf)) return; icon = b; if (shown != null) { shown.start.icon(b); shown.stats.icon(b); } });
        }, "peanuts-game-icon").start();
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        Themes.apply(getContext());   // the chosen theme: a presentation's context starts from the display's, not the game's
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM);   // the game keeps the controller; a keyboard goes over this window (CompanionPage)
        getWindow().setDecorFitsSystemWindows(false);
        getWindow().setBackgroundDrawable(new android.graphics.drawable.ColorDrawable(PUi.col(getContext(), R.color.pn_bg)));
        boolean menuHere = dev.peanuts.ingame.BottomMenu.on(getContext());   // a swipe up from the bottom edge opens the in-game menu here (BottomMenu.edgeRoot)
        root = menuHere ? dev.peanuts.ingame.BottomMenu.edgeRoot(getContext()) : new FrameLayout(getContext());
        root.setBackgroundColor(PUi.col(getContext(), R.color.pn_bg));
        bg = new PeanutBackgroundView(getContext());
        root.addView(bg, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        start = new StartView(getContext());
        root.addView(start, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        stats = new StatsView(getContext());
        stats.setVisibility(android.view.View.GONE);
        root.addView(stats, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        if (menuHere) {   // the grip shows where (the stats page has its own)
            grip = dev.peanuts.ingame.BottomMenu.grip(getContext());
            root.addView(grip);
        }
        setContentView(root);
    }

    @Override protected void onStop() { pause(); super.onStop(); }

    private void pause() { if (bg != null) bg.setRunning(false); if (start != null) start.setAnimating(false); if (stats != null) stats.setRunning(false); }

    /** Loading: drifting, breathing, gliding. Playing: the game's live stats (StatsView), or a still page with its cover (Settings › Library) */
    private void apply() {
        if (start == null) return;
        if (!displayActive) { pause(); return; }
        boolean starting = mode != LOADING && StartCover.waiting();   // Smooth Experience's start screen waits for the game's first frame on the top screen
        boolean loading = mode == LOADING || starting;
        String page = PeanutsPrefs.gamePage(getContext(), iconOf);
        boolean live = !loading && page.equals(PeanutsPrefs.GAMES_STATS), off = !loading && page.equals(PeanutsPrefs.GAMES_OFF);
        int back = off ? android.graphics.Color.BLACK : PUi.col(getContext(), R.color.pn_bg);   // Off: black, which an OLED screen does not light
        root.setBackgroundColor(back);
        getWindow().setBackgroundDrawable(new android.graphics.drawable.ColorDrawable(back));
        bg.setVisibility(off ? android.view.View.GONE : android.view.View.VISIBLE);
        start.setVisibility(live || off ? android.view.View.GONE : android.view.View.VISIBLE);
        stats.setVisibility(live ? android.view.View.VISIBLE : android.view.View.GONE);
        if (live) stats.bind(name, icon, dev.peanuts.companion.Companion.startedAt());
        stats.setRunning(live);
        start.bind(name, icon);
        start.status(starting ? "Starting the game" : loading ? "Starting the companion" : "Now playing");
        if (grip != null) grip.setVisibility(!loading && !live && !off ? android.view.View.VISIBLE : android.view.View.GONE);
        start.quiet(!loading);
        start.setAnimating(loading);
        bg.setRunning(loading);
    }
}
