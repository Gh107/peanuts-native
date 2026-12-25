package dev.peanuts.companion;

import dev.peanuts.Bridge;

import android.app.Presentation;
import android.content.Context;
import android.os.Bundle;
import android.view.Display;
import android.view.WindowManager;

/** The companion page (CompanionPage) on the second display, owned by the game's activity */
final class CompanionPresentation extends Presentation {
    private final CompanionPage page;
    private boolean paused;

    CompanionPresentation(Context outer, Display display, String gameName) {
        super(outer, display, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen);
        page = new CompanionPage(getContext(), getWindow(), gameName);
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        getWindow().setLayout(WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.MATCH_PARENT);
        getWindow().setDecorFitsSystemWindows(false);
        setContentView(page.create());
    }

    @Override protected void onStart() { super.onStart(); paused = false; page.start(); }
    @Override protected void onStop() { paused = false; page.stop(); super.onStop(); }

    /** Pauses page polling and presence while hidden without unregistering window observers. */
    void pausePage() {
        paused = true;
        page.pause();
    }

    /** Resumes a paused page and requests a fresh frame so the restored window repaints immediately. */
    void resumePage() {
        if (paused) {
            paused = false;
            try { Bridge.frameAgain(); } catch (UnsatisfiedLinkError ignored) {}
        }
        page.start();
    }

    boolean isPaused() { return paused; }

    /** Full page teardown fallback when dismissing without waiting for onStop. */
    void stopPage() {
        paused = false;
        page.stop();
    }
}
