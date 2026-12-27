package dev.peanuts.app;

import java.util.List;

/**
 * Pure-Java environment lines appended when Game settings › Advanced › RAM saver is enabled.
 * Kept before Advanced switches, env.txt, gameEnv, and env-&lt;titleId&gt;.txt so user overrides always win.
 */
final class RamSaver {
    static final long AUTO_ON_MAX_BYTES = 16L << 30;
    static final List<String> ENV_LINES = List.of(
            "DM_MEM_FILEBACK=1",
            "DM_MEM_FILEBACK_KINDS=shader,texture",
            "DM_VK_IMG_DEAD=1",
            "DM_VK_IMG_COLD=1",
            "DM_VK_PRUNE_MS=4",
            "DM_VK_POOL_BLOCKS=1"
    );

    private RamSaver() {}

    /** True when the profile requests RAM saver and total device RAM is within the auto-ON tier (&lt;= 16 GiB). */
    static boolean autoDefault(boolean profileRequestsRamSaver, long totalMemBytes) {
        return profileRequestsRamSaver && totalMemBytes > 0L && totalMemBytes <= AUTO_ON_MAX_BYTES;
    }

    /** Resolves effective RAM saver state; an explicit user preference always wins over profile auto-ON. */
    static boolean resolve(boolean hasUserChoice, boolean userChoice, boolean profileRequestsRamSaver, long totalMemBytes) {
        return hasUserChoice ? userChoice : autoDefault(profileRequestsRamSaver, totalMemBytes);
    }

    /** Appends RAM saver environment defaults to {@code env}. */
    static void appendEnv(List<String> env) {
        env.addAll(ENV_LINES);
    }
}
