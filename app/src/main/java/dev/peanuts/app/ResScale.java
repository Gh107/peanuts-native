package dev.peanuts.app;
// new file. Resolution scale: the size the game's picture is drawn at, as a factor of the size the game itself asks for, for every game (the host's
// DM_RES_SCALE, engine/gfx/vk_android/vka_resscale.inc: the game's render targets are made larger or smaller without the game knowing). A default in Settings › Game
// defaults and a row in each game's Picture settings, from the next start. It lives in this package because Ui.Setting, Prefs.of and Profile are
// package-private; the hooks are one line each (Prefs.GAME_SETTINGS, GameActivity.settingsEnv, GameSettings' Picture, MainActivity's Settings, the card Performance and picture), as ScreenMode's.

import android.content.Context;
import android.util.DisplayMetrics;

import java.io.File;
import java.io.IOException;
import java.util.Collections;
import java.util.List;
import java.util.Map;

public final class ResScale {
    private ResScale() {}

    static final String KEY = "res_scale";   // int: the factor in quarters (2 = 0.5x … 8 = 2x); absent: the default (the game's own key: Prefs.gameKey)
    static final int ONE = 4, AUTO = 0;   // AUTO: the host decides from how the game ran before (crates/rt-gpu-hal scale.rs)
    private static final int[] QUARTERS = {AUTO, 2, 3, 4, 5, 6, 8};
    private static final String[] NAMES = {"Automatic (0.75x where the GPU was too slow)", "0.5x", "0.75x", "1x (the game's own)", "1.25x", "1.5x", "2x"};
    private static final String[] SHORT = {"Automatic", "0.5x", "0.75x", "1x", "1.25x", "1.5x", "2x"};
    private static final String[] VALUE = {"auto", "0.5", "0.75", "1", "1.25", "1.5", "2"};   // DM_RES_SCALE's values
    static final String NOTE = "The size the game's picture is drawn at. Above 1x is sharper and heavier, below 1x is lighter. Automatic draws a game at 0.75x once an earlier run showed that only the GPU held it back, and goes back to 1x when it has room. From the next start.";

    private static int index(int quarters) {
        for (int i = 0; i < QUARTERS.length; i++) if (QUARTERS[i] == quarters) return i;
        return index(ONE);   // anything else stored
    }

    /** The default for every game, in quarters (1x when nothing is chosen) */
    static int global(Context c) { return QUARTERS[index(Prefs.of(c).getInt(KEY, ONE))]; }

    public static void global(Context c, int quarters) {
        if (quarters == ONE) Prefs.of(c).edit().remove(KEY).commit();
        else Prefs.of(c).edit().putInt(KEY, quarters).commit();
    }

    static boolean own(Context c, String id) { return Prefs.of(c).contains(Prefs.gameKey(KEY, id)); }

    /** The factor a game starts with, in quarters */
    static int quarters(Context c, String id) { return QUARTERS[index(Prefs.of(c).getInt(Prefs.gameKey(KEY, id), global(c)))]; }

    public static void set(Context c, String id, Integer quarters) {
        if (quarters == null) Prefs.of(c).edit().remove(Prefs.gameKey(KEY, id)).commit();
        else Prefs.of(c).edit().putInt(Prefs.gameKey(KEY, id), quarters).commit();
    }

    /** Whether the game is drawn at 0.75x or less by a choice of the player's (Automatic is none: what it picks is the host's) */
    static boolean small(Context c, String id) { int q = quarters(c, id); return q != AUTO && q < ONE; }

    static int parseWindowHeight(String window) {
        if (window == null) return 0;
        int x = window.indexOf('x');
        if (x <= 0 || x == window.length() - 1) return 0;
        try {
            int h = Integer.parseInt(window.substring(x + 1).trim());
            return h > 0 ? h : 0;
        } catch (NumberFormatException e) {
            return 0;
        }
    }

    /**
     * Generic DM_RES_SCALE fallback ("0.5" or "0.75") when the active resolution preset requests a
     * downscaled scene (floor/fixed, or a smaller WxH window without window_fn/graphics_scale) and
     * the pack has no scene_scale RomFS overlay. Returns null when the user chose a custom scale,
     * an overlay is present, or the target is near-native.
     */
    static String fallbackValue(
            ResPresets.Preset preset,
            boolean profileHasResolution,
            File packDir,
            Map<String, String> packScenes,
            boolean userOwnScale,
            int globalQuarters,
            int nativeHeight) {
        if (userOwnScale || globalQuarters != ONE || preset == null) return null;
        int targetH;
        if (preset.overlay()) {
            if (SceneRes.overlay(packScenes, packDir, preset.id) != null) return null;
            targetH = preset.height;
        } else {
            if (profileHasResolution) return null;
            targetH = parseWindowHeight(preset.window);
        }
        if (targetH <= 0) return null;
        int refH = nativeHeight > 0 ? nativeHeight : (preset.outH > 0 ? preset.outH : 1080);
        double ratio = (double) targetH / (double) refH;
        if (ratio <= 0.60) return "0.5";
        if (ratio <= 0.85) return "0.75";
        return null;
    }

    /** The host's line: explicit user/global scale, else generic fallback for an overlay-less performance preset */
    static void env(Context c, String id, List<String> env) {
        boolean userOwn = own(c, id);
        int glob = global(c);
        int q = quarters(c, id);
        if (q != ONE) {
            env.add("DM_RES_SCALE=" + VALUE[index(q)]);
            return;
        }
        if (userOwn || glob != ONE) return;
        Profile p = Profile.of(id);
        if (p == null) return;
        ResPresets.Preset rp = ResPresets.of(ResPresets.presets(p), Prefs.resolutionChoice(c, id));
        if (rp == null) return;
        File packDir = null;
        Map<String, String> packScenes = Collections.emptyMap();
        Game last = null;
        for (Game g : Game.load(c)) {
            if (g.titleId.equalsIgnoreCase(id) && (last == null || g.used > last.used)) last = g;
        }
        if (last != null && last.packDir != null && !last.packDir.isEmpty()) {
            File dir = new File(last.packDir);
            if (dir.isDirectory()) {
                packDir = dir;
                try {
                    packScenes = Pack.read(dir).scenes;
                } catch (IOException | RuntimeException ignored) {
                    return;
                }
            }
        }
        int nativeH = 0;
        if (c.getResources() != null && c.getResources().getDisplayMetrics() != null) {
            DisplayMetrics dm = c.getResources().getDisplayMetrics();
            nativeH = Math.min(dm.widthPixels, dm.heightPixels);
        }
        String fb = fallbackValue(rp, p.hasResolution(), packDir, packScenes, false, glob, nativeH);
        if (fb != null) env.add("DM_RES_SCALE=" + fb);
    }

    /** The game's row in Picture */
    static Ui.Setting row(MainActivity a, Game g, Runnable done) {
        String id = g.titleId;
        Ui.Setting s = new Ui.Setting(a, "🔍", "Resolution scale", v -> {
            String[] labels = new String[NAMES.length + 1];
            labels[0] = "Default (Settings: " + SHORT[index(global(a))] + ")";
            System.arraycopy(NAMES, 0, labels, 1, NAMES.length);
            new dev.peanuts.ui.Sheet(a).setTitle("Resolution scale \u00b7 " + g.name).setSingleChoiceItems(labels, own(a, id) ? index(quarters(a, id)) + 1 : 0, (x, w) -> {
                set(a, id, w == 0 ? null : QUARTERS[w - 1]);
                x.dismiss();
                done.run();
            }).setNegativeButton("Cancel", null).show();
        }).value(SHORT[index(quarters(a, id))] + (own(a, id) ? "" : " (default)")).chevron(a);
        return s.note(NOTE);
    }

    /** Settings › Performance and picture */
    static Ui.Setting defaultRow(MainActivity a) {
        Ui.Setting[] s = new Ui.Setting[1];
        s[0] = new Ui.Setting(a, "🔍", "Resolution scale", v -> new dev.peanuts.ui.Sheet(a).setTitle("Resolution scale")
                .setSingleChoiceItems(NAMES, index(global(a)), (d, w) -> {
                    global(a, QUARTERS[w]);
                    s[0].value(NAMES[index(global(a))]);
                    d.dismiss();
                }).setNegativeButton("Cancel", null).show()).chevron(a);
        return s[0].value(NAMES[index(global(a))]).note(NOTE);
    }
}
