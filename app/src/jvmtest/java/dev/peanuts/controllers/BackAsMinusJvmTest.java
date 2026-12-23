package dev.peanuts.controllers;

import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;

/** BackAsMinus on the JVM, over the stand-ins of android.view in tests/test_back_as_minus.py (no argument; prints "ok" or throws) */
public final class BackAsMinusJvmTest {
    private static final int DOWN = KeyEvent.ACTION_DOWN, UP = KeyEvent.ACTION_UP, KEYBOARD = 0x101;
    /** F310: the pad of #2983, its left menu button is Android's BACK and no button is BUTTON_SELECT. THOR: a pad with both */
    private static final int F310 = 7, THOR = 8, KEYS = 9, VIRTUAL = 10;

    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static KeyEvent ev(int device, int code, int action, int repeat, int flags, int source) {
        return new KeyEvent(1000, 1040, action, code, repeat, 2, device, 158, flags, source);
    }
    private static KeyEvent back(int device, int action) { return ev(device, KeyEvent.KEYCODE_BACK, action, 0, 8, KEYBOARD); }
    private static int code(BackAsMinus m, KeyEvent e, boolean free) { return m.key(e, free).getKeyCode(); }

    public static void main(String[] args) {
        InputDevice.add(F310, false, InputDevice.SOURCE_GAMEPAD, KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_BUTTON_START);
        InputDevice.add(THOR, false, InputDevice.SOURCE_GAMEPAD, KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_BUTTON_START, KeyEvent.KEYCODE_BUTTON_SELECT);
        InputDevice.add(KEYS, false, KEYBOARD, KeyEvent.KEYCODE_BACK);
        InputDevice.add(VIRTUAL, true, InputDevice.SOURCE_GAMEPAD, KeyEvent.KEYCODE_BACK);
        BackAsMinus m = new BackAsMinus();

        KeyEvent e = m.key(back(F310, DOWN), true);
        check(e.getKeyCode() == KeyEvent.KEYCODE_BUTTON_SELECT, "a press of Back on a controller without Select is Select");
        check((e.getSource() & InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD, "from a gamepad: the game takes only those, and Back comes with the keyboard's source");
        check(e.getAction() == DOWN && e.getDeviceId() == F310 && e.getDownTime() == 1000 && e.getEventTime() == 1040 && e.getScanCode() == 158 && e.getFlags() == 8
                && e.getMetaState() == 2 && e.getRepeatCount() == 0, "the rest of the event stays");
        e = m.key(ev(F310, KeyEvent.KEYCODE_BACK, DOWN, 3, 8, KEYBOARD), false);
        check(e.getKeyCode() == KeyEvent.KEYCODE_BUTTON_SELECT && e.getRepeatCount() == 3, "its repeats too, whatever came up meanwhile");
        check(code(m, back(F310, UP), false) == KeyEvent.KEYCODE_BUTTON_SELECT, "and its release, also when − and + held opened the menu: no button stays down in the game");
        check(code(m, back(F310, UP), true) == KeyEvent.KEYCODE_BACK, "a release without a press is Back's");

        check(code(m, back(F310, DOWN), false) == KeyEvent.KEYCODE_BACK, "Back while a menu has it");
        check(code(m, back(F310, UP), true) == KeyEvent.KEYCODE_BACK, "and its release, when the menu closed on the press");

        check(code(m, back(F310, DOWN), true) == KeyEvent.KEYCODE_BUTTON_SELECT, "a press whose release never came (the window lost its focus)");
        check(code(m, back(F310, DOWN), false) == KeyEvent.KEYCODE_BACK && code(m, back(F310, UP), true) == KeyEvent.KEYCODE_BACK, "does not decide the next one");

        check(code(m, back(THOR, DOWN), true) == KeyEvent.KEYCODE_BACK && code(m, back(THOR, UP), true) == KeyEvent.KEYCODE_BACK, "a controller with a Select button keeps Back for the menus");
        check(code(m, back(F310, DOWN), true) == KeyEvent.KEYCODE_BUTTON_SELECT && code(m, back(THOR, UP), true) == KeyEvent.KEYCODE_BACK
                && code(m, back(F310, UP), true) == KeyEvent.KEYCODE_BUTTON_SELECT, "two controllers do not mix");

        check(code(m, ev(F310, KeyEvent.KEYCODE_BACK, DOWN, 0, KeyEvent.FLAG_FALLBACK, KEYBOARD), true) == KeyEvent.KEYCODE_BACK, "a Back Android made from an unused B");
        check(code(m, back(KEYS, DOWN), true) == KeyEvent.KEYCODE_BACK, "a keyboard's Back");
        check(code(m, back(VIRTUAL, DOWN), true) == KeyEvent.KEYCODE_BACK, "a virtual device's");
        check(code(m, back(KeyCharacterMap.VIRTUAL_KEYBOARD, DOWN), true) == KeyEvent.KEYCODE_BACK, "the navigation bar's");
        check(code(m, back(99, DOWN), true) == KeyEvent.KEYCODE_BACK, "a device that is gone");
        KeyEvent b = ev(F310, KeyEvent.KEYCODE_BUTTON_B, DOWN, 0, 8, InputDevice.SOURCE_GAMEPAD);
        check(m.key(b, true) == b, "any other button is as it was");

        // the set-up's last step takes it
        SetupSteps s = new SetupSteps();
        while (s.step() != null && !"minus".equals(s.step().part)) s.skip();
        check(s.step() != null, "the − step");
        check(s.take("BACK") != null, "the set-up refuses Back itself: the host has no such button");
        check(s.take("BUTTON_SELECT") == null && s.done(), "and takes it as Select");
        System.out.println("ok");
    }
}
