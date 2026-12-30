package dev.peanuts.local;

import dev.peanuts.mods.ModStore;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;

/**
 * Peanuts Local's mods value, DM_COOP_MODS (CONTRACT C6): one 64-bit number for everything that changes the game's code or what it runs for this start, so
 * two devices whose games differ refuse each other at the join (the module compares the values, host_os/coop.rs mods). Each item by a stable identity of its
 * content, never its display name: the same mod copied to another device, under another folder name, gives the same value. Plain Java: ModsFingerprintJvmTest.
 *
 * <h3>Canonical form, version 1</h3>
 * One line per item, {@code <kind> TAB <key> TAB <value>}; the lines sorted (String.compareTo, UTF-16 code units), each followed by '\n'; FNV-1a 64
 * (offset basis 0xcbf29ce484222325, prime 0x100000001b3) over their UTF-8 bytes, written as 16 lowercase hex digits. No line at all:
 * {@code 0000000000000000} (nothing active).
 * <pre>
 * r     a RomFS file the start reads from a mod: key = its path in the game's RomFS ('/'-separated, the path below the mod's romfs/), value = SHA-256 (64
 *       lowercase hex) of the file that wins it: the first mod in priority order that has the path (DM_ROMFS_OVERLAY's order, ModStore.enabledRomfsDirs)
 * a&lt;i&gt;  the same for add-on content i (DM_AOC_OVERLAY_&lt;i&gt;, ModStore.enabledAddOnRomfsDirs)
 * x&lt;n&gt;  a file of the n-th code mod in the order the build applies them (0 first, ModStore.enabledCodeMods): key = its path below the mod's folder
 *       (exefs/... or exefs_patches/...), value = its SHA-256. Only when the start plays the build made for them (ModStore.contributing): otherwise a code
 *       mod gives the start nothing
 * k     a cheat that runs: a master, or an entry its file's &lt;stem&gt;.enabled names (keys compared without case, as host_os/cheats.rs does), from each
 *       &lt;stem&gt;.txt in the start's DM_CHEATS folder; key = the stem (the build), value = SHA-256 of its code words: every hex token of its code lines,
 *       upper case, cut into words of 8 digits, joined by one space. An entry without code words is a label and runs nothing
 * v     the built-in variant the start runs (DM_PATCH_VARIANT: the frame rate's, e.g. Animal Crossing's 60 fps, or an aspect ratio's native modules,
 *       both change the game's code): key = its name, value = "-"
 * </pre>
 * A file that cannot be read gives the value "unreadable": a value no healthy device has, so such a device is refused rather than let in with a guess.
 * <p>
 * Known limits: a cheat switched in the in-game panel after the start is not seen (the value is fixed when the game starts); the order the cheats run in is
 * not part of the value (it is a set of cheats), so two devices with the same cheats in another order count as the same. Shaders, resolution, upscaling,
 * controls, sound and the like change no gameplay and are not part of it.
 */
public final class ModsFingerprint {
    private ModsFingerprint() {}

    public static final String NONE = "0000000000000000";
    static final String UNREADABLE = "unreadable";

    /** The value of these lines (unsorted is fine): FNV-1a 64 of the sorted lines, each with '\n'; {@link #NONE} for none */
    public static String value(List<String> lines) {
        if (lines.isEmpty()) return NONE;
        List<String> l = new ArrayList<>(lines);
        Collections.sort(l);
        long h = 0xcbf29ce484222325L;
        for (String s : l) {
            for (byte b : (s + "\n").getBytes(StandardCharsets.UTF_8)) { h ^= b & 0xff; h *= 0x100000001b3L; }
        }
        return String.format(Locale.ROOT, "%016x", h);
    }

    /**
     * The canonical lines of a start. mods: the mods this start takes files from, in priority order (ModStore.contributing for its pack); cheats: its DM_CHEATS
     * folder, null for none; variant: its DM_PATCH_VARIANT, null or "" for none
     */
    public static List<String> lines(List<ModStore.Mod> mods, File cheats, String variant, Hashes h) {
        List<String> out = new ArrayList<>();
        overlay("r", ModStore.enabledRomfsDirs(mods), h, out);
        for (Map.Entry<Integer, List<File>> e : ModStore.enabledAddOnRomfsDirs(mods).entrySet()) overlay("a" + e.getKey(), e.getValue(), h, out);
        List<ModStore.Mod> code = ModStore.enabledCodeMods(mods);
        for (int n = 0; n < code.size(); n++) {
            for (File part : new File[] {code.get(n).exefs(), code.get(n).exefsPatches()}) {
                Map<String, File> files = new TreeMap<>();
                walk(part, part.getName(), files);
                for (Map.Entry<String, File> f : files.entrySet()) out.add("x" + n + "\t" + f.getKey() + "\t" + h.sha256(f.getValue()));
            }
        }
        if (cheats != null) cheats(cheats, out);
        if (variant != null && !variant.isEmpty()) out.add("v\t" + variant + "\t-");
        return out;
    }

    /** The files of these overlay roots as the host reads them: each path from the first root that has it */
    private static void overlay(String kind, List<File> roots, Hashes h, List<String> out) {
        Map<String, File> won = new TreeMap<>();
        for (File root : roots) {
            Map<String, File> files = new TreeMap<>();
            walk(root, "", files);
            for (Map.Entry<String, File> f : files.entrySet()) won.putIfAbsent(f.getKey(), f.getValue());
        }
        for (Map.Entry<String, File> f : won.entrySet()) out.add(kind + "\t" + f.getKey() + "\t" + h.sha256(f.getValue()));
    }

    private static void walk(File dir, String prefix, Map<String, File> out) {
        File[] kids = dir.listFiles();
        if (kids == null) return;
        for (File k : kids) {
            String path = prefix.isEmpty() ? k.getName() : prefix + "/" + k.getName();
            if (k.isDirectory()) walk(k, path, out);
            else if (k.isFile()) out.put(path, k);
        }
    }

    // ---- Cheats, read as the host reads them (host_os/cheats.rs parse_file; Cheats.parse in the launcher) ----

    private static void cheats(File folder, List<String> out) {
        File[] txt = folder.listFiles((d, n) -> n.toLowerCase(Locale.ROOT).endsWith(".txt"));
        if (txt == null) return;
        Arrays.sort(txt);
        for (File f : txt) {
            String stem = f.getName().substring(0, f.getName().length() - 4);
            String text;
            Set<String> on = new HashSet<>();
            try {
                text = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8);
                File en = new File(folder, stem + ".enabled");
                if (en.isFile()) for (String k : new String(Files.readAllBytes(en.toPath()), StandardCharsets.UTF_8).split("\n"))
                    if (!k.trim().isEmpty()) on.add(k.replace("\r", "").toLowerCase(Locale.ROOT));
            } catch (IOException e) {
                out.add("k\t" + stem + "\t" + UNREADABLE);
                continue;
            }
            for (String[] c : entries(text)) if ("{".equals(c[0]) || on.contains(c[1].toLowerCase(Locale.ROOT))) out.add("k\t" + stem + "\t" + sha256(c[2]));
        }
    }

    /**
     * How many cheats the player turned on in a start's DM_CHEATS folder (null: none), as the value reads them: an entry with code that its &lt;stem&gt;.enabled
     * names. Masters run without being turned on and are not counted. For "2 on" next to the mods; an unreadable file counts nothing
     */
    public static int cheatsOn(File folder) {
        File[] txt = folder == null ? null : folder.listFiles((d, n) -> n.toLowerCase(Locale.ROOT).endsWith(".txt"));
        if (txt == null) return 0;
        int n = 0;
        for (File f : txt) {
            String stem = f.getName().substring(0, f.getName().length() - 4);
            try {
                File en = new File(folder, stem + ".enabled");
                if (!en.isFile()) continue;
                Set<String> on = new HashSet<>();
                for (String k : new String(Files.readAllBytes(en.toPath()), StandardCharsets.UTF_8).split("\n"))
                    if (!k.trim().isEmpty()) on.add(k.replace("\r", "").toLowerCase(Locale.ROOT));
                for (String[] c : entries(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8)))
                    if (!"{".equals(c[0]) && on.contains(c[1].toLowerCase(Locale.ROOT))) n++;
            } catch (IOException e) { /* not counted; the value marks it unreadable */ }
        }
        return n;
    }

    /** The entries with code of a cheat file: {open char, key, code words} (labels left out) */
    static List<String[]> entries(String text) {
        List<String> opens = new ArrayList<>(), names = new ArrayList<>();
        List<StringBuilder> words = new ArrayList<>();
        for (String line : text.split("\n", -1)) {
            String rest = line;
            String t = line.replaceFirst("^[ \t]+", "");
            if (!t.isEmpty() && (t.charAt(0) == '[' || t.charAt(0) == '{')) {
                int e = t.indexOf(t.charAt(0) == '[' ? ']' : '}');
                if (e > 1) {
                    String name = t.substring(1, e);
                    opens.add(t.substring(0, 1));
                    names.add(name.length() > 127 ? name.substring(0, 127) : name);
                    words.add(new StringBuilder());
                    rest = t.substring(e + 1);
                }
            }
            if (words.isEmpty()) continue;
            String[] tok = rest.trim().split("[ \t\r]+");
            boolean code = tok.length > 0 && !tok[0].isEmpty();
            for (String w : tok) code &= w.length() % 8 == 0 && w.matches("[0-9A-Fa-f]+");
            if (!code) continue;
            StringBuilder b = words.get(words.size() - 1);
            for (String w : tok) for (int i = 0; i < w.length(); i += 8) b.append(b.length() > 0 ? " " : "").append(w.substring(i, i + 8).toUpperCase(Locale.ROOT));
        }
        List<String[]> out = new ArrayList<>();
        Map<String, Integer> seen = new HashMap<>();
        for (int i = 0; i < names.size(); i++) {
            int dup = seen.merge(names.get(i), 1, Integer::sum);
            if (words.get(i).length() > 0) out.add(new String[] {opens.get(i), dup == 1 ? names.get(i) : names.get(i) + " #" + dup, words.get(i).toString()});
        }
        return out;
    }

    static String sha256(String s) {
        return hex(digest().digest(s.getBytes(StandardCharsets.UTF_8)));
    }

    private static MessageDigest digest() {
        try { return MessageDigest.getInstance("SHA-256"); } catch (NoSuchAlgorithmException e) { throw new AssertionError(e); }   // every JVM and Android has it
    }

    private static String hex(byte[] d) {
        StringBuilder s = new StringBuilder();
        for (byte b : d) s.append(String.format(Locale.ROOT, "%02x", b & 0xff));
        return s.toString();
    }

    /**
     * Files' SHA-256, kept in a small file by path, size and time so a large RomFS mod is read once, not at every start: "path TAB size TAB mtime TAB sha256"
     * per line. Both the launcher and the game's process may use it; each writes the whole file anew (a temporary file, then a rename), so a reader sees one
     * complete version, and an entry is only ever right for its size and time. A damaged line is skipped
     */
    public static final class Hashes {
        private final File file;
        private final Map<String, String> known = new HashMap<>(), used = new TreeMap<>();
        private boolean changed;

        public Hashes(File file) {
            this.file = file;
            if (file == null || !file.isFile()) return;
            try {
                for (String l : new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8).split("\n")) {
                    int t = l.lastIndexOf('\t');
                    if (t > 0 && l.length() - t - 1 == 64) known.put(l.substring(0, t), l.substring(t + 1));
                }
            } catch (IOException e) { /* no cache: the files are read again */ }
        }

        /** The file's SHA-256, or "unreadable" */
        public String sha256(File f) {
            String key = f.getAbsolutePath() + "\t" + f.length() + "\t" + f.lastModified();
            String h = known.get(key);
            if (h == null) {
                MessageDigest d = digest();
                byte[] buf = new byte[1 << 16];
                try (InputStream in = new FileInputStream(f)) {
                    for (int n; (n = in.read(buf)) > 0; ) d.update(buf, 0, n);
                } catch (IOException e) { return UNREADABLE; }
                h = hex(d.digest());
                changed = true;
            }
            used.put(key, h);
            return h;
        }

        /** Writes the entries this value used (the others are dropped: a mod removed or changed since); nothing when nothing new was read */
        public void save() {
            if (file == null || !changed && used.size() == known.size()) return;
            StringBuilder b = new StringBuilder();
            for (Map.Entry<String, String> e : used.entrySet()) b.append(e.getKey()).append('\t').append(e.getValue()).append('\n');
            File tmp = new File(file.getPath() + ".tmp");
            try {
                File dir = file.getParentFile();
                if (dir != null && !dir.isDirectory() && !dir.mkdirs()) return;
                Files.write(tmp.toPath(), b.toString().getBytes(StandardCharsets.UTF_8));
                if (!tmp.renameTo(file)) tmp.delete();
            } catch (IOException e) { tmp.delete(); }   // the next value reads the files again
        }
    }
}
