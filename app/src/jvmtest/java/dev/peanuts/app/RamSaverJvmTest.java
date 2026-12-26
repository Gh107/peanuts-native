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
                "DM_VK_PRUNE_MS=4"
        );
        check(RamSaver.ENV_LINES.equals(expected), "unexpected ENV_LINES: " + RamSaver.ENV_LINES);

        List<String> env = new ArrayList<>();
        env.add("DM_BEFORE=1");
        RamSaver.appendEnv(env);
        env.add("DM_VK_IMG_COLD=0");
        check(env.get(0).equals("DM_BEFORE=1"), "prior entries must stay before RAM saver");
        check(env.subList(1, 6).equals(expected), "appendEnv must emit RAM saver lines in order");
        check(env.get(6).equals("DM_VK_IMG_COLD=0"), "later user overrides must follow RAM saver");

        System.out.println("ok");
    }
}
