package dev.peanuts.ingame;

/** Doctor on the JVM (no argument; prints "ok" or throws) */
public final class DoctorJvmTest {
    private static void check(Object got, Object want, String what) { if (!java.util.Objects.equals(got, want)) throw new AssertionError(what + ": " + got + ", not " + want); }

    public static void main(String[] a) {
        check(Doctor.find(2, 99, Float.NaN, 9), Doctor.Finding.NOTHING_YET, "no frames, no verdict");
        check(Doctor.find(2, 99, 0.4f, 9), Doctor.Finding.HOT, "heat first: it slows the rest");
        check(Doctor.find(0, 97, 0.5f, 0), Doctor.Finding.GPU, "slow with a busy GPU");
        check(Doctor.find(0, 60, 0.5f, 0), Doctor.Finding.CPU, "slow with a GPU that waits");
        check(Doctor.find(0, 90, 0.5f, 0), Doctor.Finding.SLOW, "in between neither is named");
        check(Doctor.find(0, -1, 0.5f, 3), Doctor.Finding.SLOW, "slow without a GPU reading");
        check(Doctor.find(0, -1, 1f, 3), Doctor.Finding.STUTTERS, "on pace but for single long frames");
        check(Doctor.find(0, 97, 1f, 0), Doctor.Finding.FINE, "a busy GPU that keeps pace is no fault");
        check(Doctor.find(1, 40, 1f, 1), Doctor.Finding.WARM, "warm");
        check(Doctor.against(60, 57.6f), "2 fps more than last time", "more");
        check(Doctor.against(41.2f, 44), "3 fps less than last time", "less");
        check(Doctor.against(60.2f, 59.8f), "As fast as last time", "the same, rounded");
        check(Doctor.against(Float.NaN, 60), null, "nothing measured yet");
        System.out.println("ok");
    }
}
