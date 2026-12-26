package dev.peanuts.app;

import java.util.List;

/**
 * Pure-Java environment lines appended when Game settings › Advanced › RAM saver is enabled.
 * Kept before Advanced switches, env.txt, gameEnv, and env-&lt;titleId&gt;.txt so user overrides always win.
 */
final class RamSaver {
    static final List<String> ENV_LINES = List.of(
            "DM_MEM_FILEBACK=1",
            "DM_MEM_FILEBACK_KINDS=shader,texture",
            "DM_VK_IMG_DEAD=1",
            "DM_VK_IMG_COLD=1",
            "DM_VK_PRUNE_MS=4"
    );

    private RamSaver() {}

    /** Appends RAM saver environment defaults to {@code env}. */
    static void appendEnv(List<String> env) {
        env.addAll(ENV_LINES);
    }
}
