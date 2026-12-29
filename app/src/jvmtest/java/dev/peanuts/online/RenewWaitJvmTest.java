package dev.peanuts.online;

import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

/** What a game start waits for when its online pass is due (RenewWait). */
public final class RenewWaitJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    public static void main(String[] args) {
        AtomicInteger asked = new AtomicInteger();
        check(RenewWait.run(() -> false, done -> { asked.incrementAndGet(); done.run(); }, 1000), "nothing due: answered at once");
        check(asked.get() == 1, "asked once");

        AtomicBoolean busy = new AtomicBoolean(true), early = new AtomicBoolean();
        new Thread(() -> { sleep(200); busy.set(false); }).start();   // the launcher's own renewal, still under way when the start asks
        check(RenewWait.run(busy::get, done -> { early.set(busy.get()); done.run(); }, 5000), "waits for the one that runs");
        check(!early.get(), "asks only after it: prepare answers at once while busy");

        asked.set(0);
        busy.set(false);   // Home's renewal of another user gets in between: prepare answers at once, without a new pass
        check(RenewWait.run(busy::get, done -> {
            if (asked.incrementAndGet() == 1) { busy.set(true); new Thread(() -> { sleep(150); busy.set(false); }).start(); }
            done.run();
        }, 5000), "a lost race is not a renewal");
        check(asked.get() == 2, "asked again after the other one");

        asked.set(0);
        check(!RenewWait.run(() -> true, done -> asked.incrementAndGet(), 150), "a sign-in that waits for the browser does not hold the start");
        check(asked.get() == 0, "and nothing is asked");
        long t = System.nanoTime();
        check(!RenewWait.run(() -> false, done -> { }, 150), "a service that does not answer");
        check(System.nanoTime() - t < 3_000_000_000L, "the start goes on at the limit");
        System.out.println("ok");
    }

    private static void sleep(long ms) { try { Thread.sleep(ms); } catch (InterruptedException e) { throw new AssertionError(e); } }
}
