package dev.peanuts.ui;

import android.content.Context;
import android.util.Log;

import dev.peanuts.companion.Catalog;
import dev.peanuts.companion.Installer;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * The companion catalog and installer (dev.peanuts.companion.Catalog, dev.peanuts.companion.Installer) and the catalog's names (catalog.json) kept in
 * files/catalog-names.json for a day, so the library can name a title the probe gave no name for without the network.
 */
final class CompanionPort {
    private static final long NAMES_TTL = 24L * 3600 * 1000;
    private CompanionPort() {}

    /** One catalog entry (Catalog.Item's fields; raw is the Item itself, handed back to Installer.install). */
    static final class Item {
        final String titleId, packageName, version, gameName, date, notes, sha256, sha256Url; final long size; final Catalog.Item raw;
        Item(String titleId, String packageName, String version, String gameName, long size, String date, String notes, String sha256, String sha256Url, Catalog.Item raw) {
            this.titleId = titleId; this.packageName = packageName; this.version = version; this.gameName = gameName; this.size = size;
            this.date = date; this.notes = notes; this.sha256 = sha256; this.sha256Url = sha256Url; this.raw = raw;
        }
    }

    /** Catalog.fetch(): every title with a companion, newest first per title (network: off the main thread); empty with an error logged */
    static List<Item> fetch() {
        List<Item> out = new ArrayList<>();
        try {
            for (Catalog.Item it : Catalog.fetch()) out.add(item(it));
        } catch (Throwable t) { Log.w("peanuts", "catalog: " + cause(t)); }
        return out;
    }

    /** Catalog.fetchVersions(): every release of every title with a companion, newest first per title (network: off the main thread); empty with an error
     * logged. errorOut[0] gets the failure's message. errorOut[0] stays null on success. */
    static Map<String, List<Item>> fetchVersions(String[] errorOut) {
        Map<String, List<Item>> out = new HashMap<>();
        try {
            Map<String, List<Catalog.Item>> raw = Catalog.fetchVersions();
            for (Map.Entry<String, List<Catalog.Item>> e : raw.entrySet()) {
                List<Item> versions = new ArrayList<>();
                for (Catalog.Item it : e.getValue()) versions.add(item(it));
                out.put(e.getKey().toUpperCase(Locale.ROOT), versions);
            }
        } catch (Throwable t) {
            Throwable c = cause(t);
            Log.w("peanuts", "catalog versions: " + c);
            if (errorOut != null && errorOut.length > 0) errorOut[0] = c.getMessage() == null ? c.toString() : c.getMessage();
        }
        return out;
    }

    private static Item item(Catalog.Item it) {
        return new Item(str(it.titleId).toUpperCase(Locale.ROOT), str(it.packageName), str(it.version), str(it.gameName), it.size,
                str(it.date), str(it.notes), it.sha256, it.sha256Url, it);
    }

    /** The catalog's entry for a title, or null */
    static Item forTitle(List<Item> items, String titleId) {
        for (Item i : items) if (i.titleId.equalsIgnoreCase(titleId)) return i;
        return null;
    }

    /** Every release of one title, newest first, else empty (network error, or no companion for this title) */
    static List<Item> forTitle(Map<String, List<Item>> versions, String titleId) {
        List<Item> l = versions.get(titleId.toUpperCase(Locale.ROOT));
        return l == null ? new ArrayList<>() : l;
    }

    /** Installer.installedVersion(root, package): the installed version, "?" for a package without installed.json, null when not installed */
    static String installedVersion(File root, String packageName) {
        if (root == null) return null;
        try {
            return Installer.installedVersion(root, packageName);
        } catch (Throwable t) { Log.w("peanuts", "installedVersion: " + cause(t)); return null; }
    }

    interface Progress { void on(String what, long done, long total); }

    /** Installer.install(item, root, cacheDir, progress, knownBuildId, ctx). */
    static String install(Item item, File root, File cacheDir, Progress progress, String knownBuildId, Context ctx) throws IOException {
        if (!root.isDirectory() && !root.mkdirs()) throw new IOException("cannot create " + root);
        Installer.Progress p = progress == null ? null : progress::on;
        return Installer.install(item.raw, root, cacheDir, p, knownBuildId, ctx);
    }

    /** The game's PN_BUILD_ID (dev.peanuts.build.GameEnv.ensureBuildId writes it into the game's env), which a companion's module is checked against; null when it has none yet */
    static String buildId(Context c, String titleId) {
        for (String line : dev.peanuts.app.Prefs.gameEnv(c, titleId).split("\n")) {
            String l = line.trim();
            if (l.startsWith("PN_BUILD_ID=") && l.length() > 12) return l.substring(12).trim();
        }
        return null;
    }

    /** What install or activateLocalVersion found wrong with a version that is in place now (its module is not for this build of the game); null says nothing */
    static void warned(android.app.Activity a, String version, String warning) {
        if (warning != null) a.runOnUiThread(() -> {
            if (!a.isFinishing() && !a.isDestroyed()) new Sheet(a).setTitle(version + " is active").setMessage(warning).setPositiveButton("OK", null).show();
        });
    }

    /** Installer.remove(root, package, ctx) */
    static void remove(File root, String packageName, Context ctx) throws IOException {
        Installer.remove(root, packageName, ctx);
    }

    /** Installer.installedVerified(root, package) */
    static boolean installedVerified(File root, String packageName) {
        if (root == null) return false;
        try {
            return Installer.installedVerified(root, packageName);
        } catch (Throwable t) { return false; }
    }

    /** Installer.localVersions(root, package) */
    static List<String> localVersions(File root, String packageName) {
        List<String> out = new ArrayList<>();
        if (root == null) return out;
        try {
            out.addAll(Installer.localVersions(root, packageName));
        } catch (Throwable t) { Log.w("peanuts", "localVersions: " + cause(t)); }
        return out;
    }

    /** Installer.activateLocalVersion(root, package, version, knownBuildId, ctx) */
    static String activateLocalVersion(File root, String packageName, String version, String knownBuildId, Context ctx) throws IOException {
        return Installer.activateLocalVersion(root, packageName, version, knownBuildId, ctx);
    }

    /** Installer.repair(root, package, ctx) */
    static void repair(File root, String packageName, Context ctx) {
        if (root == null) return;
        try {
            Installer.repair(root, packageName, ctx);
        } catch (Throwable t) { Log.w("peanuts", "repair: " + cause(t)); }
    }

    /** Installer.forgetLocalVersion(root, package, version) */
    static void forgetLocalVersion(File root, String packageName, String version) throws IOException {
        Installer.forgetLocalVersion(root, packageName, version);
    }

    /** Catalog.compareVersions: &gt;0 when a is newer */
    static int compareVersions(String a, String b) {
        try {
            return Catalog.compareVersions(a, b);
        } catch (Throwable t) { return a.compareTo(b); }
    }

    // ---- The catalog's names (catalog.json), cached ----

    private static Map<String, String> names;

    /** Title ID → game name from the catalog's catalog.json: the cache file when fresh, else fetched (network: off the main thread); empty when neither is at hand */
    static synchronized Map<String, String> names(Context c) {
        if (names != null) return names;
        File f = new File(c.getFilesDir(), "catalog-names.json");
        Map<String, String> out = new HashMap<>();
        boolean fresh = f.isFile() && System.currentTimeMillis() - f.lastModified() < NAMES_TTL;
        String text = null;
        if (fresh) text = read(f);
        if (text == null) {
            try {
                text = Catalog.get(Catalog.NAMES);
                new JSONArray(text);   // well-formed before it is kept
                f.getParentFile().mkdirs();
                Files.write(f.toPath(), text.getBytes(StandardCharsets.UTF_8));
            } catch (Throwable t) { Log.w("peanuts", "catalog names: " + cause(t)); text = f.isFile() ? read(f) : null; }   // stale beats nothing
        }
        if (text != null) {
            try {
                JSONArray a = new JSONArray(text);
                for (int i = 0; i < a.length(); i++) { JSONObject o = a.getJSONObject(i); out.put(o.optString("titleId").toUpperCase(Locale.ROOT), o.optString("name")); }
            } catch (org.json.JSONException e) { Log.w("peanuts", "catalog names: " + e); }
        }
        names = out;
        return out;
    }

    /** Forgets the in-memory names (Refresh): the file is re-read, or re-fetched when a day old */
    static synchronized void resetNames() { names = null; }

    private static String read(File f) { try { return new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8); } catch (IOException e) { return null; } }
    private static String str(String v) { return v == null ? "" : v; }
    private static Throwable cause(Throwable t) { return t.getCause() != null ? t.getCause() : t; }
}
