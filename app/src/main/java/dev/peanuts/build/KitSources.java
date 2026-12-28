// SPDX-License-Identifier: GPL-3.0-only

package dev.peanuts.build;

import android.content.Context;

import dev.peanuts.app.Prefs;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * GitHub repositories of `.pnk` kits the player added, beside the project's signed feed ({@link PnkFeedClient}). A source has a SHA256SUMS file at its root that
 * names its kits as `<title ID>-<version>.pnk`, in any folder. The file is read when the source is added and by Check now, and kept, so what a source has is
 * known without the network. A source vouches for nothing: its kits are not signed, and each one goes in as a picked file does, after the player's word (KitFile).
 */
public final class KitSources {
    public static final String INDEX = "SHA256SUMS";
    private static final String PREFS = "kit_sources", LIST = "list";
    private static final long MAX_INDEX = 1L << 20;
    private static final Pattern NAME = Pattern.compile("[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})/[A-Za-z0-9._-]{1,100}");
    private static final Pattern LINE = Pattern.compile("([0-9a-fA-F]{64}) [ *](?:\\./)?((?:[A-Za-z0-9._-]+/)*+([0-9a-fA-F]{16})-([0-9]{1,9}(?:\\.[0-9]{1,9}){1,3})\\.pnk)");

    private static volatile Map<String, Kit> kits;   // by title ID, the newest of every source; null before the first load

    private KitSources() {}

    /** One kit a source has */
    public static final class Kit {
        public final String source, path, titleId, version, sha256;
        Kit(String source, String path, String titleId, String version, String sha256) {
            this.source = source; this.path = path; this.titleId = titleId; this.version = version; this.sha256 = sha256;
        }
        public String fileName() { return path.substring(path.lastIndexOf('/') + 1); }
    }

    /** "owner/repository" of what the player typed: that itself, or the repository's address on GitHub; null when it is neither */
    public static String parse(String typed) {
        String s = typed == null ? "" : typed.trim();
        String path = s.replaceFirst("(?i)^(?:https://)?(?:www\\.)?github\\.com/", "");
        String[] p = path.split("[/?#]", 3);
        if (p.length < 2 || (path.equals(s) && p.length > 2 && !p[2].isEmpty())) return null;
        String repo = p[1].replaceFirst("\\.git$", ""), name = p[0] + "/" + repo;
        return repo.equals(".") || repo.equals("..") || !NAME.matcher(name).matches() ? null : name;
    }

    /** The kits an index names, the newest of each game. Lines that name anything else are passed over */
    static Map<String, Kit> read(String source, String sums) {
        Map<String, Kit> out = new HashMap<>();
        for (String l : sums.split("\n")) {
            if (l.length() > 4096) continue;
            Matcher m = LINE.matcher(l.trim());
            if (!m.matches() || ("/" + m.group(2)).contains("/../") || ("/" + m.group(2)).contains("/./")) continue;
            newest(out, new Kit(source, m.group(2), m.group(3).toUpperCase(Locale.ROOT), m.group(4), m.group(1).toLowerCase(Locale.ROOT)));
        }
        return out;
    }

    /** Keeps the newer of two kits of a game; the source added first when they are equal */
    private static void newest(Map<String, Kit> all, Kit k) {
        Kit had = all.get(k.titleId);
        if (had == null || PnkStore.compareVersions(k.version, had.version) > 0) all.put(k.titleId, k);
    }

    /** The sources, in the order they were added */
    public static List<String> list(Context c) {
        List<String> out = new ArrayList<>();
        for (String s : Prefs.open(c, PREFS).getString(LIST, "").split("\n")) if (!s.isEmpty()) out.add(s);
        return out;
    }

    /** How many games a source has a kit for, as it was read last. Reads a file */
    public static int count(Context c, String source) { return read(source, text(c, source)).size(); }

    /** Reads a repository's index and adds it to the sources; how many games it has kits for. Off the main thread */
    public static synchronized int add(Context c, String source) throws IOException {
        if (source == null || !source.equals(parse(source))) throw new IOException("Expected owner/repository.");
        int n = fetch(c, source);
        List<String> l = list(c);
        boolean here = false;
        for (String s : l) if (s.equalsIgnoreCase(source)) here = true;
        if (!here) { l.add(source); save(c, l); }
        load(c);
        return n;
    }

    /** Takes a source away. Kits taken from it stay in use */
    public static synchronized void remove(Context c, String source) {
        List<String> l = list(c);
        l.removeIf(s -> s.equalsIgnoreCase(source));
        save(c, l);
        PnkStore.deleteQuietly(file(c, source));
        load(c);
    }

    /** Reads every source again; why one could not be read, null when all were. What was read of it before stays. Off the main thread */
    public static synchronized String refresh(Context c) {
        List<String> why = new ArrayList<>();
        for (String s : list(c)) {
            try { fetch(c, s); }
            catch (IOException | RuntimeException e) { why.add(s + " was not read: " + e.getMessage()); }
        }
        load(c);
        return why.isEmpty() ? null : String.join(" ", why);
    }

    /** The newest kit the sources have of a game, null for none. Reads files the first time: off the main thread */
    public static Kit find(Context c, String titleId) {
        if (kits == null) load(c);
        return now(titleId);
    }

    /** The same from what was read already, for the main thread */
    public static Kit now(String titleId) {
        Map<String, Kit> m = kits;
        return m == null || titleId == null ? null : m.get(titleId.toUpperCase(Locale.ROOT));
    }

    /** Reads what is kept of the sources */
    public static synchronized void load(Context c) {
        Map<String, Kit> all = new HashMap<>();
        for (String s : list(c)) for (Kit k : read(s, text(c, s)).values()) newest(all, k);
        kits = Collections.unmodifiableMap(all);
    }

    /** Downloads a kit to the staging folder; its SHA-256 is the index's, or it is refused */
    public static File download(Context c, Kit k, PnkFeedClient.Progress p) throws IOException {
        return PnkFeedClient.fetchListed(c, k.titleId, url(k.source, k.path), k.sha256, p);
    }

    static String url(String source, String path) { return "https://raw.githubusercontent.com/" + source + "/HEAD/" + path; }

    private static int fetch(Context c, String source) throws IOException {
        byte[] b = PnkFeedClient.fetchFile(url(source, INDEX), MAX_INDEX);
        if (b == null) throw new FileNotFoundException("There is no public repository of that name with a " + INDEX + " file.");
        int n = read(source, new String(b, StandardCharsets.UTF_8)).size();
        if (n == 0) throw new IOException("Its " + INDEX + " names no .pnk kits.");
        File f = file(c, source), part = new File(f.getPath() + ".part");
        Files.createDirectories(f.getParentFile().toPath());
        Files.write(part.toPath(), b);
        Files.move(part.toPath(), f.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
        return n;
    }

    private static void save(Context c, List<String> l) { Prefs.open(c, PREFS).edit().putString(LIST, String.join("\n", l)).commit(); }

    private static File file(Context c, String source) { return new File(c.getFilesDir(), "peanuts/kit-sources/" + source.toLowerCase(Locale.ROOT).replace('/', '~') + ".sums"); }

    private static String text(Context c, String source) {
        try { return new String(Files.readAllBytes(file(c, source).toPath()), StandardCharsets.UTF_8); }
        catch (IOException e) { return ""; }
    }
}
