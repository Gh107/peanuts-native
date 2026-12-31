package dev.peanuts.app;

import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.inputmethod.InputMethodManager;

import java.util.function.Predicate;
import java.util.function.Supplier;

/**
 * The Joy-Cons in a window that takes Android's own keys (JoyConWindow): each key goes to the window again as the one the player means, the way a keyboard app's does,
 * so Android moves the focus with it as with any controller's. Those have no scan code, which tells them from the Joy-Con's own. Main thread only.
 */
final class JoyConKeys {
    private static final int[] DPAD = {0, KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT};   // by PadPanel's directions

    private final JoyCons joyCons;
    private final Supplier<View> root;
    private int held = PadPanel.NONE, holder, repeats;   // where the stick of a sideways one points, whose it is
    private final Runnable repeat = this::repeat;

    JoyConKeys(JoyCons joyCons, Supplier<View> root) { this.joyCons = joyCons; this.root = root; }

    boolean key(KeyEvent e, Predicate<KeyEvent> window) {
        if (e.getScanCode() == 0) {
            if (window.test(e)) return true;
            KeyEvent plain = joyCons.screenKey(e);   // Android's own for A and B, once the window has no use for them
            if (plain == e) return false;
            send(plain, KeyEvent.FLAG_FALLBACK);
            return true;
        }
        if (joyCons.is(e.getDeviceId())) joyCons.start();   // paired as they are now
        KeyEvent to = joyCons.key(e);
        if (to == e) return window.test(e);
        if (to.getKeyCode() != KeyEvent.KEYCODE_UNKNOWN) send(to, 0);
        return true;
    }

    /** Android makes D-pad keys of a stick the window has no use for, from the Joy-Con's own event: right for a pair's left one, not for one held sideways */
    boolean motion(MotionEvent e, Predicate<MotionEvent> window) {
        int from = e.getDeviceId();
        if (joyCons.is(from)) joyCons.start();
        MotionEvent to = joyCons.motion(e);
        boolean took = window.test(to);
        if (to == e || joyCons.half(from) >= 0) return took || joyCons.id(from) != from;   // a pair's right stick moves no focus
        if (held != PadPanel.NONE && holder != from) return true;
        int now = took ? PadPanel.NONE : PadPanel.stick(to.getAxisValue(MotionEvent.AXIS_X), to.getAxisValue(MotionEvent.AXIS_Y), held);
        if (now == held) return true;
        letGo();
        if (now == PadPanel.NONE) return true;
        held = now;
        holder = from;
        repeats = 0;
        press();
        return true;
    }

    /** The stick's direction ends, also when the window loses the focus */
    void letGo() {
        if (held == PadPanel.NONE) return;
        root.get().removeCallbacks(repeat);
        dpad(KeyEvent.ACTION_UP);
        held = PadPanel.NONE;
    }

    private void press() {
        dpad(KeyEvent.ACTION_DOWN);
        root.get().postDelayed(repeat, PadPanel.repeatDelay(repeats));
    }
    private void repeat() {
        joyCons.start();
        if (!joyCons.is(holder) || joyCons.half(holder) >= 0) { letGo(); return; }   // gone while it pointed there, or a pair's now
        repeats++;
        press();
    }
    private void dpad(int action) {
        long now = android.os.SystemClock.uptimeMillis();
        send(new KeyEvent(now, now, action, DPAD[held], action == KeyEvent.ACTION_DOWN ? repeats : 0, 0, holder, 0, 0, InputDevice.SOURCE_GAMEPAD), KeyEvent.FLAG_FALLBACK);
    }

    private void send(KeyEvent e, int flags) {
        View v = root.get();
        v.getContext().getSystemService(InputMethodManager.class).dispatchKeyEventFromInputMethod(v,
                new KeyEvent(e.getDownTime(), e.getEventTime(), e.getAction(), e.getKeyCode(), e.getRepeatCount(), e.getMetaState(), e.getDeviceId(), 0, e.getFlags() | flags, e.getSource()));
    }
}
