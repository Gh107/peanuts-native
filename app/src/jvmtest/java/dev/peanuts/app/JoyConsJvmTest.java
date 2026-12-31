package dev.peanuts.app;

import android.view.InputDevice;
import android.view.KeyEvent;
import dev.peanuts.controllers.JoyCon;
import java.util.ArrayList;
import java.util.List;

/** What the game is told as Joy-Cons come, go and change between a pair and one each */
public final class JoyConsJvmTest {
    private static final int A = 0x131, SL = 0x136;   // the right one's
    private static final List<String> told = new ArrayList<>();
    private static void told(String want) { assert told.toString().equals(want) : told + ", not " + want; told.clear(); }
    private static KeyEvent key(JoyCons j, int device, int scan, boolean down, int flags) {
        return j.key(new KeyEvent(0, 0, down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, 0, 0, 0, device, scan, flags, 0));
    }
    private static void is(KeyEvent e, int key, int device) { assert e.getKeyCode() == key && e.getDeviceId() == device : e.getKeyCode() + " of " + e.getDeviceId(); }

    public static void main(String[] args) {
        InputDevice.add(-1, null);   // Android's virtual keyboard
        InputDevice.add(1, null);
        InputDevice.add(5, JoyCon.RIGHT);
        InputDevice.add(6, JoyCon.LEFT);
        JoyCons j = new JoyCons(null, id -> told.add("-" + id), d -> told.add("+" + d.getId()), () -> told.add("split"));
        j.start();
        told("[-5]");   // a screen before this one may have given it a player
        assert j.id(5) == 6 && j.half(6) == 5 && j.id(1) == 1;
        KeyEvent other = new KeyEvent(0, 0, 0, 7, 0, 0, 1, A, 0, 0);
        assert j.key(other) == other : "any other controller's go on as they are";

        is(key(j, 5, A, true, 0), KeyEvent.KEYCODE_BUTTON_A, 6);
        is(key(j, 5, SL, true, 0), KeyEvent.KEYCODE_UNKNOWN, 6);
        j.together(false);
        told("[-6, +5, +6, split]");
        is(key(j, 5, A, false, 0), KeyEvent.KEYCODE_BUTTON_A, 6);   // the release of a press before the change
        is(key(j, 5, A, true, 0), KeyEvent.KEYCODE_BUTTON_B, 5);
        is(key(j, 5, A, true, KeyEvent.FLAG_FALLBACK), KeyEvent.KEYCODE_UNKNOWN, 5);
        KeyEvent up = key(j, 5, A, false, 0);
        is(up, KeyEvent.KEYCODE_BUTTON_B, 5);
        is(j.screenKey(up), KeyEvent.KEYCODE_BACK, 5);

        j.together(true);
        told("[-5, -6, +6]");
        Prefs.first = "5";
        assert j.key(InputDevice.getDevice(6)).equals("5") : "player 1 by the half that was chosen";
        j.removed(1);
        told("[-1]");   // nothing takes the place of any other controller
        key(j, 6, 0x223, true, 0);
        InputDevice.remove(6);
        is(key(j, 6, 0x223, false, 0), KeyEvent.KEYCODE_DPAD_RIGHT, 6);   // held as it went
        j.removed(6);
        told("[-6, +5]");
        PadOrder.Pad alone = new PadOrder.Pad(5, "5", "Right", true, true, 0);
        assert j.place(alone).equals("Joy-Con") && j.name(InputDevice.getDevice(5)).equals("Right Joy-Con");
        System.out.println("ok");
    }
}
