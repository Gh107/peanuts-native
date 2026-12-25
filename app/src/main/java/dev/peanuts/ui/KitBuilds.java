package dev.peanuts.ui;

import java.util.Collection;
import java.util.List;

/**
 * The game versions a build kit of the feed names, put among those the app's own list has of the game. The feed says a version as the game shows it, never its
 * update's number, so a version only the feed has gets the number UNKNOWN. Plain Java, no Android: tests/test_game_search.py runs KitBuildsJvmTest on it.
 */
final class KitBuilds {
    private KitBuilds() {}

    static final long UNKNOWN = -1;

    /** Adds the kit's versions the lists do not have, newest first. A kit without a version for players ("?", "(v458752)") adds nothing */
    static void add(List<String> versions, List<Long> numbers, Collection<String> kit) {
        for (String v : kit) {
            if (!v.matches("\\d[\\w.]*") || versions.contains(v)) continue;
            int at = 0;
            while (at < versions.size() && compare(versions.get(at), v) > 0) at++;
            versions.add(at, v);
            numbers.add(at, UNKNOWN);
        }
    }

    /** By their numbers, part by part: 1.10 is newer than 1.9 */
    static int compare(String a, String b) {
        String[] x = a.split("\\D+"), y = b.split("\\D+");
        for (int i = 0; i < Math.max(x.length, y.length); i++) {
            java.math.BigInteger p = part(x, i), q = part(y, i);
            if (!p.equals(q)) return p.compareTo(q);
        }
        return 0;
    }

    private static java.math.BigInteger part(String[] s, int i) { return i < s.length && !s[i].isEmpty() ? new java.math.BigInteger(s[i]) : java.math.BigInteger.ZERO; }
}
