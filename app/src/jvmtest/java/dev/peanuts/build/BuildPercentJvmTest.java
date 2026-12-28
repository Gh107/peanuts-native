// the build's percent by time (BuildPercent) on the JVM; tests/test_build_percent.py compiles and runs it
package dev.peanuts.build;

import java.util.ArrayList;
import java.util.List;

/**
 * The percent without a phone (prints "ok" or throws). Builds are played second by second as Prepare and the build service
 * report them, and every one is checked to never go back, never move more than MAX_STEP a second and stay below 100 until it is done:
 * <ul>
 * <li>a long shaders step (Super Mario Odyssey's 27,984 shaders, and a game of 6,800): the first three steps end with a small percent, the translation
 *     carries the bar, its middle is near the middle of the build's time;</li>
 * <li>an import and a companion; a shader rate slower than planned (the bar holds, then goes on), one much faster (the bar catches up without a leap);</li>
 * <li>a heat pause (the bar stays), a resumed build (it starts where its done steps put it), the run-time shaders' second run from the split;</li>
 * <li>a rewrite beside the split and the shaders (only the time the build waits for it counts), and a real build on an AYN Thor replayed;</li>
 * <li>times passed in (a history of this phone's builds): the plan takes them, and the bar shows the real share of the time from the start;</li>
 * <li>each part's own percent beside the bar, and the seconds each part ran.</li>
 * </ul>
 */
public final class BuildPercentJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static void same(Object want, Object got, String what) {
        if (want == null ? got != null : !want.equals(got)) throw new AssertionError(what + ": want <" + want + ">, got <" + got + ">");
    }

    public static void main(String[] args) {
        fractions();
        longShaders();
        smallerGame();
        importAndCompanion();
        slowerRate();
        fasterRate();
        heatPause();
        resumed();
        runtimeShaders();
        beside();
        thor();
        passedIn();
        steps();
        splitScansAgain();
        startsOver();
        System.out.println("ok");
    }

    /** One build as its reports come, a second apart: every percent is checked as it comes */
    private static final class Sim {
        final BuildPercent b;
        final String[] st = {"pending", "pending", "pending", "pending", "pending"};
        final long[] done = new long[5], total = new long[5];
        String stage = "";
        long eta = -1, now = 1_000_000;
        int step = 0, last = -1;
        boolean running = true;
        final List<Integer> seen = new ArrayList<>();

        Sim(BuildPercent b) { this.b = b; }

        int took(int p) {
            check(p >= 0 && p <= 99, "below 100 until done: " + p);
            if (last >= 0) {
                check(p >= last, "never back: " + last + " -> " + p + " at " + seen.size() + " s");
                check(p - last <= Math.ceil(BuildPercent.MAX_STEP * 100) + 1, "no leap: " + last + " -> " + p + " at " + seen.size() + " s");
            }
            last = p;
            seen.add(p);
            return p;
        }

        int report() { return took(b.job(step, st, done, total, stage, eta, running, now)); }

        /** s seconds of the job as it is now, one report a second */
        int run(int s) { int p = last; for (int i = 0; i < s; i++) { now += 1000; p = report(); } return p; }

        /** step k counts from 0 to n over s seconds, then is done */
        int stepOver(int k, long n, int s) {
            step = k;
            st[k] = "running";
            total[k] = n;
            for (int i = 1; i <= s; i++) { now += 1000; done[k] = n * i / s; report(); }
            st[k] = "done";
            now += 1000;
            return report();
        }

        /** the shaders step: n shaders over s seconds, the packer's rate known after 15 s, then the library over lib seconds */
        int shaders(long n, int s, int lib) {
            step = 3;
            st[3] = "running";
            stage = "translate";
            total[3] = n;
            for (int i = 1; i <= s; i++) {
                now += 1000;
                done[3] = n * i / s;
                eta = i >= 15 ? s - i : -1;
                report();
            }
            stage = "library";
            eta = -1;
            total[3] = 10;
            for (int i = 0; i <= 10; i++) { done[3] = i; now += lib * 100L; report(); }
            st[3] = "done";
            stage = "done";
            now += 1000;
            return report();
        }
    }

    private static void fractions() {
        same(0.5, BuildPercent.fraction(BuildPercent.SPLIT, 50, 100, ""), "a count's share");
        same(0.0, BuildPercent.fraction(BuildPercent.SPLIT, 5, 0, ""), "no total, no share");
        check(Math.abs(BuildPercent.fraction(BuildPercent.SHADERS, 100, 100, "translate") - 0.95) < 1e-9, "the translation is the shaders step but its library");
        check(BuildPercent.fraction(BuildPercent.SHADERS, 0, 10, "library") >= BuildPercent.fraction(BuildPercent.SHADERS, 100, 100, "translate"), "the library goes on from there");
        same(0.0, BuildPercent.fraction(BuildPercent.SHADERS, 50, 100, "keep"), "the shaders a delta keeps: no share known");
        double a = 0;
        for (String w : new String[] {"download", "verify", "extract"}) for (int d = 0; d <= 10; d++) {
            double c = BuildPercent.companionFraction(w, d, 10);
            check(c >= a - 1e-9, "the companion's stages never go back: " + w + " " + d);
            a = c;
        }
        same(1.0, BuildPercent.companionFraction("extract", 10, 10), "the companion's end");
    }

    /**
     * Super Mario Odyssey from its .nup on a phone slower than the plan (43 ms a shader): the profile's 27,984 shaders made in 20 minutes, the first three
     * steps in 2 minutes, 9 % of the time. Before, the bar was at 72 % when the shaders began (45 % for the import, 27 for three of Prepare's five steps)
     */
    private static void longShaders() {
        BuildPercent b = new BuildPercent(null, 27_984, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));   // a .nup: nothing to import
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 90);
        int three = s.stepOver(2, 158_000, 30);
        check(three <= 20, "after the first three steps the bar is small: " + three + " %");
        int mid = 0;
        s.step = 3;
        s.st[3] = "running";
        s.stage = "translate";
        s.total[3] = 27_984;
        for (int i = 1; i <= 1200; i++) {
            s.now += 1000;
            s.done[3] = 27_984L * i / 1200;
            s.eta = i >= 15 ? 1200 - i : -1;
            int p = s.report();
            if (i == 600) mid = p;
        }
        // the build's time is 3 + 90 + 30 + 1200 + 60 + 10 s: half of the translation is at about 55 % of it
        check(mid >= 45 && mid <= 62, "the middle of the translation is near the middle of the build: " + mid + " %");
        check(s.last >= 88, "the translation carries the bar: " + s.last + " % at its end");
        s.stage = "library";
        s.eta = -1;
        s.total[3] = 10;
        for (int i = 0; i <= 10; i++) { s.done[3] = i; s.now += 6000; s.report(); }
        s.st[3] = "done";
        s.stage = "done";
        s.stepOver(4, 1, 10);
        int end = s.took(b.prepared(s.now));
        check(end >= 95, "the end of the pack is the end of the bar: " + end + " %");
        same(100, b.done(), "done");
        System.err.println("SMO 27,984 shaders: after three steps " + three + " %, half the translation " + mid + " %, the pack's end " + end + " %");
    }

    /** A game of 6,800 shaders in 6 minutes on a phone much slower than the plan, its first three steps in a minute (14 % of the time): under a third after them */
    private static void smallerGame() {
        BuildPercent b = new BuildPercent(null, 6_800, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 2);
        s.stepOver(1, 2, 40);
        int three = s.stepOver(2, 60_000, 18);
        check(three <= 33, "6,800 shaders: after the first three steps " + three + " %");
        int end = s.shaders(6_800, 360, 20);
        check(end >= 85, "6,800 shaders: the shaders step's end " + end + " %");
        System.err.println("6,800 shaders: after three steps " + three + " %, the shaders' end " + end + " %");
    }

    /** An NSP of 6 GB imported in 20 s, then the build, then the companion: the import a small part, the companion's stages never back */
    private static void importAndCompanion() {
        BuildPercent b = new BuildPercent(null, 9_766, true);
        Sim s = new Sim(b);
        b.importSize(6L << 30);
        for (int i = 0; i <= 20; i++) { s.took(b.at(BuildPercent.IMPORT, i / 20.0, s.now)); s.now += 1000; }
        int imported = s.took(b.finish(BuildPercent.IMPORT, s.now));
        check(imported <= 5, "a 20 s import of a 12-minute build: " + imported + " %");
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 120);
        s.stepOver(2, 100_000, 40);
        s.shaders(9_766, 300, 10);
        s.stepOver(4, 1, 6);
        int ready = s.took(b.prepared(s.now));
        for (String w : new String[] {"download", "verify", "extract"}) for (int d = 0; d <= 4; d++) {
            s.now += 500;
            s.took(b.at(BuildPercent.COMPANION, BuildPercent.companionFraction(w, d, 4), s.now));
        }
        int end = s.took(b.finish(BuildPercent.COMPANION, s.now));
        check(end >= ready, "the companion's install goes on from the pack's end");
        same(100, b.done(), "done");
    }

    /** The packer's rate says the shaders take 40 minutes, not the planned 21: the bar holds back and then goes on with the clock, never back */
    private static void slowerRate() {
        BuildPercent b = new BuildPercent(null, 27_984, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 60);
        s.stepOver(2, 100_000, 30);
        int start = s.last;
        s.shaders(27_984, 2400, 60);
        check(s.seen.get(s.seen.size() - 1) > start + 60, "it went on");
        // half way through the 40 minutes, the bar is near half the build's time (93 + 2400 + 60 + pack): not stuck, not run ahead
        int half = s.seen.get(s.seen.size() - 1 - 12 - 1200);
        check(half >= 35 && half <= 62, "half way through a slow translation: " + half + " %");
    }

    /** A delta keeps most shaders (the tool makes 300, not 27,984): the bar catches up over seconds, without a leap */
    private static void fasterRate() {
        BuildPercent b = new BuildPercent(null, 27_984, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 60);
        int split = s.stepOver(2, 100_000, 30);
        s.step = 3;
        s.st[3] = "running";
        s.stage = "keep";
        s.total[3] = 27_684;
        for (int i = 1; i <= 10; i++) { s.done[3] = 27_684L * i / 10; s.now += 1000; s.report(); }
        s.stage = "translate";
        s.total[3] = 300;
        for (int i = 1; i <= 20; i++) { s.done[3] = 15L * i; s.eta = i >= 15 ? 20 - i : -1; s.now += 1000; s.report(); }
        s.stage = "library";
        s.eta = -1;
        s.total[3] = 10;
        for (int i = 0; i <= 10; i++) { s.done[3] = i; s.now += 500; s.report(); }
        s.st[3] = "done";
        s.stage = "done";
        int pack = s.stepOver(4, 1, 8);
        check(pack > split + 30, "a quick shaders step moves the bar on: " + split + " -> " + pack + " %");
    }

    /** A heat pause in the shaders step: the bar stays while the packer waits, and goes on after */
    private static void heatPause() {
        BuildPercent b = new BuildPercent(null, 10_000, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 60);
        s.stepOver(2, 100_000, 30);
        s.step = 3;
        s.st[3] = "running";
        s.stage = "translate";
        s.total[3] = 10_000;
        for (int i = 1; i <= 120; i++) { s.done[3] = 20L * i; s.eta = i >= 15 ? 500 - i : -1; s.now += 1000; s.report(); }
        int before = s.last;
        s.running = false;
        s.st[3] = "pending";   // the packer's pause leaves the step pending
        s.run(300);
        same(before, s.last, "the bar stays in a heat pause");
        s.running = true;
        s.st[3] = "running";
        for (int i = 121; i <= 200; i++) { s.done[3] = 20L * i; s.eta = 500 - i; s.now += 1000; s.report(); }
        check(s.last > before, "and goes on after it");
    }

    /** A build resumed in its pack step: its shaders were made before this run, so the bar starts near the end, not at 0 */
    private static void resumed() {
        BuildPercent b = new BuildPercent(null, 27_984, false);
        b.before(new String[] {"done", "done", "done", "done", "pending"});
        Sim s = new Sim(b);
        s.st[0] = s.st[1] = s.st[2] = s.st[3] = "done";
        s.step = 4;
        int first = s.run(1);
        check(first >= 90, "a build resumed in its pack starts near its end: " + first + " %");
        s.stepOver(4, 1, 8);
        // and one resumed in the middle of its shaders: the count done before counts
        BuildPercent m = new BuildPercent(null, 10_000, false);
        m.before(new String[] {"done", "done", "done", "pending", "pending"});
        Sim t = new Sim(m);
        t.st[0] = t.st[1] = t.st[2] = "done";
        t.took(m.hold(t.now));   // Prepare waits for the packer: the steps done before already count
        check(t.last >= 25, "the steps done before count at once: " + t.last + " %");
        t.last = -1;   // the shaders step's count comes with the packer's first report: the bar's start, not a leap
        t.step = 3;
        t.st[3] = "running";
        t.stage = "translate";
        t.total[3] = 10_000;
        t.done[3] = 5_000;
        int at = t.run(1);
        check(at >= 40 && at <= 75, "a build resumed half way through its shaders: " + at + " %");
    }

    /** The split scans twice, then every file; a finished first scan is not a finished step, so the bar stays low for the shaders to come */
    private static void splitScansAgain() {
        BuildPercent b = new BuildPercent(null, 42_847, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 1000, 65);
        s.step = 2;
        s.st[2] = "running";
        for (int n : new int[] {1_442, 1_442, 186_583}) {   // two targeted scans, then every file
            s.total[2] = n;
            int secs = n == 186_583 ? 900 : 20;
            for (int i = 1; i <= secs; i++) { s.now += 1000; s.done[2] = (long) n * i / secs; s.report(); }
        }
        check(s.last <= 65, "the shaders are still to come: " + s.last + " %");
        s.st[2] = "done";
        s.shaders(42_847, 780, 10);
    }

    /** The job fails after its split and runs again from there: the bar goes back once, to what is planned, then moves on */
    private static void startsOver() {
        BuildPercent b = new BuildPercent(null, 1_000, false);   // planned far too short: the bar is near its end
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 1000, 65);
        s.stepOver(2, 186_583, 1200);
        int before = s.last;
        s.now += 1000;
        same(before, s.took(b.startOver(s.now)), "it stays until the job works again");
        s.st[2] = "running";
        s.done[2] = 0;
        s.stage = "translate";
        s.step = 3;
        s.st[2] = "done";
        s.st[3] = "running";
        s.total[3] = 42_847;
        s.eta = 780;
        s.now += 1000;
        int after = b.job(s.step, s.st, s.done, s.total, s.stage, s.eta, true, s.now);
        check(after < before, "back to the plan: " + before + " -> " + after);
        s.last = after;
        int end = s.shaders(42_847, 780, 10);
        check(end > after + 20, "and it moves on: " + after + " -> " + end);
    }

    /** The run-time shaders: the game is started once, then the job runs again from its split; the bar slows down but never goes back to 45 */
    private static void runtimeShaders() {
        BuildPercent b = new BuildPercent(null, 1_400, true);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 60);
        s.stepOver(2, 100_000, 30);
        s.shaders(1_400, 60, 10);
        s.stepOver(4, 1, 5);
        int first = s.took(b.prepared(s.now));
        for (int i = 0; i <= 30; i++) { s.now += 1000; s.took(b.at(BuildPercent.CAPTURE, i / 30.0, s.now)); }
        s.took(b.finish(BuildPercent.CAPTURE, s.now));
        s.st[2] = s.st[3] = s.st[4] = "pending";
        s.done[2] = s.done[3] = s.done[4] = 0;
        s.stage = "";
        s.run(1);
        check(s.last >= first, "the second run does not take the bar back");
        s.stepOver(2, 100_000, 20);
        s.shaders(9, 5, 5);
        s.stepOver(4, 1, 5);
        s.took(b.prepared(s.now));
        s.took(b.skip(BuildPercent.COMPANION, s.now));
    }

    /**
     * A rewrite beside the split and the shaders (a 16 GB phone): the job goes on to the split while the rewrite still runs. It adds only the time it takes
     * past them, so the bar is not held back at the shaders' end; the seconds each part ran count the rewrite's own time beside the others too
     */
    private static void beside() {
        BuildPercent b = new BuildPercent(null, 9_766, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.step = 1;
        s.st[1] = "running";
        s.total[1] = 2;
        s.run(2);
        int split = s.stepOver(2, 100_000, 40);   // the rewrite stays running beside it
        check(split >= 10 && split <= 30, "the split's end with the rewrite beside near its real share, 20 %: " + split + " %");
        int shaders = s.shaders(9_766, 150, 10);
        check(shaders >= 85, "the rewrite beside does not hold the bar back at the shaders' end: " + shaders + " %");
        s.step = 1;   // the split and the shaders are done, the job waits for the rewrite
        s.run(20);
        s.st[1] = "done";
        s.done[1] = 2;
        s.run(1);
        s.stepOver(4, 1, 6);
        s.took(b.prepared(s.now));
        double rewrite = b.seconds(BuildPercent.REWRITE);
        check(rewrite >= 220 && rewrite <= 230, "the rewrite's own time, beside the others too: " + rewrite);
        double own = b.seconds(BuildPercent.SPLIT);
        check(own >= 40 && own <= 42, "the split its own 41 s: " + own);
    }

    /**
     * Tomodachi Life on an AYN Thor (2026-11-28, the real engine): the import 10 s, the rewrite beside the split and the shaders from 17 s, its count at 1000
     * of 1000 at 66 s but joined only after the shaders, the split 18-37 s, 14,469 shaders 37-99 s, the library to 105 s, the pack to 116 s. The bar is near the
     * real share of the time when the shaders end, below it (not above) when they begin, and the pack does not rush it to the end
     */
    private static void thor() {
        BuildPercent b = new BuildPercent(null, 14_469, false);
        Sim s = new Sim(b);
        b.importSize(6_300_000_000L);
        for (int t = 0; t < 10; t++) { s.took(b.at(BuildPercent.IMPORT, t / 10.0, s.now)); s.now += 1000; }
        s.took(b.finish(BuildPercent.IMPORT, s.now));
        for (int t = 10; t < 14; t++) { s.now += 1000; s.took(b.hold(s.now)); }   // Prepare checks the .nup and starts the packer
        s.stepOver(0, 1, 3);   // 14-17 s
        s.st[1] = "running";
        s.total[1] = 1000;
        int at = 17;
        int[] split = {18, 37}, translate = {37, 99}, library = {99, 105}, pack = {105, 116};
        int begin = 0, end = 0, packStart = 0;
        for (int t = at + 1; t <= pack[1]; t++) {
            s.now += 1000;
            s.done[1] = Math.min(1000, (t - 17) * 1000L / 49);   // the rewrite's count beside the others
            if (t <= split[0]) s.step = 1;
            else if (t <= split[1]) { s.step = 2; s.st[2] = "running"; s.total[2] = 908; s.done[2] = (t - split[0]) * 908L / (split[1] - split[0]); }
            else if (t <= library[1]) {
                s.st[2] = "done";
                s.step = 3;
                s.st[3] = "running";
                if (t <= translate[1]) {
                    s.stage = "translate";
                    s.total[3] = 14_469;
                    s.done[3] = (t - translate[0]) * 14_469L / (translate[1] - translate[0]);
                    s.eta = t - translate[0] >= 15 ? translate[1] - t : -1;
                } else { s.stage = "library"; s.eta = -1; s.total[3] = 10; s.done[3] = (t - library[0]) * 10L / (library[1] - library[0]); }
            } else {   // the shaders done, the rewrite joined, the pack
                s.st[3] = "done";
                s.stage = "done";
                s.st[1] = "done";
                s.step = 4;
                s.st[4] = "running";
                s.total[4] = 1;
            }
            int p = s.report();
            if (t == translate[0]) begin = p;
            if (t == library[1]) end = p;
            if (t == pack[0] + 1) packStart = p;
        }
        s.st[4] = "done";
        s.now += 1000;
        int last = s.report();
        int done = s.took(b.prepared(s.now));
        System.err.println("Tomodachi on a Thor: shaders begin " + begin + " % (real 32 %), shaders end " + end + " % (real 90 %), pack " + packStart + " -> " + done + " %");
        check(begin >= 5 && begin <= 32, "low, not above the real share, when the shaders begin: " + begin + " %");
        check(end >= 80, "near the real share when the shaders end: " + end + " %");
        check(last - packStart <= 15, "the pack does not rush the bar: " + packStart + " -> " + last + " %");
    }

    /**
     * Times passed in (a history of this phone's builds): the plan takes them where they are good and the fallback elsewhere, and a build that takes
     * those times shows the real share of its time from the start
     */
    private static void passedIn() {
        double[] t = new double[BuildPercent.NAMES.length];
        java.util.Arrays.fill(t, Double.NaN);
        t[BuildPercent.IDENTIFY] = 3;
        t[BuildPercent.REWRITE] = 81;
        t[BuildPercent.SPLIT] = 21;
        t[BuildPercent.SHADERS] = 0.0211;   // a shader, its share of the library in it
        t[BuildPercent.PACK] = -2;   // nonsense: the fallback
        BuildPercent b = new BuildPercent(t, 10_000, false);
        t[BuildPercent.REWRITE] = 999;   // the caller's array changing later changes nothing
        check(Math.abs(b.plan(BuildPercent.REWRITE) - 81) < 1e-9, "the rewrite's time passed in");
        check(Math.abs(b.plan(BuildPercent.SHADERS) - 211) < 1e-6, "the shaders by the rate passed in, the library in it");
        same(BuildPercent.FALLBACK[BuildPercent.PACK], b.plan(BuildPercent.PACK), "a time that is no time: the fallback");
        same(BuildPercent.FALLBACK[BuildPercent.COMPANION], new BuildPercent(new double[] {1, 2}, 0, true).plan(BuildPercent.COMPANION), "a part the array does not reach: the fallback");
        same(BuildPercent.FALLBACK[BuildPercent.REWRITE], new BuildPercent(null, 0, false).plan(BuildPercent.REWRITE), "no times: the fallback");
        // a build that takes those times: 3 + 1, 80 + 1, 20 + 1, 200 + 11 + 1, 10 + 1 s; after the split 106 of 329 s, a third
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        s.stepOver(0, 1, 3);
        s.stepOver(1, 2, 80);
        int split = s.stepOver(2, 100_000, 20);
        System.err.println("times passed in: after the split " + split + " %, real share 32 %");
        check(split >= 29 && split <= 35, "with this phone's times the first three steps are their real share: " + split + " %");
        s.shaders(10_000, 200, 10);
        check(s.last >= 92, "and the shaders theirs: " + s.last + " %");
        // the seconds each part ran, for that history
        check(Math.abs(b.seconds(BuildPercent.REWRITE) - 81) <= 1, "the rewrite ran 81 s: " + b.seconds(BuildPercent.REWRITE));
        check(Math.abs(b.seconds(BuildPercent.SHADERS) - 212) <= 1, "the shaders 212 s: " + b.seconds(BuildPercent.SHADERS));
        same(0.0, b.seconds(BuildPercent.IMPORT), "no import");
        // a build with mods plans its shaders as a copy of the normal build's library
        same(BuildPercent.COPY_S, BuildPercent.prepareOnly().plan(BuildPercent.SHADERS), "a build with mods copies its shader library");
    }

    /** Each part's own percent beside the bar (the Builds page): 0 before, its share while it runs, never back, 100 when done, -1 for a part not in the build */
    private static void steps() {
        BuildPercent b = new BuildPercent(null, 10_000, false);
        Sim s = new Sim(b);
        s.took(b.skip(BuildPercent.IMPORT, s.now));
        same(-1, b.stepPercent(BuildPercent.IMPORT), "no import in this build");
        same(-1, b.stepPercent(BuildPercent.COMPANION), "no companion chosen");
        same(0, b.stepPercent(BuildPercent.SHADERS), "the shaders before they run");
        s.stepOver(0, 1, 3);
        same(100, b.stepPercent(BuildPercent.IDENTIFY), "a step done");
        s.step = 1;
        s.st[1] = "running";
        s.total[1] = 2;
        int last = 0;
        for (int i = 1; i <= 60; i++) {
            s.now += 1000;
            s.done[1] = i < 30 ? 0 : 1;
            s.report();
            int p = b.stepPercent(BuildPercent.REWRITE);
            check(p >= last && p <= 99, "the rewrite's own percent never back, below 100: " + last + " -> " + p);
            last = p;
        }
        check(last >= 40, "the rewrite half done by its count: " + last + " %");
        s.st[1] = "done";
        s.run(1);
        s.stepOver(2, 100_000, 20);
        s.step = 3;
        s.st[3] = "running";
        s.stage = "translate";
        s.total[3] = 10_000;
        int mid = 0, bar = 0;
        last = 0;
        for (int i = 1; i <= 200; i++) {
            s.now += 1000;
            s.done[3] = 50L * i;
            s.eta = i >= 15 ? 200 - i : -1;
            s.report();
            int p = b.stepPercent(BuildPercent.SHADERS);
            check(p >= last && p <= 99, "the shaders' own percent never back, below 100: " + last + " -> " + p);
            last = p;
            if (i == 100) { mid = p; bar = s.last; }
        }
        check(mid >= 45 && mid <= 55, "half the shaders made is about half of their step: " + mid + " %");
        check(bar > mid + 5, "the bar, with the steps before, ahead of the shaders' own percent: " + bar + " % and " + mid + " %");
        System.err.println("half the shaders: the bar " + bar + " %, the shaders step " + mid + " %");
    }
}
