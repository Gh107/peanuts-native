package dev.peanuts.ui;

import java.util.LinkedHashMap;
import java.util.List;

/**
 * Home beyond Sort (Library): the "New" mark until a game's first start, and the jump to the next letter (ZL/ZR, the letter rail). Plain Java, no
 * Android, so android/app/src/jvmtest's HomeOrderJvmTest checks it (tests/test_home_more.py).
 */
final class HomeOrder {
    private HomeOrder() {}

    static final long DAY = 24L * 60 * 60 * 1000;
    /** A game is new this long after the library first saw it, until its first start */
    static final long NEW_FOR = 14 * DAY;

    /** New: the library saw it less than NEW_FOR ago and it was never started (lastPlayed 0). added 0: not known yet, not new */
    static boolean isNew(long added, long lastPlayed, long now) {
        return added > 0 && lastPlayed <= 0 && now - added >= 0 && now - added < NEW_FOR;
    }

    // ---- The jump by letter ----

    /** The letter a name files under: its first letter or digit, A to Z upper case; digits and everything else under "#" */
    static String letter(String name) {
        if (name == null) return "#";
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            if (Character.isLetter(c)) {
                String n = java.text.Normalizer.normalize(String.valueOf(c), java.text.Normalizer.Form.NFD);
                char b = Character.toUpperCase(n.charAt(0));
                return b >= 'A' && b <= 'Z' ? String.valueOf(b) : "#";
            }
            if (Character.isDigit(c)) return "#";
        }
        return "#";
    }

    /**
     * Where L2 (dir -1) or R2 (dir 1) goes from the game at index from: the first game of the next letter group in that direction (going back: the start
     * of the group before, or of its own group when from is inside one). -1 when there is none.
     */
    static int jump(List<String> names, int from, int dir) {
        int n = names.size();
        if (n == 0 || from < 0 || from >= n) return -1;
        String here = letter(names.get(from));
        if (dir > 0) {
            for (int i = from + 1; i < n; i++) if (!letter(names.get(i)).equals(here)) return i;
            return -1;
        }
        int start = from;
        while (start > 0 && letter(names.get(start - 1)).equals(here)) start--;
        if (start < from) return start;   // inside a group: to its first game
        if (start == 0) return -1;
        String before = letter(names.get(start - 1));
        int i = start - 1;
        while (i > 0 && letter(names.get(i - 1)).equals(before)) i--;
        return i;
    }

    /** The letters a list has, in its order, each with the index of its first game (the letter rail) */
    static LinkedHashMap<String, Integer> letters(List<String> names) {
        LinkedHashMap<String, Integer> out = new LinkedHashMap<>();
        for (int i = 0; i < names.size(); i++) out.putIfAbsent(letter(names.get(i)), i);
        return out;
    }


}
