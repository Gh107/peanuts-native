package dev.peanuts.controllers;

import android.view.InputDevice;
import android.view.KeyEvent;

import java.util.HashSet;
import java.util.Set;

/**
 * The − of a controller that has no Select button (GitHub issue #2983). Android's key layout for some controllers names the button at the left of the Home
 * button BACK and gives no button BUTTON_SELECT (the Logitech F310: its button is labelled Back). The host takes BUTTON_SELECT as − and never takes BACK
 * (PadMap), so such a controller had no −, and the set-up refused the button. Its Back is read as Select here, for the game and the set-up. A controller
 * that has a Select button (the AYN Thor's own controls have both) keeps its Back for the in-game menus.
 * <p>
 * One object per screen that reads keys: it remembers which controllers' Back went down as −, so a release goes with its press.
 */
public final class BackAsMinus {
    private final Set<Integer> held = new HashSet<>();

    /**
     * Back from a controller's own key: Android gives such a key the keyboard's source alone (a gamepad's source only to its buttons), so the device tells
     * it, a real one that is a gamepad. Not a Back Android made from an unused B (FLAG_FALLBACK), nor the navigation bar's or the edge swipe's
     */
    public static boolean back(KeyEvent e) {
        if (e.getKeyCode() != KeyEvent.KEYCODE_BACK || (e.getFlags() & KeyEvent.FLAG_FALLBACK) != 0 || e.getDeviceId() == android.view.KeyCharacterMap.VIRTUAL_KEYBOARD) return false;
        InputDevice d = e.getDevice();
        return d != null && !d.isVirtual() && d.supportsSource(InputDevice.SOURCE_GAMEPAD);
    }

    /** The key event to go on with: Select for the Back of a controller without one, else e itself. free: nothing else wants Back now; only a new press asks it */
    public KeyEvent key(KeyEvent e, boolean free) {
        if (!back(e)) return e;
        int id = e.getDeviceId();
        boolean minus;
        if (e.getAction() == KeyEvent.ACTION_DOWN && e.getRepeatCount() == 0) {
            minus = free && !e.getDevice().hasKeys(KeyEvent.KEYCODE_BUTTON_SELECT)[0];
            if (minus) held.add(id); else held.remove(id);
        } else minus = e.getAction() == KeyEvent.ACTION_UP ? held.remove(id) : held.contains(id);
        return !minus ? e : new KeyEvent(e.getDownTime(), e.getEventTime(), e.getAction(), KeyEvent.KEYCODE_BUTTON_SELECT, e.getRepeatCount(), e.getMetaState(), id,
                e.getScanCode(), e.getFlags(), e.getSource() | InputDevice.SOURCE_GAMEPAD);
    }
}
