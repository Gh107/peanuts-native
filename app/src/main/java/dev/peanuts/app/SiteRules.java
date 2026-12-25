package dev.peanuts.app;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Base64;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import java.util.regex.Pattern;

/**
 * The rules of the peanuts-native.dev device link and reports that need no phone (BuildConfig.NX_SITE_LINK): the signed request's text, the request target,
 * what each answer of the site means for a waiting report, the device profile's hash, the RAM class, the report's JSON and the log's extra privacy pass.
 * Plain Java: tests/test_site_link.py runs SiteJvmTest on it. The site's side is peanuts-web config/README.md ("Signed requests").
 */
final class SiteRules {
    private SiteRules() {}

    // ---- Signed requests ----

    /** The request target as sent on the wire: the URL without its scheme, host and fragment; "/" when nothing is left. A bare "?" is kept */
    static String target(String url) {
        String t = url.replaceFirst("^[a-zA-Z][a-zA-Z0-9+.-]*://[^/?#]*", "");
        int h = t.indexOf('#');
        if (h >= 0) t = t.substring(0, h);
        return t.isEmpty() ? "/" : t;
    }

    static String hex(byte[] b) {
        StringBuilder s = new StringBuilder(b.length * 2);
        for (byte x : b) s.append(String.format(Locale.ROOT, "%02x", x & 0xff));
        return s.toString();
    }

    static byte[] sha256(byte[] b) {
        try { return MessageDigest.getInstance("SHA-256").digest(b); }
        catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
    }

    /** What the phone's key signs: METHOD \n target \n unix seconds \n hex sha256 of the exact body bytes (an empty body for a GET) */
    static byte[] message(String method, String target, long ts, byte[] body) {
        return (method.toUpperCase(Locale.ROOT) + "\n" + target + "\n" + ts + "\n" + hex(sha256(body == null ? new byte[0] : body))).getBytes(StandardCharsets.UTF_8);
    }

    /** X-Peanuts-Sig: the seconds, a dot, the DER signature as base64url without padding */
    static String sigHeader(long ts, byte[] der) { return ts + "." + Base64.getUrlEncoder().withoutPadding().encodeToString(der); }

    // ---- Link without key attestation ----

    /** The /device/attest body when the phone has no attestation keys: the app's package, its signing certificate's SHA-256 and the key's SPKI */
    static Map<String, Object> selfCheck(String deviceCode, String pkg, byte[] signerCert, byte[] spki) {
        Map<String, Object> self = new java.util.LinkedHashMap<>();
        self.put("package", pkg);
        self.put("signer_sha256", hex(sha256(signerCert)));
        self.put("spki", Base64.getEncoder().encodeToString(spki));
        Map<String, Object> m = new java.util.LinkedHashMap<>();
        m.put("device_code", deviceCode);
        m.put("self", self);
        return m;
    }

    static final String SELF_REFUSED = "This phone cannot prove that this is the official app, so it cannot link to peanuts-native.dev yet. You can still share a log from Help.";

    /** The site turned down the self-check (422 attestation_failed), which it does until it accepts phones without attestation keys */
    static boolean selfRefused(boolean self, int status, String code) { return self && status == 422 && "attestation_failed".equals(code); }

    /**
     * The newest link attempt of each user in this process. An attempt before it may still wait for the site or poll (Cancel is seen at its next poll, a
     * screen made anew never stops it): it must not replace or remove the key, or write over the token, of the newest one
     */
    static final class Attempts {
        interface Step<X extends Exception> { void run() throws X; }
        private final Map<String, Object> newest = new java.util.HashMap<>();
        synchronized Object start(String uid) { Object mine = new Object(); newest.put(uid, mine); return mine; }
        synchronized boolean isNewest(String uid, Object mine) { return newest.get(uid) == mine; }
        /** Runs step only for the newest attempt; no other can start meanwhile. False when it did not run */
        synchronized <X extends Exception> boolean run(String uid, Object mine, Step<X> step) throws X {
            if (!isNewest(uid, mine)) return false;
            step.run();
            return true;
        }
    }

    /** The words for a link that failed on the phone: only a network error is the site not being reached */
    static String linkFailed(Exception e) {
        return e instanceof java.io.IOException ? "peanuts-native.dev could not be reached. Check the connection and try again."
                : "Linking failed on this phone (" + e.getClass().getSimpleName() + ").";
    }

    // ---- What an answer means for a waiting report ----

    enum Act {
        DONE,         // sent
        PUT_DEVICE,   // the site has no phone for this account: send the device profile again, then the report once more
        DROP_TELL,    // unknown_game: the site does not list this game; dropped, the player is told
        DROP,         // any other refusal (422, 400, 413, 403): dropped, the site's message is shown
        BACK_OFF,     // 429 rate limit, 5xx, no network, a clock or signature error: later, with a growing wait
        WAIT_DAY,     // 429 daily_cap: tomorrow
        PAUSED,       // 403 while the site has linking switched off: much later
        RELINK        // 401 revoked: the player links again, the report waits
    }

    /** status: the HTTP status, or a negative number when no answer came; code: the site's code word ("" none); error: its text */
    static Act act(int status, String code, String error) {
        if (status == 200 || status == 201) return Act.DONE;
        if (status < 0 || status >= 500) return Act.BACK_OFF;
        if (status == 429) return "daily_cap".equals(code) ? Act.WAIT_DAY : Act.BACK_OFF;
        // revoked (unknown or revoked token, a banned account), no_token, or an older site's 401 without a code: link again.
        // bad_time, bad_signature, replayed: never a re-link
        if (status == 401) return code == null || code.isEmpty() || code.equals("revoked") || code.equals("no_token") ? Act.RELINK : Act.BACK_OFF;
        if (status == 403 && error != null && error.contains("paused")) return Act.PAUSED;
        if (status == 422 && "no_device".equals(code)) return Act.PUT_DEVICE;
        if (status == 422 && "unknown_game".equals(code)) return Act.DROP_TELL;
        return Act.DROP;
    }

    static final int MAX_TRIES = 8;

    /** The wait before the next try (ms): 1, 2, 4 ... minutes up to 6 hours, at least the site's Retry-After; a day for the daily cap, 12 hours while paused */
    static long waitMs(Act a, int tries, long retryAfterS) {
        if (a == Act.WAIT_DAY) return 24L * 3600_000;
        if (a == Act.PAUSED) return 12L * 3600_000;
        long ms = Math.min(6L * 3600_000, 60_000L << Math.min(Math.max(tries, 0), 9));
        return Math.max(ms, retryAfterS * 1000);
    }

    // ---- The device profile ----

    /** The RAM class in GB from Android's total memory: the smallest common size at or above it (an 8 GB phone reports 7.0 to 7.3 GiB) */
    static int ramClass(long bytes) {
        double gib = bytes / (double) (1L << 30);
        for (int s : new int[] {2, 3, 4, 6, 8, 10, 12, 16, 18, 20, 24, 32, 48, 64}) if (gib <= s) return s;
        return 64;
    }

    /** The profile's model: Build.MODEL alone when it already names the maker ("AYN Thor", not "AYN AYN Thor") */
    static String model(String maker, String model) {
        String mk = maker == null ? "" : maker.trim(), md = model == null ? "" : model.trim();
        return mk.isEmpty() || md.toLowerCase(Locale.ROOT).startsWith(mk.toLowerCase(Locale.ROOT)) ? md : (mk + " " + md).trim();
    }

    /** A hash of the profile, the same for the same values in any order: the profile goes to the site again only when it changes */
    static String deviceHash(Map<String, Object> profile) { return hex(sha256(json(new TreeMap<>(profile)).getBytes(StandardCharsets.UTF_8))); }

    // ---- The report ----

    /** The body of POST /api/v1/reports; empty values are left out */
    static Map<String, Object> report(String titleId, String appVersion, int rating, String deviceId, String gameVersion, Double fps, String kind, String when,
                                      String often, String regression, String notes, String logId, String reportUuid) {
        Map<String, Object> m = new java.util.LinkedHashMap<>();
        m.put("title_id", titleId);
        m.put("app_version", appVersion);
        m.put("rating", rating);
        put(m, "device_id", deviceId);
        put(m, "game_version", gameVersion);
        if (fps != null && fps > 0) m.put("fps", Math.round(fps));
        put(m, "kind", kind); put(m, "when", when); put(m, "often", often); put(m, "regression", regression);
        m.put("notes", notes == null ? "" : notes.trim());
        put(m, "log_id", logId);
        m.put("report_uuid", reportUuid);
        return m;
    }

    private static final Pattern RUNS = Pattern.compile("\\[nxlaunch\\] game versions: .*; runs (\\d+)(?: \\((.+)\\))?\\s*$");

    /**
     * game_version: the display version the run log names ("[nxlaunch] game versions: ...; runs 327680 (1.3.0)", RunVersions.game), else the game's NACP
     * display version, else the version number as the log writes it. The NACP is skipped for a base game run (its control data is the newest update's).
     * null when nothing is known or it is longer than the site takes (40)
     */
    static String gameVersion(String runsLine, String nacp) {
        java.util.regex.Matcher m = runsLine == null ? null : RUNS.matcher(runsLine.trim());
        String num = m != null && m.find() ? m.group(1) : null, label = num == null ? null : m.group(2);
        String v = label != null && !label.equals("base") ? label : num != null && (num.equals("0") || nacp == null || nacp.trim().isEmpty()) ? num : nacp;
        return v == null || v.trim().isEmpty() || v.trim().length() > 40 ? null : v.trim();
    }

    /** fps: the run's average, rounded, only for a run of 30 s or more with a sane value (1 to 240); null otherwise */
    static Double fps(double avg, long playedS) {
        if (playedS < 30 || Double.isNaN(avg) || avg < 1 || avg > 240) return null;
        return (double) Math.round(avg);
    }

    private static final Pattern LOG_NAME = Pattern.compile("([0-9A-Fa-f]{16})-(\\d{8}-\\d{4})\\d{2}\\.log"), SESSION_NAME = Pattern.compile("([0-9A-Fa-f]{16})-(\\d{8}-\\d{4})\\.json");

    /**
     * The session report (ingame.Session: &lt;title ID&gt;-yyyyMMdd-HHmm.json, named by the session's start) of the run whose log is logName (&lt;title ID&gt;-
     * yyyyMMdd-HHmmss.log, named when the game starts): the one of that game that started within 3 minutes after the log. null when none
     */
    static String sessionOf(String logName, String[] names) {
        java.util.regex.Matcher l = logName == null ? null : LOG_NAME.matcher(logName);
        if (l == null || !l.matches() || names == null) return null;
        java.text.SimpleDateFormat f = new java.text.SimpleDateFormat("yyyyMMdd-HHmm", Locale.ROOT);
        try {
            long start = f.parse(l.group(2)).getTime(), best = Long.MAX_VALUE;
            String pick = null;
            for (String n : names) {
                java.util.regex.Matcher s = n == null ? null : SESSION_NAME.matcher(n);
                if (s == null || !s.matches() || !s.group(1).equalsIgnoreCase(l.group(1))) continue;
                long d = f.parse(s.group(2)).getTime() - start;
                if (d >= 0 && d <= 3 * 60_000L && d < best) { best = d; pick = n; }
            }
            return pick;
        } catch (java.text.ParseException e) {
            return null;
        }
    }

    private static void put(Map<String, Object> m, String k, String v) { if (v != null && !v.trim().isEmpty()) m.put(k, v.trim()); }

    /** JSON text of maps, lists, strings, numbers, booleans and null */
    static String json(Object v) {
        StringBuilder b = new StringBuilder();
        write(b, v);
        return b.toString();
    }

    private static void write(StringBuilder b, Object v) {
        if (v == null) b.append("null");
        else if (v instanceof String) str(b, (String) v);
        else if (v instanceof Number || v instanceof Boolean) b.append(v);
        else if (v instanceof Map) {
            b.append('{');
            boolean first = true;
            for (Map.Entry<?, ?> e : ((Map<?, ?>) v).entrySet()) {
                if (!first) b.append(',');
                first = false;
                str(b, String.valueOf(e.getKey()));
                b.append(':');
                write(b, e.getValue());
            }
            b.append('}');
        } else if (v instanceof Iterable) {
            b.append('[');
            boolean first = true;
            for (Object o : (Iterable<?>) v) { if (!first) b.append(','); first = false; write(b, o); }
            b.append(']');
        } else str(b, v.toString());
    }

    private static void str(StringBuilder b, String s) {
        b.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '"' || c == '\\') b.append('\\').append(c);
            else if (c == '\n') b.append("\\n");
            else if (c == '\r') b.append("\\r");
            else if (c == '\t') b.append("\\t");
            else if (c < 0x20) b.append(String.format(Locale.ROOT, "\\u%04x", (int) c));
            else b.append(c);
        }
        b.append('"');
    }

    // ---- The log's size ----

    /** The log's text the app sends at most (the site inflates up to 64 MiB and refuses more), and its gzip body at most (the site takes 20 MB) */
    static final long LOG_UNPACKED_MAX = 48L << 20, LOG_GZ_MAX = 19_000_000L;

    /** The text cap for another try when the gzip came out at gzBytes from cap: scaled down with a tenth to spare */
    static long logCap(long cap, long gzBytes) { return gzBytes <= LOG_GZ_MAX ? cap : Math.max(1L << 20, (long) (cap * 0.9 * LOG_GZ_MAX / gzBytes)); }

    // ---- The site's lists (GET /api/v1/options) ----

    /**
     * The site's choices from its options answer: {kinds, whens, oftens, regressions, the rating labels by value 1 to 3}; null when the answer does not
     * read (the bundled copy is used then)
     */
    static String[][] options(Object answer) {
        if (!(answer instanceof Map)) return null;
        Map<?, ?> m = (Map<?, ?>) answer;
        String[][] out = new String[5][];
        String[] keys = {"kinds", "whens", "oftens", "regressions"};
        for (int i = 0; i < keys.length; i++) {
            Object v = m.get(keys[i]);
            if (!(v instanceof java.util.List) || ((java.util.List<?>) v).isEmpty()) return null;
            java.util.List<?> l = (java.util.List<?>) v;
            out[i] = new String[l.size()];
            for (int k = 0; k < l.size(); k++) {
                if (!(l.get(k) instanceof String) || ((String) l.get(k)).isEmpty()) return null;
                out[i][k] = (String) l.get(k);
            }
        }
        out[4] = new String[3];
        Object r = m.get("ratings");
        if (!(r instanceof java.util.List)) return null;
        for (Object o : (java.util.List<?>) r) {
            if (!(o instanceof Map)) return null;
            Object v = ((Map<?, ?>) o).get("value"), label = ((Map<?, ?>) o).get("label");
            if (!(v instanceof Number) || !(label instanceof String)) return null;
            int n = ((Number) v).intValue();
            if (n >= 1 && n <= 3) out[4][n - 1] = (String) label;
        }
        for (String l : out[4]) if (l == null) return null;
        return out;
    }

    // ---- My reports: badges (GET /api/v1/me), what changed (GET /api/v1/me/reports), retests (GET /api/v1/me/retests) ----

    /** The badges of the /me answer as words for people ("verified_tester" is "Verified tester"); a value that is no plain word is left out */
    static java.util.List<String> badges(Object list) {
        java.util.List<String> out = new java.util.ArrayList<>();
        if (!(list instanceof java.util.List)) return out;
        for (Object o : (java.util.List<?>) list) {
            if (!(o instanceof String) || !((String) o).matches("[a-z0-9][a-z0-9_-]{0,31}") || out.size() >= 16) continue;
            String w = ((String) o).replace('_', ' ');
            out.add(Character.toUpperCase(w.charAt(0)) + w.substring(1));
        }
        return out;
    }

    private static String str(Object m, String k) { Object v = m instanceof Map ? ((Map<?, ?>) m).get(k) : null; return v == null ? "" : String.valueOf(v); }

    /** The strings of a JSON list (anything else left out) */
    static java.util.List<String> strings(Object list) {
        java.util.List<String> out = new java.util.ArrayList<>();
        if (list instanceof java.util.List) for (Object o : (java.util.List<?>) list) if (o instanceof String) out.add((String) o);
        return out;
    }

    /**
     * What a notice is about, per report id of the reports answer: [game, review label, the versions it is fixed in, the count of replies not by the player].
     * Kept after each check and compared by {@link #changes}
     */
    static Map<String, Object> marks(Object answer) {
        Map<String, Object> out = new TreeMap<>();
        Object list = answer instanceof Map ? ((Map<?, ?>) answer).get("reports") : null;
        if (!(list instanceof java.util.List)) return out;
        for (Object r : (java.util.List<?>) list) {
            String id = str(r, "id");
            if (!id.matches("\\d{1,18}")) continue;
            int replies = 0;
            Object rs = ((Map<?, ?>) r).get("replies");
            if (rs instanceof java.util.List) for (Object x : (java.util.List<?>) rs) if (!Boolean.TRUE.equals(x instanceof Map ? ((Map<?, ?>) x).get("mine") : null)) replies++;
            Object st = ((Map<?, ?>) r).get("status");
            out.put(id, java.util.Arrays.asList(str(r, "game"), str(r, "review_label"), String.join(", ", strings(st instanceof Map ? ((Map<?, ?>) st).get("fixed_in") : null)), (long) replies));
        }
        return out;
    }

    /**
     * The lines of a notice: for each report in both checks, a new reply, a new review and new fixed-in versions. A report the player sent since is no news;
     * no earlier check (seen null) means none: the first check only takes note
     */
    static java.util.List<String> changes(Object seen, Map<String, Object> now) {
        java.util.List<String> out = new java.util.ArrayList<>();
        if (!(seen instanceof Map)) return out;
        for (Map.Entry<String, Object> e : now.entrySet()) {
            Object was = ((Map<?, ?>) seen).get(e.getKey());
            if (!(was instanceof java.util.List) || ((java.util.List<?>) was).size() != 4) continue;
            java.util.List<?> a = (java.util.List<?>) was, b = (java.util.List<?>) e.getValue();
            String game = String.valueOf(b.get(0)).isEmpty() ? "Report " + e.getKey() : String.valueOf(b.get(0));
            if (((Number) b.get(3)).longValue() > (a.get(3) instanceof Number ? ((Number) a.get(3)).longValue() : 0)) out.add(game + ": a new reply");
            if (!b.get(1).equals(a.get(1)) && !String.valueOf(b.get(1)).isEmpty()) out.add(game + ": " + b.get(1));
            if (!b.get(2).equals(a.get(2)) && !String.valueOf(b.get(2)).isEmpty()) out.add(game + ": fixed in " + b.get(2));
        }
        return out;
    }

    /**
     * The retests this app may answer: the version it runs is one of the entry's fixed_in, exactly (a test or suffixed build only when the site lists that very
     * string), and the player has not answered it on this phone yet. Each: report_id, title_id, game_name
     */
    static java.util.List<Map<String, String>> retests(Object answer, String appVersion, java.util.Set<String> answered) {
        java.util.List<Map<String, String>> out = new java.util.ArrayList<>();
        Object list = answer instanceof Map ? ((Map<?, ?>) answer).get("retests") : null;
        if (!(list instanceof java.util.List) || appVersion == null || appVersion.isEmpty()) return out;
        for (Object r : (java.util.List<?>) list) {
            String id = str(r, "report_id"), tid = str(r, "title_id");
            if (!id.matches("\\d{1,18}") || !tid.matches("[0-9A-Fa-f]{16}") || answered.contains(id)) continue;
            if (!strings(((Map<?, ?>) r).get("fixed_in")).contains(appVersion)) continue;
            Map<String, String> m = new java.util.LinkedHashMap<>();
            m.put("report_id", id);
            m.put("title_id", tid.toUpperCase(Locale.ROOT));
            m.put("game_name", str(r, "game_name").isEmpty() ? tid.toUpperCase(Locale.ROOT) : str(r, "game_name"));
            out.add(m);
        }
        return out;
    }

    /** The body of POST /api/v1/me/retests/{reportId} */
    static Map<String, Object> retestAnswer(boolean fixed, String appVersion) {
        Map<String, Object> m = new java.util.LinkedHashMap<>();
        m.put("result", fixed ? "fixed" : "broken");
        m.put("app_version", appVersion);
        return m;
    }

    // ---- The log's privacy pass (after LogDigest.redact: paths, long hex) ----

    private static final Pattern EMAIL = Pattern.compile("[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\\.[A-Za-z]{2,}");
    private static final Pattern IPV4 = Pattern.compile("\\b(?:\\d{1,3}\\.){3}\\d{1,3}\\b");
    private static final Pattern SERIAL = Pattern.compile("(?i)(serial(?:no|_number| number)?\\s*[:=]\\s*)\\S+");

    /** E-mail addresses, IPv4 addresses and serial numbers out of one log line */
    static String scrub(String line) {
        String s = EMAIL.matcher(line).replaceAll("<e-mail>");
        s = IPV4.matcher(s).replaceAll("<ip>");
        return SERIAL.matcher(s).replaceAll("$1<serial>");
    }
}
