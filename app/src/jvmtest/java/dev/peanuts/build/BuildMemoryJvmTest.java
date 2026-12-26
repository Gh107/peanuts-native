package dev.peanuts.build;

/**
 * JVM check for BuildMemory.plan() and BuildMemory.planShaders().
 * Run by packer/tests/test_android_build_memory.py.
 */
public final class BuildMemoryJvmTest {
    private static void check(boolean ok, String msg) {
        if (!ok) throw new AssertionError(msg);
    }

    private static void expectPlan(String label, BuildMemory.Plan p, int workers, int xlate, String prefix) {
        check(p.workers == workers && p.xlate == xlate,
                label + ": expected (" + workers + ", " + xlate + "), got (" + p.workers + ", " + p.xlate + ") [" + p.why + "]");
        check(p.why.startsWith(prefix), label + ": unexpected reason: " + p.why);
    }

    public static void main(String[] args) {
        BuildMemory.Plan normal = BuildMemory.planShaders(16000, 8000, 0, 6);
        check(normal.forBuild(false) == normal, "normal plan changed");
        expectPlan("low memory", normal.forBuild(true), 1, 1, "low-memory build");
        // plan() stays unchanged for rewrite and split
        expectPlan("plan 16GB cpu4", BuildMemory.plan(16000, 8000, 0, 4), 4, 4, "memory ");
        expectPlan("plan 16GB cpu6", BuildMemory.plan(16000, 8000, 0, 6), 6, 4, "memory ");
        expectPlan("plan 12GB cpu4", BuildMemory.plan(12000, 6000, 0, 4), 4, 3, "memory ");
        expectPlan("plan 8GB avail4000", BuildMemory.plan(7400, 4000, 0, 4), 2, 2, "memory ");
        expectPlan("plan 8GB avail2000", BuildMemory.plan(7400, 2000, 0, 4), 2, 2, "memory ");
        expectPlan("plan 8GB avail1400", BuildMemory.plan(7400, 1400, 0, 4), 1, 1, "memory ");
        expectPlan("plan 6GB avail4000", BuildMemory.plan(6000, 4000, 0, 4), 1, 1, "memory ");
        expectPlan("plan unknown", BuildMemory.plan(0, 0, 0, 4), 4, 4, "memory ");
        expectPlan("plan unknown avail2000", BuildMemory.plan(0, 2000, 0, 4), 2, 2, "memory ");
        expectPlan("plan unknown avail1400", BuildMemory.plan(0, 1400, 0, 4), 1, 1, "memory ");
        expectPlan("plan kills 1", BuildMemory.plan(16000, 8000, 1, 4), 2, 2, "memory ");
        expectPlan("plan kills 2", BuildMemory.plan(16000, 8000, 2, 4), 1, 1, "memory ");
        expectPlan("plan kills 3", BuildMemory.plan(16000, 8000, 3, 4), 1, 1, "memory ");

        // planShaders(): 16 GB
        expectPlan("shaders 16GB cpu4", BuildMemory.planShaders(16000, 8000, 0, 4), 4, 4, "shader memory ");
        expectPlan("shaders 16GB cpu6", BuildMemory.planShaders(16000, 8000, 0, 6), 6, 4, "shader memory ");
        expectPlan("shaders 16GB cpu0", BuildMemory.planShaders(16000, 8000, 0, 0), 1, 1, "shader memory ");

        // planShaders(): 12 GB
        expectPlan("shaders 12GB cpu4", BuildMemory.planShaders(12000, 6000, 0, 4), 4, 4, "shader memory ");
        expectPlan("shaders 12GB cpu6", BuildMemory.planShaders(12000, 6000, 0, 6), 6, 4, "shader memory ");
        expectPlan("shaders 12GB cpu2", BuildMemory.planShaders(12000, 6000, 0, 2), 2, 2, "shader memory ");

        // planShaders(): 8 GB (e.g. 7400 MB MemTotal)
        expectPlan("shaders 8GB avail4000 cpu4", BuildMemory.planShaders(7400, 4000, 0, 4), 4, 4, "shader memory ");
        expectPlan("shaders 8GB avail4000 cpu6", BuildMemory.planShaders(7400, 4000, 0, 6), 4, 4, "shader memory ");
        expectPlan("shaders 8GB avail4000 cpu3", BuildMemory.planShaders(7400, 4000, 0, 3), 3, 3, "shader memory ");
        expectPlan("shaders 8GB avail2500", BuildMemory.planShaders(7400, 2500, 0, 4), 4, 4, "shader memory ");
        expectPlan("shaders 8GB avail2499", BuildMemory.planShaders(7400, 2499, 0, 4), 3, 3, "shader memory ");
        expectPlan("shaders 8GB avail2200", BuildMemory.planShaders(7400, 2200, 0, 4), 3, 3, "shader memory ");
        expectPlan("shaders 8GB avail1800", BuildMemory.planShaders(7400, 1800, 0, 4), 3, 3, "shader memory ");
        expectPlan("shaders 8GB avail1799", BuildMemory.planShaders(7400, 1799, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders 8GB avail1500", BuildMemory.planShaders(7400, 1500, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders 8GB avail1499", BuildMemory.planShaders(7400, 1499, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders 8GB avail1200", BuildMemory.planShaders(7400, 1200, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders 8GB avail1199", BuildMemory.planShaders(7400, 1199, 0, 4), 1, 1, "shader memory ");
        expectPlan("shaders 8GB avail1000", BuildMemory.planShaders(7400, 1000, 0, 4), 1, 1, "shader memory ");

        // planShaders(): 6 GB (< 6500 MB)
        expectPlan("shaders 6GB avail4000 cpu4", BuildMemory.planShaders(6000, 4000, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders 6GB avail4000 cpu1", BuildMemory.planShaders(6000, 4000, 0, 1), 1, 1, "shader memory ");
        expectPlan("shaders 6GB avail1500", BuildMemory.planShaders(6000, 1500, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders 6GB avail1499", BuildMemory.planShaders(6000, 1499, 0, 4), 1, 1, "shader memory ");
        expectPlan("shaders 6GB avail1000", BuildMemory.planShaders(6000, 1000, 0, 4), 1, 1, "shader memory ");

        // planShaders(): unknown RAM (<= 0)
        expectPlan("shaders unknown cpu4", BuildMemory.planShaders(0, 0, 0, 4), 4, 4, "shader memory ");
        expectPlan("shaders unknown cpu6", BuildMemory.planShaders(0, 0, 0, 6), 6, 4, "shader memory ");
        expectPlan("shaders unknown neg cpu2", BuildMemory.planShaders(-1, 0, 0, 2), 2, 2, "shader memory ");
        expectPlan("shaders unknown avail2200", BuildMemory.planShaders(0, 2200, 0, 4), 3, 3, "shader memory ");
        expectPlan("shaders unknown avail1500", BuildMemory.planShaders(0, 1500, 0, 4), 2, 2, "shader memory ");
        expectPlan("shaders unknown avail1000", BuildMemory.planShaders(0, 1000, 0, 4), 1, 1, "shader memory ");

        // planShaders(): kills halving and clamping
        expectPlan("shaders 8GB kills 1", BuildMemory.planShaders(7400, 4000, 1, 4), 2, 2, "shader memory ");
        expectPlan("shaders 8GB kills 2", BuildMemory.planShaders(7400, 4000, 2, 4), 1, 1, "shader memory ");
        expectPlan("shaders 8GB kills 3", BuildMemory.planShaders(7400, 4000, 3, 4), 1, 1, "shader memory ");
        expectPlan("shaders 12GB kills 1", BuildMemory.planShaders(12000, 6000, 1, 4), 2, 2, "shader memory ");
        expectPlan("shaders 12GB kills 2", BuildMemory.planShaders(12000, 6000, 2, 4), 1, 1, "shader memory ");
        expectPlan("shaders 12GB kills 3", BuildMemory.planShaders(12000, 6000, 3, 4), 1, 1, "shader memory ");
        expectPlan("shaders 16GB cpu6 kills 1", BuildMemory.planShaders(16000, 8000, 1, 6), 3, 2, "shader memory ");
        expectPlan("shaders 16GB cpu6 kills 2", BuildMemory.planShaders(16000, 8000, 2, 6), 1, 1, "shader memory ");
        expectPlan("shaders 16GB cpu6 kills 3", BuildMemory.planShaders(16000, 8000, 3, 6), 1, 1, "shader memory ");
        expectPlan("shaders neg kills clamped", BuildMemory.planShaders(7400, 4000, -1, 4), 4, 4, "shader memory 7400 MB, free 4000 MB, 0 earlier kills: ");
        expectPlan("shaders high kills clamped", BuildMemory.planShaders(7400, 4000, 5, 4), 1, 1, "shader memory 7400 MB, free 4000 MB, 3 earlier kills: ");

        BuildMemory.Plan p = BuildMemory.planShaders(7400, 4000, 0, 4);
        check(p.why.equals("shader memory 7400 MB, free 4000 MB, 0 earlier kills: 4 workers, 4 translator calls"),
                "exact reason mismatch: " + p.why);

        System.out.println("ok");
    }
}
