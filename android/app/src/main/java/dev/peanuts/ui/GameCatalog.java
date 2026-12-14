package dev.peanuts.ui;

import android.content.Context;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

/**
 * The games this app version includes: the game catalog (release/games.json, written by scripts/games_catalog.py and copied into the app as the raw
 * resource peanuts_games), read once a process. Settings › About › Games lists and searches it (GameSearch), and each game's page (GameCatalogPage) says what
 * to dump for it from here.
 */
final class GameCatalog {
    private GameCatalog() {}

    /** A game of the catalog */
    static final class Entry {
        String titleId = "", name = "", since = "";
        boolean companion, isNew;
        final List<String> versions = new ArrayList<>();   // the versions this app builds, as players read them, newest first ("" for a base game without one)
        final List<Long> numbers = new ArrayList<>();      // the same builds' version numbers (0: the base game alone)
        final List<String> contributors = new ArrayList<>(), aka = new ArrayList<>();
        GameSearch.Game search;

        /** The title ID of the game's update: the game's with 800 at the end */
        String updateId() { return titleId.length() == 16 ? titleId.substring(0, 13) + "800" : titleId; }

        /** The version this app builds with this number, null when it builds none with it */
        String version(long number) {
            for (int i = 0; i < numbers.size(); i++) if (numbers.get(i) == number) return versions.get(i);
            return null;
        }

        /** The updates this app builds, oldest first (the base game alone left out) */
        List<String> updates() {
            List<String> out = new ArrayList<>();
            for (int i = numbers.size() - 1; i >= 0; i--) if (numbers.get(i) > 0) out.add(versions.get(i));
            return out;
        }

        /** Whether this app builds the base game alone, without an update */
        boolean baseAlone() { return numbers.contains(0L); }

        /** The versions in a line: "4.0.1, 4.0.0" */
        String versionsLine() {
            List<String> out = new ArrayList<>();
            for (String v : versions) if (!v.isEmpty()) out.add(v);
            return String.join(", ", out);
        }
    }

    static String appVersion = "";
    private static List<Entry> all;

    /** Every game, in the catalog's order (by name); empty when the build has no catalog */
    static synchronized List<Entry> all(Context c) {
        if (all != null) return all;
        List<Entry> out = new ArrayList<>();
        int id = c.getResources().getIdentifier("peanuts_games", "raw", c.getPackageName());
        if (id != 0) try (InputStream in = c.getResources().openRawResource(id)) {
            JSONObject j = new JSONObject(new String(dev.nxnative.android.Streams.readAll(in), StandardCharsets.UTF_8));
            appVersion = j.optString("app_version", "");
            JSONArray games = j.getJSONArray("games");
            for (int i = 0; i < games.length(); i++) {
                JSONObject g = games.getJSONObject(i);
                Entry x = new Entry();
                x.titleId = g.optString("title_id", "").toUpperCase(Locale.ROOT);
                x.name = g.optString("name", x.titleId);
                JSONArray b = g.optJSONArray("builds");
                if (b != null) for (int k = 0; k < b.length(); k++) {
                    JSONObject o = b.getJSONObject(k);
                    long n = o.optLong("number", -1);
                    String d = o.isNull("display") ? "" : o.optString("display", "");
                    if (d.equals("base game")) d = "";
                    if (d.isEmpty() && n > 0) d = (n & 0xFFFF) == 0 ? "v" + (n >> 16) : "v" + n;   // a profile without a display version: the number, as Home says it
                    x.versions.add(d);
                    x.numbers.add(n);
                }
                x.since = g.isNull("since") ? "" : g.optString("since", "");
                x.isNew = !appVersion.isEmpty() && appVersion.equals(x.since);
                x.companion = g.optBoolean("companion", false);
                strings(g.optJSONArray("contributors"), x.contributors);
                strings(g.optJSONArray("aka"), x.aka);
                long[] v = new long[x.numbers.size()];
                for (int k = 0; k < v.length; k++) v[k] = x.numbers.get(k);
                x.search = new GameSearch.Game(x.titleId, x.name, x.aka, v);
                out.add(x);
            }
        } catch (Exception e) {
            android.util.Log.w("peanuts", "games: the game catalog is not readable: " + e);
        }
        all = Collections.unmodifiableList(out);
        return all;
    }

    private static void strings(JSONArray a, List<String> into) {
        if (a != null) for (int i = 0; i < a.length(); i++) if (!a.isNull(i)) into.add(a.optString(i));
    }

    /** A game of the catalog by its title ID, null when this app version does not include it */
    static Entry of(Context c, String titleId) {
        for (Entry e : all(c)) if (e.titleId.equalsIgnoreCase(titleId)) return e;
        return null;
    }

    /** The search's view of these games, in the same order */
    static List<GameSearch.Game> searchList(List<Entry> games) {
        List<GameSearch.Game> out = new ArrayList<>(games.size());
        for (Entry e : games) out.add(e.search);
        return out;
    }

    /** The entry a search hit is of */
    static Entry entry(List<Entry> games, GameSearch.Game g) {
        for (Entry e : games) if (e.search == g) return e;
        return null;
    }

    /** "4.0.0 or 4.0.1", "1.2.0, 1.2.1 or 1.3.0" */
    static String or(List<String> versions) {
        if (versions.size() <= 1) return versions.isEmpty() ? "" : versions.get(0);
        return String.join(", ", versions.subList(0, versions.size() - 1)) + " or " + versions.get(versions.size() - 1);
    }

    // ---- The player's own copy (the library's scan) ----

    /** The scan's title of this game (its files), null when the scan has none: not in the library, or only in upstream's list */
    static LibraryScanner.Title owned(String titleId) { return GameSheet.titleOf(titleId); }

    /** The library's state of a game in it, in Home's words (Library.homeState): Ready, Build needed, Wrong version, File gone; null when it is not in the library */
    static String state(String titleId) { return Library.homeState(titleId); }

    /** The cover the library shows for a game, null when it has none (not in the library, or not read yet) */
    static android.graphics.Bitmap cover(String titleId) { return Library.iconNow(titleId); }

    // ---- What the game's profile says (upstream's Profile, package-private: read through reflection as LdnGames does) ----

    /** The profile's facts a player reads before dumping: what comes with it and how it runs on Android */
    static final class Facts {
        boolean cheats, linkPlay, fill, fillUntested;
        int fpsMax = 60, options;
        String status = "", reqs = "";
    }

    static Facts facts(String titleId) {
        Facts f = new Facts();
        try {
            java.lang.reflect.Method m = Class.forName("dev.nxnative.android.Profile").getDeclaredMethod("of", String.class);
            m.setAccessible(true);
            Object p = m.invoke(null, titleId);
            if (p == null) return f;
            f.cheats = Boolean.TRUE.equals(field(p, "cheats"));
            f.linkPlay = Boolean.TRUE.equals(field(p, "linkPlay"));
            Object max = field(p, "fpsLimitMax");
            if (max instanceof Integer) f.fpsMax = (Integer) max;
            Object o = field(p, "options");
            if (o instanceof List) f.options = ((List<?>) o).size();
            f.fill = !String.valueOf(field(p, "cameraAspects")).isEmpty() || !String.valueOf(field(p, "aspectPlan")).isEmpty();
            f.fillUntested = Boolean.TRUE.equals(field(p, "aspectUntested"));
            Object s = field(p, "status"), r = field(p, "reqs");
            f.status = s == null ? "" : s.toString();
            f.reqs = r == null ? "" : r.toString();
        } catch (Throwable t) {
            android.util.Log.w("peanuts", "games: the profile of " + titleId + " is not readable: " + t);
        }
        return f;
    }

    private static Object field(Object p, String name) throws ReflectiveOperationException {
        java.lang.reflect.Field f = p.getClass().getDeclaredField(name);
        f.setAccessible(true);
        return f.get(p);
    }

    /** The memory a game asks for (its readiness row of fact ram_gib: "level|ram_gib|min|what"), in words; null without one */
    static String memory(String reqs) {
        for (String row : reqs.split(";")) {
            String[] c = row.split("\\|");
            if (c.length < 3 || !c[1].trim().equals("ram_gib")) continue;
            String gb = c[2].trim();
            return c[0].trim().equals("required") ? "Needs " + gb + " GB of memory" : "Runs best with " + gb + " GB of memory or more";
        }
        return null;
    }
}
