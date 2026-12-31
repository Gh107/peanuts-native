package dev.peanuts.controllers;

import android.view.KeyEvent;

import java.util.Arrays;

/** JoyCon on the JVM, with the scan codes hid-nintendo gives a Joy-Con's buttons (prints "ok" or throws) */
public final class JoyConJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }
    private static void keys(JoyCon j, String what, boolean paired, int[] scan, int... want) {
        for (int i = 0; i < scan.length; i++) check(j.key(scan[i], paired) == want[i], j + " " + what + " " + i);
    }

    private static float[] moved(JoyCon j, float x, float y, boolean paired) { float[] s = new float[4]; j.stick(s, x, y, paired); return s; }

    public static void main(String[] args) {
        check(JoyCon.of(0x057e, 0x2006, true) == JoyCon.LEFT && JoyCon.of(0x057e, 0x2007, true) == JoyCon.RIGHT, "a left and a right one");
        check(JoyCon.of(0x057e, 0x2009, true) == null && JoyCon.of(0x057e, 0x200e, true) == null && JoyCon.of(0x045e, 0x2006, true) == null, "no other controller");
        check(JoyCon.of(0x057e, 0x2006, false) == null, "nor one without hid-nintendo, whose codes are others");

        // as the player holds it: the right, bottom, top and left button of the four, whose letters go on
        int[] letters = {KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_X, KeyEvent.KEYCODE_BUTTON_Y};
        keys(JoyCon.LEFT, "down, left, right, up", false, new int[] {0x221, 0x222, 0x223, 0x220}, letters);
        keys(JoyCon.RIGHT, "X, A, Y, B", false, new int[] {0x133, 0x131, 0x134, 0x130}, letters);
        int[] rail = {KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_BUTTON_R1, KeyEvent.KEYCODE_BUTTON_L2, KeyEvent.KEYCODE_BUTTON_R2};
        keys(JoyCon.LEFT, "SL, SR, L, ZL", false, new int[] {0x137, 0x139, 0x136, 0x138}, rail);
        keys(JoyCon.RIGHT, "SL, SR, R, ZR", false, new int[] {0x136, 0x138, 0x137, 0x139}, rail);
        check(JoyCon.LEFT.key(0x13a, false) == KeyEvent.KEYCODE_BUTTON_START && JoyCon.RIGHT.key(0x13b, false) == KeyEvent.KEYCODE_BUTTON_START, "Minus and Plus pause the game");
        check(JoyCon.LEFT.key(0x135, false) == KeyEvent.KEYCODE_UNKNOWN, "Capture does nothing");

        // one half of a pair: the buttons as printed, SL and SR nothing
        keys(JoyCon.LEFT, "up, down, left, right", true, new int[] {0x220, 0x221, 0x222, 0x223}, KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT);
        keys(JoyCon.LEFT, "L, ZL, Minus, stick, SL, SR", true, new int[] {0x136, 0x138, 0x13a, 0x13d, 0x137, 0x139},
                KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_BUTTON_L2, KeyEvent.KEYCODE_BUTTON_SELECT, KeyEvent.KEYCODE_BUTTON_THUMBL, 0, 0);
        keys(JoyCon.RIGHT, "A, B, X, Y", true, new int[] {0x131, 0x130, 0x133, 0x134}, letters);
        keys(JoyCon.RIGHT, "R, ZR, Plus, Home, stick, SL, SR", true, new int[] {0x137, 0x139, 0x13b, 0x13c, 0x13e, 0x136, 0x138},
                KeyEvent.KEYCODE_BUTTON_R1, KeyEvent.KEYCODE_BUTTON_R2, KeyEvent.KEYCODE_BUTTON_START, KeyEvent.KEYCODE_BUTTON_MODE, KeyEvent.KEYCODE_BUTTON_THUMBR, 0, 0);

        // towards SL and SR is up (y down): the right on a left Joy-Con, the left on a right one; alone, either one's stick is the left stick
        check(Arrays.equals(moved(JoyCon.LEFT, 1, 0.5f, false), new float[] {0.5f, -1, 0, 0}), "the left one's stick");
        check(Arrays.equals(moved(JoyCon.RIGHT, -1, -0.5f, false), new float[] {0.5f, -1, 0, 0}), "the right one's stick");
        float[] both = moved(JoyCon.LEFT, 1, 0.5f, true);
        JoyCon.RIGHT.stick(both, -1, 0.25f, true);
        check(Arrays.equals(both, new float[] {1, 0.5f, -1, 0.25f}), "a pair has both, upright");
        // the sensor's x is forward and its y to the left: gravity along a direction is where the stick pushed that way points
        for (JoyCon j : JoyCon.values())
            for (float[] v : new float[][] {{1, 0}, {0, 1}, {-0.5f, 0.25f}}) {
                float[] s = moved(j, -v[1], -v[0], false);   // the same direction as the stick counts it: right and down
                check(j.sensorX(v[0], v[1]) == -s[1] && j.sensorY(v[0], v[1]) == -s[0], j + "'s sensor turns as its stick does");
            }
        System.out.println("ok");
    }
}
