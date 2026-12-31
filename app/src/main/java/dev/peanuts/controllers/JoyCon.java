package dev.peanuts.controllers;

import android.view.KeyEvent;

/**
 * One Joy-Con as the kernel's hid-nintendo driver reports it: a controller of its own, held sideways with SL and SR on top, or one half of a pair (JoyConPairs).
 * Android has no key layout for a Joy-Con and misnames its buttons, so what a button is comes from its scan code. Buttons go on by Nintendo's letters, as a Switch
 * Pro Controller's do: BUTTON_A is the right one. Plain Java, so JoyConJvmTest checks it on the JVM.
 */
public enum JoyCon {
    LEFT, RIGHT;

    static final int LEFT_ID = 0x2006, RIGHT_ID = 0x2007;

    /** The kernel's button codes (linux/input-event-codes.h), and what each is on a Joy-Con held sideways and on one half of a pair, where SL and SR do nothing */
    private static final int[][] LEFT_KEYS = {
        {0x221, KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_DPAD_DOWN},              // down
        {0x222, KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_DPAD_LEFT},              // left
        {0x223, KeyEvent.KEYCODE_BUTTON_X, KeyEvent.KEYCODE_DPAD_RIGHT},             // right
        {0x220, KeyEvent.KEYCODE_BUTTON_Y, KeyEvent.KEYCODE_DPAD_UP},                // up
        {0x137, KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_UNKNOWN},               // SL
        {0x139, KeyEvent.KEYCODE_BUTTON_R1, KeyEvent.KEYCODE_UNKNOWN},               // SR
        {0x136, KeyEvent.KEYCODE_BUTTON_L2, KeyEvent.KEYCODE_BUTTON_L1},             // L
        {0x138, KeyEvent.KEYCODE_BUTTON_R2, KeyEvent.KEYCODE_BUTTON_L2},             // ZL
        {0x13a, KeyEvent.KEYCODE_BUTTON_START, KeyEvent.KEYCODE_BUTTON_SELECT},      // Minus: the only menu button it has
        {0x13d, KeyEvent.KEYCODE_BUTTON_THUMBL, KeyEvent.KEYCODE_BUTTON_THUMBL},
    };
    private static final int[][] RIGHT_KEYS = {
        {0x133, KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_X},               // X
        {0x131, KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_A},               // A
        {0x134, KeyEvent.KEYCODE_BUTTON_X, KeyEvent.KEYCODE_BUTTON_Y},               // Y
        {0x130, KeyEvent.KEYCODE_BUTTON_Y, KeyEvent.KEYCODE_BUTTON_B},               // B
        {0x136, KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_UNKNOWN},               // SL
        {0x138, KeyEvent.KEYCODE_BUTTON_R1, KeyEvent.KEYCODE_UNKNOWN},               // SR
        {0x137, KeyEvent.KEYCODE_BUTTON_L2, KeyEvent.KEYCODE_BUTTON_R1},             // R
        {0x139, KeyEvent.KEYCODE_BUTTON_R2, KeyEvent.KEYCODE_BUTTON_R2},             // ZR
        {0x13b, KeyEvent.KEYCODE_BUTTON_START, KeyEvent.KEYCODE_BUTTON_START},       // Plus
        {0x13c, KeyEvent.KEYCODE_BUTTON_MODE, KeyEvent.KEYCODE_BUTTON_MODE},         // Home
        {0x13e, KeyEvent.KEYCODE_BUTTON_THUMBL, KeyEvent.KEYCODE_BUTTON_THUMBR},
    };

    /** The Joy-Con a device is, null for any other. hid-nintendo exposes only the half's own stick */
    public static JoyCon of(int vendor, int product, boolean x, boolean rx) {
        if (vendor != PadKind.NINTENDO || x == rx) return null;
        return product == LEFT_ID && x ? LEFT : product == RIGHT_ID && rx ? RIGHT : null;
    }

    /** The key a button is, held sideways or as one half of a pair; KEYCODE_UNKNOWN for one that does nothing (Capture) */
    public int key(int scanCode, boolean paired) {
        for (int[] k : this == LEFT ? LEFT_KEYS : RIGHT_KEYS) if (k[0] == scanCode) return k[paired ? 2 : 1];
        return KeyEvent.KEYCODE_UNKNOWN;
    }

    /** Test every button: a sideways half has only one of + and −, so it uses the two rail buttons instead */
    public static boolean testExitHeld(java.util.Set<Integer> held, boolean sideways) {
        return sideways ? held.contains(KeyEvent.KEYCODE_BUTTON_L1) && held.contains(KeyEvent.KEYCODE_BUTTON_R1)
                : held.contains(KeyEvent.KEYCODE_BUTTON_START) && held.contains(KeyEvent.KEYCODE_BUTTON_SELECT);
    }

    /** The stick's x and y (to the right and down on the upright Joy-Con) into the player's sticks (x, y, right x, right y): a pair's own one, else the left as who holds it sideways moves it */
    public void stick(float[] sticks, float x, float y, boolean paired) {
        int at = paired && this == RIGHT ? 2 : 0;
        sticks[at] = paired ? x : this == LEFT ? y : -y;
        sticks[at + 1] = paired ? y : this == LEFT ? -x : x;
    }

    /** The motion sensor's x (forward on the upright Joy-Con), then its y (to the left), as the sideways one's; z stays */
    public float sensorX(float x, float y) { return this == LEFT ? -y : y; }
    public float sensorY(float x, float y) { return this == LEFT ? x : -x; }
}
