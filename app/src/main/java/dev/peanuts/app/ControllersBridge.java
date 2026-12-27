package dev.peanuts.app;

import android.content.Context;
import android.view.Window;

/** What the Controllers page (dev.peanuts.controllers) needs of this package, as CrtBridge: Prefs and PadFocus are package-private */
public final class ControllersBridge {
    private ControllersBridge() {}

    /** Settings' focus frame for a controller on every focused view of the window */
    public static void watch(Window w) { PadFocus.watch(w); }

    /** Rumble in every game (a game can still turn it off for itself) */
    public static boolean rumble(Context c) { return Prefs.rumble(c); }
    public static void rumble(Context c, boolean on) { Prefs.rumbleDefault(c, on); }

    /** The Button mapping a controller's own buttons go over (DM_PAD_MAP's form): the game's own, else (titleId null) Settings' */
    public static String padMap(Context c, String titleId) { return titleId == null ? Prefs.padMap(c) : Prefs.padMap(c, titleId); }

    /** The app's own default Button mapping (the same for every controller), what the set-up's result is measured against */
    public static String appPadMap() { return Prefs.appPadMap(); }

    /** The Button mapping for every game: its editor (Reset goes back to the app's default), and whether one of the player's own is saved */
    public static void editPadMap(android.app.Activity a, Runnable done) { PadMapUi.forDefault(a, done); }
    public static boolean ownPadMap(Context c) { return Prefs.open(c, "launcher").contains("pad_map"); }

    /** The in-game panel's Player 1: the chosen controller's descriptor, "" for automatic */
    public static String padFirst(Context c) { return Prefs.padFirst(c); }

    /** The players' order a swap on the page made (descriptors, player 1's first), and a list of controllers put in it */
    public static void padOrder(Context c, java.util.List<String> keys) { Prefs.padOrder(c, keys); }
    public static <T> void inPadOrder(Context c, java.util.List<T> l, java.util.function.Function<T, String> key) { PadOrder.arranged(l, key, Prefs.padOrder(c)); }

    private static long swapAt;   // the last swap the running game took (Prefs.padOrderAt); static: its screen can be created again over the running game
    /** A running game takes the page's last swap, once: its own controller screen may move the players after it */
    static void swapped(Context c, PadOrder order) {
        long at = Prefs.padOrderAt(c);
        if (order == null) return;
        order.order(Prefs.padOrder(c), at != swapAt);
        swapAt = at;
    }
}
