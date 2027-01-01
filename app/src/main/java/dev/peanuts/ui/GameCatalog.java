package dev.peanuts.ui;

import android.content.Context;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

import dev.peanuts.build.KitNotes;
import dev.peanuts.build.Kits;
import dev.peanuts.build.PnkFeedClient;

/**
 * The games this app builds: every game with a build kit it can use in the feed, as it was fetched last (KitsUi.feed). The game catalog in the app
 * (release/games.json, written by scripts/games_catalog.py and copied as the raw resource peanuts_games) adds what the feed does not say: update numbers, other
 * names, contributors, companions. It is the whole list only until a feed was read. Settings › About › Games lists and searches it (GameSearch), and each game's page (GameCatalogPage) says what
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
        PnkFeedClient.FeedEntry kit;   // the feed's, null when the list is the app's own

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

        /** The versions only the feed names, oldest first: nothing says whether one is the base game or an update */
        List<String> unnumbered() {
            List<String> out = new ArrayList<>();
            for (int i = numbers.size() - 1; i >= 0; i--) if (numbers.get(i) == KitBuilds.UNKNOWN) out.add(versions.get(i));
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
    private static List<Entry> own, all;
    private static PnkFeedClient.FeedSnapshot from;   // the feed all was made from
    private static boolean diskChecked;

    /** Every game by name: the feed's (memory or verified disk cache), or the app's own list until a feed was read; empty when there is neither */
    static synchronized List<Entry> all(Context c) {
        PnkFeedClient.FeedSnapshot feed = KitsUi.feed();
        if (feed != null) {
            diskChecked = true;
        } else if (c != null) {
            if (from != null && from.signatureVerified && !from.entries.isEmpty()) {
                feed = from;
            } else if (!diskChecked) {
                diskChecked = true;
                PnkFeedClient.FeedSnapshot cached = PnkFeedClient.readCachedSnapshot(c);
                if (cached != null && cached.signatureVerified && !cached.entries.isEmpty()) feed = cached;
            }
        }
        if (all != null && feed == from) return all;
        Map<String, Entry> known = new HashMap<>();
        for (Entry e : own(c)) known.put(e.titleId, e);
        List<Entry> out = new ArrayList<>();
        if (feed != null) for (PnkFeedClient.FeedEntry k : feed.entries)
            if (k.newest() != null && !"fixes".equals(k.titleId)) out.add(merged(known.get(k.titleId), k));
        out.sort((x, y) -> x.search.folded.compareTo(y.search.folded));
        from = feed;
        all = out.isEmpty() ? own(c) : Collections.unmodifiableList(out);
        return all;
    }

    /** Whether the list is the feed's */
    static boolean fromFeed(Context c) { List<Entry> l = all(c); return !l.isEmpty() && l.get(0).kit != null; }

    private static Entry merged(Entry own, PnkFeedClient.FeedEntry k) {
        Entry x = new Entry();
        x.titleId = k.titleId;
        x.name = own == null ? k.name : own.name;   // the app's own: the name players know, its short names come from it
        x.kit = k;
        if (own != null) {
            x.since = own.since;
            x.isNew = own.isNew;
            x.companion = own.companion;
            x.versions.addAll(own.versions);
            x.numbers.addAll(own.numbers);
            x.contributors.addAll(own.contributors);
            x.aka.addAll(own.aka);
        }
        KitBuilds.add(x.versions, x.numbers, k.newest().stages.keySet());
        x.search = search(x);
        return x;
    }

    private static GameSearch.Game search(Entry x) {
        long[] v = new long[x.numbers.size()];
        for (int k = 0; k < v.length; k++) v[k] = x.numbers.get(k);
        return new GameSearch.Game(x.titleId, x.name, x.aka, v);
    }

    /** The game's kit versions with their notes, newest first: the history the app has, else the feed's */
    static List<KitNotes.Version> history(Context c, Entry g) {
        List<KitNotes.Version> h = Kits.history(c, g.titleId);
        return h.isEmpty() && g.kit != null ? g.kit.history() : h;
    }

    private static List<Entry> own(Context c) {
        if (own != null) return own;
        List<Entry> out = new ArrayList<>();
        int id = c.getResources().getIdentifier("peanuts_games", "raw", c.getPackageName());
        if (id != 0) try (InputStream in = c.getResources().openRawResource(id)) {
            JSONObject j = new JSONObject(new String(dev.peanuts.app.Streams.readAll(in), StandardCharsets.UTF_8));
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
                x.search = search(x);
                out.add(x);
            }
        } catch (Exception e) {
            android.util.Log.w("peanuts", "games: the game catalog is not readable: " + e);
        }
        own = Collections.unmodifiableList(out);
        return own;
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
            dev.peanuts.app.Profile p = dev.peanuts.app.Profile.of(titleId);
            if (p == null) return f;
            f.cheats = p.cheats;
            f.linkPlay = p.linkPlay;
            f.fpsMax = p.fpsLimitMax;
            f.options = p.options == null ? 0 : p.options.size();
            f.fill = !p.cameraAspects.isEmpty() || !p.aspectPlan.isEmpty();
            f.fillUntested = p.aspectUntested;
            f.status = p.status == null ? "" : p.status;
            f.reqs = p.reqs == null ? "" : p.reqs;
        } catch (Throwable t) {
            android.util.Log.w("peanuts", "games: the profile of " + titleId + " is not readable: " + t);
        }
        return f;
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
