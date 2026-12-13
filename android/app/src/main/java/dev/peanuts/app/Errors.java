package dev.peanuts.app;

import java.util.ArrayList;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The error catalogue, dm/tools/errors.tsv (build.gradle copies it into the APK's assets as digest/errors.tsv): every error a player can be shown, with a stable id,
 * the cause for a developer, the player's sentence and what to do. A row is picked by its regex over one fact line (LogDigest.crashFact / endFact; the first row that
 * matches wins) and its {1}, {2}... are filled from that match. dm/tools/log_digest.py reads the same table (test_android_logdigest.py compares the two). Pure Java.
 */
final class Errors {
    private Errors() {}

    static final String ASSET = "digest/errors.tsv";
    private static final int FLAGS = "The Android Project".equals(System.getProperty("java.vendor")) ? 0 : Pattern.UNICODE_CHARACTER_CLASS;
    private static final Pattern SLOT = Pattern.compile("\\{(\\d)\\}");

    static final class Row {
        final String id, when, cause, player, todo, doc;
        final Pattern rx;
        Row(String id, String when, String cause, String player, String todo, String doc) {
            this.id = id; this.when = when; this.cause = cause; this.player = player; this.todo = todo; this.doc = doc; this.rx = Pattern.compile(when, FLAGS);
        }
    }

    /** A row picked for a fact: its texts filled, the fact, and the technical line (set by the caller) */
    static final class Error {
        final String id, cause, player, todo, doc, fact;
        String tech;
        Error(String id, String cause, String player, String todo, String doc, String fact) {
            this.id = id; this.cause = cause; this.player = player; this.todo = todo; this.doc = doc; this.fact = fact;
        }
    }

    /** The table's rows: '#' and empty lines skipped, the header must be id when cause player do doc. Throws IllegalArgumentException / PatternSyntaxException */
    static List<Row> table(String text) {
        List<Row> rows = new ArrayList<>();
        boolean header = false;
        int n = 0;
        for (String line : text.split("\n", -1)) {
            n++;
            if (line.isEmpty() || line.startsWith("#")) continue;
            String[] f = line.split("\t", -1);
            if (!header) {
                if (f.length < 6 || !f[0].equals("id") || !f[1].equals("when") || !f[2].equals("cause") || !f[3].equals("player") || !f[4].equals("do") || !f[5].equals("doc"))
                    throw new IllegalArgumentException("line " + n + ": header is not id when cause player do doc");
                header = true;
                continue;
            }
            String[] v = new String[6];
            for (int i = 0; i < 6; i++) v[i] = i < f.length ? f[i] : "";
            rows.add(new Row(v[0], v[1], v[2], v[3], v[4], v[5]));
        }
        return rows;
    }

    /** The first row whose regex is found in the fact, filled; null when none matches */
    /**
     * The fallback rows of a game's end ("killed": Android ended it, "unknown": no reason): ExitNotice's sentence from Android's exit reason says more there (a crash
     * signal other than SIGKILL, a permission change, resource use), so ExitWatch keeps it and leaves the catalogue's words to the digest
     */
    static boolean fallback(String id) { return id.equals("killed") || id.equals("unknown"); }

    static Error match(List<Row> rows, String fact) {
        for (Row r : rows) {
            Matcher m = r.rx.matcher(fact);
            if (m.find()) return new Error(r.id, fill(r.cause, m), fill(r.player, m), fill(r.todo, m), r.doc, fact);
        }
        return null;
    }

    private static String fill(String s, Matcher m) {
        Matcher g = SLOT.matcher(s);
        StringBuffer b = new StringBuffer();
        while (g.find()) {
            int k = g.group(1).charAt(0) - '0';
            String v = k <= m.groupCount() && m.group(k) != null ? m.group(k) : "";
            g.appendReplacement(b, Matcher.quoteReplacement(v));
        }
        g.appendTail(b);
        return b.toString();
    }
}
