package dev.peanuts.touch;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

/**
 * How the on-screen controls vibrate on a press (Settings › On-screen controller › Feel): the phone's own key tap (the default, as before), one of the presets
 * made of Android's haptic primitives (VibrationEffect.Composition, played well by a phone's LRA motor), or the player's own of up to MAX_STEPS primitives,
 * each with its strength and the wait before it. A motor without those primitives plays each step as the nearest of Android's predefined effects (predefined,
 * starts), or, when it has none of those either but sets its strength, as short pulses (timings, amplitudes). Vibration strength scales every step. Prefs (touch_controls, a game may have its own): FEEL, OWN, STRENGTH.
 * Pure Java: checked on the JVM (PressFeelJvmTest); PressHaptics plays it.
 */
public final class PressFeel {
    private PressFeel() {}

    public static final String FEEL = "haptic_feel", OWN = "haptic_own", STRENGTH = "haptic_strength";
    /** VibrationEffect.Composition's PRIMITIVE_* values (the APK's test checks them against Android's) */
    public static final int CLICK = 1, THUD = 2, SPIN = 3, QUICK_RISE = 4, SLOW_RISE = 5, QUICK_FALL = 6, TICK = 7, LOW_TICK = 8;
    /** A step's kind as kept in the pref, its primitive and its name */
    public static final String[] KINDS = {"tick", "low_tick", "click", "thud", "quick_rise", "slow_rise", "quick_fall", "spin"};
    static final int[] PRIMITIVES = {TICK, LOW_TICK, CLICK, THUD, QUICK_RISE, SLOW_RISE, QUICK_FALL, SPIN};
    public static final String[] KIND_NAMES = {"Tick", "Soft tick", "Click", "Thud", "Quick rise", "Slow rise", "Quick fall", "Spin"};

    public static final String SYSTEM = "system", CUSTOM = "own";
    public static final String[] PRESETS = {SYSTEM, "tick", "soft", "click", "heavy", "double", "pop", CUSTOM};
    public static final String[] PRESET_NAMES = {"The phone's key tap (default)", "Light tick", "Soft tick", "Crisp click", "Heavy thud", "Double click", "Pop", "Your own"};
    private static final String[] PRESET_STEPS = {"", "tick:100:0", "low_tick:100:0", "click:100:0", "thud:100:0", "click:100:0,click:80:60", "quick_rise:50:0,click:100:0", ""};

    /** Vibration strength (a fraction, 0.1 to 1); the most steps of your own and the longest wait before one (ms) */
    public static final float STRENGTH_DEFAULT = 1f;
    public static final int MAX_STEPS = 4, MAX_WAIT = 300;
    /** Your own before the player made one */
    public static final String OWN_DEFAULT = "click:100:0";

    /** One primitive: its kind (an index of KINDS), its strength (1 to 100 %) and the wait before it (ms, 0 to MAX_WAIT) */
    public static final class Step {
        public final int kind, strength, wait;
        public Step(int kind, int strength, int wait) {
            this.kind = Math.max(0, Math.min(KINDS.length - 1, kind));
            this.strength = Math.max(1, Math.min(100, strength));
            this.wait = Math.max(0, Math.min(MAX_WAIT, wait));
        }
        public int primitive() { return PRIMITIVES[kind]; }
        /** Android's scale for it, with Vibration strength */
        public float scale(float strength) { return Math.max(0.01f, Math.min(1f, this.strength / 100f * strength)); }
    }

    /** A preset kept in the pref, or SYSTEM for anything else */
    public static String preset(String feel) {
        for (String p : PRESETS) if (p.equals(feel)) return p;
        return SYSTEM;
    }

    public static String name(String feel) { return PRESET_NAMES[index(feel)]; }
    public static int index(String feel) { return java.util.Arrays.asList(PRESETS).indexOf(preset(feel)); }

    /** What a press plays: null for the phone's own key tap, else the steps (own: the player's, OWN_DEFAULT when they have none that reads) */
    public static List<Step> steps(String feel, String own) {
        String p = preset(feel);
        if (SYSTEM.equals(p)) return null;
        if (CUSTOM.equals(p)) {
            List<Step> s = parse(own);
            return s.isEmpty() ? parse(OWN_DEFAULT) : s;
        }
        return parse(PRESET_STEPS[index(p)]);
    }

    /** "kind:strength:wait" steps joined by ",", at most MAX_STEPS; a step that does not read is left out, the first step waits for nothing */
    public static List<Step> parse(String s) {
        List<Step> out = new ArrayList<>();
        if (s == null) return out;
        for (String part : s.split(",")) {
            if (out.size() == MAX_STEPS) break;
            String[] f = part.trim().split(":", -1);
            if (f.length != 3) continue;
            int kind = java.util.Arrays.asList(KINDS).indexOf(f[0]);
            if (kind < 0) continue;
            try { out.add(new Step(kind, Integer.parseInt(f[1]), out.isEmpty() ? 0 : Integer.parseInt(f[2]))); }
            catch (NumberFormatException e) { /* left out */ }
        }
        return Collections.unmodifiableList(out);
    }

    public static String write(List<Step> steps) {
        StringBuilder b = new StringBuilder();
        for (Step s : steps) {
            if (b.length() > 0) b.append(',');
            b.append(String.format(Locale.ROOT, "%s:%d:%d", KINDS[s.kind], s.strength, s.wait));
        }
        return b.toString();
    }

    /** Android's predefined effects (VibrationEffect.EFFECT_CLICK, EFFECT_TICK, EFFECT_HEAVY_CLICK, and EFFECT_THUD and EFFECT_POP, which Android keeps to itself
     *  but plays): each kind as the nearest of them, for a motor without the primitives (many phones' own haptic engines play these as effects of their own,
     *  where short pulses all feel the same); about PREDEFINED_MS long */
    public static final int EFFECT_CLICK = 0, EFFECT_TICK = 2, EFFECT_THUD = 3, EFFECT_POP = 4, EFFECT_HEAVY_CLICK = 5, PREDEFINED_MS = 50;
    private static final int[] PREDEFINED = {EFFECT_TICK, EFFECT_TICK, EFFECT_CLICK, EFFECT_THUD, EFFECT_POP, EFFECT_HEAVY_CLICK, EFFECT_CLICK, EFFECT_THUD};

    public static int predefined(int kind) { return PREDEFINED[kind]; }

    /** The public effect in its place where Android refuses EFFECT_THUD or EFFECT_POP */
    public static int publicEffect(int effect) { return effect == EFFECT_THUD ? EFFECT_HEAVY_CLICK : effect == EFFECT_POP ? EFFECT_CLICK : effect; }

    /** When each step starts (ms after the press) played as predefined effects: each waits its wait after the one before has played */
    public static long[] starts(List<Step> steps) {
        long[] out = new long[steps.size()];
        for (int k = 1; k < out.length; k++) out[k] = out[k - 1] + PREDEFINED_MS + steps.get(k).wait;
        return out;
    }

    /** Each kind as short pulses {ms, amplitude 1..255} for a motor that has no primitives but sets its strength (many phones' own haptic engines) */
    private static final int[][][] PULSES = {
            {{8, 140}},                          // tick
            {{10, 80}},                          // soft tick
            {{12, 255}},                         // click
            {{30, 255}},                         // thud
            {{10, 90}, {10, 180}},               // quick rise
            {{20, 50}, {20, 110}, {20, 180}},    // slow rise
            {{10, 200}, {10, 90}},               // quick fall
            {{20, 150}, {20, 110}, {20, 150}}};  // spin

    /** The steps as one waveform for such a motor: {timings (ms, off and on alternately, starting off)} and {amplitudes}, each step's pulses scaled by its
     *  strength and Vibration strength, its wait as an off part before it */
    public static long[] timings(List<Step> steps) {
        List<Long> t = new ArrayList<>();
        for (Step s : steps) {
            t.add((long) s.wait);
            for (int[] p : PULSES[s.kind]) t.add((long) p[0]);
        }
        long[] out = new long[t.size()];
        for (int k = 0; k < out.length; k++) out[k] = t.get(k);
        return out;
    }

    public static int[] amplitudes(List<Step> steps, float strength) {
        List<Integer> a = new ArrayList<>();
        for (Step s : steps) {
            a.add(0);
            for (int[] p : PULSES[s.kind]) a.add(Math.max(1, Math.min(255, Math.round(p[1] * s.scale(strength)))));
        }
        int[] out = new int[a.size()];
        for (int k = 0; k < out.length; k++) out[k] = a.get(k);
        return out;
    }

    /** The player's own as a line: "Click, then Tick after 60 ms" */
    public static String describe(List<Step> steps) {
        StringBuilder b = new StringBuilder();
        for (Step s : steps) {
            if (b.length() > 0) b.append(", then ");
            b.append(b.length() > 0 ? KIND_NAMES[s.kind].toLowerCase(Locale.ROOT) : KIND_NAMES[s.kind]);
            if (s.strength < 100) b.append(' ').append(s.strength).append(" %");
            if (s.wait > 0) b.append(" after ").append(s.wait).append(" ms");
        }
        return b.toString();
    }
}
