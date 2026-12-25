package dev.peanuts.ui;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** KitBuilds on the JVM (tests/test_game_search.py) */
public final class KitBuildsJvmTest {
    private static int checks;

    private static void eq(Object got, Object want) {
        checks++;
        if (!got.equals(want)) throw new AssertionError("got " + got + ", want " + want);
    }

    public static void main(String[] args) {
        List<String> v = new ArrayList<>(Arrays.asList("4.0.0"));
        List<Long> n = new ArrayList<>(Arrays.asList(786432L));
        KitBuilds.add(v, n, Arrays.asList("1.0.0", "4.0.0"));   // a version both name keeps its number
        eq(v, Arrays.asList("4.0.0", "1.0.0"));
        eq(n, Arrays.asList(786432L, KitBuilds.UNKNOWN));
        v = new ArrayList<>();
        n = new ArrayList<>();
        KitBuilds.add(v, n, Arrays.asList("1.9", "1.10", "1.3.0.0"));   // a game only the feed has
        eq(v, Arrays.asList("1.10", "1.9", "1.3.0.0"));
        v = new ArrayList<>(Arrays.asList("v458752"));
        n = new ArrayList<>(Arrays.asList(458752L));
        KitBuilds.add(v, n, Arrays.asList("?", "(v458752)"));   // no version for players
        eq(v, Arrays.asList("v458752"));
        eq(n.size(), 1);
        v = new ArrayList<>(Arrays.asList(""));   // the base game without a version
        n = new ArrayList<>(Arrays.asList(0L));
        KitBuilds.add(v, n, Arrays.asList("1.0.1"));
        eq(v, Arrays.asList("1.0.1", ""));
        System.out.println("ok " + checks);
    }
}
