package dev.peanuts.ui;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.drawable.Drawable;
import android.view.View;
import android.view.ViewTreeObserver;

/**
 * The controller's focus frame (upstream's PadFocus.frame, put on the focused view as its foreground by PadFocus.watch) where the view is on screen. A view
 * draws its foreground in its scrolled coordinates, and a one-line text with its gravity centred scrolls far: a TextView lays a single line out on a very
 * wide line and scrolls to its middle. So on every button (Ui.button, PUi.button), every tab of a Segmented and every chip, all one-line and centred, the
 * frame was drawn far off to the right and only the background's faint focus tint, or Android's grey default highlight, showed: Check for updates on About
 * showed nothing at all. Here the frame follows the view's scroll back. It also says it shows the focus, so Android adds no grey highlight of its own.
 */
public final class FocusFrame extends Drawable {
    private final View view;
    private final Drawable frame;

    private FocusFrame(View view, Drawable frame) {
        this.view = view;
        this.frame = frame;
    }

    // the watcher by its window's decor; held weakly both ways (the observer holds the watcher, and the watcher reaches the decor through the view it lit)
    private static final java.util.Map<View, java.lang.ref.WeakReference<ViewTreeObserver.OnGlobalFocusChangeListener>> WATCHERS = new java.util.WeakHashMap<>();

    /**
     * PadFocus.watch (PEANUTS hook): its focus watcher on a window, in place of the one an earlier activity left there. Android keeps the window when it
     * makes an activity again for a change of look (Activity.recreate after a theme is chosen), so its decor still held the old activity's watcher.
     * Each watcher puts back the foreground it found, and the second one found the first one's frame: every view the focus passed kept its frame
     */
    public static void watch(View decor, ViewTreeObserver.OnGlobalFocusChangeListener l) {
        ViewTreeObserver o = decor.getViewTreeObserver();
        java.lang.ref.WeakReference<ViewTreeObserver.OnGlobalFocusChangeListener> was = WATCHERS.put(decor, new java.lang.ref.WeakReference<>(l));
        ViewTreeObserver.OnGlobalFocusChangeListener before = was == null ? null : was.get();
        if (before != null && o.isAlive()) o.removeOnGlobalFocusChangeListener(before);
        o.addOnGlobalFocusChangeListener(l);
    }

    /** PadFocus.watch (PEANUTS hook): the frame for this view, drawn where the view shows */
    public static Drawable at(View view, Drawable frame) {
        return frame == null ? null : new FocusFrame(view, frame);
    }

    @Override public void draw(Canvas canvas) {
        int sx = view.getScrollX(), sy = view.getScrollY();
        if (sx == 0 && sy == 0) { frame.draw(canvas); return; }
        int save = canvas.save();
        canvas.translate(sx, sy);
        frame.draw(canvas);
        canvas.restoreToCount(save);
    }

    @Override protected void onBoundsChange(Rect bounds) { frame.setBounds(bounds); }

    // the focus shows (View.isDefaultFocusHighlightNeeded asks the foreground): no grey default highlight over the frame
    @Override public boolean isStateful() { return true; }
    @Override public boolean hasFocusStateSpecified() { return true; }
    @Override protected boolean onStateChange(int[] state) { return false; }

    @Override public void setAlpha(int alpha) { frame.setAlpha(alpha); }
    @Override public void setColorFilter(ColorFilter cf) { frame.setColorFilter(cf); }
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
}
