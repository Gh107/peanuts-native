package dev.peanuts.ui;

import java.text.Normalizer;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The search of Settings › About › Games, over the game catalog (release/games.json). A player searches with the name on their file, a part of it, the short
 * name a forum uses or the title ID their dump tool printed, so every one of those finds the game:
 * <ul>
 * <li>the name: every word of the query starts a word of the name or is in it, in any order; case, accents and punctuation do not matter;</li>
 * <li>a short name: the initials of the name or of its parts around a colon (SMO, BotW, MK8D, FFVII and FF7), and the names games.tsv's also known as
 *     column gives (FE3H);</li>
 * <li>a title ID: a game's own, its update's (the game's with 800 at the end) or a DLC's (the next 1000 and a number), whole or the start of one;</li>
 * <li>a file name: its title ID and its version ([v1441792]), so the page can say whether this app builds that version.</li>
 * </ul>
 * The order: a title ID, then names that start with the query, names whose words start with the query's words, short names, then names that hold the query
 * anywhere; each in the catalog's order. Typos (up to two letters off) never mix in: when nothing else is found they come apart, as close matches.
 * Plain Java, no Android: tests/test_game_search.py runs GameSearchJvmTest on it.
 */
public final class GameSearch {
    private GameSearch() {}

    /** A game of the catalog as the search sees it */
    public static final class Game {
        public final String titleId, name;
        public final List<String> aka;   // the names games.tsv's also known as column gives
        public final long[] versions;    // the versions this app builds (the builds' numbers)
        final long id;
        final String folded, compact;
        final String[] words;
        final List<String> shorts;

        public Game(String titleId, String name, List<String> aka, long[] versions) {
            this.titleId = titleId.toUpperCase(Locale.ROOT);
            this.name = name;
            this.aka = aka == null ? Collections.emptyList() : aka;
            this.versions = versions == null ? new long[0] : versions;
            id = parseId(this.titleId);
            folded = fold(name);
            compact = folded.replace(" ", "");
            words = folded.isEmpty() ? new String[0] : folded.split(" ");
            shorts = shortNames(name);
        }

        /** Whether this app builds this version of the game */
        public boolean builds(long version) {
            for (long v : versions) if (v == version) return true;
            return false;
        }
    }

    /** How a game was found: its name, a short name (by), a name it is also known as (by), its title ID, its update's, or a DLC's */
    public enum Why { NAME, SHORT, AKA, ID, UPDATE, DLC }

    public static final class Hit {
        public final Game game;
        public final Why why;
        public final String by;     // SHORT and AKA: the name it was found by, as written
        public final long file;     // the version a file name in the query names ([v1441792]); -1: none
        Hit(Game game, Why why, String by, long file) { this.game = game; this.why = why; this.by = by; this.file = file; }
        @Override public String toString() { return game.name + (why == Why.NAME ? "" : " (" + why + (by == null ? "" : " " + by) + (file < 0 ? "" : " v" + file) + ")"); }
    }

    /** What a query finds: the games, best first, and apart from them the close matches (typos); idUnknown: the query has a title ID no game has */
    public static final class Found {
        public final List<Hit> hits = new ArrayList<>();
        public final List<Game> close = new ArrayList<>();
        public boolean idUnknown;
    }

    private static final Pattern ID = Pattern.compile("(?<![0-9a-f])(0[14][0-9a-f]{14})(?![0-9a-f])");
    private static final Pattern VERSION = Pattern.compile("(?<![a-z0-9])v(\\d{1,10})(?![a-z0-9]|\\.\\d)");
    private static final Pattern ID_START = Pattern.compile("0[14][0-9a-f]{4,13}");
    private static final Pattern ROMAN = Pattern.compile("(X{0,3})(IX|IV|V?I{0,3})");
    private static final int CLOSE_MAX = 5;

    public static Found find(List<Game> games, String query) {
        Found out = new Found();
        String raw = query == null ? "" : query.trim().toLowerCase(Locale.ROOT);
        String q = fold(raw), compact = q.replace(" ", "");
        if (q.isEmpty()) return out;
        Matcher m = ID.matcher(raw);
        if (m.find()) {   // a title ID, alone or in a file name: the game it belongs to, nothing else
            long id = Long.parseUnsignedLong(m.group(1), 16);
            Matcher v = VERSION.matcher(raw);
            long file = v.find() ? Long.parseLong(v.group(1)) : -1;
            for (Game g : games) {
                Why w = id == g.id ? Why.ID : id == (g.id | 0x800) ? Why.UPDATE : (id & ~0xFFFL) == g.id + 0x1000 && (id & 0xFFF) != 0 ? Why.DLC : null;
                if (w != null) out.hits.add(new Hit(g, w, null, file));
            }
            out.idUnknown = out.hits.isEmpty();
            return out;
        }
        String[] words = q.split(" ");
        List<List<Hit>> ranks = new ArrayList<>();
        for (int i = 0; i < 5; i++) ranks.add(new ArrayList<>());
        boolean idStart = ID_START.matcher(compact).matches();
        for (Game g : games) {
            if (idStart && g.titleId.toLowerCase(Locale.ROOT).startsWith(compact)) { ranks.get(0).add(new Hit(g, Why.ID, null, -1)); continue; }
            if (g.folded.startsWith(q)) { ranks.get(1).add(new Hit(g, Why.NAME, null, -1)); continue; }
            if (startsWords(g.words, words)) { ranks.get(2).add(new Hit(g, Why.NAME, null, -1)); continue; }
            Hit s = byShort(g, q, compact, words);
            if (s != null) { ranks.get(3).add(s); continue; }
            if (holds(g.folded, words) || compact.length() >= 3 && g.compact.contains(compact)) ranks.get(4).add(new Hit(g, Why.NAME, null, -1));
        }
        for (List<Hit> r : ranks) out.hits.addAll(r);
        if (out.hits.isEmpty()) close(games, out, words);   // with a game found, near names are noise (SOMNIUM for SMO)
        return out;
    }

    /** Every query word starts a word of the name */
    private static boolean startsWords(String[] name, String[] words) {
        for (String w : words) {
            boolean any = false;
            for (String n : name) if (n.startsWith(w)) { any = true; break; }
            if (!any) return false;
        }
        return true;
    }

    private static boolean holds(String folded, String[] words) {
        for (String w : words) if (!folded.contains(w)) return false;
        return true;
    }

    /** The short name or also known as name the query is (or starts, from three letters on); null: none */
    private static Hit byShort(Game g, String q, String compact, String[] words) {
        for (String s : g.shorts) if (shortMatches(s, compact)) return new Hit(g, Why.SHORT, s, -1);
        for (String a : g.aka) {
            String f = fold(a);
            if (shortMatches(a, compact) || f.startsWith(q) || startsWords(f.split(" "), words)) return new Hit(g, Why.AKA, a, -1);
        }
        return null;
    }

    private static boolean shortMatches(String name, String compact) {
        String s = fold(name).replace(" ", "");
        return s.equals(compact) || compact.length() >= 3 && s.startsWith(compact);
    }

    /** The games not found whose words are each within a typo of the query's words (one letter for words up to four letters, two for longer ones) */
    private static void close(List<Game> games, Found out, String[] words) {
        Set<Game> found = new java.util.HashSet<>();
        for (Hit h : out.hits) found.add(h.game);
        List<long[]> scored = new ArrayList<>();   // {score, index}
        for (int i = 0; i < games.size(); i++) {
            Game g = games.get(i);
            if (found.contains(g)) continue;
            List<String> against = new ArrayList<>();
            Collections.addAll(against, g.words);
            for (String s : g.shorts) against.add(fold(s).replace(" ", ""));
            for (String a : g.aka) against.add(fold(a).replace(" ", ""));
            int score = 0;
            boolean ok = true, typo = false;
            for (String w : words) {
                int best = Integer.MAX_VALUE;
                for (String n : against) {
                    best = Math.min(best, osa(w, n));
                    if (n.length() > w.length()) best = Math.min(best, osa(w, n.substring(0, w.length())));
                }
                int allowed = w.length() < 3 ? 0 : w.length() <= 4 ? 1 : 2;
                if (best > allowed) { ok = false; break; }
                if (best > 0) typo = true;
                score += best;
            }
            if (ok && typo) scored.add(new long[] {score, i});
        }
        scored.sort((x, y) -> x[0] != y[0] ? Long.compare(x[0], y[0]) : Long.compare(x[1], y[1]));
        for (int i = 0; i < scored.size() && i < CLOSE_MAX; i++) out.close.add(games.get((int) scored.get(i)[1]));
    }

    /** The edit distance with swapped neighbours as one edit (optimal string alignment) */
    static int osa(String a, String b) {
        int[][] d = new int[a.length() + 1][b.length() + 1];
        for (int i = 0; i <= a.length(); i++) d[i][0] = i;
        for (int j = 0; j <= b.length(); j++) d[0][j] = j;
        for (int i = 1; i <= a.length(); i++)
            for (int j = 1; j <= b.length(); j++) {
                int cost = a.charAt(i - 1) == b.charAt(j - 1) ? 0 : 1;
                d[i][j] = Math.min(Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1), d[i - 1][j - 1] + cost);
                if (i > 1 && j > 1 && a.charAt(i - 1) == b.charAt(j - 2) && a.charAt(i - 2) == b.charAt(j - 1)) d[i][j] = Math.min(d[i][j], d[i - 2][j - 2] + 1);
            }
        return d[a.length()][b.length()];
    }

    /** Lower case, accents off, apostrophes out, every other mark a space: "Pokémon Legends: Z-A" is "pokemon legends z a" */
    static String fold(String s) {
        String n = Normalizer.normalize(s == null ? "" : s, Normalizer.Form.NFD).replaceAll("(?<=\\p{IsLatin})\\p{M}+", "").toLowerCase(Locale.ROOT);
        n = n.replaceAll("['\u2019`]", "").replace("&", " and ");
        return Normalizer.normalize(n, Normalizer.Form.NFC).replaceAll("[^\\p{L}\\p{N}\\p{M}]+", " ").trim();
    }

    /**
     * The short names a name gives, as written: the initials of the whole name and of each part around a colon or a dash; a word with a number, a Roman
     * numeral and, in a name not all in capitals, a short abbreviation kept whole; a Roman numeral also as its number ("Mario Kart 8 Deluxe": MK8D; "The
     * Legend of Zelda: Breath of the Wild": TLoZBotW, TLoZ, BotW; "FINAL FANTASY VII": FFVII, FF7; "Super Mario RPG": SMRPG). Two letters at least
     */
    static List<String> shortNames(String name) {
        Set<String> out = new LinkedHashSet<>();
        String[] parts = name.split("\\s*[:\u2013\u2014]\\s*|\\s+-\\s+");
        initials(name, out);
        if (parts.length > 1) for (String p : parts) initials(p, out);
        List<String> list = new ArrayList<>();
        for (String s : out) if (s.length() >= 2) list.add(s);
        return list;
    }

    private static void initials(String part, Set<String> out) {
        StringBuilder letters = new StringBuilder(), numbers = new StringBuilder();
        boolean roman = false, mixed = !part.equals(part.toUpperCase(Locale.ROOT));
        for (String w : part.replaceAll("['\u2019]", "").split("[^\\p{L}\\p{N}]+")) {
            if (w.isEmpty()) continue;
            // whole: a word with a number (8, 3D, S2), an abbreviation in a name that is not all capitals (RPG, HD, DX)
            if (w.matches(".*\\d.*") || mixed && w.length() <= 3 && w.length() >= 2 && w.equals(w.toUpperCase(Locale.ROOT)) && roman(w) == 0) {
                letters.append(w); numbers.append(w); continue;
            }
            int r = w.length() > 1 || w.equals("I") || w.equals("V") ? roman(w) : 0;   // a lone X is a letter (Xenoblade Chronicles X)
            if (r > 0) { letters.append(w); numbers.append(r); roman = true; continue; }
            letters.append(w.charAt(0));
            numbers.append(w.charAt(0));
        }
        out.add(letters.toString());
        if (roman) out.add(numbers.toString());
    }

    /** An upper-case Roman numeral's value (I to XXXIX), 0 for any other word */
    private static int roman(String w) {
        if (!ROMAN.matcher(w).matches()) return 0;
        int v = 0, last = 0;
        for (int i = w.length() - 1; i >= 0; i--) {
            int c = w.charAt(i) == 'X' ? 10 : w.charAt(i) == 'V' ? 5 : 1;
            v += c < last ? -c : c;
            last = Math.max(last, c);
        }
        return v;
    }

    private static long parseId(String titleId) {
        try { return Long.parseUnsignedLong(titleId, 16); } catch (NumberFormatException e) { return -1; }
    }
}
