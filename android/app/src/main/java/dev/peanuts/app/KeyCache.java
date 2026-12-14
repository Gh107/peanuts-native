package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * RewriteKey's answers kept across starts (PackCheck.codeNow, RewriteKey.Accepts): whether a pack's key is one the module's bytes give with the given tools,
 * by the SHA-256 of {@link RewriteKey#stamp} (every tool byte the keys are made of, and the module's source by path, size and time) and that key. Every cold
 * start decompressed each built game's code from its .nup and hashed it again for the same answer (a phone with 68 built games: 53 % of a core in SHA-256
 * for 20 minutes and more). A module whose file changed size or time, another tool or kit file, another key in the pack: another id, and the module is hashed
 * again. The file is the app's own, one line an answer: the id, then 1 or 0; a line not of that form, or a file without the header, is ignored. No Android
 * classes (KeyCacheJvmTest).
 */
final class KeyCache {
    static final String HEADER = "# rewrite key answers\tformat 1";
    static final int MAX = 4096;   // answers kept (a module and a key each); the least recently used go first

    private final File file;
    private final Map<String, Boolean> rows = new LinkedHashMap<>(16, 0.75f, true);
    private boolean loaded;

    KeyCache(File file) { this.file = file; }

    /** The answer kept under id, null when none */
    synchronized Boolean get(String id) {
        if (id == null) return null;
        load();
        return rows.get(id);
    }

    /** Keeps the answer (written at once, atomically) */
    synchronized void put(String id, boolean yes) {
        if (id == null || !hex64(id)) return;
        load();
        if (Boolean.valueOf(yes).equals(rows.get(id))) return;
        rows.put(id, yes);
        for (Iterator<String> it = rows.keySet().iterator(); rows.size() > MAX && it.hasNext(); ) { it.next(); it.remove(); }
        save();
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
            if (c.length == 2 && hex64(c[0]) && (c[1].equals("1") || c[1].equals("0"))) rows.put(c[0], c[1].equals("1"));
        }
    }

    private void save() {
        StringBuilder s = new StringBuilder(HEADER).append('\n');
        for (Map.Entry<String, Boolean> e : rows.entrySet()) s.append(e.getKey()).append('\t').append(e.getValue() ? '1' : '0').append('\n');
        File dir = file.getAbsoluteFile().getParentFile();
        File part = null;
        try {
            if (dir != null && !dir.isDirectory()) dir.mkdirs();
            part = File.createTempFile("part-" + file.getName() + ".", ".part", dir);
            Files.write(part.toPath(), s.toString().getBytes(StandardCharsets.UTF_8));
            Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (IOException | RuntimeException e) {
            // not kept: the next start hashes the module again
        } finally {
            if (part != null) try { Files.deleteIfExists(part.toPath()); } catch (IOException e) { /* nothing reads it */ }
        }
    }

    private static boolean hex64(String s) {
        if (s.length() != 64) return false;
        for (int i = 0; i < 64; i++) if (Character.digit(s.charAt(i), 16) < 0) return false;
        return true;
    }
}
