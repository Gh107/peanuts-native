package dev.peanuts.app;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.function.LongFunction;

/**
 * PEANUTS: the run log's version lines (GameActivity notes them at a start), so a shared log says which game versions and DLC a player has and what the pack
 * was made from: the game file's versions and the one the pack runs; the pack's version, main build, the app that made it and its tools; each DLC's title ID,
 * version and name, and whether the game got it. Pure (no Android, no file reads: GameActivity hands it what Nup/DumpLayout read), so RunVersionsJvmTest runs it.
 */
final class RunVersions {
    private RunVersions() {}

    /** One DLC the game's files hold: its title ID, version (-1 unknown), name (null none), where it is (a file name, or a folder row of the pack) and its add-on index */
    static final class Dlc {
        final long titleId, version;
        final String name, from;
        final int index;

        Dlc(long titleId, long version, String name, String from) {
            this.titleId = titleId;
            this.version = version;
            this.name = name;
            this.from = from;
            this.index = (int) (titleId & 0xFFF);
        }
    }

    static String hex(long tid) { return String.format(Locale.ROOT, "%016X", tid); }

    private static String withLabel(String v, LongFunction<String> label) {
        try {
            long n = Long.parseLong(v.trim());
            String l = label == null ? null : label.apply(n);
            return n == 0 ? "0 (base)" : l != null && !l.equals(v.trim()) ? v.trim() + " (" + l + ")" : v.trim();
        } catch (NumberFormatException | NullPointerException e) {
            return v == null || v.isEmpty() ? "?" : v;
        }
    }

    /** "[nxlaunch] game versions: base, update 327680 (1.3.0); runs 327680 (1.3.0)": the versions with code in the game's files, and the one the pack's code is for */
    static String game(List<Long> versions, String runs, LongFunction<String> label) {
        StringBuilder b = new StringBuilder("[nxlaunch] game versions: ");
        if (versions.isEmpty()) b.append("none with game code found");
        for (int i = 0; i < versions.size(); i++) {
            long v = versions.get(i);
            String l = label == null ? null : label.apply(v);
            if (i > 0) b.append(", ");
            b.append(v == 0 ? "base" : "update " + v + (l != null && !l.equals(String.valueOf(v)) ? " (" + l + ")" : ""));
        }
        return b.append("; runs ").append(withLabel(runs, label)).toString();
    }

    /**
     * "[nxlaunch] pack: made for version 327680 (1.3.0), main build ABCD…, made by app 0.1.9 (this app), tools 1a2b3c": a made_by of another app version says so
     * (the pack's code and shaders are of that app's tools until Build again)
     */
    static String pack(String version, LongFunction<String> label, List<String> builds, String madeBy, String packer, String appVersion) {
        StringBuilder b = new StringBuilder("[nxlaunch] pack: made for version ").append(withLabel(version, label));
        List<String> mains = new ArrayList<>();
        for (String r : builds) mains.add(r.startsWith("main=") ? r.substring(5) : r);
        b.append(mains.isEmpty() ? ", no build row" : (mains.size() == 1 ? ", main build " : ", builds ") + String.join(" ", mains));
        if (madeBy == null || madeBy.isEmpty()) b.append(", made by other tools (no made_by row)");
        else {
            b.append(", made by ").append(madeBy);
            if (madeBy.startsWith("app ")) b.append(madeBy.substring(4).equals(appVersion) ? " (this app)" : " (another app version: this one is " + appVersion + ")");
        }
        return b.append(packer == null || packer.isEmpty() ? "" : ", tools " + packer).toString();
    }

    /** A folder game's DLC from its pack.tsv aoc row (dlc/&lt;title ID&gt;/&lt;version&gt;/…, pack_dump.dlc_romfs): null when the row is not of that shape */
    static Dlc fromRow(String rel) {
        String[] p = rel.replace('\\', '/').split("/");
        for (int i = 0; i + 1 < p.length; i++) {
            if (!p[i].equals("dlc") || !p[i + 1].matches("[0-9A-Fa-f]{16}")) continue;
            long v = i + 2 < p.length && p[i + 2].matches("\\d+") ? Long.parseLong(p[i + 2]) : -1;
            return new Dlc(Long.parseUnsignedLong(p[i + 1], 16), v, null, rel);
        }
        return null;
    }

    /** Whether a DLC got a link in DM_AOC_DIR: a link of its index (&lt;index&gt;, &lt;index&gt;.nup, &lt;index&gt;.nsp) to its file, or for a folder row to that folder */
    static boolean linked(Dlc d, Map<String, String> links) {
        for (Map.Entry<String, String> e : links.entrySet()) {
            String k = e.getKey(), idx = k.contains(".") ? k.substring(0, k.indexOf('.')) : k;
            if (!idx.equals(String.valueOf(d.index))) continue;
            String t = e.getValue().replace('\\', '/');
            if (t.equals(d.from) || t.endsWith("/" + d.from)) return true;
        }
        return false;
    }

    /**
     * The DLC lines: a count, then one line each, "[nxlaunch] DLC 0100…1001 v65536 "Name" (add-on 1) in X.nsp: given to the game" or why not (the pack has no
     * aoc row for it; another copy of it was given). rows: the pack's aoc rows' indexes
     */
    static List<String> dlc(List<Dlc> found, Map<String, String> links, java.util.Set<Integer> rows) {
        List<String> out = new ArrayList<>();
        int given = 0;
        for (Dlc d : found) if (linked(d, links)) given++;
        out.add("[nxlaunch] DLC files: " + (found.isEmpty() ? "none" : found.size() + ", " + given + " given to the game") + (rows.isEmpty() ? "; the pack names no DLC" : "; the pack names add-on " + joinInts(rows)));
        for (Dlc d : found) {
            String why = linked(d, links) ? "given to the game"
                    : !rows.contains(d.index) ? "not given: the pack has no aoc row for add-on " + d.index + " (Build again after adding DLC)"
                    : links.keySet().stream().anyMatch(k -> k.equals(String.valueOf(d.index)) || k.startsWith(d.index + ".")) ? "not given: another copy of add-on " + d.index + " was"
                    : "not given";
            out.add("[nxlaunch] DLC " + hex(d.titleId) + (d.version >= 0 ? " v" + d.version : "") + (d.name != null && !d.name.isEmpty() ? " \"" + d.name + "\"" : "")
                    + " (add-on " + d.index + ") in " + d.from + ": " + why);
        }
        return out;
    }

    private static String joinInts(java.util.Set<Integer> s) {
        List<String> l = new ArrayList<>();
        for (int i : new java.util.TreeSet<>(s)) l.add(String.valueOf(i));
        return String.join(", ", l);
    }
}
