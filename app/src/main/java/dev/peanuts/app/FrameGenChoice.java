package dev.peanuts.app;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Frame generation's choice (Off, ZeroFG, LSFG 4, LSFG 3.1) in plain Java, so that the JVM test reads it (app/src/jvmtest's FrameGenChoiceJvmTest): the stored values, the words,
 * the host's switches for each, and the move from the older on / off switch. Lsfg keeps the preferences and the rows. ZeroFG needs nothing; both LSFGs need the player's own
 * Lossless.dll and are never replaced by another behind the player's back (DM_FG_BACKEND names the one chosen, vka_fg_backend.h).
 */
final class FrameGenChoice {
    private FrameGenChoice() {}

    /** The stored values (KEY, and Prefs.gameKey(KEY, titleId) for a game's own). Never renumber them */
    static final int OFF = 0, ZEROFG = 1, LSFG = 2, LSFG4 = 3;   // LSFG is 3.1, the only one there was
    static final String KEY = "fg_choice";
    /** The older on / off switch ("lsfg", "lsfg@<title ID>"), moved to KEY once (migrate) */
    static final String OLD_KEY = "lsfg";

    /** The values offered, in the order shown: ZeroFG only in a build that has it (BuildConfig.NX_ZEROFG), of the LSFGs those the player's Lossless.dll holds (Lsfg.holds;
     *  both without a DLL: choosing one asks for it), and always the current one */
    static int[] offered(boolean zerofgBuilt, int holds, int current) {
        int[] all = {OFF, ZEROFG, LSFG4, LSFG}, o = new int[all.length];
        int n = 0;
        for (int v : all) if (v == current || v == OFF || (v == ZEROFG ? zerofgBuilt : (needs(v) & holds) != 0)) o[n++] = v;
        return java.util.Arrays.copyOf(o, n);
    }

    /** What a choice needs of Lossless.dll (LosslessDll's bits), 0 for nothing */
    static int needs(int v) { return v == LSFG4 ? LosslessDll.LSFG4 : v == LSFG ? LosslessDll.LSFG31 : 0; }

    /** The short name (Settings' row, the overlay) */
    static String name(int v) { return v == ZEROFG ? "ZeroFG" : v == LSFG4 ? "LSFG 4" : v == LSFG ? "LSFG 3.1" : "Off"; }

    /** The words in a list of choices */
    static String label(int v) { return v == ZEROFG ? "ZeroFG (built in)" : needs(v) != 0 ? name(v) + " (needs your Lossless.dll)" : "Off"; }

    static String[] labels(int[] o) {
        String[] l = new String[o.length];
        for (int i = 0; i < o.length; i++) l[i] = label(o[i]);
        return l;
    }

    /** The place of a value in a list of offered(); 0 (Off) when it is not in it */
    static int index(int v, int[] o) {
        for (int i = 0; i < o.length; i++) if (o[i] == v) return i;
        return 0;
    }

    /** A stored value as this build runs it: ZeroFG in a build without it is LSFG (that build's only generator, as before), anything unknown is Off */
    static int valid(int v, boolean zerofgBuilt) {
        if (v == ZEROFG) return zerofgBuilt ? ZEROFG : LSFG;
        return v == LSFG || v == LSFG4 ? v : OFF;
    }

    /** DM_FG_BACKEND's value for a choice (vka_fg_backend.h); null for Off */
    static String backend(int v) { return v == ZEROFG ? "zerofg" : v == LSFG4 ? "lsfg4" : v == LSFG ? "lsfg" : null; }

    /** A host's answer to Native.frameGenBackend ("lsfg4", "lsfg", "zerofg", "") as a short name for the overlay; null for none */
    static String running(String backend) { return "zerofg".equals(backend) ? "ZeroFG" : "lsfg4".equals(backend) ? "LSFG4" : "lsfg".equals(backend) ? "LSFG" : null; }

    /** The stats page's pill (GameControls.Host.frameGen): "FG off"; else the generator the host runs ("ZeroFG", "LSFG"; "FG" when it names none) with the target or
     *  the multiplier: "ZeroFG 2×", "LSFG 60", "FG 3×" */
    static String pill(boolean on, String running, int target, int multiplier) {
        if (!on) return "FG off";
        String n = running(running);
        return (n != null ? n : "FG") + " " + (target > 0 ? String.valueOf(target) : multiplier + "×");
    }

    /** The host's switches for a choice at a game's start: DM_LSFG (on or off for either generator) and, when on, DM_FG_BACKEND */
    static List<String> env(int v) {
        List<String> l = new ArrayList<>();
        l.add("DM_LSFG=" + (v == OFF ? 0 : 1));
        if (v != OFF) l.add("DM_FG_BACKEND=" + backend(v));
        return l;
    }

    /**
     * The move from the older on / off switch, once: on with a Lossless.dll becomes LSFG; on without one becomes ZeroFG (LSFG in a build without ZeroFG, which is what
     * that build ran); off stays Off. The global value and each game's own move alike; a new value already stored wins. Returns the new values to write; the caller
     * then removes oldKeys(all)
     */
    static Map<String, Integer> migrate(Map<String, ?> all, boolean dll, boolean zerofgBuilt) {
        Map<String, Integer> out = new LinkedHashMap<>();
        for (Map.Entry<String, ?> e : all.entrySet()) {
            String nk = newKey(e.getKey());
            if (nk == null || !(e.getValue() instanceof Boolean) || all.containsKey(nk)) continue;
            boolean on = (Boolean) e.getValue();
            out.put(nk, !on ? OFF : dll || !zerofgBuilt ? LSFG : ZEROFG);
        }
        return out;
    }

    /** The older switch's keys among all */
    static List<String> oldKeys(Map<String, ?> all) {
        List<String> l = new ArrayList<>();
        for (String k : all.keySet()) if (newKey(k) != null) l.add(k);
        return l;
    }

    /** "lsfg" to KEY, "lsfg@<title ID>" to KEY + "@<title ID>"; null for any other key (lsfg_mult, lsfg_target, lsfg_flow stay as they are) */
    private static String newKey(String k) {
        if (k.equals(OLD_KEY)) return KEY;
        if (k.startsWith(OLD_KEY + "@")) return KEY + k.substring(OLD_KEY.length());
        return null;
    }
}
