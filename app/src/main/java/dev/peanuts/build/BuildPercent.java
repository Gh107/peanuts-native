package dev.peanuts.build;

/**
 * A build's one percent (the build card, the cover's pill, the bottom screen, the notification), weighed by how long each part of the build takes, not by
 * its place in the list. Before, the import had 0-45, each of Prepare's five steps 9 points and the companion 90-100, so a game whose first steps took a
 * minute showed 72 % when its shaders, most of the build, had just begun; the bar also went back (to 45 at the run-time shaders' second run, from 80 to 72 at
 * the shader library, from 95 to 90 at each stage of the companion's install).
 * <p>
 * Each part's time is planned from what is known before it runs: the time its caller passes in (a part's time measured on this phone, where one is kept),
 * else the fallback figures below, with the import's size and the shaders step's count (the game's profile, then the shaders tool's own total). While a part runs, its time left comes
 * from its own pace in this run, and the shaders step's from the packer's measured rate (job.json's "eta", Job.shadersEta). The percent is the time spent over
 * the time spent plus the time left, so it moves with the clock when the plan is right. A rewrite that runs beside the split and the shaders
 * (RewriteBeside, a phone with 16 GB) adds only the time it takes past them: the build waits for it only then.
 * <p>
 * Shown as it is, a plan that changes (the shader rate becomes known, a step ends early) would move the bar back or make it leap. So the bar moves forward
 * only: at the pace that ends it when the time left runs out, plus a catch-up to the planned percent spread over CATCH_S, never faster than MAX_STEP a
 * second, never past 99 % before the build is done, and not at all while the build waits (a heat or battery pause, another game's build). One exception:
 * a build that starts over ({@link #startOver}, Trying anyway) goes back to what is planned, or it would stand at 99 % for all the work it does again.
 * <p>
 * Parts done before this run (a resumed build) count with their planned time, so the bar goes on near where it stopped. Each part's own percent
 * ({@link #stepPercent}) and the seconds it ran ({@link #seconds}) are there for a page that lists the steps. No Android classes:
 * BuildPercentJvmTest runs it on a plain JVM (tests/test_build_percent.py). Synchronized: the import and the capture report from threads of their own.
 */
final class BuildPercent {
    /** The parts of a build. 1-5 are Prepare's steps in its order (Prepare.STEPS, job.json's "steps"), capture the run-time shaders (RuntimeShaders) */
    static final int IMPORT = 0, IDENTIFY = 1, REWRITE = 2, SPLIT = 3, SHADERS = 4, PACK = 5, CAPTURE = 6, COMPANION = 7;
    static final String[] NAMES = {"import", "identify", "rewrite", "split", "shaders", "pack", "capture", "companion"};
    private static final int N = NAMES.length, STEPS = 5;

    /**
     * What a part takes when its caller passes in no time of its own, in seconds: the import per GB (an AYN Thor imported 6.3 GB in 9 s; slower storage
     * and compressed files take longer), the shaders per shader with the library (a Thor made Tomodachi Life's 14,469 in 68 s and saved them in 6 s, about
     * 5 ms a shader; 20 ms leaves room for a slower phone, so the bar starts low rather than high until the packer has measured its own rate; ShaderLibs'
     * 45 to 80 ms are of Switch 2 shaders), each other part per build (Animal Crossing on a Thor: the rewrite 2 to 3.5 min, the split under a minute, the pack 6 s).
     * BuildTime's first guess, the time the Build area shows before this phone's first build, reads them too
     */
    static final double[] FALLBACK = {5, 5, 150, 60, 0.020, 10, 60, 10};
    /** The library's share of the shaders step; the translation's count is the rest */
    static final double LIBRARY_SHARE = 0.05;
    /** A build with mods takes its shader library from the normal build: its shaders step only copies it */
    static final double COPY_S = 10;
    /** A game without a shader count (no profile): Donkey Kong Bananza's, as the fake engine takes */
    static final int SOME_SHADERS = 22852;
    /** How long the bar takes to close most of the way to the planned percent when it is behind, and its fastest move (a share of the bar a second) */
    static final double CATCH_S = 20, MAX_STEP = 0.03;

    private static final int PENDING = 0, RUNNING = 1, DONE = 2, SKIPPED = 3;

    private final double[] measured;   // each part's time on this phone as the caller knows it (the units of FALLBACK), NaN or null where unknown
    private final boolean copy;   // a build with mods: the shaders step copies the normal build's library
    private final int[] state = new int[N];
    private final boolean[] before = new boolean[N];   // done before this run: counted with its planned time
    // each part's share done (now, and when it began running in this run), the time the build was at it (active), and the time it ran (wall: also while
    // it ran beside the part the build was at)
    private final double[] f = new double[N], f0 = new double[N], active = new double[N], wall = new double[N];
    private final double[] own = new double[N];   // each part's own share as shown (stepPercent): never back
    private double past;   // time spent on parts that run again (the run-time shaders' second run from the split): still time spent
    private int shaders;   // the shaders step's count: the profile's, then the tool's own total of the shaders it translates
    private long importBytes;
    private long eta = -1;   // the shaders step's seconds left from the packer's rate, -1 while unknown
    private String stage = "";
    private int cur = -1;   // the part the build is at
    private boolean working;   // and whether it works at it (not paused, not waiting)
    private long last = -1;
    private double shown;
    private boolean over;   // started over: the next working report puts the bar at the planned percent, also when that is lower (startOver)
    private long splitCount;   // the split's last count: one that falls to under half of it is another scan
    private boolean started;   // the build has worked at a part: from then on the bar only moves forward at its pace

    /**
     * measured: each part's time on this phone where its caller keeps one, by part, in FALLBACK's units (the import per GB, the shaders per shader with
     * the library, the rest per build); NaN, zero or a short array for the parts it does not know, null for none. shaders: the game's profile's count
     * (0 when unknown); companion: a companion is chosen (its install is a part)
     */
    BuildPercent(double[] measured, int shaders, boolean companion) {
        this(measured, shaders, companion, false);
    }

    private BuildPercent(double[] measured, int shaders, boolean companion, boolean copy) {
        this.measured = measured == null ? null : measured.clone();
        this.copy = copy;
        this.shaders = shaders > 0 ? shaders : SOME_SHADERS;
        state[CAPTURE] = SKIPPED;   // a part only for a game that compiles shaders at run time, once its pack is made (capture)
        if (!companion) state[COMPANION] = SKIPPED;
    }

    /** Prepare's steps alone, for a build with mods: no import, no companion, its shader library the normal build's */
    static BuildPercent prepareOnly() {
        BuildPercent p = new BuildPercent(null, 0, false, true);
        p.state[IMPORT] = SKIPPED;
        return p;
    }

    // ---- the plan ----

    /** A part's planned seconds for the whole of it */
    synchronized double plan(int part) {
        if (part == IMPORT) return importBytes / 1e9 * per(IMPORT);
        if (part != SHADERS) return per(part);
        if (copy) return COPY_S;
        return shaders * per(SHADERS);
    }

    private double measured(int part) { return measured != null && part < measured.length && measured[part] > 0 && !Double.isInfinite(measured[part]) ? measured[part] : Double.NaN; }

    private double per(int part) { double m = measured(part); return Double.isNaN(m) ? FALLBACK[part] : m; }

    /**
     * The time left of a part: its plan before it runs; while it runs, from its pace in this run once it has one, else from the plan, never nothing. A step
     * that runs beside the one the build is at (the rewrite beside the split and the shaders) adds only what it takes past the steps it runs beside
     */
    private double left(int i) {
        if (state[i] == PENDING) return plan(i);
        if (state[i] != RUNNING) return 0;
        double plan = plan(i);
        // the translation's time left from the packer's rate, and the library's share of the step as long as the step takes at that rate
        if (i == SHADERS && i == cur && eta >= 0 && stage.equals("translate")) return eta + LIBRARY_SHARE / (1 - LIBRARY_SHARE) * (wall[i] + eta);
        double todo = 1 - f0[i], planned = plan * todo, e = wall[i];
        double floor = Math.max(1, 0.05 * planned), own;
        double p = todo <= 0 ? 0 : Math.max(0, Math.min(1, (f[i] - f0[i]) / todo));
        if (p > 0 && e > 0) {   // its own count and its own time: also for a step beside the one the build is at (the rewrite's count beside the shaders)
            double c = Math.min(1, p * 3);   // its own pace trusted fully from a third of the part on
            own = Math.max(c * (e / p) + (1 - c) * planned - e, floor);
        } else {
            own = Math.max(planned - e, floor);
        }
        if (i == cur || i < IDENTIFY || i >= SHADERS) return own;
        double others = 0;
        for (int j = i + 1; j <= SHADERS; j++) if (state[j] == PENDING || state[j] == RUNNING) others += left(j);
        return Math.max(0, own - others);
    }

    /** The time spent on a part: in this run, and the part of it done before (a resumed step's count, a step done before) at its planned time */
    private double spent(int i) {
        if (state[i] == SKIPPED || state[i] == PENDING) return 0;
        if (before[i]) return plan(i);
        return active[i] + f0[i] * plan(i);
    }

    /** The planned percent now (0..1): the time spent over the time spent and left; NaN before anything is planned */
    synchronized double planned() {
        double s = past, l = 0;
        for (int i = 0; i < N; i++) { s += spent(i); l += left(i); }
        return s + l <= 0 ? Double.NaN : s / (s + l);
    }

    /** Seconds left of the whole build as planned now */
    synchronized double secondsLeft() {
        double l = 0;
        for (int i = 0; i < N; i++) l += left(i);
        return l;
    }

    // ---- what the build says ----

    /** A part with nothing to do in this build (the import of a .nup or dump, a companion that is installed already) */
    synchronized int skip(int part, long now) {
        double dt = clock(now);
        if (state[part] == PENDING || state[part] == RUNNING) state[part] = SKIPPED;
        return move(-1, false, dt);
    }

    /** The import's size, once its game files are known (before it starts) */
    synchronized void importSize(long bytes) { importBytes = Math.max(0, bytes); }

    /** A part outside Prepare that runs now (the import, the run-time shaders' capture, the companion), with its share done (0..1) */
    synchronized int at(int part, double fraction, long now) {
        double dt = clock(now);
        run(part, fraction);
        return move(part, true, dt);
    }

    /** A part outside Prepare that ended */
    synchronized int finish(int part, long now) {
        double dt = clock(now);
        end(part);
        return move(-1, false, dt);
    }

    /** Time passes without the build working at a part (it waits for another game's build, or for the packer to take its job): the bar stays */
    synchronized int hold(long now) {
        double dt = clock(now);
        return move(-1, false, dt);
    }

    /** The job failed and runs again with the checks relaxed: its bar stays for now, and goes to the planned percent at the job's next working report */
    synchronized int startOver(long now) {
        over = true;
        return hold(now);
    }

    /** Prepare's steps that were done before this run (job.json as this run found it: a resumed or adopted job), in Prepare's order */
    synchronized void before(String[] steps) {
        for (int k = 0; k < steps.length && k < STEPS; k++) {
            int i = IDENTIFY + k;
            if ("done".equals(steps[k]) && state[i] == PENDING) { state[i] = DONE; before[i] = true; }
        }
    }

    /**
     * Prepare's job as job.json says it, about once a second: step, the step it is at (Prepare's order); each step's state ("pending", "running", "done"),
     * count and total; the shaders step's stage ("keep", "translate", "library", "check", "done") and its seconds left from the packer's rate (-1 unknown);
     * running: the job works now (not paused, not a state from before this run)
     */
    synchronized int job(int step, String[] states, long[] done, long[] total, String shaderStage, long shaderEta, boolean running, long now) {
        double dt = clock(now);
        String st = shaderStage == null ? "" : shaderStage;
        eta = shaderEta;
        stage = st;
        // the tool's own count once its translation runs: the shaders it makes (a delta update keeps the others), not the profile's
        int k = SHADERS - IDENTIFY;
        if (st.equals("translate") && total.length > k && total[k] >= 0) shaders = (int) Math.min(Integer.MAX_VALUE, total[k]);
        for (int j = 0; j < states.length && j < STEPS; j++) {
            int i = IDENTIFY + j;
            String s = states[j] == null ? "" : states[j];
            double fr = fraction(i, done[j], total[j], i == SHADERS ? st : "");
            if (s.equals("done")) {
                if (state[i] == RUNNING) { f[i] = 1; end(i); }
                else if (state[i] == PENDING) state[i] = DONE;
            } else if (s.equals("running")) {
                if (i == SPLIT) {   // the split scans again from 0 when its first scan's tables are not the profile's: that scan was not the whole step
                    if (state[i] == RUNNING && done[j] < splitCount / 2) again(i);
                    splitCount = done[j];
                }
                run(i, fr);
            } else if (state[i] == DONE) {   // done, now pending again: it runs again (the run-time shaders' second run from the split)
                again(i);
            } else if (state[i] == RUNNING) {
                f[i] = Math.max(f[i], fr);   // paused or stopped in it: it goes on from here
            }
        }
        int at = step >= 0 && step < STEPS ? IDENTIFY + step : -1;
        return move(at, running && at >= 0 && state[at] == RUNNING, dt);
    }

    /** Prepare's steps all done (the job is done; steps that had nothing to do, as an up-to-date build's, count as skipped) */
    synchronized int prepared(long now) {
        double dt = clock(now);
        for (int i = IDENTIFY; i <= PACK; i++) {
            if (state[i] == RUNNING) { f[i] = 1; end(i); }
            else if (state[i] == PENDING) state[i] = SKIPPED;
        }
        return move(-1, false, dt);
    }

    /** The build is ready */
    synchronized int done() { shown = 1; return 100; }

    /**
     * A part's own percent (a list of the steps: "Making shaders for this phone  55 %"): 0 before it runs, 100 when done, -1 when this build has no such
     * part. While it runs: its count's share, or for the part the build is at its time's share if that is further; never back, below 100 until done
     */
    synchronized int stepPercent(int part) {
        if (state[part] == SKIPPED) return -1;
        if (state[part] == PENDING) return 0;
        if (state[part] == DONE) return 100;
        double share = f[part];
        if (part == cur) {
            double s = f0[part] * plan(part) + wall[part], l = left(part);
            if (s + l > 0) share = Math.max(share, s / (s + l));
        }
        own[part] = Math.max(own[part], share);
        return Math.min(99, (int) Math.floor(own[part] * 100 + 1e-9));
    }

    /** The seconds a part ran in this run, pauses left out, also where it ran beside another part (a history of this phone's builds keeps these) */
    synchronized double seconds(int part) { return wall[part]; }

    /** The percent shown now (0..99 until done) */
    synchronized int percent() { return shown >= 1 ? 100 : Math.min(99, (int) Math.floor(shown * 100 + 1e-9)); }

    /** A step's share done from its count (the shaders step: its translation, then the library's few per cent) */
    static double fraction(int part, long done, long total, String shaderStage) {
        double c = total > 0 ? Math.max(0, Math.min(1, done / (double) total)) : 0;
        if (part != SHADERS) return c;
        switch (shaderStage) {
            case "translate": return (1 - LIBRARY_SHARE) * c;
            case "library":
            case "check": return 1 - LIBRARY_SHARE + LIBRARY_SHARE * c;
            case "done": return 1;
            default: return 0;   // before the translation, or writing out the shaders a delta keeps: no share of its time known
        }
    }

    /** The companion's install (Companions.install: download, verify, extract) as one share, though each stage counts from 0 again */
    static double companionFraction(String what, long done, long total) {
        double c = total > 0 ? Math.max(0, Math.min(1, done / (double) total)) : 0;
        switch (String.valueOf(what)) {
            case "download": return 0.8 * c;
            case "verify": return 0.8 + 0.05 * c;
            default: return 0.85 + 0.15 * c;
        }
    }

    // ---- inside ----

    private void run(int i, double fr) {
        if (state[i] == DONE) again(i);
        double c = Math.max(0, Math.min(1, fr));
        if (state[i] != RUNNING) { state[i] = RUNNING; f0[i] = c; f[i] = c; }
        f[i] = Math.max(f[i], c);
    }

    /** A part done before runs again: what it took stays time spent, and it is planned anew */
    private void again(int i) {
        past += spent(i);
        before[i] = false;
        active[i] = wall[i] = own[i] = 0;
        f[i] = f0[i] = 0;
        state[i] = PENDING;
    }

    /** A part ended: done */
    private void end(int i) {
        if (state[i] == RUNNING || state[i] == PENDING) state[i] = DONE;
    }

    /**
     * The time since the last call while the build worked: the part it was at then gets it as its time spent, and every part that ran (also beside it) as
     * its own time. The seconds that passed
     */
    private double clock(long now) {
        double dt = last < 0 ? 0 : Math.max(0, (now - last) / 1000.0);
        last = now;
        if (!working) return dt;
        if (cur >= 0 && state[cur] == RUNNING) active[cur] += dt;
        for (int i = 0; i < N; i++) if (state[i] == RUNNING) wall[i] += dt;
        return dt;
    }

    /**
     * The part the build is at from now, and the bar moved forward from where it is for the dt seconds that passed while the build worked (the class
     * comment); while it waits the bar stays. Until the build first works at a part the bar is the planned percent as it is: a resumed build's starts
     * where its done parts put it, once Prepare has read its job
     */
    private int move(int at, boolean works, double dt) {
        boolean worked = working && dt > 0;
        cur = at;
        working = works;
        double target = planned();
        if (Double.isNaN(target)) return percent();
        if (over && works) { over = false; shown = Math.min(shown, target); }
        if (!started) { shown = Math.max(shown, Math.min(0.99, target)); started = works; return percent(); }
        if (!worked) return percent();
        double pace = (1 - shown) * dt / Math.max(secondsLeft(), 1);
        double catchUp = target > shown ? (target - shown) * Math.min(1, dt / CATCH_S) : 0;
        shown = Math.min(0.99, shown + Math.min(pace + catchUp, MAX_STEP * dt));
        return percent();
    }
}
