package dev.peanuts.controllers;

import java.util.HashMap;

/**
 * What a controller's Z / RZ axes are when it also has RX / RY and no trigger axis: the right stick (Android's key layouts put it there) or the two triggers (a pad
 * Android has no key layout for, the kernel's "Generic X-Box pad": Generic.kl leaves the triggers on Z / RZ and the right stick on RX / RY). Android centres Z / RZ,
 * so such a trigger rests at -1 and reaches 1 fully pressed. Decided by where the axes rest, as the host does (pn_hz_gamepad_axes, crates/rt-horizon/src/gamepad.rs):
 * both at -1 are two released triggers, both near 0 a resting stick; until one of the two is seen they are the stick. Plain Java, so ControllerPageJvmTest checks it.
 */
public final class ZAxes {
    private ZAxes() { }

    public static final int UNKNOWN = 0, STICK = 1, TRIGGERS = 2;
    private static final HashMap<Integer, Integer> KINDS = new HashMap<>();

    /** known: what was decided before (UNKNOWN for none); the answer to keep */
    public static int decide(int known, float z, float rz) {
        if (known != UNKNOWN) return known;
        if (z <= -0.9f && rz <= -0.9f) return TRIGGERS;
        return Math.abs(z) < 0.5f && Math.abs(rz) < 0.5f ? STICK : UNKNOWN;
    }

    /** Whether the device's Z / RZ are its triggers, by its events so far. pair: it has Z, RZ, RX and RY and no trigger axis */
    public static synchronized boolean triggers(int deviceId, boolean pair, float z, float rz) {
        if (!pair) return false;
        Integer k = KINDS.get(deviceId);
        int kind = decide(k == null ? UNKNOWN : k, z, rz);
        if (kind != UNKNOWN) KINDS.put(deviceId, kind);
        return kind == TRIGGERS;
    }

    /** A device that left, or whose state starts again */
    public static synchronized void forget(int deviceId) { KINDS.remove(deviceId); }

    /** A centred trigger axis (-1 released, 1 pressed) as 0..1 */
    public static float pressed(float v) { return Math.max(0, Math.min(1, (v + 1) / 2)); }
}
