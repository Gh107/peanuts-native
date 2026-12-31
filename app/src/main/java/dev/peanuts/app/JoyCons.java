package dev.peanuts.app;

import android.content.Context;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;

import dev.peanuts.controllers.JoyCon;
import dev.peanuts.controllers.PadPrefs;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Consumer;
import java.util.function.IntConsumer;

/**
 * The game's Joy-Cons: one half of a pair, or a player's own controller held sideways (JoyConPairs). GameActivity passes every key and stick through here first, so
 * a menu and the game see one ordinary controller: the pair's left half's device, or the single Joy-Con's own. Main thread only.
 */
final class JoyCons {
    private static final int[] STICKS = {MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_RX, MotionEvent.AXIS_RY};

    private final Context c;
    private final IntConsumer gone;             // a device lets its player go
    private final Consumer<InputDevice> plays;  // a device gets one
    private final Runnable split;               // a pair became two players
    private JoyConPairs pairs = new JoyConPairs(false);
    private final Map<Integer, float[]> sticks = new HashMap<>();   // STICKS by the device that plays: an event of a pair has both, as any controller's has
    private final Map<Long, int[]> held = new HashMap<>();   // device and scan code to the key and device its press went on as

    JoyCons(Context c, IntConsumer gone, Consumer<InputDevice> plays, Runnable split) { this.c = c; this.gone = gone; this.plays = plays; this.split = split; }
    /** For a window outside the game, where a Joy-Con has no player */
    JoyCons(Context c) { this(c, id -> {}, d -> {}, () -> {}); }

    /** Null for -1 too, which is Android's own virtual keyboard */
    private static InputDevice device(int id) { return id < 0 ? null : InputDevice.getDevice(id); }
    private static JoyCon side(int id) { return PadPrefs.joyCon(device(id)); }

    /** The pairs the Joy-Cons connected now make */
    static JoyConPairs connected(Context c) {
        JoyConPairs p = new JoyConPairs(Prefs.joyConsTogether(c));
        for (int id : InputDevice.getDeviceIds()) if (side(id) != null) p.connected(id, side(id));
        return p;
    }
    /** The game starts. A screen created again may pair others than the one before did, whose players are still the host's */
    void start() {
        pairs = connected(c);
        for (int id : InputDevice.getDeviceIds()) if (id(id) != id) gone.accept(id);
    }
    /** The in-game panel's Joy-Cons: from now on and at later starts, for every game */
    void together(boolean on) {
        Prefs.joyConsTogether(c, on);
        for (int id : InputDevice.getDeviceIds()) if (side(id) != null && id(id) == id) leave(id);
        pairs = connected(c);
        for (int id : InputDevice.getDeviceIds()) if (side(id) != null && id(id) == id) plays.accept(InputDevice.getDevice(id));
        if (!on) split.run();
        Native.note("input: Joy-Cons " + (on ? "together" : "one each") + " (the in-game panel)");
    }
    /** Any gamepad connected */
    void added(InputDevice d) {
        JoyCon side = PadPrefs.joyCon(d);
        int half = side == null ? -1 : pairs.connected(d.getId(), side);
        if (half >= 0) leave(half);   // it played alone until now
        InputDevice as = InputDevice.getDevice(id(d.getId()));
        if (as != null) plays.accept(as);
    }
    /** Any device gone: the half it leaves plays alone, or with one that waits */
    void removed(int id) {
        int was = id(id), half = pairs.removed(id);
        leave(was);
        InputDevice d = device(half);
        if (d != null) added(d);
    }
    private void leave(int id) { sticks.remove(id); gone.accept(id); }

    boolean any() { for (int id : InputDevice.getDeviceIds()) if (side(id) != null) return true; return false; }
    boolean is(int id) { return side(id) != null; }
    /** The device it plays as, and the other half of its pair (-1 for none) */
    int id(int id) { return pairs.plays(id); }
    int half(int id) { return pairs.half(id); }

    /** The name the host keeps a player's place by: one for all, so a pair takes the place of the half that waited for it, and a half its pair's */
    String place(PadOrder.Pad p) { return is(p.id) ? "Joy-Con" : p.name; }
    /** The name a player reads */
    String name(InputDevice d) { return name(d, half(d.getId())); }
    static String name(InputDevice d, int half) {
        JoyCon side = PadPrefs.joyCon(d);
        return side == null ? d.getName() : half >= 0 ? "Joy-Con pair" : side == JoyCon.LEFT ? "Left Joy-Con" : "Right Joy-Con";
    }
    /** What the player's choices know it by (Prefs.padFirst, padOrder): a pair by the half chosen first, else its left one */
    String key(InputDevice d) { return key(c, d, half(d.getId())); }
    static String key(Context c, InputDevice d, int other) {
        InputDevice half = device(other);
        if (half == null) return d.getDescriptor();
        List<String> chosen = new ArrayList<>(Prefs.padOrder(c));
        chosen.add(Prefs.padFirst(c));
        for (String k : chosen) if (k.equals(d.getDescriptor()) || k.equals(half.getDescriptor())) return k;
        return d.getDescriptor();
    }

    /**
     * The key as the player means it. A release goes on as its press did, whatever the Joy-Con became meanwhile, also gone. Android's own fallback keys are for the raw
     * ones: none
     */
    KeyEvent key(KeyEvent e) {
        int from = e.getDeviceId();
        long k = (long) from << 32 | e.getScanCode();
        boolean fallback = (e.getFlags() & KeyEvent.FLAG_FALLBACK) != 0, press = e.getAction() == KeyEvent.ACTION_DOWN && e.getRepeatCount() == 0;
        int[] to = fallback || press ? null : e.getAction() == KeyEvent.ACTION_UP ? held.remove(k) : held.get(k);
        if (to != null) return as(e, to[0], to[1]);
        JoyCon side = side(from);
        if (side == null) return e;
        to = new int[] {fallback ? KeyEvent.KEYCODE_UNKNOWN : side.key(e.getScanCode(), half(from) >= 0), id(from)};
        if (press && !fallback) held.put(k, to);
        return as(e, to[0], to[1]);
    }
    /** For a screen that takes Android's own keys (the covers): A confirms and B goes back */
    KeyEvent screenKey(KeyEvent e) {
        int k = e.getKeyCode(), to = k == KeyEvent.KEYCODE_BUTTON_A ? KeyEvent.KEYCODE_DPAD_CENTER : k == KeyEvent.KEYCODE_BUTTON_B ? KeyEvent.KEYCODE_BACK : k;
        return to == k || !is(e.getDeviceId()) ? e : as(e, to, e.getDeviceId());
    }
    private static KeyEvent as(KeyEvent e, int key, int device) {
        return new KeyEvent(e.getDownTime(), e.getEventTime(), e.getAction(), key, e.getRepeatCount(), e.getMetaState(), device, e.getScanCode(), e.getFlags(), e.getSource() | InputDevice.SOURCE_GAMEPAD);
    }

    /** Whether the device's events have the axis after motion() */
    boolean has(InputDevice d, int axis) { return PadPrefs.joyCon(d) != null && java.util.Arrays.stream(STICKS).anyMatch(a -> a == axis); }

    MotionEvent motion(MotionEvent e) {
        int from = e.getDeviceId();
        JoyCon side = (e.getSource() & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK ? side(from) : null;
        if (side == null) return e;
        int at = side == JoyCon.RIGHT ? 2 : 0;
        float[] s = sticks.computeIfAbsent(id(from), x -> new float[STICKS.length]);
        side.stick(s, e.getAxisValue(STICKS[at]), e.getAxisValue(STICKS[at + 1]), half(from) >= 0);
        MotionEvent.PointerProperties[] pp = {new MotionEvent.PointerProperties()};
        e.getPointerProperties(0, pp[0]);
        MotionEvent.PointerCoords[] pc = {new MotionEvent.PointerCoords()};
        for (int i = 0; i < s.length; i++) pc[0].setAxisValue(STICKS[i], s[i]);
        return MotionEvent.obtain(e.getDownTime(), e.getEventTime(), e.getAction(), 1, pp, pc, 0, 0, 1, 1, id(from), 0, e.getSource(), e.getFlags());
    }
}
