package dev.peanuts.ingame;

/**
 * What holds the running game back, in one line, and what helps (the Peanuts tab's Right now). Plain Java, so the rule is tested on the JVM (DoctorJvmTest). The order is
 * the order of what helps: a hot device slows everything down, then the GPU, then the processor, then single long frames.
 */
public final class Doctor {
    private Doctor() {}

    public enum Finding {
        NOTHING_YET("Measuring", "One moment, the game has to draw first."),
        HOT("Too hot, so it slows down", "A lower frame rate limit or resolution cools it."),
        GPU("The GPU is at its limit", "A lower resolution helps most."),
        CPU("The processor is at its limit", "A lower frame rate limit makes it run evenly."),
        SLOW("Slower than the limit", "A lower frame rate limit or resolution helps."),
        STUTTERS("Short stutters", "Often new shaders. They get fewer the longer you play."),
        WARM("Runs well, getting warm", "Nothing to do yet."),
        FINE("Runs well", "Nothing holds it back.");

        public final String says, helps;
        Finding(String says, String helps) { this.says = says; this.helps = helps; }
        /** Whether a setting in Performance helps */
        public boolean act() { return this == HOT || this == GPU || this == CPU || this == SLOW; }
    }

    /**
     * thermal: GameStats.throttle's level (2 hot, 1 warm, 0 cool, -1 unknown); gpuBusy in percent, -1 unknown; onPace: the share of the last frames on pace, NaN without
     * frames; lately: stutters in the last minute
     */
    public static Finding find(int thermal, int gpuBusy, float onPace, int lately) {
        if (Float.isNaN(onPace)) return Finding.NOTHING_YET;
        boolean slow = onPace < 0.9f;
        if (thermal >= 2) return Finding.HOT;
        if (slow && gpuBusy >= 95) return Finding.GPU;
        if (slow) return gpuBusy >= 0 && gpuBusy < 85 ? Finding.CPU : Finding.SLOW;
        if (lately >= 2) return Finding.STUTTERS;
        return thermal == 1 ? Finding.WARM : Finding.FINE;
    }

    /** "2 fps more than last time" when both sessions are long enough to compare and differ; null otherwise */
    public static String against(float now, float last) {
        if (!(now > 0) || !(last > 0)) return null;
        int d = Math.round(now) - Math.round(last);
        return d == 0 ? "As fast as last time" : Math.abs(d) + " fps " + (d > 0 ? "more" : "less") + " than last time";
    }
}
