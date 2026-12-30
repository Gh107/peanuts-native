package dev.peanuts.app;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.RandomAccessFile;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The part of packer/log_digest.py the "The game stopped unexpectedly" notice needs (pure Java: packer/tests/test_android_logdigest.py runs it on the JVM and checks
 * its text against the Python tool's on the same logs). It reads the end of the run's log (the last TAIL_BYTES, line numbers counted from the start of the file) with the
 * tool's own tables, packer/log_rules.tsv and packer/log_noise.tsv, which build.gradle copies into the APK's assets (digest/), and gives the tool's verdict (its kind,
 * label, sentence and likely cause: the first rule of the verdict's kind that a line matched, with its doc link), the crash block and the [RED] / error line groups, as
 * the tool prints them. The rest of the tool's digest (header, stage, symptom index, performance, tail) stays with the tool: the notice's digest says so in its last line.
 * \w, \d, \b and (?i) mean what they mean in Python's re: on the JVM the regexes are compiled with UNICODE_CHARACTER_CLASS; Android's java.util.regex (ICU) refuses
 * that flag and is Unicode-aware without it.
 */
final class LogDigest {
    static final long TAIL_BYTES = 2L << 20;
    static final String RULES_ASSET = "digest/log_rules.tsv", NOISE_ASSET = "digest/log_noise.tsv";
    /** A rule's doc (a repository path with its anchor) is read on the public repository's android branch */
    static final String DOCS_BASE = "https://github.com/igawa6/peanuts-native/blob/main/";
    static final int CUT = 200, MAX_GROUPS = 15, TRACK_GROUPS = 4000;
    private static final int FLAGS = "The Android Project".equals(System.getProperty("java.vendor")) ? 0 : Pattern.UNICODE_CHARACTER_CLASS;

    // ApplicationExitInfo.REASON_* (as ExitNotice; the tool's R_*)
    private static final int R_EXIT_SELF = 1, R_SIGNALED = 2, R_LOW_MEMORY = 3, R_CRASH = 4, R_CRASH_NATIVE = 5, R_ANR = 6, R_RESOURCES = 9;

    // ---------------------------------------------------------------- tables

    static final class Row {
        final String id, kind, regex, cause, meaning, doc;
        final Pattern rx;
        Row(String id, String kind, String regex, String cause, String meaning, String doc) {
            this.id = id; this.kind = kind; this.regex = regex; this.cause = cause; this.meaning = meaning; this.doc = doc; this.rx = Pattern.compile(regex, FLAGS);
        }
    }

    /** The rows of a rule table (the tool's read_tsv): '#' lines and empty lines skipped, the first other line the header, which must start with cols. Throws
     *  IllegalArgumentException for a wrong header, PatternSyntaxException for a regex Java does not take */
    static List<Row> table(String text, String... cols) {
        List<Row> rows = new ArrayList<>();
        boolean header = false;
        int n = 0;
        for (String line : text.split("\n", -1)) {
            n++;
            if (line.isEmpty() || line.startsWith("#")) continue;
            String[] f = line.split("\t", -1);
            if (!header) {
                for (int i = 0; i < cols.length; i++)
                    if (i >= f.length || !f[i].equals(cols[i])) throw new IllegalArgumentException("line " + n + ": header is not " + String.join(" ", cols));
                header = true;
                continue;
            }
            String[] v = new String[cols.length];
            for (int i = 0; i < v.length; i++) v[i] = i < f.length ? f[i] : "";
            // rules: id kind regex cause meaning doc; noise: id regex note
            rows.add(cols.length == 6 ? new Row(v[0], v[1], v[2], v[3], v[4], v[5]) : new Row(v[0], "", v[1], v[2], "", ""));
        }
        return rows;
    }

    static List<Row> rules(String text) { return table(text, "id", "kind", "regex", "cause", "meaning", "doc"); }
    static List<Row> noise(String text) { return table(text, "id", "regex", "note"); }

    /** The index of the first row whose regex is found in the line, or -1 */
    static int search(List<Row> rows, String line) {
        for (int i = 0; i < rows.size(); i++) if (rows.get(i).rx.matcher(line).find()) return i;
        return -1;
    }

    // ---------------------------------------------------------------- redaction and normalisation (the tool's, and scripts/bug_report.py's key patterns)

    private static final String HEX = "[0-9a-fA-F]";
    static final Pattern KEY_LINE = Pattern.compile("(?i)key\\w*[\\s=:\"'\\[\\],]*" + HEX + "{32,}", FLAGS);
    static final Pattern KEY_LINE2 = Pattern.compile("(?i)(?:title|master|prod|common|aes|kek|rights)[\\w ]*[=:]\\s*\"?" + HEX + "{32,}\\b", FLAGS);
    private static final Pattern HEX_RUN = Pattern.compile("[0-9a-fA-F]{32,}"), HEX_LONG = Pattern.compile("[0-9a-fA-F]{32}");
    private static final Pattern[] PATHS = {
        Pattern.compile("/(?:storage/emulated/\\d+|sdcard)/Android/data/[\\w.]+/files", FLAGS),
        Pattern.compile("/data/(?:user/\\d+|data)/[\\w.]+/files", FLAGS),
        Pattern.compile("/data/(?:user/\\d+|data)/[\\w.]+/cache", FLAGS),
        Pattern.compile("/data/app/[^\\s/]*/[\\w.]+-[^\\s/]+/", FLAGS),
        Pattern.compile("/(?:storage/emulated/\\d+|sdcard)/", FLAGS),
        Pattern.compile("/storage/[0-9A-F]{4}-[0-9A-F]{4}/", FLAGS),
        Pattern.compile("/(?:Users|home)/[^\\s/]+", FLAGS),
    };
    private static final String[] PATH_REP = {"<app files>", "<app internal>", "<app cache>", "<apk>/", "<sdcard>/", "<sd card>/", "~"};
    private static final String HOME = System.getProperty("user.home", "");

    static boolean keyLike(String line) { return HEX_LONG.matcher(line).find() && (KEY_LINE.matcher(line).find() || KEY_LINE2.matcher(line).find()); }

    /** The first n code points of s (Python's s[:n]) */
    private static String cut(String s, int n) {
        if (s.length() <= n || s.codePointCount(0, s.length()) <= n) return s;
        return s.substring(0, s.offsetByCodePoints(0, n));
    }

    private static String rstripNl(String s) {
        int e = s.length();
        while (e > 0 && (s.charAt(e - 1) == '\r' || s.charAt(e - 1) == '\n')) e--;
        return s.substring(0, e);
    }

    static String redact(String s, int cutAt) {
        if (!HOME.isEmpty() && !HOME.equals("/") && s.contains(HOME)) s = s.replace(HOME, "~");
        if (s.indexOf('/') >= 0) for (int i = 0; i < PATHS.length; i++) s = PATHS[i].matcher(s).replaceAll(Matcher.quoteReplacement(PATH_REP[i]));
        s = HEX_RUN.matcher(rstripNl(s)).replaceAll("<hex>");
        return s.codePointCount(0, s.length()) <= cutAt ? s : cut(s, cutAt - 1) + "…";
    }

    static String redact(String s) { return redact(s, CUT); }

    private static final Pattern[] NORM = {
        Pattern.compile("(?:/[\\w.~@+%=,-]+)+/?", FLAGS),
        Pattern.compile("\\b0x[0-9a-fA-F]+\\b", FLAGS),
        Pattern.compile("\\b(?=[0-9a-fA-F]*\\d)[0-9a-fA-F]{6,}\\b", FLAGS),
        Pattern.compile("\\d+(?:\\.\\d+)?", FLAGS),
        Pattern.compile("\\s+", FLAGS),
    };
    private static final String[] NORM_REP = {"<path>", "#", "#", "#", " "};

    /** A line's shape: paths, hex, numbers and spacing made equal (for grouping) */
    static String normalise(String s) {
        for (int i = 0; i < NORM.length; i++) s = NORM[i].matcher(s).replaceAll(NORM_REP[i]);
        int a = 0, e = s.length();
        while (a < e && Character.isWhitespace(s.charAt(a))) a++;
        while (e > a && Character.isWhitespace(s.charAt(e - 1))) e--;
        return s.substring(a, e);
    }

    // ---------------------------------------------------------------- the lines the digest looks at

    private static final Pattern[] STAGES = {
        Pattern.compile("^\\[nxlaunch\\] (env |arg |hooks: )", FLAGS),
        Pattern.compile("^\\[dm\\] build: commit ", FLAGS),
        Pattern.compile("^\\[dm\\] thread slots: ", FLAGS),
        Pattern.compile("^\\[dm\\] (stubs=|sdk: NintendoSDK )", FLAGS),
        Pattern.compile("^\\[dm\\] (>>> nnosInitialize|guest AS )", FLAGS),
        Pattern.compile("^\\[dm\\] >>> nnMain", FLAGS),
        Pattern.compile("^\\[dm\\] \\[nvn\\] device API ", FLAGS),
        Pattern.compile("^\\[dm\\] (\\[nvn\\] (frame \\d+:|frame interval up to|timing up to)|\\[vk\\] fps: |\\[longframe\\] frame )", FLAGS),
        Pattern.compile("^\\[dm\\] \\[mark\\] frame ", FLAGS),
    };
    private static final Pattern ERROR_RX = Pattern.compile("\\[RED\\]|\\bFATAL |CRASH sig=|terminating due to|Abort message|Fatal signal", FLAGS);
    private static final Pattern EXPECTED_RX = Pattern.compile("not yet on (?:Android|Vulkan)", FLAGS);
    private static final Pattern CRASH_RX = Pattern.compile("^\\[dm\\] CRASH sig=(\\d+)(.*)$", FLAGS);
    private static final Pattern CRASH_FIELD = Pattern.compile("\\b(addr|pc|lr|sp)=(\\S+)", FLAGS);
    private static final Pattern STACK_SCAN = Pattern.compile("\\[[+-]\\d+\\](\\S+)", FLAGS);
    /** The host's crash thread line (crash.c): the guest thread that crashed, its last SVC and the guest code that made it (log_digest.py's GUEST_RX) */
    static final String CRASH_THREAD = "[dm] crash thread: ";
    private static final Pattern GUEST_RX = Pattern.compile("^thread \\S+ '(.*)', last svc (\\S+) from (\\S+), last svcs", FLAGS);
    private static final Pattern GAME_MOD = Pattern.compile("^(main|sdk|subsdk\\d*|rtld)\\+0x[0-9a-f]+$", FLAGS);
    private static final Pattern JAVA_CRASH_RX = Pattern.compile("\\[RED\\] crash: uncaught exception on thread (.+?), the game process ends", FLAGS);

    // ---------------------------------------------------------------- the error catalogue's facts (Errors; the tool's crash_fact / end_fact, same words)
    private static final Pattern ADDR_FIELD = Pattern.compile("\\b(addr|pc|lr|sp)=(\\S+)(?: \\(([^()\\s+]+\\+0x[0-9a-f]+)\\))?", FLAGS);
    private static final Pattern FAULT_RX = Pattern.compile("^\\[dm\\] fault: code -?\\d+ \\((?:SEGV_|BUS_)?(\\w+)[:)].*?, (read|write),", FLAGS);
    private static final Pattern GUEST_AS_RX = Pattern.compile("^\\[dm\\] guest AS (0x[0-9a-f]+) \\+(0x[0-9a-f]+)", FLAGS);
    private static final Pattern MODULE_RX = Pattern.compile("^\\[dm\\] (?:NRO (\\S+) loaded|(\\S+): (?:reloc |gates ))", FLAGS);
    private static final Pattern MOD_MODULE_RX = Pattern.compile("^\\[dm\\] (\\S+) comes from a mod", FLAGS);
    private static final Pattern READY_RX = Pattern.compile("\\[readiness\\] [0-9A-F]{16}: (PASS|WARN|FAIL)", FLAGS);
    private static final Pattern SYM_RX = Pattern.compile("^([^+\\s]+)\\+0x[0-9a-f]+$", FLAGS);
    private static final Pattern GAME_NAME = Pattern.compile("^(?:main|sdk|subsdk\\d*|rtld)$", FLAGS);
    private static final Pattern HOST_LIB = Pattern.compile("nxhost|nxlaunch|dmhost|^Java_|^JNI_", FLAGS);
    private static final Pattern DRIVER_LIB = Pattern.compile("(?i)vulkan|freedreno|turnip|adreno|gsl|glnext|vklayer|mali|xclipse|sgpu|^vk[A-Z]", FLAGS);
    private static final String[] REASON_NAMES = {"unknown", "exit_self", "signaled", "low_memory", "crash", "crash_native", "anr", "initialization_failure", "permission_change",
            "excessive_resource_usage", "user_requested", "user_stopped", "dependency_died", "other", "freezer", "package_state_change", "package_updated"};

    static boolean errorLine(String line) {
        return (line.contains("[RED]") || line.contains("FATAL") || line.contains("CRASH") || line.contains("terminating") || line.contains("Abort") || line.contains("Fatal"))
                && ERROR_RX.matcher(line).find();
    }

    // ---------------------------------------------------------------- the digest

    static final class Hit { int count, first, last; String example; }
    static final class Group { int count, first, last; String example; }
    static final class Crash {
        int line; String text; Integer sig; String pc, lr, addr;
        final Map<String, String[]> fields = new HashMap<>();   // addr, pc, lr, sp: {as printed, the stripped library's lib+offset or null}
        String fault = "-", access = "-";
        final List<Object[]> before = new ArrayList<>();   // {Integer line, String text}
        List<String> bt = new ArrayList<>(), stackScan = new ArrayList<>();
        String guest;   // the host's crash thread line after "[dm] crash thread: ", or null
    }
    static final class Java { int line; String thread; final List<String> trace = new ArrayList<>(); }

    /** The verdict (the tool's Digest.verdict): kind, label, sentence (or null), the likely cause's rule id, cause, meaning, doc (or null) and line (0 for none) */
    static final class Verdict {
        String kind, label, sentence, rule, cause, meaning, doc;
        int line;
        /** The end in the error catalogue's words (Errors), or null: stopped by the player, a normal exit, or no catalogue */
        Errors.Error error;
        /** The rule's doc as a web link, or null */
        String docUrl() { return doc == null || doc.isEmpty() ? null : DOCS_BASE + doc; }
    }

    static final int HEAD_BYTES = 1 << 16;
    final List<Row> rules, noise;
    /** The error catalogue (Errors.table of packer/errors.tsv); empty: the verdict has no error */
    List<Errors.Row> errors = new ArrayList<>();
    // what a crash's facts need from the log's other lines (the tool's ctx)
    final Set<String> mods = new HashSet<>(), gameMods = new HashSet<>();
    long guestBase = -1, guestSize;
    String ready = "-";
    String name = "";
    long bytes;
    int n;   // the line number of the last line read
    final ArrayDeque<Object[]> before = new ArrayDeque<>();
    final boolean[] stage = new boolean[STAGES.length];
    final LinkedHashMap<String, Group> groups = new LinkedHashMap<>();
    int untracked, expectedN, droppedKeys, graceful, crashN, crashWait;
    final HashMap<String, Integer> expected = new HashMap<>();
    final Map<Integer, Hit> hits = new HashMap<>();
    Crash crash;
    Java java;
    /** The player's overrides: the run log's [adv] lines (GameActivity, AdvancedSettings.notes); advSeen without entries means "none" */
    final List<String> adv = new ArrayList<>();
    boolean advSeen;
    static final Pattern ADV_RX = Pattern.compile("^(?:\\[nxlaunch\\] )*\\[adv\\] (.*)$");
    static final int MAX_ADV = 300;
    static final String ADV_TITLE = "Settings changed from the defaults";
    /** The run's DM_MEM_FILEBACK and DM_MEM_FILEBACK_KINDS (the last env line of each; "" without one): what the launcher sets for RAM saver (GameActivity) */
    private String fileback = "", filebackKinds = "";
    private static final Pattern FILEBACK_RX = Pattern.compile("^\\[nxlaunch\\] env DM_MEM_FILEBACK(_KINDS)?=(.*)$", FLAGS), POSITIVE = Pattern.compile("0*[1-9]");

    LogDigest(List<Row> rules, List<Row> noise) { this.rules = rules; this.noise = noise; }

    /** One line of the run log (its terminator already taken off) */
    void feed(String raw) {
        int ln = ++n;
        String line = rstripNl(raw);
        if (keyLike(line)) { droppedKeys++; return; }
        if (crashWait > 0) crashMore(line);
        advLine(line);
        for (int i = 0; i < STAGES.length; i++) if (!stage[i] && STAGES[i].matcher(line).lookingAt()) stage[i] = true;
        if (line.contains("graceful exit")) graceful++;
        int r = search(rules, line);
        if (r >= 0) {
            Hit h = hits.get(r);
            if (h == null) { h = new Hit(); h.first = ln; h.example = line; hits.put(r, h); }
            h.count++; h.last = ln;
        }
        if (errorLine(line)) error(ln, line);
        if (line.startsWith("[dm] CRASH sig=")) crash(ln, line);
        else if (line.contains("uncaught exception on thread") && java == null) {
            Matcher m = JAVA_CRASH_RX.matcher(line);
            if (m.find()) { java = new Java(); java.line = ln; java.thread = m.group(1); }
        } else if (java != null && java.trace.size() < 8 && line.contains("[RED] crash: ") && ln > java.line)
            java.trace.add(redact(line.substring(line.indexOf("[RED] crash: ") + 13)));
        before.addLast(new Object[] {ln, line});
        if (before.size() > 12) before.removeFirst();
        context(line);
    }

    /** The lines the facts need: the guest address space, the modules (the game's, a mod's), the readiness check's result and RAM saver's two env lines */
    void context(String line) {
        if (line.startsWith("[dm] ")) {
            Matcher m = GUEST_AS_RX.matcher(line);
            if (m.lookingAt()) { guestBase = Long.parseUnsignedLong(m.group(1).substring(2), 16); guestSize = Long.parseUnsignedLong(m.group(2).substring(2), 16); return; }
            m = MOD_MODULE_RX.matcher(line);
            if (m.lookingAt()) { mods.add(m.group(1)); return; }
            m = MODULE_RX.matcher(line);
            if (m.lookingAt()) { gameMods.add(m.group(1) != null ? m.group(1) : m.group(2)); return; }
        }
        if (line.contains("[readiness] ")) {
            Matcher m = READY_RX.matcher(line);
            if (m.find()) ready = m.group(1).toLowerCase(Locale.ROOT);
        }
        if (line.startsWith("[nxlaunch] env DM_MEM_FILEBACK")) {
            Matcher m = FILEBACK_RX.matcher(line);
            if (m.find()) { if (m.group(1) == null) fileback = m.group(2); else filebackKinds = m.group(2); }
        }
    }

    /** The log says that RAM saver is on (the tool's ram_saver): the texture kind too, since the shader kind alone is the host's default on a phone with little RAM */
    boolean ramSaver() { return POSITIVE.matcher(fileback).lookingAt() && filebackKinds.contains("texture"); }

    /** An [adv] line of the log: kept (redacted) unless it says none; a log without any has no block */
    private void advLine(String line) {
        if (!line.contains("[adv] ")) return;
        Matcher m = ADV_RX.matcher(line);
        if (!m.find()) return;
        advSeen = true;
        if (!m.group(1).startsWith("none") && adv.size() < MAX_ADV) adv.add(redact(m.group(1)));
    }

    private void error(int ln, String line) {
        if (EXPECTED_RX.matcher(line).find()) {
            expectedN++;
            String k = cut(normalise(line), 160);
            if (expected.size() < TRACK_GROUPS || expected.containsKey(k)) expected.merge(k, 1, Integer::sum);
            return;
        }
        String key = cut(normalise(line), 400);
        Group g = groups.get(key);
        if (g == null) {
            if (groups.size() >= TRACK_GROUPS) { untracked++; return; }
            g = new Group(); g.first = ln; g.example = line; groups.put(key, g);
        }
        g.count++; g.last = ln;
    }

    private void crash(int ln, String line) {
        crashN++;
        if (crash != null) return;
        Crash c = new Crash();
        Matcher m = CRASH_RX.matcher(line);
        String rest = "";
        if (m.lookingAt()) { c.sig = Integer.valueOf(m.group(1)); rest = m.group(2); }
        Matcher f = CRASH_FIELD.matcher(rest);
        while (f.find()) {
            switch (f.group(1)) {
                case "pc": c.pc = f.group(2); break;
                case "lr": c.lr = f.group(2); break;
                case "addr": c.addr = f.group(2); break;
                default: break;
            }
        }
        Matcher af = ADDR_FIELD.matcher(rest);
        while (af.find()) c.fields.put(af.group(1), new String[] {af.group(2), af.group(3)});
        c.line = ln; c.text = line;
        for (Object[] b : before) if (search(noise, (String) b[1]) < 0) c.before.add(b);
        crash = c;
        crashWait = 80;
    }

    private void crashMore(String line) {
        crashWait--;
        Crash c = crash;
        if (c == null) { crashWait = 0; return; }
        if (line.startsWith("[dm] fault: ") && c.fault.equals("-")) {
            Matcher m = FAULT_RX.matcher(line);
            if (m.lookingAt()) { c.fault = m.group(1).equals("other") ? "-" : m.group(1).toLowerCase(Locale.ROOT); c.access = m.group(2); }
        }
        if (line.startsWith(CRASH_THREAD) && c.guest == null) c.guest = line.substring(CRASH_THREAD.length());
        if (line.startsWith("[dm] bt:") && c.bt.isEmpty()) {
            for (String s : line.substring(8).trim().split("\\s+")) if (!s.isEmpty() && c.bt.size() < 8) c.bt.add(s);
        } else if (line.startsWith("[dm] stack scan") && c.stackScan.isEmpty()) {
            Matcher m = STACK_SCAN.matcher(line);
            while (m.find() && c.stackScan.size() < 6) c.stackScan.add(m.group(1));
        }
        if (!c.bt.isEmpty() && !c.stackScan.isEmpty()) crashWait = 0;
    }

    /** A text's lines as Python reads a file with newline='': split after \n, \r\n or \r, the terminator taken off; no line after a final terminator */
    void feedText(String text) {
        int i = 0, len = text.length();
        while (i < len) {
            int j = i;
            while (j < len && text.charAt(j) != '\n' && text.charAt(j) != '\r') j++;
            feed(text.substring(i, j));
            if (j < len && text.charAt(j) == '\r' && j + 1 < len && text.charAt(j + 1) == '\n') j++;
            i = j + 1;
        }
    }

    // ---------------------------------------------------------------- results

    private int firstRule(String kind) {
        for (int i = 0; i < rules.size(); i++) if (rules.get(i).kind.equals(kind) && hits.containsKey(i)) return i;
        return -1;
    }

    private static String lower(String s) { return s == null ? "" : s.toLowerCase(Locale.ROOT); }

    /**
     * The tool's verdict for this log, the run's exit record (last-exit.txt's keys: state, rc) and Android's exit info for its process (reason ExitNotice.NONE without
     * one; background: its importance was below visible)
     */
    Verdict verdict(Map<String, String> rec, int reason, int status, String desc, boolean background) {
        String st = rec.get("state");
        String d = lower(desc);
        int gpu = firstRule("driver"), oom = firstRule("oom"), fatal = firstRule("fatal"), hang = firstRule("hang");
        boolean lmk = reason == R_LOW_MEMORY || d.contains("lmk") || d.contains("low memory") || d.contains("lowmemory") || d.contains("oom");
        boolean crashed = crash != null || "native".equals(st) || reason == R_CRASH_NATIVE;
        Verdict v = new Verdict();
        int rule = -1;
        if ("stopped".equals(st) || reason == 10 || reason == 11 || reason == 15 || reason == 16) set(v, "stopped", "stopped by the player", null);
        else if (gpu >= 0) { set(v, "driver_lost", "driver lost", ExitNotice.GPU); rule = gpu; }
        else if ("java".equals(st) || reason == R_CRASH || java != null) { set(v, "java_crash", "crashed (the app)", ExitNotice.JAVA); rule = firstRule("crash"); }
        else if (crashed && hang >= 0 && crash != null && crash.sig != null && crash.sig == 14) { set(v, "hang", "hang (watchdog)", rules.get(hang).cause); rule = hang; }
        else if (crashed) {
            if (oom >= 0) { set(v, "out_of_memory", "out of memory", ExitNotice.MEMORY); rule = oom; }
            else if (fatal >= 0) { set(v, "host_fatal", "host FATAL", ExitNotice.FATAL); rule = fatal; }
            else { set(v, "crashed", "crashed", ExitNotice.NATIVE); rule = firstRule("crash"); }
        }
        else if (hang >= 0 && rules.get(hang).id.equals("watchdog")) { set(v, "hang", "hang (watchdog)", rules.get(hang).cause); rule = hang; }
        else if ("host_exit".equals(st)) {
            if ("0".equals(rec.getOrDefault("rc", "0"))) set(v, "normal_exit", "ran and exited normally", null);
            else { set(v, "host_error", "host error", ExitNotice.HOST_ERROR); rule = fatal; }
        }
        else if (lmk) { set(v, "out_of_memory", "out of memory", background ? ExitNotice.MEMORY_BG : ExitNotice.MEMORY); rule = oom; }
        else if (reason == R_ANR) set(v, "anr", "not responding", ExitNotice.ANR_TEXT);
        else if (reason == R_RESOURCES) set(v, "killed", "killed by Android", ExitNotice.RESOURCES);
        else if (reason == R_SIGNALED)
            set(v, "killed", "killed by Android", background && status == 9 ? ExitNotice.MEMORY_BG : status == 9 ? ExitNotice.KILLED : ExitNotice.NATIVE);
        else if (fatal >= 0) { set(v, "host_fatal", "host FATAL", ExitNotice.FATAL); rule = fatal; }
        else if (graceful > 0) set(v, "normal_exit", "ran and exited normally", null);
        else if (reason == R_EXIT_SELF && status != 0) set(v, "host_error", "host error", ExitNotice.HOST_ERROR);
        else set(v, "cut_short", "log cut short", ExitNotice.UNKNOWN_TEXT + " The log ends without an exit line (stopped from outside, or the log was cut).");
        if (rule >= 0) {
            Row r = rules.get(rule);
            v.rule = r.id; v.cause = r.cause; v.meaning = r.meaning; v.doc = r.doc; v.line = hits.get(rule).first;
        }
        int last = -1;
        for (int i = 0; i < stage.length; i++) if (stage[i]) last = i + 1;
        if (v.kind.equals("cut_short") && last > 0 && last < 8) v.sentence += " It stopped before stage " + (last + 1) + ".";
        v.error = error(v, reason, status, background);
        return v;
    }

    // ---------------------------------------------------------------- the error (Errors, packer/errors.tsv; the tool's Digest.error)

    /** What an address of the CRASH line is in (the tool's where): tok as crash.c prints it, lib the stripped library's lib+offset in its parentheses, or null */
    String where(String tok, String lib, boolean addr, String fault, Long sp) {
        if (tok == null || tok.isEmpty()) return "-";
        Matcher m = SYM_RX.matcher(tok);
        if (m.matches()) {   // a module (crash.c module_of) or a symbol (dladdr)
            String n = m.group(1);
            if (mods.contains(n)) return (addr ? "code:" : "mod:") + n;
            if (gameMods.contains(n) || GAME_NAME.matcher(n).matches()) return (addr ? "code:" : "game:") + n;
            lib = n;
        }
        if (lib != null) {
            int plus = lib.indexOf('+');
            if (plus >= 0) lib = lib.substring(0, plus);
            if (addr) return "lib:" + lib;
            return (HOST_LIB.matcher(lib).find() ? "host:" : DRIVER_LIB.matcher(lib).find() ? "driver:" : "system:") + lib;
        }
        Long v = hex(tok);
        if (v == null) return "wild";
        if (Long.compareUnsigned(v, 0x10000) < 0) return addr ? "null" : "zero";
        if (addr) {
            if (sp != null && Math.abs(v - sp) < 0x10000) return "stack";
            if (guestBase >= 0 && Long.compareUnsigned(v, guestBase) >= 0 && Long.compareUnsigned(v - guestBase, guestSize) < 0) return fault.equals("maperr") ? "guest-unmapped" : "guest";
        }
        return "wild";
    }

    /** A hex number as Python's int(tok, 16) reads one ("0x" optional), or null */
    private static Long hex(String tok) {
        String t = tok.startsWith("0x") || tok.startsWith("0X") ? tok.substring(2) : tok;
        try { return t.isEmpty() ? null : Long.parseUnsignedLong(t, 16); } catch (NumberFormatException e) { return null; }
    }

    private String whereOf(Crash c, String k, Long sp) {
        String[] f = c.fields.get(k);
        return f == null ? "-" : where(f[0], f[1], k.equals("addr"), c.fault, sp);
    }

    /** errors.tsv's fact line for the crash (the tool's crash_fact) */
    String crashFact() {
        Crash c = crash;
        if (c == null) return "crash sig=- fault=- access=- pc=- lr=- addr=- ready=" + ready;
        String[] s = c.fields.get("sp");
        Long sp = s != null && s[0].matches("0x[0-9a-f]+") ? hex(s[0]) : null;
        return "crash sig=" + (c.sig != null ? c.sig : "-") + " fault=" + c.fault + " access=" + c.access + " pc=" + whereOf(c, "pc", sp) + " lr=" + whereOf(c, "lr", sp)
                + " addr=" + whereOf(c, "addr", sp) + " ready=" + ready;
    }

    static String reasonName(int reason) { return reason == ExitNotice.NONE ? "none" : reason >= 0 && reason < REASON_NAMES.length ? REASON_NAMES[reason] : String.valueOf(reason); }

    /** errors.tsv's fact line for an end without a crash block (the tool's end_fact) */
    static String endFact(String kind, String rule, int reason, int status, boolean ramSaver, boolean background) {
        return "end kind=" + kind + " rule=" + (rule == null ? "-" : rule) + " android=" + reasonName(reason) + " status=" + status + (ramSaver ? " ramsaver=on" : "")
                + " bg=" + (background ? 1 : 0);
    }

    private static String sigName(Integer sig) {
        if (sig == null) return "signal None";
        switch (sig) {
            case 4: return "SIGILL";
            case 5: return "SIGTRAP";
            case 6: return "SIGABRT";
            case 7: return "SIGBUS";
            case 11: return "SIGSEGV";
            case 14: return "SIGALRM";
            default: return "signal " + sig;
        }
    }

    private Errors.Error error(Verdict v, int reason, int status, boolean background) {
        if (errors.isEmpty() || v.kind.equals("stopped") || v.kind.equals("normal_exit")) return null;
        boolean crashed = v.kind.equals("crashed");
        Errors.Error e = Errors.match(errors, crashed ? crashFact() : endFact(v.kind, v.rule, reason, status, ramSaver(), background));
        if (e == null) return null;
        StringBuilder t = new StringBuilder(e.id).append(": ");
        if (crashed) {
            Crash c = crash;
            if (c == null) t.append("no CRASH line in the log");
            else {
                t.append(sigName(c.sig));
                String[] a = c.fields.get("addr");
                if (a != null) t.append(", ").append(c.access.equals("-") ? "address " + a[0] : c.access + " of " + a[0]).append(c.fault.equals("-") ? "" : " (" + c.fault + ")");
                for (String k : new String[] {"pc", "lr"}) {
                    String[] f = c.fields.get(k);
                    if (f != null) t.append(", ").append(k).append(' ').append(f[1] != null ? f[1] : f[0]);
                }
                String game = null;
                List<String> frames = new ArrayList<>();
                frames.add(c.pc); frames.add(c.lr); frames.addAll(c.bt);
                for (String f : frames) if (f != null && !f.isEmpty() && GAME_MOD.matcher(f).matches()) { game = f; break; }
                String[] pc = c.fields.get("pc"), lr = c.fields.get("lr");
                if (game != null && !game.equals(pc == null ? "" : pc[0]) && !game.equals(lr == null ? "" : lr[0])) t.append(", game frame ").append(game);
                Matcher g = GUEST_RX.matcher(c.guest == null ? "" : c.guest);
                if (g.lookingAt()) t.append(", guest call ").append(g.group(3)).append(" (svc ").append(g.group(2)).append(", thread '").append(g.group(1)).append("')");
            }
        } else {
            t.append(v.label);
            if (reason != ExitNotice.NONE) t.append(", Android ").append(reasonName(reason)).append(" status ").append(status);
            if (background) t.append(", in the background");
            for (int i = 0; i < rules.size(); i++) {
                if (!rules.get(i).id.equals(v.rule) || !hits.containsKey(i)) continue;
                Hit h = hits.get(i);
                t.append(", [").append(v.rule).append("]").append(h.first > 0 ? " L" + h.first : "").append(": ").append(redact(h.example, 160));
                break;
            }
        }
        e.tech = redact(t.toString(), 400);
        return e;
    }

    private static void set(Verdict v, String kind, String label, String sentence) { v.kind = kind; v.label = label; v.sentence = sentence; }

    /** The notice's "Likely cause" sentence: the verdict's rule cause, unless it only says the notice's sentence again; null without one */
    static String likely(Verdict v, String noticeSentence) {
        if (v == null || v.cause == null || v.cause.isEmpty() || v.cause.equals(noticeSentence)) return null;
        return v.cause;
    }

    private static String fmtLines(int first, int last) { return "L" + first + (last != first ? "–L" + last : ""); }

    /** The digest's text: the tool's first line, verdict, crash, [RED] / error lines and rules sections, as log_digest.py prints them, then where the rest is */
    String render(Verdict v) {
        StringBuilder o = new StringBuilder();
        o.append("== log digest: ").append(name).append(" (").append(n).append(" lines, ").append(String.format(Locale.ROOT, "%.1f", bytes / 1e6)).append(" MB)\n");
        Errors.Error e = v.error;
        if (e != null)
            o.append("-- error\n  ").append(e.id).append(": ").append(e.player).append("\n  do: ").append(e.todo).append("\n  tech: ").append(e.tech)
                    .append("\n  fact: ").append(e.fact).append('\n');
        boolean saver = ramSaver();   // a game setting, so it has no [adv] line
        if (advSeen || saver) {
            if (adv.isEmpty() && !saver) o.append("-- ").append(ADV_TITLE).append(": none\n");
            else {
                o.append("-- ").append(ADV_TITLE).append(" (").append(adv.size() + (saver ? 1 : 0)).append(")\n");
                if (saver) o.append("  RAM saver: on\n");
                for (String a : adv) o.append("  ").append(a).append('\n');
            }
        }
        o.append("-- verdict\n");
        o.append("  ").append(v.label).append(v.sentence != null ? ": " + v.sentence : "").append('\n');
        if (v.rule != null)
            o.append("  likely cause [").append(v.rule).append(v.line > 0 ? ", L" + v.line : "").append("]: ").append(v.cause)
                    .append(v.doc != null && !v.doc.isEmpty() ? " (" + v.doc + ")" : "").append('\n');
        if (crash != null || java != null) {
            o.append("-- crash\n");
            Crash c = crash;
            if (c != null) {
                for (int i = Math.max(0, c.before.size() - 3); i < c.before.size(); i++)
                    o.append("  L").append(c.before.get(i)[0]).append(": ").append(redact((String) c.before.get(i)[1])).append('\n');
                o.append("  L").append(c.line).append(": ").append(redact(c.text)).append(crashN > 1 ? "  (+" + (crashN - 1) + " more CRASH lines)" : "").append('\n');
                String game = null;
                List<String> frames = new ArrayList<>();
                frames.add(c.pc); frames.add(c.lr); frames.addAll(c.bt);
                for (String f : frames) if (f != null && !f.isEmpty() && GAME_MOD.matcher(f).matches()) { game = f; break; }
                if (game != null) o.append("  first game frame: ").append(game).append('\n');
                if (c.guest != null) o.append("  guest: ").append(redact(c.guest)).append('\n');
                if (!c.bt.isEmpty()) o.append("  bt: ").append(String.join(" ", c.bt)).append('\n');
                if (!c.stackScan.isEmpty()) o.append("  stack scan: ").append(String.join(" ", c.stackScan)).append('\n');
            }
            if (java != null) {
                o.append("  L").append(java.line).append(": uncaught exception on thread ").append(java.thread).append('\n');
                for (String t : java.trace) o.append("    ").append(t).append('\n');
            }
        }
        if (!groups.isEmpty() || expectedN > 0) {
            int total = untracked, shown = 0;
            for (Group g : groups.values()) total += g.count;
            int more = Math.max(0, groups.size() - MAX_GROUPS) + (untracked > 0 ? 1 : 0);
            o.append("-- [RED] / error lines (").append(total).append(" in ").append(Math.min(groups.size(), MAX_GROUPS) + more).append(" groups)\n");
            for (Group g : groups.values()) {
                if (shown++ == MAX_GROUPS) break;
                o.append("  ×").append(g.count).append(' ').append(fmtLines(g.first, g.last)).append(": ").append(redact(g.example)).append('\n');
            }
            if (more > 0) o.append("  +").append(more).append(" more groups\n");
            if (expectedN > 0) o.append("  expected stubs (\"not yet on Android/Vulkan\"): ").append(expectedN).append(" lines in ").append(expected.size()).append(" groups\n");
        }
        List<Integer> hit = new ArrayList<>(hits.keySet());
        hit.removeIf(i -> rules.get(i).id.equals("graceful-exit") && rules.get(i).kind.equals("info"));
        hit.sort((a, b) -> {
            int c = Integer.compare(hits.get(a).first, hits.get(b).first);
            return c != 0 ? c : rules.get(a).id.compareTo(rules.get(b).id);
        });
        if (!hit.isEmpty()) {
            o.append("-- rules\n");
            for (int k = 0; k < Math.min(12, hit.size()); k++) {
                Row r = rules.get(hit.get(k)); Hit h = hits.get(hit.get(k));
                o.append("  [").append(r.id).append("] ").append(r.kind).append(" ×").append(h.count).append(" L").append(h.first).append(": ").append(r.cause)
                        .append(r.doc.isEmpty() ? "" : " (" + r.doc + ")").append('\n');
            }
            if (hit.size() > 12) o.append("  +").append(hit.size() - 12).append(" more rules\n");
        }
        if (droppedKeys > 0) o.append("(").append(droppedKeys).append(" key-like line(s) left out)\n");
        o.append("(the launcher's short digest of the log's last ").append(TAIL_BYTES >> 20).append(" MB; python3 scripts/log_digest.py on the log gives the whole digest)\n");
        return o.toString();
    }

    // ---------------------------------------------------------------- the log's end

    /**
     * Reads the last tailBytes of a log: the lines from the first line start inside them (the whole file when it is smaller), numbered from the file's start (the
     * newlines before them are counted)
     */
    void readTail(File log, long tailBytes) throws IOException {
        name = log.getName();
        bytes = log.length();
        long from = Math.max(0, bytes - tailBytes);
        byte[] b;
        try (RandomAccessFile r = new RandomAccessFile(log, "r")) {
            if (from > 0) {   // start after the first \n at or after from - 1 (a line that starts at from is whole)
                r.seek(from - 1);
                int c;
                while ((c = r.read()) >= 0 && c != '\n') from++;
                if (c < 0) from = bytes;
            }
            b = new byte[(int) (bytes - from)];
            r.seek(from);
            r.readFully(b);
        }
        n = from > 0 ? scanBefore(log, from) : 0;
        if (from > 0) {   // the [adv] lines are at the log's start: read them from there when the tail does not reach it
            byte[] h = new byte[(int) Math.min(HEAD_BYTES, from)];
            try (RandomAccessFile r = new RandomAccessFile(log, "r")) { r.readFully(h); }
            String head = new String(h, StandardCharsets.UTF_8);
            head = head.substring(0, head.lastIndexOf('\n') + 1);
            for (String l : head.split("\n")) advLine(rstripNl(l));   // context(): scanBefore read the whole part before the tail
        }
        feedText(new String(b, StandardCharsets.UTF_8));
    }

    /**
     * The newlines before upTo, and context() for each line there: the lines a crash's facts need (a mod's module, the readiness check, the modules, the guest
     * address space) may sit before the tail, where log_digest.py, which reads the whole log, finds them too. Lines over 400 bytes are none of those and are skipped
     */
    private int scanBefore(File f, long upTo) throws IOException {
        int c = 0, len = 0;
        boolean longLine = false;
        byte[] buf = new byte[1 << 16], line = new byte[400];
        try (InputStream in = new FileInputStream(f)) {
            long left = upTo;
            while (left > 0) {
                int k = in.read(buf, 0, (int) Math.min(buf.length, left));
                if (k < 0) break;
                for (int i = 0; i < k; i++) {
                    byte x = buf[i];
                    if (x == '\n') {
                        c++;
                        if (!longLine && len > 0) context(rstripNl(new String(line, 0, len, StandardCharsets.UTF_8)));
                        len = 0; longLine = false;
                    } else if (len < line.length) line[len++] = x;
                    else longLine = true;
                }
                left -= k;
            }
        }
        return c;
    }

    // GameActivity.tail's "the run failed" test. A game's own log output reaches the log as "[game] <text>" (rt-horizon host_os/game_log.rs), and a game may
    // print FATAL for something it handles itself: Dead Cells writes "FATAL : Could not read save file." on every first start, before it makes its save, and the log stayed over
    // the picture for that whole run. A FATAL counts only on a line that is not the game's; a host crash report (CRASH sig=) always counts. cut: text starts inside
    // a line (the tail's window begins at a byte offset, not a line), so its first line is skipped: a game's line cut before its "[game] " would count otherwise
    static boolean runFailed(String text, boolean cut) {
        if (cut) { int nl = text.indexOf('\n'); text = nl < 0 ? "" : text.substring(nl + 1); }
        for (String line : text.split("\n")) {
            if (line.contains("CRASH sig=")) return true;
            if (line.contains("FATAL") && !line.contains("[game] ")) return true;
        }
        return false;
    }

}
