package dev.peanuts.app;

import android.view.ActionMode;
import android.view.KeyEvent;
import android.view.KeyboardShortcutGroup;
import android.view.Menu;
import android.view.MenuItem;
import android.view.MotionEvent;
import android.view.SearchEvent;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityEvent;
import android.widget.FrameLayout;

import java.lang.ref.WeakReference;
import java.util.List;
import java.util.Map;
import java.util.WeakHashMap;

/**
 * The Joy-Cons in every window but the game's (GameActivity reads them itself): what they send passes JoyConKeys before the window's own callback. All else goes on as
 * it is. A class, no Proxy: HomePinch takes a Proxy for its own.
 */
public final class JoyConWindow implements Window.Callback {
    private final Window.Callback to;
    private final JoyConKeys keys;

    private JoyConWindow(Window w) {
        to = w.getCallback();
        keys = new JoyConKeys(new JoyCons(w.getContext()), w::getDecorView);
    }

    // by the window's decor, weakly both ways: Activity.recreate keeps the decor, and with it the repeat of a stick the old activity saw held (as FocusFrame.WATCHERS)
    private static final Map<View, WeakReference<JoyConKeys>> KEYS = new WeakHashMap<>();

    /** Once for a window, however often it is called */
    public static void watch(Window w) {
        if (w.getCallback() == null || w.getCallback() instanceof JoyConWindow) return;
        JoyConWindow now = new JoyConWindow(w);
        w.setCallback(now);
        if (w.peekDecorView() == null) return;   // a new window
        WeakReference<JoyConKeys> was = KEYS.put(w.peekDecorView(), new WeakReference<>(now.keys));
        JoyConKeys before = was == null ? null : was.get();
        if (before != null) before.letGo();
    }

    /** The same for a PopupWindow, which has no callback: its content in a frame that sees the keys first */
    public static View popup(View content) {
        FrameLayout f = new FrameLayout(content.getContext()) {
            private final JoyConKeys keys = new JoyConKeys(new JoyCons(getContext()), this::getRootView);
            @Override public boolean dispatchKeyEvent(KeyEvent e) { return keys.key(e, super::dispatchKeyEvent); }
            @Override public boolean dispatchGenericMotionEvent(MotionEvent e) { return keys.motion(e, super::dispatchGenericMotionEvent); }
            @Override public void onWindowFocusChanged(boolean has) {
                super.onWindowFocusChanged(has);
                if (!has) keys.letGo(); else if (findFocus() == null) requestFocus();   // in touch mode its rows take no focus, and without one no key comes here
            }
            @Override protected void onDetachedFromWindow() { keys.letGo(); super.onDetachedFromWindow(); }
        };
        f.setFocusableInTouchMode(true);
        f.setDescendantFocusability(FrameLayout.FOCUS_AFTER_DESCENDANTS);
        f.setDefaultFocusHighlightEnabled(false);
        f.addView(content);
        return f;
    }

    @Override public boolean dispatchKeyEvent(KeyEvent e) { return keys.key(e, to::dispatchKeyEvent); }
    @Override public boolean dispatchGenericMotionEvent(MotionEvent e) { return keys.motion(e, to::dispatchGenericMotionEvent); }
    @Override public void onWindowFocusChanged(boolean has) { if (!has) keys.letGo(); to.onWindowFocusChanged(has); }

    @Override public boolean dispatchKeyShortcutEvent(KeyEvent e) { return to.dispatchKeyShortcutEvent(e); }
    @Override public boolean dispatchTouchEvent(MotionEvent e) { return to.dispatchTouchEvent(e); }
    @Override public boolean dispatchTrackballEvent(MotionEvent e) { return to.dispatchTrackballEvent(e); }
    @Override public boolean dispatchPopulateAccessibilityEvent(AccessibilityEvent e) { return to.dispatchPopulateAccessibilityEvent(e); }
    @Override public View onCreatePanelView(int id) { return to.onCreatePanelView(id); }
    @Override public boolean onCreatePanelMenu(int id, Menu m) { return to.onCreatePanelMenu(id, m); }
    @Override public boolean onPreparePanel(int id, View v, Menu m) { return to.onPreparePanel(id, v, m); }
    @Override public boolean onMenuOpened(int id, Menu m) { return to.onMenuOpened(id, m); }
    @Override public boolean onMenuItemSelected(int id, MenuItem i) { return to.onMenuItemSelected(id, i); }
    @Override public void onPanelClosed(int id, Menu m) { to.onPanelClosed(id, m); }
    @Override public void onWindowAttributesChanged(WindowManager.LayoutParams p) { to.onWindowAttributesChanged(p); }
    @Override public void onContentChanged() { to.onContentChanged(); }
    @Override public void onAttachedToWindow() { to.onAttachedToWindow(); }
    @Override public void onDetachedFromWindow() { keys.letGo(); to.onDetachedFromWindow(); }
    @Override public boolean onSearchRequested() { return to.onSearchRequested(); }
    @Override public boolean onSearchRequested(SearchEvent e) { return to.onSearchRequested(e); }
    @Override public ActionMode onWindowStartingActionMode(ActionMode.Callback c) { return to.onWindowStartingActionMode(c); }
    @Override public ActionMode onWindowStartingActionMode(ActionMode.Callback c, int type) { return to.onWindowStartingActionMode(c, type); }
    @Override public void onActionModeStarted(ActionMode m) { to.onActionModeStarted(m); }
    @Override public void onActionModeFinished(ActionMode m) { to.onActionModeFinished(m); }
    @Override public void onProvideKeyboardShortcuts(List<KeyboardShortcutGroup> l, Menu m, int device) { to.onProvideKeyboardShortcuts(l, m, device); }
    @Override public void onPointerCaptureChanged(boolean has) { to.onPointerCaptureChanged(has); }
}
