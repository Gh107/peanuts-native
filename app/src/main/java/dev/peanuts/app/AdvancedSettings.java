package dev.peanuts.app;

import android.content.Context;
import android.content.SharedPreferences;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * What the player set on the Advanced pages (AdvancedTable's rows), kept as their own preferences, "adv:<NAME>" for every game and "adv:<NAME>@<title ID>" for one (Prefs.gameKey);
 * no entry is Auto: nothing is written and the app, the game's profile or the host decides. They reach the host as KEY=value lines before env.txt's, so a line of env.txt and the
 * game's Extra environment win (GameActivity); each one in effect is a [adv] line of the run's log.
 */
public final class AdvancedSettings {
    private AdvancedSettings() {}

    private static final String PREFIX = "adv:";
    private static List<AdvancedTable.Row> cache;

    /** The table from the APK's assets (empty when the asset is missing: an APK built without it shows an empty page) */
    public static synchronized List<AdvancedTable.Row> table(Context c) {
        if (cache == null) {
            try (InputStream in = c.getAssets().open(AdvancedTable.ASSET)) {
                cache = AdvancedTable.parse(new String(Streams.readAll(in), StandardCharsets.UTF_8));   // Android 12 (Streams: the same call from API 33)
            } catch (IOException | IllegalArgumentException e) { cache = new ArrayList<>(); }
        }
        return cache;
    }

    private static Map<String, String> meanings;

    /** Cached map of switch name to meaning from assets/advanced/env_switches.tsv (never null). */
    static synchronized Map<String, String> meanings(Context c) {
        if (meanings == null) {
            try (InputStream in = c.getAssets().open(AdvancedTable.MEANINGS_ASSET)) { meanings = AdvancedTable.meanings(new String(Streams.readAll(in), StandardCharsets.UTF_8)); }   // Android 12 (Streams: the same call from API 33)
            catch (IOException e) { meanings = new java.util.HashMap<>(); }
        }
        return meanings;
    }

    /** What a switch does, from peanuts-docs/reference/env_switches.tsv (assets/advanced/), for the developer rows; null when unknown */
    static String meaning(Context c, String name) {
        return meanings(c).get(name);
    }

    private static String key(String name, String titleId) { return titleId == null ? PREFIX + name : Prefs.gameKey(PREFIX + name, titleId); }

    /** The value set for this game (titleId) or for every game (null); null: Auto */
    static String own(Context c, String name, String titleId) { return Prefs.of(c).getString(key(name, titleId), null); }

    /** The value in effect for a game: its own, else the global one; null: Auto */
    static String effective(Context c, String name, String titleId) {
        String v = titleId == null ? null : own(c, name, titleId);
        return v != null ? v : own(c, name, null);
    }

    static void set(Context c, String name, String titleId, String value) {
        SharedPreferences.Editor e = Prefs.of(c).edit();
        if (value == null) e.remove(key(name, titleId)); else e.putString(key(name, titleId), value);
        e.commit();
    }

    /** Removes a single override at this scope (back to Auto). */
    static void resetOne(Context c, String name, String titleId) {
        set(c, name, titleId, null);
    }

    /** Auto again for this scope only: global keys (no "@titleId") when titleId is null, or that game's keys otherwise. */
    static void resetScope(Context c, String titleId) {
        SharedPreferences p = Prefs.of(c);
        SharedPreferences.Editor e = p.edit();
        for (String k : new ArrayList<>(p.getAll().keySet())) {
            if (!k.startsWith(PREFIX)) continue;
            if (titleId == null ? !k.contains("@") : k.endsWith("@" + titleId)) e.remove(k);
        }
        e.commit();
    }

    /** Auto again for every row: one game's (titleId) or all of them, the global ones and every game's (null) */
    static void resetAll(Context c, String titleId) {
        SharedPreferences p = Prefs.of(c);
        SharedPreferences.Editor e = p.edit();
        for (String k : new ArrayList<>(p.getAll().keySet())) {
            if (!k.startsWith(PREFIX)) continue;
            if (titleId == null || k.endsWith("@" + titleId)) e.remove(k);
        }
        e.commit();
    }

    /** Overrides stored explicitly at this scope (global when titleId is null, else that game only). */
    static Map<String, String> ownMap(Context c, String titleId) {
        Map<String, String> out = new LinkedHashMap<>();
        for (AdvancedTable.Row r : table(c)) {
            if (!r.editable() || !r.forGame(titleId)) continue;
            String v = own(c, r.name, titleId);
            if (v != null && r.accepts(v)) out.put(r.name, v);
        }
        return out;
    }

    /** How many rows are set: for a game its own and the global ones, or for the global page the global ones */
    static int count(Context c, String titleId) { return active(c, titleId, null).size(); }

    /** name -> {value, "game" | "global"} for every row set that the table still lists, can set and accepts; the others are ignored (a row an update removed, a value it no longer takes) */
    static Map<String, String[]> active(Context c, String titleId, Set<String> protectedKeys) {
        Map<String, String[]> out = new LinkedHashMap<>();
        for (AdvancedTable.Row r : table(c)) {
            if (!r.editable() || !r.forGame(titleId) || protectedKeys != null && protectedKeys.contains(r.name)) continue;
            String g = titleId == null ? null : own(c, r.name, titleId), v = g != null ? g : own(c, r.name, null);
            if (v != null && r.accepts(v)) out.put(r.name, new String[] {v, g != null ? "game" : "global"});
        }
        return out;
    }

    /** Exports the active effective overrides for this scope as sorted KEY=VALUE lines (LF). */
    static String exportEnvText(Context c, String titleId) {
        Map<String, String> values = new LinkedHashMap<>();
        for (Map.Entry<String, String[]> e : active(c, titleId, GameActivity.PROTECTED).entrySet()) {
            values.put(e.getKey(), e.getValue()[0]);
        }
        return AdvancedTable.formatEnvBlock(values);
    }

    /** Writes validated KEY=VALUE overrides into this scope, skipping protected or invalid entries. */
    static int importEnvLines(Context c, String titleId, Map<String, String> parsed) {
        if (parsed == null || parsed.isEmpty()) return 0;
        List<AdvancedTable.Row> rows = table(c);
        SharedPreferences.Editor e = Prefs.of(c).edit();
        int written = 0;
        for (Map.Entry<String, String> entry : parsed.entrySet()) {
            String name = entry.getKey();
            String value = entry.getValue();
            if (GameActivity.PROTECTED.contains(name) || dev.peanuts.online.OnlineEnv.launcherOnly(name)) continue;
            AdvancedTable.Row r = AdvancedTable.find(rows, name);
            if (r == null || !r.editable() || !r.forGame(titleId) || !r.accepts(value)) continue;
            e.putString(key(name, titleId), value);
            written++;
        }
        if (written > 0) e.commit();
        return written;
    }

    /** Applies a preset in this scope (clears this scope's overrides when preset.clearsAll is true). */
    static int applyPreset(Context c, String titleId, AdvancedPresets.Preset preset) {
        if (preset == null) return 0;
        if (preset.clearsAll) {
            resetScope(c, titleId);
            return 0;
        }
        return importEnvLines(c, titleId, AdvancedPresets.resolve(preset, table(c), titleId));
    }

    /** Keys set in env.txt or the game's Extra environment mapped to their display source label. */
    static Map<String, String> envSourceMap(Context c, String titleId) {
        Map<String, String> out = new LinkedHashMap<>();
        try {
            File files = c.getExternalFilesDir(null);
            if (files != null) {
                String[] problem = new String[1];
                List<String> envTxt = GameLaunchPolicy.readUserEnvFile(new File(files, "env.txt"), problem);
                for (String kv : envTxt) {
                    int eq = kv.indexOf('=');
                    if (eq > 0) out.put(kv.substring(0, eq).trim(), "env.txt");
                }
            }
            if (titleId != null) {
                List<String> extra = GameLaunchPolicy.envLines(Prefs.gameEnv(c, titleId));
                for (String kv : extra) {
                    int eq = kv.indexOf('=');
                    if (eq > 0) out.put(kv.substring(0, eq).trim(), "Extra environment");
                }
            }
        } catch (RuntimeException ignored) {
            // Best-effort badge display only.
        }
        return out;
    }

    /** The KEY=value lines for the host's environment (they come before env.txt's lines) */
    static List<String> lines(Context c, String titleId, Set<String> protectedKeys) {
        List<String> out = new ArrayList<>();
        for (Map.Entry<String, String[]> e : active(c, titleId, protectedKeys).entrySet()) out.add(e.getKey() + "=" + e.getValue()[0]);
        return out;
    }

    /** The log lines: each override in effect with where it came from; fromFiles are the player's own lines of env.txt / the game's Extra environment, in the order GameActivity applies them */
    static List<String> notes(Context c, String titleId, Set<String> protectedKeys, List<String[]> fromFiles) {
        List<String> out = new ArrayList<>();
        for (Map.Entry<String, String[]> e : active(c, titleId, protectedKeys).entrySet())
            out.add("[adv] " + e.getKey() + "=" + AdvancedTable.redact(e.getKey(), e.getValue()[0]) + " (Advanced, " + e.getValue()[1] + ")");
        for (String[] f : fromFiles) {   // {line, source}
            String n = AdvancedTable.note(f[0], f[1]);
            if (n != null) out.add(n);
        }
        if (out.isEmpty()) out.add("[adv] none: no Advanced row is set and no DM_ line of env.txt or Extra environment");
        return out;
    }
}
