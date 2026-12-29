package dev.peanuts.online;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;

/** One renewal of an online pass that a game start waits for, up to a limit. Plain Java. */
final class RenewWait {
    private RenewWait() {}

    /**
     * Waits while busy says a renewal already runs, then asks prepare, which answers at once when nothing is due or when another renewal got in first: then again.
     * Whether it was done within ms. Never on the UI thread, where prepare answers
     */
    static boolean run(BooleanSupplier busy, Consumer<Runnable> prepare, long ms) {
        long until = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(ms);
        try {
            do {
                while (busy.getAsBoolean()) {
                    if (System.nanoTime() - until >= 0) return false;
                    Thread.sleep(50);
                }
                CountDownLatch done = new CountDownLatch(1);
                prepare.accept(done::countDown);
                if (!done.await(until - System.nanoTime(), TimeUnit.NANOSECONDS)) return false;
            } while (busy.getAsBoolean());
            return true;
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return false;
        }
    }
}
