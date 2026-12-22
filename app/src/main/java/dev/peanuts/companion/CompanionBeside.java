package dev.peanuts.companion;

import android.app.Activity;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import dev.peanuts.PeanutsPrefs;

/**
 * The companion beside the game on a device with one screen (#1013): while a controller is connected, the game's surface and its touch layer take the game's
 * area (BesideLayout) and the companion's page the rest of the window, in a SurfaceView of its own (CompanionPage.PageSurface), so nothing lies over the game
 * and the game's window draws nothing new for the page. Without a controller the touch controls need the whole screen: the game is full screen as before,
 * and the in-game menu's Companion row opens the page over it.
 * <p>
 * It applies while all of these hold: Settings › Screens › Companion beside the game is on, a controller is connected (GameActivity's gamepads with a player,
 * the same that hide the touch controls), the companion has loaded and shows nowhere else (Companion.besideFree: no second screen of the device, not on a TV,
 * the game not on a TV). The arrangement is the automatic one, or the player's own for this game and screen shape (Arrange screens, ArrangeScreens).
 */
public final class CompanionBeside {
    private static Activity game;
    private static FrameLayout root;
    private static View surface, controls;
    private static FrameLayout box;        // the companion's area: CompanionPage's views, made the first time it shows
    private static CompanionPage page;
    private static boolean pad, started;
    private static int[] shown;             // the layout applied now; null: the game full screen

    private CompanionBeside() {}

    /** GameActivity.onCreate, once the game's surface and its touch layer are in the root (a hook) */
    public static void attach(Activity a, FrameLayout r, View gameSurface, View touchLayer) {
        game = a; root = r; surface = gameSurface; controls = touchLayer;
        box = null; page = null; pad = false; started = false; shown = null;
        r.addOnLayoutChangeListener((v, l, t, rt, b, ol, ot, or, ob) -> { if (rt - l != or - ol || b - t != ob - ot) r.post(CompanionBeside::apply); });   // a turn, a fold
    }

    /** GameActivity: a controller connected, or the last one gone (a hook beside TouchControls.setGamepad) */
    public static void gamepad(Activity a, boolean connected) {
        if (a != game || pad == connected) return;
        pad = connected;
        apply();
    }

    /** dev.peanuts.companion.Companion: the companion loaded, moved to another screen or came back from there */
    static void update() { apply(); }

    /** dev.peanuts.companion.Companion.stop: the game ends */
    static void stop() {
        full();
        game = null; root = null; surface = null; controls = null; box = null; page = null;
    }

    /** Whether the game shares its screen with the companion now */
    public static boolean on() { return shown != null; }

    /** Why Arrange screens cannot open now, for the in-game menu's row; null: it can (the game's picture alone while no companion is beside it) */
    public static String notArrangeable(Activity a) { return a != game || !on() && picture() == null ? "Not now" : null; }

    /** The game's picture in its touch layer, for Arrange screens */
    static ArrangeScreens.Picture picture() { return controls instanceof ArrangeScreens.Picture ? (ArrangeScreens.Picture) controls : null; }

    private static boolean wanted() { return game != null && pad && PeanutsPrefs.beside(game) && Companion.besideFree(game); }

    /** The layout for this window: the player's own for this game and screen shape, else the automatic one */
    static int[] layout(int w, int h) {
        String s = PeanutsPrefs.besideLayout(game, titleId(), BesideLayout.shape(w, h, game.getResources().getDisplayMetrics().density));
        int[] l = BesideLayout.load(s, w, h);
        return l != null ? l : BesideLayout.auto(w, h);
    }

    static String titleId() { return game == null ? "" : String.valueOf(game.getIntent().getStringExtra("title_id")); }
    static int width() { return root == null ? 0 : root.getWidth(); }
    static int height() { return root == null ? 0 : root.getHeight(); }

    /** Arrange screens kept or reset a layout: applied at once */
    static void relayout() { shown = null; apply(); }

    private static void apply() {
        if (game == null || root == null || surface == null || controls == null) return;
        int w = root.getWidth(), h = root.getHeight();
        if (!wanted() || w <= 0 || h <= 0) { full(); return; }
        int[] l = layout(w, h);
        if (java.util.Arrays.equals(l, shown)) return;
        boolean was = shown != null;
        shown = l;
        place(surface, l, 0);
        place(controls, l, 0);   // the touch layer gives the host the picture's place for touches on the game (nxhost_touch_layout): the game's area, as the surface
        if (box == null) {
            root.setBackgroundColor(android.graphics.Color.BLACK);   // the free space around the two, as around a page
            page = new CompanionPage(game, null, game.getIntent().getStringExtra("name"), true);
            box = (FrameLayout) page.create();
            root.addView(box, root.indexOfChild(controls) + 1, new FrameLayout.LayoutParams(0, 0));
        }
        place(box, l, 4);
        box.setVisibility(View.VISIBLE);
        if (!started) { started = true; page.start(); }
        Log.i(Companion.TAG, "the companion " + (was ? "moves" : "goes") + " beside the game: the game " + l[2] + "x" + l[3] + " at " + l[0] + "," + l[1]
                + ", the companion " + l[6] + "x" + l[7] + " at " + l[4] + "," + l[5] + " in a " + w + "x" + h + " window");
    }

    /** The game full screen again, the companion's area gone */
    private static void full() {
        if (shown == null) return;
        shown = null;
        if (surface != null) surface.setLayoutParams(new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        if (controls != null) controls.setLayoutParams(new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        if (box != null) box.setVisibility(View.GONE);
        if (started) { started = false; page.stop(); }
        Log.i(Companion.TAG, "the game is full screen again: the companion is not beside it");
    }

    private static void place(View v, int[] l, int at) {
        FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(l[at + 2], l[at + 3], Gravity.TOP | Gravity.START);
        p.leftMargin = l[at];
        p.topMargin = l[at + 1];
        v.setLayoutParams(p);
    }
}
