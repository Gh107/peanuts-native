package dev.peanuts.app;

import java.io.File;
import java.io.IOException;

/**
 * What the game's process does to have a game started in its place: another program of the application (oe::ExecuteProgram), or the same one after the GPU driver
 * lost the device. ProgramSwitchActivity, in the launcher's process, waits for this process to end and starts it. Called by nxlaunch.c on plain host threads
 */
final class ProgramRelay {
    private ProgramRelay() {}

    /** What the host was started with (GameActivity.start). A return by the app's icon (GameReturn) makes a new screen with a shorter intent, without the player: the game would start on another one's save */
    static volatile android.content.Intent ranWith;
    static android.content.Intent startedWith(android.app.Activity a) { android.content.Intent i = ranWith; return i != null ? i : a.getIntent(); }

    private static final java.util.concurrent.atomic.AtomicInteger execSeq = new java.util.concurrent.atomic.AtomicInteger();

    /**
     * oe::ExecuteProgram(index, param) from nxlaunch.c (exec_program_cb, a plain host thread; the host stopped audio and graphics): the launch parameter goes into a
     * cache file, the save lock is released and ProgramSwitchActivity starts on this screen's display, which waits for this process to end and starts program index.
     * true once it is started and this screen finishes (the host then exits); false leaves the game running: no game screen, a shader capture, a Local Play room
     */
    static boolean executeProgram(int index, byte[] param) {
        final GameActivity a = GameActivity.activeInstance;
        if (a == null || a.isFinishing() || dev.peanuts.build.ShaderCapture.active(a) || dev.peanuts.local.LocalStart.active()) return false;
        String paramPath = null;
        if (param != null && param.length > 0) {
            File dst = new File(a.getCacheDir(), "oe-launch-" + android.os.Process.myPid() + "-" + execSeq.incrementAndGet() + ".bin"), tmp = new File(dst.getPath() + ".tmp");
            try (java.io.FileOutputStream out = new java.io.FileOutputStream(tmp)) { out.write(param); out.getFD().sync(); }
            catch (IOException e) { android.util.Log.w("nxnative", "ExecuteProgram: cannot write the launch parameter", e); return false; }
            if (!tmp.renameTo(dst)) { android.util.Log.w("nxnative", "ExecuteProgram: cannot rename " + tmp); return false; }
            paramPath = dst.getPath();
        }
        return relay(a, index, paramPath, (int) (Long.parseUnsignedLong(startedWith(a).getStringExtra("title_id"), 16) & 0xF), false);   // DM_PREV_PROGRAM of the next program
    }

    /**
     * The GPU driver lost the device (nxlaunch.c gpu_lost_cb, a plain host thread; the host ends the process next): the same program starts again through the same
     * relay, with the launch parameter it had. false: the host ends as it did, and the launcher says what happened: no game screen in front (Android starts none
     * from the background), a shader capture, a Local Play room
     */
    static boolean restartAfterLoss() {
        final GameActivity a = GameActivity.activeInstance;
        if (a == null || a.isFinishing() || GameActivity.hostInBackground || dev.peanuts.build.ShaderCapture.active(a) || dev.peanuts.local.LocalStart.active()) return false;
        android.content.Intent cur = startedWith(a);
        String param = cur.getStringExtra("oe_launch_param");
        return relay(a, (int) (Long.parseUnsignedLong(cur.getStringExtra("title_id"), 16) & 0xF), "none".equals(param) ? null : param, cur.getIntExtra("oe_prev_program", -1), true);
    }

    /** Starts ProgramSwitchActivity for program index and finishes this screen; true once that is done. again: the same program after a lost GPU */
    private static boolean relay(GameActivity a, int index, String paramFile, int from, boolean again) {
        final java.util.concurrent.CountDownLatch done = new java.util.concurrent.CountDownLatch(1);
        final java.util.concurrent.atomic.AtomicInteger step = new java.util.concurrent.atomic.AtomicInteger();   // 0 waiting, 1 running, 2 too late (refused), 3 taken
        a.ui.post(() -> {
            try {
                if (!step.compareAndSet(0, 1) || GameActivity.activeInstance != a || a.isFinishing() || again && GameActivity.hostInBackground) return;
                GameActivity.restarting = again;
                if (again) ExitWatch.restarts();
                else ExitWatch.stopped();
                dev.peanuts.launch.PlayTime.flush(a);
                dev.peanuts.companion.Companion.stop(a);
                if (!again) GameActivity.dropLock();   // again: a save may still be written, its lock goes with the process
                android.content.Intent cur = startedWith(a);
                String card = cur.getStringExtra("peanuts_driver_fallback_id");
                if (card == null || card.isEmpty()) card = cur.getStringExtra("peanuts_list_id");
                int display = a.getDisplay() != null ? a.getDisplay().getDisplayId() : android.view.Display.DEFAULT_DISPLAY;
                android.content.Intent sw = new android.content.Intent(a, ProgramSwitchActivity.class)
                        .putExtra("old_pid", android.os.Process.myPid())
                        .putExtra("card_id", card == null || card.isEmpty() ? cur.getStringExtra("title_id") : card)
                        .putExtra("game", cur.getStringExtra("game"))
                        .putExtra("to_program", index)
                        .putExtra("from_program", from)
                        .putExtra("gpu_lost", again).putExtra("title_id", cur.getStringExtra("title_id")).putExtra("name", cur.getStringExtra("name")).putExtra("pack", cur.getStringExtra("pack"))
                        .putExtra("display_id", display);
                if (paramFile != null) sw.putExtra("param_file", paramFile);
                for (String k : new String[] {"no_pause", "show_when_locked", "frontend"}) if (cur.getBooleanExtra(k, false)) sw.putExtra(k, true);
                String who = cur.getStringExtra(dev.peanuts.users.WhoPlays.EXTRA);
                if (who != null) sw.putExtra(dev.peanuts.users.WhoPlays.EXTRA, who);   // the same player: the next program opens the same user's save
                if (display == android.view.Display.DEFAULT_DISPLAY || !dev.peanuts.screens.Screens.startOn(a, sw, display)) a.startActivity(sw);
                a.finish();
                a.overridePendingTransition(0, 0);
                step.set(3);
            } finally {
                done.countDown();
            }
        });
        try { done.await(3, java.util.concurrent.TimeUnit.SECONDS); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }
        if (step.compareAndSet(0, 2)) return false;   // the screen's thread never ran it: refused, and it will not run later
        try { done.await(); } catch (InterruptedException ignored) { Thread.currentThread().interrupt(); }   // running: its answer, however late
        return step.get() == 3;
    }
}
