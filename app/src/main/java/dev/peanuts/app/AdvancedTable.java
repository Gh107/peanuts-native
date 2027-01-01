package dev.peanuts.app;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * peanuts-docs/reference/advanced_settings.tsv as the launcher reads it (the APK's assets/advanced/; build.gradle copies it; packer/advanced_switches.py writes and checks it, the columns are
 * described there; pure Java: packer/tests/test_android_advanced.py runs it on the JVM). One row for each switch of peanuts-docs/reference/env_switches.tsv: the tier decides whether and where the
 * Advanced pages show it, the type and choices say what a player may set, and "Auto" (nothing written) is always the first choice.
 */
public final class AdvancedTable {
    private AdvancedTable() {}

    static final String ASSET = "advanced/advanced_settings.tsv", MEANINGS_ASSET = "advanced/env_switches.tsv";
    static final int SEARCH_MAX = 50;
    static final String[] AREAS = {"Graphics", "Performance", "Memory", "Input", "Audio", "Packing", "Game", "Diagnostics"};
    static final String[] CATEGORIES = {"Graphics", "Memory", "Shaders", "Pacing", "Diagnostics"};

    private static final Set<String> DEFAULT_PROTECTED = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "DM_SAVE", "DM_ROMFS", "DM_TEMP", "DM_ROOT", "DM_AOC_DIR", "DM_GUEST_VULKAN", "HOME")));

    private static final Pattern LIVE_PATTERN = Pattern.compile(
            "(?:[\\(\\[,;\\s]|^)live(?:[\\)\\],;:\\s]|$)|applies immediately|every frame|next dispatch|next binding|images made from then on");
    private static final Pattern RESTART_PATTERN = Pattern.compile(
            "(?:[\\(\\[,;\\s]|^)restart(?:[\\)\\],;:\\s]|$)|at start|at launch|at load|read once");

    /** Result of validating an imported env.txt-style KEY=VALUE block. */
    public static final class ParsedEnv {
        public final Map<String, String> valid;
        public final List<String> errors;

        public ParsedEnv(Map<String, String> valid, List<String> errors) {
            this.valid = valid;
            this.errors = errors;
        }
    }

    public static final class Row {
        public String name = "", tier = "", area = "", label = "", tryIf = "", type = "", choices = "", deflt = "", scope = "", warn = "", owner = "", profileKey = "", games = "", fixes = "", reason = "";

        boolean shown() { return !tier.equals("internal"); }
        boolean developer() { return tier.equals("developer"); }
        boolean experimental() { return !warn.isEmpty(); }
        boolean owned() { return !owner.isEmpty(); }
        /** Whether the page lets the player set it: a launcher control owns the others */
        boolean editable() { return shown() && !owned(); }
        public String title() { return label.isEmpty() ? name : label; }

        /** toggle and choice: {label, value} pairs, Auto not included */
        List<String[]> options() {
            List<String[]> out = new ArrayList<>();
            if (!type.equals("toggle") && !type.equals("choice")) return out;
            for (String c : choices.split(";")) {
                int i = c.indexOf('=');
                if (i > 0) out.add(new String[] {c.substring(0, i).trim(), c.substring(i + 1).trim()});
            }
            return out;
        }

        /** number: the range text "min..max [unit]" split; null when the row is not a number */
        double[] range() {
            if (!type.equals("number")) return null;
            String r = choices.split("[ |]")[0];
            int i = r.indexOf("..");
            try { return new double[] {Double.parseDouble(r.substring(0, i)), Double.parseDouble(r.substring(i + 2))}; } catch (RuntimeException e) { return null; }
        }

        String unit() {
            if (!type.equals("number")) return "";
            String c = choices.split("\\|")[0].trim();
            int i = c.indexOf(' ');
            return i > 0 ? c.substring(i + 1).trim() : "";
        }

        /** number: the preset values (chips), empty when the row has none */
        List<String> presets() {
            List<String> out = new ArrayList<>();
            int i = choices.indexOf('|');
            if (type.equals("number") && i >= 0) for (String v : choices.substring(i + 1).split(",")) if (!v.trim().isEmpty()) out.add(v.trim());
            return out;
        }

        /** Whether this value may be written as the switch's value (a choice's own values, a number in range, any single-line text for a developer row) */
        boolean accepts(String v) {
            if (v == null || v.isEmpty() || v.indexOf('\n') >= 0 || v.indexOf('\r') >= 0 || v.indexOf('=') >= 0 && !type.equals("text")) return false;
            switch (type) {
                case "toggle": case "choice":
                    for (String[] o : options()) if (o[1].equals(v)) return true;
                    return false;
                case "number": {
                    double[] r = range();
                    try { double d = Double.parseDouble(v); return r != null && d >= r[0] && d <= r[1]; } catch (NumberFormatException e) { return false; }
                }
                default: return developer();
            }
        }

        /** The title of the option with this value (the value itself when it is none of them) */
        String optionLabel(String v) {
            for (String[] o : options()) if (o[1].equals(v)) return o[0];
            return type.equals("number") && !unit().isEmpty() ? v + " " + unit() : v;
        }

        /** Shown for this game: a row with no games names applies to all, and a game-only row is not in the global list */
        boolean forGame(String titleId) {
            if (titleId == null) return !scope.equals("game") && games.isEmpty();
            if (scope.equals("global")) return false;
            if (games.isEmpty()) return true;
            for (String g : games.split(",")) if (g.trim().equalsIgnoreCase(titleId)) return true;
            return false;
        }
    }

    /** The rows of the table's text ('#' lines and empty lines skipped, the first other line the header: columns are found by name). Throws IllegalArgumentException for a header without name and tier */
    static List<Row> parse(String text) {
        List<Row> rows = new ArrayList<>();
        String[] head = null;
        for (String line : text.split("\n", -1)) {
            if (line.isEmpty() || line.startsWith("#")) continue;
            String[] f = line.split("\t", -1);
            if (head == null) {
                head = f;
                if (indexOf(head, "name") < 0 || indexOf(head, "tier") < 0) throw new IllegalArgumentException("the header has no name and tier columns");
                continue;
            }
            Row r = new Row();
            r.name = col(head, f, "name"); r.tier = col(head, f, "tier"); r.area = col(head, f, "area"); r.label = col(head, f, "label"); r.tryIf = col(head, f, "try_if");
            r.type = col(head, f, "type"); r.choices = col(head, f, "choices"); r.deflt = col(head, f, "default"); r.scope = col(head, f, "scope"); r.warn = col(head, f, "warn");
            r.owner = col(head, f, "owner"); r.profileKey = col(head, f, "profile_key"); r.games = col(head, f, "games"); r.fixes = col(head, f, "fixes"); r.reason = col(head, f, "reason");
            if (r.name.startsWith("DM_") || r.name.startsWith("DMSH_VK_")) rows.add(r);
        }
        return rows;
    }

    private static int indexOf(String[] a, String s) { for (int i = 0; i < a.length; i++) if (a[i].equals(s)) return i; return -1; }
    private static String col(String[] head, String[] f, String name) { int i = indexOf(head, name); return i >= 0 && i < f.length ? f[i] : ""; }

    /** name -> meaning from peanuts-docs/reference/env_switches.tsv's text (the developer rows show it) */
    static java.util.Map<String, String> meanings(String text) {
        java.util.Map<String, String> out = new java.util.HashMap<>();
        for (String line : text.split("\n")) {
            String[] f = line.split("\t", -1);   // a default gate's row has epoch, old_default and retire_by after the meaning
            if (f.length >= 3 && f[0].startsWith("DM")) out.put(f[0], f[2]);
        }
        return out;
    }

    /** The row for a switch, or null */
    static Row find(List<Row> rows, String name) { for (Row r : rows) if (r.name.equals(name)) return r; return null; }

    /**
     * The rows a page shows: for a game (titleId) or the global list (null), the developer rows and the rows a launcher control owns only with dev on (a query that is exactly a DM_ name finds it either way), and with a
     * query only the rows whose name, label, "try this if" line or fix words contain every word of it, at most SEARCH_MAX
     */
    public static List<Row> visible(List<Row> rows, String titleId, boolean dev, String query) {
        String q = query == null ? "" : query.trim().toLowerCase(Locale.ROOT);
        String[] words = q.isEmpty() ? new String[0] : q.split("\\s+");
        List<Row> out = new ArrayList<>();
        for (Row r : rows) {
            if (!r.shown() || !r.forGame(titleId)) continue;
            boolean exact = q.equals(r.name.toLowerCase(Locale.ROOT));
            if (r.developer() && !dev && !exact) continue;
            if (r.owned() && !dev) continue;   // a launcher control already sets it: listed only for developers
            String hay = (r.name + " " + r.label + " " + r.tryIf + " " + r.fixes.replace(';', ' ') + " " + r.area).toLowerCase(Locale.ROOT);
            boolean all = true;
            for (String w : words) if (!hay.contains(w)) { all = false; break; }
            if (!all) continue;
            out.add(r);
            if (words.length > 0 && out.size() >= SEARCH_MAX) break;
        }
        return out;
    }

    /** A value for a log or a report: the folder and file switches (names ending _DIR, _PATH, _FILE, _ROOT) keep their path to themselves */
    /** The [adv] line of a DM line of env.txt or a game's Extra environment (source), null for another line (AdvancedSettings.notes) */
    static String note(String line, String source) {
        int i = line.indexOf('=');
        if (i <= 0 || !line.startsWith("DM")) return null;
        String k = line.substring(0, i).trim();
        return "[adv] " + k + "=" + redact(k, line.substring(i + 1).trim()) + " (" + source + ")";
    }

    static String redact(String name, String value) {
        return name.matches(".*_(DIR|PATH|FILE|ROOT)$") || name.equals("HOME") || value.startsWith("/") ? "<path>" : value;
    }

    /** Maps a row's area and switch prefix to one of the five Advanced UI categories. */
    public static String category(Row r) {
        if (r == null) return "Diagnostics";
        String n = r.name == null ? "" : r.name.toUpperCase(Locale.ROOT);
        String area = r.area == null ? "" : r.area;
        if (n.startsWith("DMSH_") || n.contains("_PSO") || n.contains("_SHADER")
                || n.contains("_SHPOOL") || n.contains("_SPV") || n.contains("_XLATE")) {
            return "Shaders";
        }
        if ("Memory".equals(area) || n.contains("_MEM_") || n.contains("_IMG_LIMIT")
                || n.contains("_IMG_PSI") || n.contains("_TEX_SOFT") || n.contains("_ASTC_KEEP")
                || n.contains("_ALLOC_") || n.contains("_FILEBACK")) {
            return "Memory";
        }
        if ("Performance".equals(area) || "Audio".equals(area) || "Input".equals(area)
                || n.contains("_PRESENT_") || n.contains("_FPS") || n.contains("_PACE")
                || n.contains("_LSFG") || n.contains("_SYNCLOG") || n.contains("_PREWAIT")
                || n.contains("_INPUT_PREDICT") || n.contains("_AUDIO") || n.contains("_CORE_PREEMPT")
                || n.contains("_CORE_LOCK") || n.contains("_CODEC_THREAD")) {
            return "Pacing";
        }
        if ("Graphics".equals(area)) return "Graphics";
        return "Diagnostics";
    }

    /** Returns true when env_switches.tsv describes the switch as taking effect live rather than at restart. */
    public static boolean isLive(String meaning) {
        if (meaning == null || meaning.isEmpty()) return false;
        String s = meaning.toLowerCase(Locale.ROOT);
        Matcher live = LIVE_PATTERN.matcher(s);
        Matcher restart = RESTART_PATTERN.matcher(s);
        boolean hasLive = live.find();
        boolean hasRestart = restart.find();
        if (hasLive && hasRestart) return live.start() < restart.start();
        return hasLive;
    }

    /** Convenience overload reading a row's meaning from the parsed env_switches.tsv map. */
    public static boolean isLive(Row r, Map<String, String> meanings) {
        if (r == null || meanings == null) return false;
        return isLive(meanings.get(r.name));
    }

    /** Formats a map of KEY=VALUE overrides as sorted LF-separated env.txt lines. */
    public static String formatEnvBlock(Map<String, String> values) {
        if (values == null || values.isEmpty()) return "";
        TreeMap<String, String> sorted = new TreeMap<>();
        for (Map.Entry<String, String> e : values.entrySet()) {
            String k = e.getKey();
            String v = e.getValue();
            if (k == null || k.trim().isEmpty() || v == null) continue;
            String cleanK = k.trim();
            String cleanV = v.replace("\r", "").replace("\n", "");
            if (cleanK.indexOf('=') >= 0 || cleanV.isEmpty()) continue;
            sorted.put(cleanK, cleanV);
        }
        StringBuilder sb = new StringBuilder();
        for (Map.Entry<String, String> e : sorted.entrySet()) {
            sb.append(e.getKey()).append('=').append(e.getValue()).append('\n');
        }
        return sb.toString();
    }

    /** True when the key is reserved for the launcher and must never be imported from text. */
    public static boolean isProtected(String key, Set<String> protectedKeys) {
        if (key == null || key.isEmpty()) return true;
        if (DEFAULT_PROTECTED.contains(key)) return true;
        if (protectedKeys != null && protectedKeys.contains(key)) return true;
        return key.startsWith("PN_ONLINE") || key.startsWith("PN_NEXTENDO_");
    }

    /** Parses and validates an env.txt-style KEY=VALUE block against known editable rows. */
    public static ParsedEnv parseEnvBlock(String text, List<Row> rows) {
        return parseEnvBlock(text, rows, DEFAULT_PROTECTED);
    }

    /** Parses and validates an env.txt-style KEY=VALUE block with an explicit protected key set. */
    public static ParsedEnv parseEnvBlock(String text, List<Row> rows, Set<String> protectedKeys) {
        Map<String, String> valid = new LinkedHashMap<>();
        List<String> errors = new ArrayList<>();
        if (text == null || text.isEmpty()) return new ParsedEnv(valid, errors);
        String[] lines = text.split("\n", -1);
        for (int i = 0; i < lines.length; i++) {
            String raw = lines[i].replace("\r", "").trim();
            if (raw.isEmpty() || raw.startsWith("#")) continue;
            int lineNo = i + 1;
            int eq = raw.indexOf('=');
            if (eq <= 0) {
                errors.add("Line " + lineNo + ": expected KEY=VALUE.");
                continue;
            }
            String key = raw.substring(0, eq).trim();
            String value = raw.substring(eq + 1).trim();
            if (isProtected(key, protectedKeys)) {
                errors.add("Line " + lineNo + ": " + key + " is managed by the launcher.");
                continue;
            }
            Row r = find(rows == null ? Collections.emptyList() : rows, key);
            if (r == null) {
                errors.add("Line " + lineNo + ": " + key + " is not a known switch.");
                continue;
            }
            if (!r.editable()) {
                errors.add("Line " + lineNo + ": " + key + (r.owned() ? " is managed in " + r.owner + "." : " is internal."));
                continue;
            }
            if (!r.accepts(value)) {
                errors.add("Line " + lineNo + ": " + key + " does not accept \"" + value + "\".");
                continue;
            }
            valid.put(key, value);
        }
        return new ParsedEnv(valid, errors);
    }
}
