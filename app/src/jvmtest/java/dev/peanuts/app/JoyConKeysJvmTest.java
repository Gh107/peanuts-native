package dev.peanuts.app;

import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import dev.peanuts.controllers.JoyCon;
import java.util.function.Predicate;

/** What a window outside the game gets from the Joy-Cons, and what goes to it again */
public final class JoyConKeysJvmTest {
    private static final int A = 0x131, SL = 0x136;   // the right one's
    private static final View root = new View();
    private static final JoyConKeys keys = new JoyConKeys(new JoyCons(null), () -> root);

    private static KeyEvent key(int device, int scan, int code) { return new KeyEvent(0, 0, KeyEvent.ACTION_DOWN, code, 0, 0, device, scan, 0, 0); }
    /** Nothing or one key went to the window again */
    private static void sent(int... want) {
        int[] got = View.sent.stream().mapToInt(e -> e.getAction() == KeyEvent.ACTION_UP ? -e.getKeyCode() : e.getKeyCode()).toArray();
        assert java.util.Arrays.equals(got, want) : java.util.Arrays.toString(got);
        assert View.sent.stream().allMatch(e -> e.getScanCode() == 0);
        View.sent.clear();
    }
    private static boolean stick(int device, float x, float y, boolean takes) { return keys.motion(new MotionEvent(device, x, y), e -> takes); }

    public static void main(String[] args) {
        Predicate<KeyEvent> takes = e -> true, not = e -> false, never = e -> { throw new AssertionError("the Joy-Con's own key"); };
        InputDevice.add(1, null);
        InputDevice.add(5, JoyCon.RIGHT);
        InputDevice.add(6, JoyCon.LEFT);

        assert keys.key(key(1, A, KeyEvent.KEYCODE_BUTTON_B), takes) && !keys.key(key(1, A, KeyEvent.KEYCODE_BUTTON_B), not) : "any other controller's";
        sent();
        assert keys.key(key(5, A, KeyEvent.KEYCODE_BUTTON_B), never);
        KeyEvent again = View.sent.get(0);
        sent(KeyEvent.KEYCODE_BUTTON_A);
        assert again.getDeviceId() == 6 && keys.key(again, takes);
        sent();
        assert keys.key(again, not);
        sent(KeyEvent.KEYCODE_DPAD_CENTER);
        assert !keys.key(key(6, 0, KeyEvent.KEYCODE_DPAD_UP), not) : "Android moves the focus";
        assert keys.key(key(5, SL, KeyEvent.KEYCODE_BUTTON_L1), never);
        sent();   // nothing on a pair

        assert !stick(6, 1, 0, false) && stick(6, 1, 0, true) : "a pair's left stick: Android's own D-pad keys";
        assert stick(5, 1, 0, false);
        sent();

        Prefs.together = false;
        stick(6, 0, -1, false);   // up on the upright left one: to the left held sideways
        sent(KeyEvent.KEYCODE_DPAD_LEFT);
        root.later.run();
        sent(KeyEvent.KEYCODE_DPAD_LEFT);
        stick(5, 0, 0, false);
        sent();   // the other player's at rest
        stick(6, 0, 0, false);
        sent(-KeyEvent.KEYCODE_DPAD_LEFT);
        assert root.later == null;
        stick(6, 0, -1, true);
        sent();   // the window's own
        stick(6, 0, -1, false);
        Prefs.together = true;
        root.later.run();
        sent(KeyEvent.KEYCODE_DPAD_LEFT, -KeyEvent.KEYCODE_DPAD_LEFT);   // half of a pair now
        assert root.later == null;
        Prefs.together = false;
        stick(6, 0, -1, false);
        InputDevice.remove(6);
        root.later.run();
        sent(KeyEvent.KEYCODE_DPAD_LEFT, -KeyEvent.KEYCODE_DPAD_LEFT);
        assert root.later == null;
        System.out.println("ok");
    }
}
