package dev.peanuts.build;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Build all's answer for a built game (BuildPipeline.upToDate: whether its pack fits this app as it is) kept across starts of the app. Every cold start read
 * every built game's code and shader library again to tell the same thing (a phone with 68 built games kept one core busy for 20 minutes or more).
 * An answer is kept with the stamp of what it was read from (BuildPipeline.fitsStamp: the APK, the pack folder's files, the game file, the game's build job
 * and build kit, each by path, size and time): another stamp reads it again. The file is the app's own: one line per pack, the SHA-256 of its path, the stamp,
 * 1 or 0. A line that is not of that form, or a file without the header, is ignored. No Android classes: PackFitsJvmTest runs it on a plain JVM.
 */
public final class PackFits {
    static final String HEADER = "# pack fits\tformat 1";
    static final int MAX = 1000;   // packs kept; the oldest go first

    private final File file;
    private final Map<String, String[]> rows = new LinkedHashMap<>();   // SHA-256 of the pack path → {stamp, "1" or "0"}
    private boolean loaded;

    public PackFits(File file) { this.file = file; }

    /** The kept answer for this pack and this stamp, null when none (nothing kept, another stamp, no stamp) */
    public synchronized Boolean get(String pack, String stamp) {
        if (stamp == null) return null;
        load();
        String[] r = rows.get(digest(pack));
        return r == null || !r[0].equals(stamp) ? null : "1".equals(r[1]);
    }

    /** Keeps the answer (written at once, atomically); a stamp of null is not kept */
    public synchronized void put(String pack, String stamp, boolean fits) {
        if (stamp == null) return;
        load();
        String k = digest(pack);
        rows.remove(k);
        rows.put(k, new String[] {stamp, fits ? "1" : "0"});
        for (Iterator<String> it = rows.keySet().iterator(); rows.size() > MAX && it.hasNext(); ) { it.next(); it.remove(); }
        save();
    }

    /** Forgets this pack's answer (its build began or ended); true when one was kept */
    public synchronized boolean forget(String pack) {
        load();
        if (rows.remove(digest(pack)) == null) return false;
        save();
        return true;
    }

    private void load() {
        if (loaded) return;
        loaded = true;
        List<String> lines;
        try { lines = Files.readAllLines(file.toPath(), StandardCharsets.UTF_8); }
        catch (IOException | RuntimeException e) { return; }   // none yet, or unreadable: nothing kept
        if (lines.isEmpty() || !HEADER.equals(lines.get(0))) return;
        for (String l : lines.subList(1, lines.size())) {
            String[] c = l.split("\t", -1);
            if (c.length == 3 && hex64(c[0]) && hex64(c[1]) && (c[2].equals("1") || c[2].equals("0"))) rows.put(c[0], new String[] {c[1], c[2]});
        }
    }

    private void save() {
        StringBuilder s = new StringBuilder(HEADER).append('\n');
        for (Map.Entry<String, String[]> e : rows.entrySet()) s.append(e.getKey()).append('\t').append(e.getValue()[0]).append('\t').append(e.getValue()[1]).append('\n');
        File dir = file.getAbsoluteFile().getParentFile();
        File part = null;
        try {
            if (dir != null && !dir.isDirectory()) dir.mkdirs();
            part = File.createTempFile("part-" + file.getName() + ".", ".part", dir);
            Files.write(part.toPath(), s.toString().getBytes(StandardCharsets.UTF_8));
            Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (IOException | RuntimeException e) {
            // not kept: the next start reads the pack again
        } finally {
            if (part != null) try { Files.deleteIfExists(part.toPath()); } catch (IOException e) { /* gone or not: nothing reads it */ }
        }
    }

    private static boolean hex64(String s) {
        if (s.length() != 64) return false;
        for (int i = 0; i < 64; i++) if (Character.digit(s.charAt(i), 16) < 0) return false;
        return true;
    }

    // ---- Stamps ----

    /** SHA-256 (hex) of the parts, each ended by a zero byte */
    public static String digest(List<String> parts) {
        MessageDigest h;
        try { h = MessageDigest.getInstance("SHA-256"); } catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
        for (String p : parts) { h.update(String.valueOf(p).getBytes(StandardCharsets.UTF_8)); h.update((byte) 0); }
        StringBuilder s = new StringBuilder();
        for (byte b : h.digest()) s.append(String.format(Locale.ROOT, "%02x", b & 0xff));
        return s.toString();
    }

    private static String digest(String one) { return digest(Arrays.asList(one)); }

    /** A file's path, size and time, "none" when it is not a file */
    public static String file(File f) {
        return f == null || !f.isFile() ? "none" : f.getAbsolutePath() + "|" + f.length() + "|" + f.lastModified();
    }

    /**
     * Every file under dir to depth (1: its own files), by relative path, size and time, in name order; the folders named in skip are not entered. null when dir
     * is not a folder or holds more than cap files (then nothing is kept for it)
     */
    public static String tree(File dir, int depth, int cap, Set<String> skip) {
        if (dir == null || !dir.isDirectory()) return null;
        List<String> out = new ArrayList<>();
        return walk(dir, "", depth, cap, skip, out) ? digest(out) : null;
    }

    private static boolean walk(File dir, String rel, int depth, int cap, Set<String> skip, List<String> out) {
        String[] names = dir.list();
        if (names == null) return false;
        Arrays.sort(names);
        for (String n : names) {
            File f = new File(dir, n);
            if (f.isDirectory()) {
                if (depth > 1 && !skip.contains(n) && !walk(f, rel + n + "/", depth - 1, cap, skip, out)) return false;
            } else {
                out.add(rel + n + "\t" + f.length() + "\t" + f.lastModified());
                if (out.size() > cap) return false;
            }
        }
        return true;
    }

    /**
     * What a game is read from: a game file by path, size and time (an .nsp with the other .nsp files beside it, which may hold its update or DLC), a dump
     * folder by its files (its RomFS folders not entered). null when it is neither (a picked document: nothing is kept for it)
     */
    public static String game(File g) {
        if (g == null) return null;
        if (g.isDirectory()) return tree(g, 5, 20000, Set.of("romfs"));
        if (!g.isFile()) return null;
        List<String> parts = new ArrayList<>();
        parts.add(file(g));
        if (g.getName().endsWith(".nsp")) {
            File p = g.getAbsoluteFile().getParentFile();
            String[] l = p == null ? null : p.list();
            if (l == null) return null;
            Arrays.sort(l);
            for (String n : l) if (n.endsWith(".nsp") && !n.startsWith(".")) parts.add(file(new File(p, n)));
        }
        return digest(parts);
    }
}
