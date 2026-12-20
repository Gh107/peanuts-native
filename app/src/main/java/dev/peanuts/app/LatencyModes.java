package dev.peanuts.app;

/** Preserve the original preference values while mapping the three switches to modes 1 and 4 through 10. */
final class LatencyModes {
    private LatencyModes() {}

    static final int EARLY = 1, QUEUE = 2, GPU = 4;
    static int flags(int mode) {
        return mode >= 4 && mode <= 10 ? mode - 3 : 0;
    }

    static int select(boolean early, boolean queue, boolean gpu) {
        int flags = (early ? EARLY : 0) | (queue ? QUEUE : 0) | (gpu ? GPU : 0);
        return flags == 0 ? 1 : flags + 3;
    }
}
