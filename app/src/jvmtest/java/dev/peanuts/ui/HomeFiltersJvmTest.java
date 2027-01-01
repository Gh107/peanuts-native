// HomeFilters on the JVM (tests/test_home_filters.py); prints "ok <n>" or exits 1 naming the first case that differs
package dev.peanuts.ui;

import static dev.peanuts.ui.HomeFilters.ALL;
import static dev.peanuts.ui.HomeFilters.BUILD;
import static dev.peanuts.ui.HomeFilters.BUILDING;
import static dev.peanuts.ui.HomeFilters.NO_PROFILE;
import static dev.peanuts.ui.HomeFilters.READY;

/** Home's filter chips: which show for a library, where a chosen filter goes when its chip goes, and where L/R step */
public final class HomeFiltersJvmTest {
    static int n;

    static void check(String what, Object got, Object want) {
        n++;
        if (!String.valueOf(got).equals(String.valueOf(want))) { System.out.println(what + ": got " + got + ", want " + want); System.exit(1); }
    }

    /** The chips as letters in Library's order: A(ll) B(uilding) R(eady) N(eeds a build) U(nsupported); "-" for no chip row */
    static String row(boolean[] on) {
        StringBuilder s = new StringBuilder();
        String letters = "ABRNU";
        for (int f = 0; f < on.length; f++) if (on[f]) s.append(letters.charAt(f));
        return s.length() == 0 ? "-" : s.toString();
    }

    public static void main(String[] args) {
        // building, ready, build needed, Kit required
        check("one builds, two wait", HomeFilters.buildTab(3, 0), "Building 3");
        check("a stopped build is none that builds", HomeFilters.buildTab(3, 1), "Building 2");
        check("only stopped ones", HomeFilters.buildTab(1, 1), "Stopped 1");
        check("every game ready: no row (All 12 and Ready 12 say the same)", row(HomeFilters.chips(0, 12, 0, 0)), "-");
        check("every game needs a build", row(HomeFilters.chips(0, 0, 3, 0)), "-");
        check("every game Kit required", row(HomeFilters.chips(0, 0, 0, 2)), "-");
        check("an empty library", row(HomeFilters.chips(0, 0, 0, 0)), "-");
        check("ready and build needed: no Kit required 0", row(HomeFilters.chips(0, 10, 2, 0)), "ARN");
        check("ready and Kit required: no Build needed 0", row(HomeFilters.chips(0, 10, 0, 1)), "ARU");
        check("all three", row(HomeFilters.chips(0, 1, 1, 1)), "ARNU");
        check("something builds, the rest ready: the row stays with Building", row(HomeFilters.chips(1, 11, 0, 0)), "ABR");
        check("the only game builds: All and Building as before", row(HomeFilters.chips(1, 0, 0, 0)), "AB");
        check("a queue of three", row(HomeFilters.chips(3, 4, 2, 0)), "ABRN");

        // a chosen filter whose chip went: All
        boolean[] readyOnly = HomeFilters.chips(0, 12, 0, 0), mixed = HomeFilters.chips(0, 10, 2, 0);
        check("Build needed chosen, its last game built: All", HomeFilters.shown(BUILD, HomeFilters.chips(0, 12, 0, 0)), ALL);
        check("Ready chosen, still there", HomeFilters.shown(READY, mixed), READY);
        check("Kit required chosen, none left", HomeFilters.shown(NO_PROFILE, mixed), ALL);
        check("Building chosen, the build ended", HomeFilters.shown(BUILDING, mixed), ALL);
        check("no row: All", HomeFilters.shown(READY, readyOnly), ALL);
        check("an unknown filter: All", HomeFilters.shown(9, mixed), ALL);

        // L/R step through the chips there are, around
        check("R from All skips Building", HomeFilters.step(ALL, mixed, 1), READY);
        check("R from Ready", HomeFilters.step(READY, mixed, 1), BUILD);
        check("R from Build needed skips Kit required, around to All", HomeFilters.step(BUILD, mixed, 1), ALL);
        check("L from All, around to Build needed", HomeFilters.step(ALL, mixed, -1), BUILD);
        boolean[] full = HomeFilters.chips(2, 1, 1, 1);
        check("R from All with a build", HomeFilters.step(ALL, full, 1), BUILDING);
        check("L from Building", HomeFilters.step(BUILDING, full, -1), ALL);
        check("R from Kit required", HomeFilters.step(NO_PROFILE, full, 1), ALL);
        check("no row: L/R stay", HomeFilters.step(ALL, readyOnly, 1) + "," + HomeFilters.step(ALL, readyOnly, -1), ALL + "," + ALL);
        check("one build only: R goes to Building and back", HomeFilters.step(HomeFilters.step(ALL, HomeFilters.chips(1, 0, 0, 0), 1), HomeFilters.chips(1, 0, 0, 0), 1), ALL);

        // done-not-ready ondevice card: stays enabled to recover and counts as stopped, not building
        check("stopped card tag matches", HomeFilters.isStoppedCard(HomeFilters.CARD_STOPPED), true);
        check("null tag is not stopped", HomeFilters.isStoppedCard(null), false);
        check("other tag is not stopped", HomeFilters.isStoppedCard("other"), false);
        check("done and not ready enables Prepare again", HomeFilters.prepareEnabled("done", false, false), true);
        check("done and apk changed enables action", HomeFilters.prepareEnabled("done", true, false), true);
        check("done and ready stays disabled", HomeFilters.prepareEnabled("done", false, true), false);
        check("running stays enabled for Pause", HomeFilters.prepareEnabled("running", false, false), true);
        check("failed stays enabled for Retry", HomeFilters.prepareEnabled("failed", false, false), true);
        check("done-not-ready card alone shows Stopped 1", HomeFilters.buildTab(1, HomeFilters.isStoppedCard(HomeFilters.CARD_STOPPED) ? 1 : 0), "Stopped 1");
        check("done-not-ready card beside queued item shows Building 1", HomeFilters.buildTab(2, HomeFilters.isStoppedCard(HomeFilters.CARD_STOPPED) ? 1 : 0), "Building 1");

        System.out.println("ok " + n);
    }
}
