package dev.peanuts.app;

/** Xbox360Report on the JVM (packer/tests/test_android_usbpad.py): a wired Xbox 360 controller's reports read as Android reads such a controller. Prints "ok" or throws */
public final class Xbox360ReportJvmTest {
    private static void check(boolean c, String what) { if (!c) throw new AssertionError(what); }
    private static boolean near(float a, float b) { return Math.abs(a - b) < 1e-4f; }

    private static byte[] report(int buttons, int lt, int rt, int lx, int ly, int rx, int ry) {
        byte[] r = new byte[20];
        r[1] = 0x14; r[2] = (byte) buttons; r[3] = (byte) (buttons >> 8); r[4] = (byte) lt; r[5] = (byte) rt;
        int[] s = {lx, ly, rx, ry};
        for (int i = 0; i < 4; i++) { r[6 + 2 * i] = (byte) s[i]; r[7 + 2 * i] = (byte) (s[i] >> 8); }
        return r;
    }

    public static void main(String[] args) {
        float[] ax = new float[Xbox360Report.AXES.length];

        byte[] rest = report(0, 0, 0, 0, 0, 0, 0);
        check(Xbox360Report.input(rest, 20), "an input report");
        check(!Xbox360Report.input(new byte[] {1, 3, 6}, 3), "the lights' answer is not input");
        check(!Xbox360Report.input(rest, 8), "a short read is not input");
        Xbox360Report.axes(rest, ax);
        for (float v : ax) check(v == 0, "at rest every axis is 0");
        byte[] none = Xbox360Report.rest();
        Xbox360Report.axes(report(0xf0f0, 255, 255, 1, 1, 1, 1), ax); Xbox360Report.axes(none, ax);
        check(Xbox360Report.input(none, none.length) == false && Xbox360Report.buttons(none) == 0, "rest: nothing pressed, and never taken for a read report");
        for (float v : ax) check(v == 0, "rest: every axis back to 0");

        // A, B, X, Y, LB, RB, Guide, Start, Back, the stick presses: the key codes Android gives
        int[] bits = {12, 13, 14, 15, 8, 9, 10, 4, 5, 6, 7};
        int[] codes = {96, 97, 99, 100, 102, 103, 110, 108, 109, 106, 107};
        for (int i = 0; i < bits.length; i++) {
            byte[] r = report(1 << bits[i], 0, 0, 0, 0, 0, 0);
            check(Xbox360Report.buttons(r) == 1 << bits[i], "bit " + bits[i]);
            check(Xbox360Report.KEYS[bits[i]] == codes[i], "bit " + bits[i] + " is key " + codes[i]);
        }
        for (int b = 0; b < 4; b++) check(Xbox360Report.KEYS[b] == 0, "the D-pad is no key");
        check(Xbox360Report.KEYS[11] == 0, "bit 11 is unused");

        // The D-pad on the hat: right and down positive
        Xbox360Report.axes(report(Xbox360Report.RIGHT | Xbox360Report.UP, 0, 0, 0, 0, 0, 0), ax);
        check(ax[6] == 1 && ax[7] == -1, "up-right");
        Xbox360Report.axes(report(Xbox360Report.LEFT | Xbox360Report.DOWN, 0, 0, 0, 0, 0, 0), ax);
        check(ax[6] == -1 && ax[7] == 1, "down-left");

        // Sticks: full range each way, up on the controller is negative Y on Android; triggers 0..1
        Xbox360Report.axes(report(0, 255, 128, 32767, 32767, -32768, -32768), ax);
        check(near(ax[0], 1) && near(ax[1], -1), "left stick right and up");
        check(near(ax[2], -1) && near(ax[3], 1), "right stick left and down");
        check(near(ax[4], 1) && near(ax[5], 128 / 255f), "triggers");
        check(Xbox360Report.AXES[2] == Xbox360Report.AXIS_Z && Xbox360Report.AXES[3] == Xbox360Report.AXIS_RZ, "the right stick on Z / RZ");

        // The motors and the lights
        byte[] m = Xbox360Report.rumble(300, -5);
        check(m.length == 8 && m[1] == 8 && (m[3] & 0xff) == 255 && m[4] == 0, "rumble clamped");
        check(Xbox360Report.lights(0)[2] == 6 && Xbox360Report.lights(3)[2] == 9, "players 1..4 lit");
        check(Xbox360Report.lights(-1)[2] == 1 && Xbox360Report.lights(5)[2] == 1, "no player, or past the fourth: blinking");
        System.out.println("ok");
    }
}
