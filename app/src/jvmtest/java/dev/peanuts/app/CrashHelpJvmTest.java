package dev.peanuts.app;

/** CrashHelp on the JVM: the one step the notice offers after the GPU driver stopped a game. Run by packer/tests/test_android_crashhelp.py */
public final class CrashHelpJvmTest {
    private static int n;

    static void check(CrashHelp.Step want, CrashHelp.Step got, String what) {
        if (want != got) throw new AssertionError(what + ": " + got + ", not " + want);
        n++;
    }

    public static void main(String[] a) {
        CrashHelp.Step system = CrashHelp.Step.SYSTEM, driver = CrashHelp.Step.DRIVER, smaller = CrashHelp.Step.SMALLER, full = CrashHelp.Step.FULL, restart = CrashHelp.Step.RESTART;
        for (String e : new String[] {"gpu-lost", "gpu-hang", "crash-driver"}) {
            check(system, CrashHelp.step(e, "t30", "t30", true, false, false), e + " on a picked Turnip: the phone's own driver");
            check(driver, CrashHelp.step(e, "", "", true, false, false), e + " on Qualcomm's own driver: another one");
            check(driver, CrashHelp.step(e, "", "t30", true, false, false), e + " with a pick that did not load, or a line that forces the system's");
            check(smaller, CrashHelp.step(e, "other", "", true, false, false), e + " on a driver a line named: the launcher's pick would change nothing");
            check(smaller, CrashHelp.step(e, "other", "t30", true, false, false), e + " on a driver a line named over the pick: leaving the pick would change nothing");
            check(driver, CrashHelp.step(e, "panvk", "panvk", false, true, false), e + " on PanVK: never the phone's own Mali driver");
            check(restart, CrashHelp.step(e, "", "", false, true, false), e + " on Arm's driver: no smaller picture");
            check(full, CrashHelp.step(e, "", "", false, true, true), e + " there, drawn smaller: back to its own size");
            check(smaller, CrashHelp.step(e, "", "", false, false, false), e + " on Xclipse, with its one driver");
            check(restart, CrashHelp.step(e, "", "", false, false, true), e + " there, drawn small already");
            check(system, CrashHelp.step(e, null, "t30", true, false, false), e + " of a run that did not say its driver: the pick");
        }
        check(driver, CrashHelp.step("crash-try-anyway", "t30", "t30", true, false, false), "a driver that lacks something: another one");
        check(null, CrashHelp.step("crash-try-anyway", "", "", false, false, false), "and no offer where there is no other");
        check(null, CrashHelp.step("oom-alloc", "t30", "t30", true, false, false), "another end keeps the table's words");
        check(null, CrashHelp.step(null, "t30", "t30", true, false, false), "no id");
        if (!CrashHelp.text(full, "").contains("It may stop again.") || CrashHelp.text(full, "").contains("safest")) throw new AssertionError("1x is a try, no cure");
        for (CrashHelp.Step s : CrashHelp.Step.values()) {
            if (CrashHelp.text(s, "Turnip").isEmpty() || (CrashHelp.button(s) == null) != (s == restart)) throw new AssertionError(s + ": every step has words, and a button unless the player does it");
            n++;
        }
        System.out.println("ok " + n);
    }
}
