package dev.peanuts.app;

import java.util.ArrayList;
import java.util.List;

/** JVM check for RamSaver: run by javac/java without Android. */
public final class RamSaverJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    public static void main(String[] args) {
        List<String> expected = List.of(
                "DM_MEM_FILEBACK=1",
                "DM_MEM_FILEBACK_KINDS=shader,texture",
                "DM_VK_IMG_DEAD=1",
                "DM_VK_IMG_COLD=1",
                "DM_VK_PRUNE_MS=4",
                "DM_VK_POOL_BLOCKS=1"
        );
        check(RamSaver.ENV_LINES.equals(expected), "unexpected ENV_LINES: " + RamSaver.ENV_LINES);

        List<String> env = new ArrayList<>();
        env.add("DM_BEFORE=1");
        RamSaver.appendEnv(env);
        env.add("DM_VK_IMG_COLD=0");
        check(env.get(0).equals("DM_BEFORE=1"), "prior entries must stay before RAM saver");
        check(env.subList(1, 7).equals(expected), "appendEnv must emit RAM saver lines in order");
        check(env.get(7).equals("DM_VK_IMG_COLD=0"), "later user overrides must follow RAM saver");

        long gib16 = 16L << 30;
        check(RamSaver.AUTO_ON_MAX_BYTES == gib16, "auto-ON tier must be 16 GiB");
        check(RamSaver.autoDefault(true, 12L << 30), "profile ram_saver=on auto-enables at 12 GiB");
        check(RamSaver.autoDefault(true, gib16), "profile ram_saver=on auto-enables at exactly 16 GiB");
        check(!RamSaver.autoDefault(true, gib16 + 1L), "profile ram_saver=on stays off above 16 GiB");
        check(!RamSaver.autoDefault(true, 0L), "unknown RAM (0) must not auto-enable");
        check(!RamSaver.autoDefault(false, 12L << 30), "profile without ram_saver=on must not auto-enable");

        check(!RamSaver.resolve(true, false, true, 12L << 30), "explicit user OFF must beat profile auto-ON");
        check(RamSaver.resolve(true, true, false, gib16 + 1L), "explicit user ON must win above 16 GiB");
        check(RamSaver.resolve(false, false, true, gib16), "unset preference uses profile auto-ON on <= 16 GiB");
        check(!RamSaver.resolve(false, false, true, gib16 + 1L), "unset preference stays off above 16 GiB");
        check(!RamSaver.resolve(false, false, false, 12L << 30), "unset preference stays off without profile request");

        System.out.println("ok");
    }
}
