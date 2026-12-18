// PEANUTS: the builds that ended (BuildHistory) and the time a build takes here (BuildTime) on the JVM; tests/test_builds_page.py runs it
package dev.peanuts.build;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;

/**
 * Builds › History and the Build area's time, without a phone (one argument, a scratch folder; prints "ok" or throws):
 * <ul>
 * <li>the file: every field read back as written (names with tabs, line breaks and backslashes), newest first, at most KEEP builds;</li>
 * <li>a game built after it stopped: its stopped builds go, its build with mods is apart; Dismiss takes one out;</li>
 * <li>a damaged file: what reads is kept, nothing throws;</li>
 * <li>the estimate: a first guess without builds, this device's own figures once it has some (the shader step by its time a shader, the import by its
 *     bytes), builds with mods left out, the time left inside a step, and the words; the same builds' times in BuildPercent's parts and units.</li>
 * </ul>
 */
public final class BuildHistoryJvmTest {
    private static final String A = "0100152000022000", B = "01006F8002326000";

    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static void same(Object want, Object got, String what) {
        if (want == null ? got != null : !want.equals(got)) throw new AssertionError(what + ": want <" + want + ">, got <" + got + ">");
    }

    private static void near(double want, double got, String what) {
        if (Double.isNaN(got) || Math.abs(want - got) > 1e-6 * Math.max(1, Math.abs(want))) throw new AssertionError(what + ": want <" + want + ">, got <" + got + ">");
    }

    private static File fresh(File root, String name) throws IOException {
        File d = new File(root, name);
        Files.createDirectories(d.toPath());
        File f = new File(d, BuildHistory.FILE);
        Files.deleteIfExists(f.toPath());
        return f;
    }

    private static BuildHistory.Record rec(int id, String titleId, String name, boolean ok, long ended) {
        BuildHistory.Record r = new BuildHistory.Record();
        r.id = id;
        r.batch = 1;
        r.titleId = titleId;
        r.name = name;
        r.result = ok ? BuildHistory.READY : BuildHistory.STOPPED;
        r.started = ended - 60_000;
        r.ended = ended;
        return r;
    }

    public static void main(String[] args) throws Exception {
        File root = new File(args.length > 0 ? args[0] : System.getProperty("java.io.tmpdir"), "build-history-test");
        Files.createDirectories(root.toPath());
        file(root);
        rules(root);
        damaged(root);
        interrupted(root);
        estimate();
        times();
        System.out.println("ok");
    }

    /** Each step's time in one line (the build log's "times:" line, the ready notification, Builds › History): only the steps that were timed, in step order */
    private static void times() {
        BuildHistory.Record r = new BuildHistory.Record();
        same("", r.times(), "no step timed");
        r.ms[BuildHistory.FIND] = 3_118_400;          // 52 min (Pokémon Scarlet's split, 0.2.2.1)
        r.ms[BuildHistory.IMPORT] = 400;              // under a second is a second
        r.ms[BuildHistory.CODE] = 65_000;
        r.ms[BuildHistory.SHADERS] = 3_900_000;
        r.ms[BuildHistory.FINISH] = 40_000;
        same("import 1 s, code 1 min 5 s, split 52 min, shaders 1 h 5 min, pack 40 s", r.times(), "the line");
        same("10 min", BuildHistory.span(599_600), "just under ten minutes rounds to ten");
        same("9 min 59 s", BuildHistory.span(599_000), "under ten minutes keeps its seconds");
        same("2 min", BuildHistory.span(120_000), "whole minutes have no seconds");
        same("1 h", BuildHistory.span(3_600_000), "a whole hour");
        same(BuildHistory.STEPS, BuildHistory.STEP_NAMES.length, "a name for each step");
    }

    /** Stop interrupts the worker, which then adds the stopped build: the file is written all the same (it threw ClosedByInterruptException, and the
     *  history kept only an empty .part file, without "Stopped by you") */
    private static void interrupted(File root) throws IOException {
        File f = fresh(root, "interrupted");
        BuildHistory h = new BuildHistory(f);
        Thread.currentThread().interrupt();
        try {
            h.add(rec(1, A, "Mario Kart", false, 5_000_000));
        } finally {
            Thread.interrupted();
        }
        same(null, h.saveFailed, "written on an interrupted thread");
        same(1, new BuildHistory(f).list().size(), "the stopped build is there after a restart");
    }

    /** Every field comes back from the file as it was written; newest first; the oldest go past KEEP */
    private static void file(File root) throws IOException {
        File f = fresh(root, "file");
        BuildHistory h = new BuildHistory(f);
        BuildHistory.Record r = rec(7, A, "Tab\there, line\nbreak and a back\\slash", false, 5_000_000);
        r.code = BuildListener.OUT_OF_SPACE;
        r.message = "The SD card ran full.\nDetails: ENOSPC";
        r.stage = BuildHistory.SHADERS;
        r.percent = 71;
        r.mods = true;
        r.shaders = 6_800;
        r.importBytes = 7L << 30;
        r.ms[BuildHistory.IMPORT] = 21_000;
        r.ms[BuildHistory.SHADERS] = 402_000;
        h.add(r);
        h.add(rec(8, B, "Kirby", true, 5_100_000));
        BuildHistory again = new BuildHistory(f);
        check(!again.damaged(), "read back cleanly");
        List<BuildHistory.Record> l = again.list();
        same(2, l.size(), "two builds");
        same(B, l.get(0).titleId, "newest first");
        BuildHistory.Record x = l.get(1);
        same(7, x.id, "id");
        same(1, x.batch, "batch");
        same(r.name, x.name, "a name with tabs, line breaks and backslashes");
        same(BuildHistory.STOPPED, x.result, "result");
        same(BuildListener.OUT_OF_SPACE, x.code, "code");
        same(r.message, x.message, "message");
        same(BuildHistory.SHADERS, x.stage, "where it stopped");
        same(71, x.percent, "its percent");
        same(r.started, x.started, "started");
        same(r.ended, x.ended, "ended");
        check(x.mods, "with mods");
        same(6_800, x.shaders, "shaders");
        same(7L << 30, x.importBytes, "import bytes");
        same(21_000L, x.ms[BuildHistory.IMPORT], "import time");
        same(-1L, x.ms[BuildHistory.CODE], "a step not timed");
        same(402_000L, x.ms[BuildHistory.SHADERS], "shader time");
        same(423_000L, x.timed(), "the timed steps");
        same(B, again.last(B).titleId, "a game's newest build");
        check(again.last("0100000000000000") == null, "a game with none");
        for (int k = 0; k < BuildHistory.KEEP + 5; k++) again.add(rec(100 + k, B, "Kirby", true, 6_000_000 + k));
        same(BuildHistory.KEEP, new BuildHistory(f).list().size(), "at most KEEP");
        same(100 + BuildHistory.KEEP + 4, new BuildHistory(f).list().get(0).id, "the newest kept");
    }

    /** A game built after it stopped: its stopped builds go (not its build with mods); Dismiss takes one out */
    private static void rules(File root) throws IOException {
        File f = fresh(root, "rules");
        BuildHistory h = new BuildHistory(f);
        h.add(rec(1, A, "Mario Kart", false, 1_000_000));
        BuildHistory.Record mods = rec(2, A, "Mario Kart", false, 1_100_000);
        mods.mods = true;
        h.add(mods);
        h.add(rec(3, B, "Kirby", false, 1_200_000));
        h.add(rec(4, A, "Mario Kart", true, 1_300_000));
        List<BuildHistory.Record> l = h.list();
        same(3, l.size(), "the stopped build of the game built since went");
        check(l.get(0).ready() && l.get(0).id == 4, "the ready one stays, newest");
        same(B, l.get(1).titleId, "another game's stopped build stays");
        check(l.get(2).mods && l.get(2).stopped(), "its stopped build with mods stays apart");
        check(h.remove(3, 1_200_000), "Dismiss");
        check(!h.remove(3, 1_200_000), "it is gone");
        same(2, new BuildHistory(f).list().size(), "and gone from the file");
        BuildHistory.Record c = rec(5, B, "Kirby", false, 1_400_000);
        c.code = BuildListener.CANCELLED;
        check(c.cancelled() && c.stopped(), "a build stopped by the player");
        h.add(null);
        h.add(new BuildHistory.Record());
        same(2, h.list().size(), "nothing without a title is kept");
    }

    /** A damaged file: what reads is kept, nothing throws */
    private static void damaged(File root) throws IOException {
        File f = fresh(root, "damaged");
        BuildHistory h = new BuildHistory(f);
        h.add(rec(1, A, "Mario Kart", true, 1_000_000));
        h.add(rec(2, B, "Kirby", true, 2_000_000));
        List<String> lines = new ArrayList<>(Files.readAllLines(f.toPath(), StandardCharsets.UTF_8));
        lines.add(2, "not\ta\trecord");
        lines.add("3\t1\t" + A + "\tcut\\");
        Files.write(f.toPath(), lines, StandardCharsets.UTF_8);
        BuildHistory again = new BuildHistory(f);
        check(again.damaged(), "it says so");
        same(2, again.list().size(), "what reads is kept");
        Files.write(f.toPath(), "something else\n".getBytes(StandardCharsets.UTF_8));
        check(new BuildHistory(f).damaged() && new BuildHistory(f).list().isEmpty(), "another file: nothing read");
        check(new BuildHistory(null).list().isEmpty(), "no file");
    }

    /** The estimate: a first guess, then this device's figures; builds with mods left out; the time left; the words */
    private static void estimate() {
        BuildTime.Plan p = new BuildTime.Plan();
        p.importBytes = 7L << 30;
        p.shaders = 10_000;
        p.companion = true;
        BuildTime.Estimate guess = BuildTime.of(new ArrayList<>(), p);
        same(0, guess.from, "no build here yet");
        check(guess.sentence().endsWith(", a first guess"), "said so: " + guess.sentence());
        same(Math.round(BuildTime.SHADER_MS * 10_000), guess.ms[BuildHistory.SHADERS], "the shader step's first guess");
        same(Math.round(7.0 * (1L << 30) / 1e9 * BuildPercent.FALLBACK[BuildPercent.IMPORT] * 1000), guess.ms[BuildHistory.IMPORT], "the import's first guess a GB");
        // one table of first guesses: before this device's first build the page's time is the bar's (BuildPercent's plan of the same build)
        BuildPercent bar = new BuildPercent(null, p.shaders, true);
        bar.importSize(p.importBytes);
        check(Math.abs(guess.total / 1000.0 - bar.secondsLeft()) < 0.01, "the page's first guess is the bar's time left: " + guess.total + " ms, " + bar.secondsLeft() + " s");   // (the page's steps in whole ms)
        near(guess.ms[BuildHistory.CODE] / 1000.0, bar.plan(BuildPercent.IDENTIFY) + bar.plan(BuildPercent.REWRITE), "the code step: identify and rewrite");
        near(guess.ms[BuildHistory.SHADERS] / 1000.0, bar.plan(BuildPercent.SHADERS), "the shaders");
        near(guess.ms[BuildHistory.FINISH] / 1000.0, bar.plan(BuildPercent.PACK), "finishing up is the pack");
        BuildTime.Plan none = new BuildTime.Plan();
        same(Math.round(new BuildPercent(null, 0, false).plan(BuildPercent.SHADERS) * 1000), BuildTime.of(new ArrayList<>(), none).ms[BuildHistory.SHADERS],
                "no shader count: the same game of no count");
        long sum = 0;
        for (long m : guess.ms) if (m > 0) sum += m;
        same(sum, guess.total, "the whole is its steps");

        List<BuildHistory.Record> h = new ArrayList<>();
        BuildHistory.Record r1 = rec(1, A, "Mario Kart", true, 1_000_000);
        r1.shaders = 5_000;
        r1.importBytes = 2L << 30;
        r1.ms[BuildHistory.IMPORT] = 8_000;
        r1.ms[BuildHistory.CODE] = 100_000;
        r1.ms[BuildHistory.FIND] = 40_000;
        r1.ms[BuildHistory.SHADERS] = 100_000;   // 20 ms a shader
        r1.ms[BuildHistory.FINISH] = 10_000;
        h.add(r1);
        BuildHistory.Record r2 = rec(2, B, "Kirby", true, 2_000_000);
        r2.shaders = 2_000;
        r2.ms[BuildHistory.CODE] = 200_000;
        r2.ms[BuildHistory.SHADERS] = 60_000;    // 30 ms a shader
        h.add(r2);
        BuildHistory.Record m = rec(3, B, "Kirby", true, 3_000_000);
        m.mods = true;
        m.shaders = 1;
        m.ms[BuildHistory.SHADERS] = 9_000_000;  // a build with mods: not this device's figure for a game's own build
        h.add(m);
        BuildTime.Estimate e = BuildTime.of(h, p);
        same(2, e.from, "two builds of this device");
        same("About " + (e.total + 30_000) / 60_000 + " minutes, from 2 builds on this device", e.sentence(), "the sentence");
        same(250_000L, e.ms[BuildHistory.SHADERS], "the median time a shader (25 ms) times 10,000");
        same(150_000L, e.ms[BuildHistory.CODE], "the median of the code step");
        same(40_000L, e.ms[BuildHistory.FIND], "a step one build timed");
        same(28_000L, e.ms[BuildHistory.IMPORT], "the import by this device's bytes a second (8 s for 2 GB: 28 s for 7 GB)");
        same(BuildTime.COMPANION_MS, e.ms[BuildHistory.COMPANION], "a step no build here timed: the first guess");

        // BuildPercent's own times from the same builds: its units (the import a GB, the shaders a shader, the rest a build), the build with mods left out
        double[] m8 = BuildTime.measured(h);
        same(BuildPercent.NAMES.length, m8.length, "one time for each of BuildPercent's parts");
        near(8.0 / (2L << 30) * 1e9, m8[BuildPercent.IMPORT], "the import in seconds a GB");
        near(0.025, m8[BuildPercent.SHADERS], "the shaders in seconds a shader (the median of 20 and 30 ms)");
        near(150, m8[BuildPercent.REWRITE], "the code step stands for the rewrite");
        near(40, m8[BuildPercent.SPLIT], "finding the shaders is the split");
        near(10, m8[BuildPercent.PACK], "finishing up is the pack");
        check(Double.isNaN(m8[BuildPercent.IDENTIFY]) && Double.isNaN(m8[BuildPercent.CAPTURE]) && Double.isNaN(m8[BuildPercent.COMPANION]),
                "a part no build here timed: NaN, BuildPercent's fallback");
        check(Double.isNaN(BuildTime.measured(null)[BuildPercent.SHADERS]), "no history: all NaN");
        BuildHistory.Record tiny = rec(4, B, "Tiny", true, 4_000_000);
        tiny.shaders = 10;
        tiny.ms[BuildHistory.SHADERS] = 157_497;   // 15.7 s a shader, but a small game's shader step is mostly its fixed part
        h.add(tiny);
        same(250_000L, BuildTime.of(h, p).ms[BuildHistory.SHADERS], "a build of a few shaders gives no time a shader");
        h.remove(tiny);
        p.companion = false;
        p.importBytes = 0;
        BuildTime.Estimate e2 = BuildTime.of(h, p);
        check(e2.ms[BuildHistory.IMPORT] < 0 && e2.ms[BuildHistory.COMPANION] < 0, "a step this build does not run counts nothing");

        same(e2.total, BuildTime.left(e2, BuildHistory.IMPORT, 0), "nothing done: all of it left");
        same(e2.ms[BuildHistory.FINISH] / 2, BuildTime.left(e2, BuildHistory.FINISH, 0.5), "half of the last step");
        same(125_000L + e2.ms[BuildHistory.FINISH], BuildTime.left(e2, BuildHistory.SHADERS, 0.5), "half of the shaders, then the last step");
        same(-1L, BuildTime.left(e2, -1, 0), "not known");

        same("About a minute", BuildTime.about(70_000), "a minute");
        same("About 32 minutes", BuildTime.about(32 * 60_000), "minutes");
        same("About an hour", BuildTime.about(61 * 60_000), "an hour");
        same("About 1 hour 20 minutes", BuildTime.about(81 * 60_000), "an hour and a bit");
        same("About 2 hours", BuildTime.about(119 * 60_000), "rounded to five minutes");
        same("Less than a minute left", BuildTime.leftWords(20_000), "the end");
        same("About 12 minutes left", BuildTime.leftWords(12 * 60_000), "time left");
        same("", BuildTime.leftWords(-1), "not known");
    }
}
