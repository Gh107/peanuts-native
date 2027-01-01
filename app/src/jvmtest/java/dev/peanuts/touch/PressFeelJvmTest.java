package dev.peanuts.touch;

import java.util.List;

/** PressFeel: the presets, the player's own as kept in its pref, its limits and Vibration strength */
public final class PressFeelJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    public static void main(String[] args) {
        check(PressFeel.parse("::,click:100:0,tick:50:10:").size() == 1, "skip malformed steps around a valid click");
        check(PressFeel.steps(null, null) == null && PressFeel.steps("system", "click:100:0") == null && PressFeel.steps("bogus", null) == null, "the phone's key tap by default");
        check(PressFeel.PRESETS.length == PressFeel.PRESET_NAMES.length && PressFeel.KINDS.length == PressFeel.KIND_NAMES.length, "a name for each");
        for (String p : PressFeel.PRESETS) if (!p.equals(PressFeel.SYSTEM)) check(!PressFeel.steps(p, null).isEmpty(), p + " plays");
        List<PressFeel.Step> d = PressFeel.steps("double", null);
        check(d.size() == 2 && d.get(0).primitive() == PressFeel.CLICK && d.get(1).wait == 60 && d.get(1).strength == 80, "double click");
        check(PressFeel.steps("heavy", null).get(0).primitive() == PressFeel.THUD, "heavy thud");
        check(PressFeel.write(PressFeel.steps("own", "")).equals(PressFeel.OWN_DEFAULT), "your own before you made one: a click");

        List<PressFeel.Step> own = PressFeel.parse("thud:70:50, nope:1:1, tick:500:999,click:40:20,spin:10:10,quick_fall:5:5");
        check(own.size() == 4, "at most four steps, a bad one left out");
        check(own.get(0).wait == 0, "the first step waits for nothing");
        check(own.get(1).strength == 100 && own.get(1).wait == PressFeel.MAX_WAIT, "kept inside the limits");
        check(PressFeel.parse(PressFeel.write(own)).size() == 4 && PressFeel.write(PressFeel.parse(PressFeel.write(own))).equals(PressFeel.write(own)), "written and read back");
        check(PressFeel.describe(PressFeel.parse("click:100:0,tick:50:60")).equals("Click, then tick 50 % after 60 ms"), "the line under the row");

        PressFeel.Step s = new PressFeel.Step(2, 50, 0);
        check(Math.abs(s.scale(1f) - 0.5f) < 1e-6 && Math.abs(s.scale(0.5f) - 0.25f) < 1e-6 && s.scale(0f) > 0, "Vibration strength scales each step");
        List<PressFeel.Step> w = PressFeel.parse("click:50:0,thud:100:40");
        long[] t = PressFeel.timings(w);
        int[] a = PressFeel.amplitudes(w, 1f);
        check(t.length == a.length && t.length == 4, "an off part and the pulses of each step");
        check(t[0] == 0 && a[0] == 0 && t[2] == 40 && a[2] == 0 && t[3] == 30, "the wait before a step is off");
        check(a[1] == 128 && a[3] == 255 && PressFeel.amplitudes(w, 0.1f)[1] >= 1, "pulses scaled by the step's and Vibration strength");
        check(PressFeel.predefined(3) == PressFeel.EFFECT_THUD && PressFeel.predefined(4) == PressFeel.EFFECT_POP && PressFeel.predefined(0) == PressFeel.EFFECT_TICK
                && PressFeel.predefined(2) == PressFeel.EFFECT_CLICK && PressFeel.predefined(5) == PressFeel.EFFECT_HEAVY_CLICK, "the nearest predefined effect");
        check(PressFeel.publicEffect(PressFeel.EFFECT_THUD) == PressFeel.EFFECT_HEAVY_CLICK && PressFeel.publicEffect(PressFeel.EFFECT_POP) == PressFeel.EFFECT_CLICK
                && PressFeel.publicEffect(PressFeel.EFFECT_TICK) == PressFeel.EFFECT_TICK, "a public one where Android refuses thud or pop");
        long[] st = PressFeel.starts(PressFeel.parse("click:100:0,tick:100:60,thud:100:0"));
        check(st[0] == 0 && st[1] == PressFeel.PREDEFINED_MS + 60 && st[2] == st[1] + PressFeel.PREDEFINED_MS, "each step after the one before and its wait");
        check(PressFeel.name("heavy").equals("Heavy thud") && PressFeel.name(null).startsWith("The phone's key tap"), "names");
        System.out.println("ok");
    }
}
