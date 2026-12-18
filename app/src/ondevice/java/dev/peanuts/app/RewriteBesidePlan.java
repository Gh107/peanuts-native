package dev.peanuts.app;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * PEANUTS (issue #120): whether the rewrite step runs in a process of its own beside the split and the shaders, and the command it runs there. Pure Java (the
 * JVM test RewriteBesidePlanJvmTest); RewriteBeside starts and stops the process, PackService decides and waits for it.
 *
 * The shaders step needs the split only, never the rewritten code, and the pack step is the first that needs both. Run one after the other, a build waits for the
 * rewrite (68 s of Super Mario Bros. Wonder's 223 s, 5 min 46 s of FINAL FANTASY RESONANCE's 45 min on an AYN Thor) before the split begins. Beside them, the build
 * takes about as long as the split and the shaders alone.
 *
 * Only where the memory takes both: the rewrite peaks at about 2.7 GB on a large module beside the shader workers' 100-250 MB each (BuildMemory), so only a
 * phone the memory plan gives its full worker count (14 GB and more), never after Android already ended this job's process for memory, never for the full check
 * of kept shaders, never with the simulated engine. PN_REWRITE_BESIDE=0 (ondevice/env.txt) keeps the steps one after the other. A rewrite beside that fails
 * (Android ends its process for memory, which raises no memLevel: the packer lives on) runs again first and alone, with fewer workers (PackService.besideFailed).
 *
 * PN_REWRITE_BESIDE_MEASURED=1 (off by default until a phone of the 8 GB class shows it): the memory free when the rewrite starts decides instead of the phone's size and
 * the plan's worker count. The rewrite's peak and a reserve stay free, and the split and the shaders beside it get as many workers as fit in the rest (measuredWorkers),
 * at least one. On an 8 GB phone the build otherwise waits for the whole rewrite before its split begins.
 */
final class RewriteBesidePlan {
    private RewriteBesidePlan() {}

    /** The workers BuildMemory gives a phone of 14 GB and more on the Thor's cores: fewer means less memory, where one step at a time stays */
    static final int MIN_WORKERS = 4;

    /** The phone's total memory (MemTotal, MB) from which BuildMemory's plan is the full one (14 GB and more); 0 or less: not known, the workers decide */
    static final long MIN_TOTAL_MB = 14000;

    /** How the worker runs the tool: sys.argv without the -c, the tool's folder first on the path (as pack_android.py REWRITE_BOOT) */
    static final String BOOT = "import runpy, sys\n"
            + "sys.argv = sys.argv[1:]; sys.path.insert(0, sys.argv[0].rsplit('/', 1)[0])\n"
            + "runpy.run_path(sys.argv[0], run_name='__main__')\n";

    /**
     * true when the rewrite may run beside: checking (the full check of kept shaders), simulated (FakeEngine), pyLib (libpython; null: no worker program),
     * workers (BuildMemory's split / shader workers for this phone now), totalMb (the phone's MemTotal as BuildMemory read it), memLevel (Job.memLevel: earlier kills), the split's and the shaders' states,
     * the switch PN_REWRITE_BESIDE (null: on)
     */
    static boolean allowed(boolean checking, boolean simulated, String pyLib, int workers, long totalMb, int memLevel, String splitState, String shadersState, String sw) {
        return allowed(checking, simulated, pyLib, workers, totalMb, 0, memLevel, splitState, shadersState, sw, null);
    }

    /** availMb: MemAvailable now (MB); measuredSw: PN_REWRITE_BESIDE_MEASURED (null: off), "1" lets the free memory decide (measuredWorkers) */
    static boolean allowed(boolean checking, boolean simulated, String pyLib, int workers, long totalMb, long availMb, int memLevel, String splitState, String shadersState,
            String sw, String measuredSw) {
        if (checking || simulated || pyLib == null) return false;
        if (sw != null && sw.trim().equals("0")) return false;
        if (memLevel > 0) return false;
        if (measured(measuredSw)) {
            if (measuredWorkers(availMb, workers) < 1) return false;
        } else {
            if (workers < MIN_WORKERS) return false;
            if (totalMb > 0 && totalMb < MIN_TOTAL_MB) return false;   // BuildMemory keeps 4 workers from 10 GB on: on 0.1.10 an 11 GB phone's rewrite beside was killed for memory
        }
        return !"done".equals(splitState) || !"done".equals(shadersState);   // something to run beside
    }

    /** The rewrite's peak (BuildMemory), one split or shader worker (100-250 MB each), and what stays free for Android and the packer's own process */
    static final long PEAK_MB = 2700, WORKER_MB = 250, RESERVE_MB = 1000;

    static boolean measured(String sw) { return sw != null && sw.trim().equals("1"); }

    /** The split and shader workers that fit beside the rewrite in availMb (MB free when it starts), at most planWorkers; 0: not even one */
    static int measuredWorkers(long availMb, int planWorkers) {
        if (availMb <= 0) return 0;
        return (int) Math.max(0, Math.min(planWorkers, (availMb - PEAK_MB - RESERVE_MB) / WORKER_MB));
    }

    /**
     * The command: a shell that writes its pid to pidFile and becomes the worker (the same pid, so a stop reaches the tool), the worker program
     * (DM_SPLIT_WORKER: "/system/bin/linker64 …/nxpack_worker") running BOOT with the tool and its argv; null without a worker program
     */
    static List<String> command(String worker, String pidFile, String toolPath, String[] argv) {
        if (worker == null || worker.trim().isEmpty()) return null;
        List<String> c = new ArrayList<>(Arrays.asList("/system/bin/sh", "-c", "echo $$ > \"$0\"; exec \"$@\"", pidFile));
        c.addAll(Arrays.asList(worker.trim().split("\\s+")));
        c.add("-c");
        c.add(BOOT);
        c.add(toolPath);
        c.addAll(Arrays.asList(argv));
        return c;
    }
}
