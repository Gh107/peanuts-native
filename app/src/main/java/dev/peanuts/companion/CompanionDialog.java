package dev.peanuts.companion;

import android.app.Activity;
import android.app.Dialog;
import android.os.Bundle;
import android.view.KeyEvent;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;

/**
 * The companion page (CompanionPage) over the game, on a device with one screen: the in-game menu's Companion row opens it, Back or B closes it (Companion.openHere).
 * A window of its own over the game's, so the game's window draws nothing new for it. The game runs on behind: the runtime only ticks while the game does
 * (crates/rt-companion/src/host/runtime.rs run), so a page over a paused game would stand still and take no touch. Focusable, unlike the second screen's page: Back and the
 * controller are this window's while it is open.
 */
final class CompanionDialog extends Dialog {
    private final CompanionPage page;

    CompanionDialog(Activity game, String gameName) {
        super(game, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen);
        page = new CompanionPage(getContext(), getWindow(), gameName);
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        setContentView(page.create());
        dev.peanuts.app.JoyConWindow.watch(getWindow());
        // CompanionPage sets both for the second screen, where the game keeps the focus (ALT_FOCUSABLE_IM alone would keep the keyboard off this window)
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM);
        getWindow().getAttributes().layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;   // as the game's window
        getWindow().setDecorFitsSystemWindows(false);
        WindowInsetsController c = getWindow().getInsetsController();
        if (c != null) { c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE); c.hide(WindowInsets.Type.systemBars()); }
    }

    @Override protected void onStart() { super.onStart(); page.start(); }
    @Override protected void onStop() { page.stop(); super.onStop(); }

    /** B closes it as Back does: a controller has no Back key */
    @Override public boolean onKeyUp(int keyCode, KeyEvent e) {
        if (keyCode == KeyEvent.KEYCODE_BUTTON_B) { cancel(); return true; }
        return super.onKeyUp(keyCode, e);
    }
}
