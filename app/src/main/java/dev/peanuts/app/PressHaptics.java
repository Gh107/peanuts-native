package dev.peanuts.app;

import android.content.Context;
import android.os.Build;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.view.HapticFeedbackConstants;
import android.view.View;

import java.util.List;

import dev.peanuts.touch.PressFeel;

/**
 * Plays PressFeel on a press of the on-screen controls: the view's own key tap, or the steps
 * <ul>
 * <li>as one composition of Android's haptic primitives, where the motor plays them all (strength and waits as set);</li>
 * <li>else each step as the nearest of Android's predefined effects (tick, click, heavy click, thud, pop), one after the other with its wait, where the phone has them.
 *     Many phones' own haptic engines (OnePlus's among them) have no primitives and play every short pulse as the same tick, only weaker or stronger, but
 *     play the predefined effects as effects of their own; Vibration strength does not change those;</li>
 * <li>else, with a motor that sets its strength, as short pulses (PressFeel.timings, amplitudes); else the key tap.</li>
 * </ul>
 * Played as touch feedback (VibrationAttributes.USAGE_TOUCH from Android 13), so the system's touch vibration setting still turns it down or off. A new press
 * drops the steps of the last one still to play.
 */
final class PressHaptics {
    /** How this phone plays a press's steps */
    static final int KEY_TAP = 0, PRIMITIVES = 1, PREDEFINED = 2, PULSES = 3;

    private final View view;
    private final Vibrator vibrator;
    private VibrationEffect[] parts;   // null: the view's key tap
    private long[] starts;
    private int next;
    private final Runnable rest = new Runnable() {
        @Override public void run() {
            vibrate(parts[next]);
            if (++next < parts.length) view.postDelayed(this, starts[next] - starts[next - 1]);
        }
    };

    PressHaptics(View view) {
        this.view = view;
        this.vibrator = vibrator(view.getContext());
    }

    static Vibrator vibrator(Context c) {
        VibratorManager m = (VibratorManager) c.getSystemService(Context.VIBRATOR_MANAGER_SERVICE);
        Vibrator v = m != null ? m.getDefaultVibrator() : null;
        return v != null && v.hasVibrator() ? v : null;
    }

    /** What a press plays from now on (PressFeel.steps; null: the key tap), strength the Vibration strength */
    void set(List<PressFeel.Step> steps, float strength) {
        view.removeCallbacks(rest);
        parts = null;
        switch (way(vibrator, steps)) {
            case PRIMITIVES: {
                VibrationEffect.Composition c = VibrationEffect.startComposition();
                for (PressFeel.Step s : steps) c.addPrimitive(s.primitive(), s.scale(strength), s.wait);
                parts = new VibrationEffect[] {c.compose()};
                starts = new long[] {0};
                break;
            }
            case PREDEFINED:
                parts = new VibrationEffect[steps.size()];
                for (int k = 0; k < parts.length; k++) parts[k] = predefined(effect(vibrator, steps.get(k).kind));
                starts = PressFeel.starts(steps);
                break;
            case PULSES:
                parts = new VibrationEffect[] {VibrationEffect.createWaveform(PressFeel.timings(steps), PressFeel.amplitudes(steps, strength), -1)};
                starts = new long[] {0};
                break;
            default:
        }
    }

    void play() {
        if (parts == null) { view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP); return; }
        view.removeCallbacks(rest);
        next = 0;
        rest.run();
    }

    /** A kind's predefined effect, or the public one in its place on a motor without thud or pop: a heavy click, not the plain key tap */
    @android.annotation.SuppressLint("WrongConstant")
    private static int effect(Vibrator v, int kind) {
        int e = PressFeel.predefined(kind);
        return v.areEffectsSupported(e)[0] == Vibrator.VIBRATION_EFFECT_SUPPORT_NO ? PressFeel.publicEffect(e) : e;
    }

    /** Thud and pop are Android's own constants: a version that refuses them gets the public effect in their place */
    private static VibrationEffect predefined(int effect) {
        try { return VibrationEffect.createPredefined(effect); }
        catch (IllegalArgumentException e) { return VibrationEffect.createPredefined(PressFeel.publicEffect(effect)); }
    }

    private void vibrate(VibrationEffect e) {
        if (Build.VERSION.SDK_INT >= 33) vibrator.vibrate(e, VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH));
        else vibrator.vibrate(e);
    }

    /** How this phone plays these steps. The ids come from PressFeel, which holds Android's own values, so lint cannot see them as its constants */
    @android.annotation.SuppressLint("WrongConstant")
    static int way(Vibrator v, List<PressFeel.Step> steps) {
        if (v == null || steps == null) return KEY_TAP;
        int[] prims = new int[steps.size()], effects = new int[steps.size()];
        for (int k = 0; k < prims.length; k++) { prims[k] = steps.get(k).primitive(); effects[k] = effect(v, steps.get(k).kind); }
        if (v.areAllPrimitivesSupported(prims)) return PRIMITIVES;
        if (v.areAllEffectsSupported(effects) != Vibrator.VIBRATION_EFFECT_SUPPORT_NO) return PREDEFINED;   // yes, or unknown: the phone's own engine tries
        return v.hasAmplitudeControl() ? PULSES : KEY_TAP;
    }
}
