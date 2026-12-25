package dev.peanuts.app;

/**
 * The safest next step after the GPU driver stopped a game (ExitWatch's notice): one step, chosen from what this phone can do, with a button that does it. The words of
 * the error table (packer/errors.tsv) cannot know the phone: "pick another GPU driver" is no help where the system's is the only one. No Android classes: the JVM test
 * (CrashHelpJvmTest) runs it.
 */
final class CrashHelp {
    private CrashHelp() {}

    enum Step { SYSTEM, DRIVER, SMALLER, FULL, RESTART }

    /**
     * The step for an end of the error table, null: not the GPU driver's, the table's own words stand.
     * ran: the folder of the custom driver the run used, "" the system driver, null not known (a run of an older app); picked: the folder the launcher starts the game
     * with, "" the system driver, both as the host writes them (Readiness.tag); where they differ, a line of the environment or a pick that does not load decides, and
     * another pick would change nothing for a custom driver that ran; custom: a custom driver can load on this GPU; arm: an Arm GPU, whose own driver may lack what the game needs (MaliDriver), so it
     * is never the way out; smaller: the game is drawn at 0.75x or less already. On Arm's driver nothing shows that a smaller
     * picture helps, and it may be a cause (Mario Kart 8 Deluxe on a Mali-G57 hung at 0.75x, not proven): there it is never offered, and a game set smaller may try its own size
     */
    static Step step(String error, String ran, String picked, boolean custom, boolean arm, boolean smaller) {
        if ("crash-try-anyway".equals(error)) return custom || arm ? Step.DRIVER : null;   // the driver lacks something: only another one helps
        if (!"gpu-lost".equals(error) && !"gpu-hang".equals(error) && !"crash-driver".equals(error)) return null;
        if (ran == null) ran = picked;
        boolean ownDriver = !ran.isEmpty();
        if (ownDriver && !arm && ran.equals(picked)) return Step.SYSTEM;
        if (custom && !ownDriver || arm && ownDriver) return Step.DRIVER;
        if (arm) return smaller ? Step.FULL : Step.RESTART;
        return smaller ? Step.RESTART : Step.SMALLER;
    }

    /** What the player reads; driver: the custom driver's name, for SYSTEM */
    static String text(Step s, String driver) {
        switch (s) {
            case SYSTEM: return "It ran on the driver " + driver + ". The safest next step: play with the phone's own GPU driver. You can change it back in the game's settings, under GPU driver.";
            case DRIVER: return "The safest next step: choose another GPU driver for this game.";
            case SMALLER: return "The safest next step: draw this game smaller (0.75x), which gives the GPU less to do. You can change it back in the game's settings, under Resolution scale.";
            case FULL: return "This game is set to be drawn smaller. You can try it at its own size (1x). It may stop again. You can change it back in the game's settings, under Resolution scale.";
            default: return "Restart the phone, then start the game again. If it stops again, share the log.";
        }
    }

    /** The button that does it, null: nothing the app can do */
    static String button(Step s) {
        return s == Step.SYSTEM ? "Play with the phone's driver" : s == Step.DRIVER ? "Choose driver" : s == Step.SMALLER ? "Play at 0.75x" : s == Step.FULL ? "Play at 1x" : null;
    }
}
