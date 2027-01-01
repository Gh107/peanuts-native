package dev.peanuts.ui;

/**
 * Which of Home's filter chips show (Library.render and its L/R shoulder keys): a chip only for a state that has games, and no chip row when one state
 * has them all (All would only repeat its number). The Building chip is as before: it shows while something builds, and then the row shows with it.
 * Plain Java, no Android (HomeFiltersJvmTest, tests/test_home_filters.py).
 */
public final class HomeFilters {
    private HomeFilters() {}

    /** View tag set on an ondevice card whose job is done while its pack is not ready. */
    public static final String CARD_STOPPED = "done_not_ready";

    /** Library's filters, in its order */
    static final int ALL = 0, BUILDING = 1, READY = 2, BUILD = 3, NO_PROFILE = 4;

    /** For each filter (by the constants above), whether it has a chip; none at all: Home shows All with no chip row */
    static boolean[] chips(int building, int ready, int toBuild, int noProfile) {
        boolean[] on = new boolean[5];
        int states = (ready > 0 ? 1 : 0) + (toBuild > 0 ? 1 : 0) + (noProfile > 0 ? 1 : 0);
        if (building == 0 && states < 2) return on;
        on[ALL] = true;
        on[BUILDING] = building > 0;
        on[READY] = ready > 0;
        on[BUILD] = toBuild > 0;
        on[NO_PROFILE] = noProfile > 0;
        return on;
    }

    /** The Building tab's words: what builds or waits, or what stopped (failed, or stopped by the player) when nothing does. The tab holds the cards of both */
    static String buildTab(int builds, int stopped) { return builds > stopped ? "Building " + (builds - stopped) : "Stopped " + stopped; }

    /** Whether a progress card's tag marks a finished job whose pack still needs attention. */
    public static boolean isStoppedCard(Object tag) { return CARD_STOPPED.equals(tag); }

    /** Whether the progress card's primary action stays enabled (including done jobs whose pack is not ready). */
    public static boolean prepareEnabled(String state, boolean apkChanged, boolean ready) {
        return !"done".equals(state) || apkChanged || !ready;
    }

    /** The filter Home shows: the chosen one while it has a chip, else All */
    static int shown(int filter, boolean[] chips) {
        return filter >= 0 && filter < chips.length && chips[filter] ? filter : ALL;
    }

    /** The filter an L/R shoulder press goes to from the one shown (d: -1 or 1), around the chips there are; the same one when there is no other chip */
    static int step(int filter, boolean[] chips, int d) {
        int n = chips.length;
        for (int i = 1; i < n; i++) {
            int f = ((filter + d * i) % n + n) % n;
            if (chips[f]) return f;
        }
        return filter;
    }
}
