package dev.peanuts.app;

import android.content.Context;
import android.view.InputDevice;
import android.view.Window;

import dev.peanuts.controllers.JoyCon;
import dev.peanuts.controllers.PadPrefs;
import dev.peanuts.controllers.PadSetup;

import java.util.List;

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

    /** Each player's controller (device id, -1 for none or the on-screen controls), for the Controllers page opened over the game */
    static int[] playerDevices(Iterable<Integer> pads) {
        int[] by = new int[8];
        java.util.Arrays.fill(by, -1);
        for (int id : pads) { int p = Native.devicePlayer(id); if (p >= 0 && p < by.length) by[p] = id; }
        return by;
    }

    /** The players' order a swap on the page made (descriptors, player 1's first), and a list of controllers put in it */
    public static void padOrder(Context c, List<String> keys) { Prefs.padOrder(c, keys); }
    public static <T> void inPadOrder(Context c, List<T> l, java.util.function.Function<T, String> key) { PadOrder.arranged(l, key, Prefs.padOrder(c)); }

    /**
     * A controller's own setup (the Controllers page, per model) to the host: its button map and sticks, at once on its player. A Joy-Con sends the keys of an ordinary
     * controller (JoyCons), so no map of its own; a pair has its left half's setup, and alone a right one's stick is the left stick
     */
    static void padSetup(Context c, int id, String titleId) {
        InputDevice d = InputDevice.getDevice(id);
        // A pad read directly over USB has no Android device or model preferences.
        PadSetup s = d == null ? new PadSetup() : PadPrefs.get(c, d);
        JoyCon joy = d == null ? null : PadPrefs.joyCon(d);
        boolean right = joy == JoyCon.RIGHT;
        float leftDz = PadSetup.deadZone(Prefs.stickDeadZone(c, titleId, false), right ? s.dzRight : s.dzLeft);
        float rightDz = PadSetup.deadZone(Prefs.stickDeadZone(c, titleId, true), s.dzRight);
        Native.deviceSetup(id, joy != null ? "" : s.map, leftDz, rightDz, right ? s.rangeRight : s.rangeLeft, s.rangeRight, s.invert());
    }

    /** The controllers of a list as a game started now gives them players: one for two Joy-Cons that play together, the left one's */
    public static void pairs(Context c, List<InputDevice> all) {
        JoyConPairs p = JoyCons.connected(c);
        all.removeIf(d -> p.plays(d.getId()) != d.getId());
    }

    /** The name of a Joy-Con or a pair of them, null for any other controller */
    public static String joyCon(Context c, InputDevice d) { return PadPrefs.joyCon(d) == null ? null : JoyCons.name(d, JoyCons.connected(c).half(d.getId())); }
    /** The other device on the same player's Controllers page, or -1 for a single Joy-Con */
    public static int joyConPartner(Context c, InputDevice d) { return JoyCons.connected(c).half(d.getId()); }

    /** A Joy-Con is connected that plays alone: its L and R are SL and SR */
    public static boolean singleJoyCon(Context c) {
        JoyConPairs p = JoyCons.connected(c);
        for (int id : InputDevice.getDeviceIds()) if (PadPrefs.joyCon(InputDevice.getDevice(id)) != null && p.half(id) < 0) return true;
        return false;
    }

    /** What padFirst and padOrder know a controller by, as the running game does (JoyCons.key) */
    public static String key(Context c, InputDevice d) { return PadPrefs.joyCon(d) == null ? d.getDescriptor() : JoyCons.key(c, d, JoyCons.connected(c).half(d.getId())); }

    private static long swapAt;   // the last swap the running game took (Prefs.padOrderAt); static: its screen can be created again over the running game
    /** A running game takes the page's last swap, once: its own controller screen may move the players after it */
    static void swapped(Context c, PadOrder order) {
        long at = Prefs.padOrderAt(c);
        if (order == null) return;
        order.order(Prefs.padOrder(c), at != swapAt);
        swapAt = at;
    }
}
