package dev.peanuts.ui;

import android.app.Activity;
import android.view.MotionEvent;
import android.view.ScaleGestureDetector;
import android.view.Window;

import java.lang.reflect.InvocationHandler;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Proxy;
import java.util.function.BooleanSupplier;
import java.util.function.IntPredicate;

/**
 * Two fingers pinch Home's covers larger or smaller (Grid and Covers): every touch of the window passes here first (its Window.Callback, wrapped once),
 * a ScaleGestureDetector reads it, and only once two fingers really pinch (a quarter larger or a fifth smaller) does the pinch take the touch: the views
 * under it get a cancel, and each step asks Library for one column less (larger) or more. One finger, and every touch while Home is not in such a view,
 * goes on as before.
 */
final class HomePinch {
    private HomePinch() {}

    /** Wraps a's window once. active: Home shows a view that pinches; step(+1 more columns, -1 fewer): false when that view is at its end */
    static void watch(Activity a, BooleanSupplier active, IntPredicate step) {
        Window w = a.getWindow();
        Window.Callback orig = w.getCallback();
        if (orig == null || Proxy.isProxyClass(orig.getClass())) return;
        boolean[] pinching = {false};
        float[] acc = {1f};
        ScaleGestureDetector det = new ScaleGestureDetector(a, new ScaleGestureDetector.SimpleOnScaleGestureListener() {
            @Override public boolean onScaleBegin(ScaleGestureDetector d) { acc[0] = 1f; return active.getAsBoolean(); }
            @Override public boolean onScale(ScaleGestureDetector d) {
                acc[0] *= d.getScaleFactor();
                if (acc[0] > 1.25f || acc[0] < 0.8f) {
                    pinching[0] = true;
                    step.test(acc[0] > 1f ? -1 : 1);
                    acc[0] = 1f;
                }
                return true;
            }
        });
        det.setQuickScaleEnabled(false);   // a double tap and drag stays a double tap
        InvocationHandler h = (proxy, m, args) -> {
            if ("dispatchTouchEvent".equals(m.getName()) && args != null && args.length == 1 && args[0] instanceof MotionEvent) {
                MotionEvent e = (MotionEvent) args[0];
                boolean was = pinching[0];
                if (e.getPointerCount() > 1 || was) det.onTouchEvent(e);
                else if (e.getActionMasked() == MotionEvent.ACTION_DOWN) det.onTouchEvent(e);
                if (pinching[0]) {
                    if (!was) {   // the pinch takes the touch: what was under the fingers lets go
                        MotionEvent cancel = MotionEvent.obtain(e);
                        cancel.setAction(MotionEvent.ACTION_CANCEL);
                        orig.dispatchTouchEvent(cancel);
                        cancel.recycle();
                    }
                    int act = e.getActionMasked();
                    if (act == MotionEvent.ACTION_UP || act == MotionEvent.ACTION_CANCEL) pinching[0] = false;
                    return true;
                }
            }
            try { return m.invoke(orig, args); }
            catch (InvocationTargetException ex) { throw ex.getCause(); }
        };
        w.setCallback((Window.Callback) Proxy.newProxyInstance(Window.Callback.class.getClassLoader(), new Class<?>[] {Window.Callback.class}, h));
    }
}
