package dev.peanuts.app;

import android.app.Activity;
import android.graphics.Color;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.view.Gravity;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.widget.FrameLayout;
import android.widget.TextView;

import java.io.File;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/**
 * The graphics selftest, in a process of its own (":selftest"), with no game and no pack: a full-screen SurfaceView whose surface goes to nxhost_vk_selftest(window, 600)
 * on a thread of its own. The replay clears a texture in placed guest memory to a colour with a white 128x128 square, reads two texels back and presents it for 600 frames
 * (about 10 s) while the colour goes round the hues. The result is shown as PASS or FAIL with the return code, and the log (logs/selftest-*.log) is what Share log sends next.
 * The game's on-screen controls are drawn over it, so their layout and settings can be tried without a game.
 */
public final class SelftestActivity extends Activity implements SurfaceHolder.Callback {
    private static final int FRAMES = 600;

    private TextView status;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private boolean running;
    private boolean conformanceMode;
    private int latencyMode;
    private File log;
    private String conformanceFilter;
    private String conformanceOut;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        Native.loadStandalone();   // decoupled from Profile in generic-host builds; per-game builds still fall back cleanly
        conformanceMode = getIntent() != null && getIntent().getBooleanExtra("conformance", false);
        if (!conformanceMode && getIntent() != null) {
            int mode = getIntent().getIntExtra("latency", 0);
            if (mode == 12) latencyMode = mode;
        }
        conformanceFilter = getIntent() != null ? getIntent().getStringExtra("filter") : null;
        conformanceOut = getIntent() != null ? getIntent().getStringExtra("out") : null;
        FrameLayout root = new FrameLayout(this);
        SurfaceView surface = new SurfaceView(this);
        if (latencyMode != 0) surface.setKeepScreenOn(true);
        surface.getHolder().addCallback(this);
        root.addView(surface);
        status = new TextView(this);
        status.setTextColor(Color.WHITE);
        status.setShadowLayer(4, 0, 0, Color.BLACK);
        status.setTextSize(latencyMode == 0 ? 20 : 16);
        status.setGravity(Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        status.setPadding(24, 48, 24, 24);
        root.addView(status);
        // The game's on-screen controls over the test picture, to try their layout, size and opacity without a game (their presses go nowhere)
        if (latencyMode == 0) root.addView(new TouchControls(this, Native.hasInput()), new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        setContentView(root);
        log = new File(LogProvider.dir(this), (conformanceMode ? "conformance-" : "selftest-") + new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new Date()) + ".log");
        if (Native.openLog(log.getPath()) != 0) { status.setText("FAIL: cannot open the log " + log); return; }
        Native.note("graphics selftest: nxnative " + BuildConfig.VERSION_NAME + " (" + BuildConfig.NX_COMMIT + "); device " + Build.MANUFACTURER + " " + Build.MODEL
                + ", Android " + Build.VERSION.RELEASE + " (SDK " + Build.VERSION.SDK_INT + "), " + Build.SUPPORTED_ABIS[0]);
        if (conformanceMode) {
            if (conformanceOut == null || conformanceOut.isEmpty()) conformanceOut = new File(LogProvider.dir(this), "conformance-report.json").getPath();
            status.setText(Native.hasConformance() ? "Conformance suite: waiting for the surface" : "FAIL: this host has no nxhost_vk_conformance");
        } else {
            status.setText(Native.hasSelftest() ? "Graphics self-test: waiting for the surface" : "FAIL: this host has no nxhost_vk_selftest");
        }
    }

    @Override public void surfaceCreated(SurfaceHolder h) {
        boolean ready = conformanceMode ? Native.hasConformance() : Native.hasSelftest();
        if (running || !ready) { Native.setSurface(h.getSurface()); return; }
        running = true;
        status.setText(conformanceMode
                ? "Conformance suite running..."
                : latencyMode != 0 ? "Synthetic latency test / 4 settings, two passes"
                : "Graphics self-test running (" + FRAMES + " frames, about " + FRAMES / 60 + " s)");
        Thread t = new Thread(null, () -> {
            // the selftest runs on the GPU driver the player picked, as a game does (GpuDriver.env at a game's start). This process is its own and
            // took nothing from the launcher, so it tested the system's driver: a phone whose own driver is Vulkan 1.1 failed here with a working custom
            // driver picked (GitHub #15: Adreno 650 with Turnip)
            GpuDriver.Info drv = GpuDriver.selected(SelftestActivity.this);
            Native.note("graphics selftest: GPU driver: " + (drv == null ? "system" : drv.label() + " (" + drv.dir + ")"));
            java.util.ArrayList<String> env = new java.util.ArrayList<>();
            if (drv != null) env.add("DM_VK_DRIVER=" + drv.dir.getPath());
            Prefs.latencyEnv(this, env, latencyMode);
            Native.selftestEnv(env.toArray(new String[0]));
            int rc = conformanceMode
                    ? Native.conformance(h.getSurface(), conformanceFilter, conformanceOut)
                    : Native.selftest(h.getSurface(), latencyMode == 0 ? FRAMES : 4816);
            String report = latencyMode == 0 || rc != 0 ? "" : LatencyReport.read(log);
            ui.post(() -> {
                status.setTextColor(rc == 0 ? Color.GREEN : Color.RED);
                status.setText((latencyMode == 0 ? "" : "Graphics checks / ") + (rc == 0 ? "PASS" : "FAIL") + " (return code " + rc + ")"
                        + report
                        + (conformanceMode ? "\nReport: " + conformanceOut : "")
                        + "\nBack to return; Share log sends this run's log.");
            });
        }, "nxselftest", 1 << 20);
        t.start();
    }

    @Override public void surfaceChanged(SurfaceHolder h, int format, int w, int ht) { if (running) Native.setSurface(h.getSurface()); }

    @Override public void surfaceDestroyed(SurfaceHolder h) { Native.setSurface(null); }

    /** The Vulkan device and the selftest's state live in this process: leaving ends it, so the next run starts fresh */
    @SuppressWarnings("deprecation")
    @Override public void onBackPressed() {
        Native.note("graphics selftest: left by the user");
        finish();
        ui.postDelayed(() -> Process.killProcess(Process.myPid()), 300);
    }
}
