package dev.peanuts.ui;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.RectF;
import android.graphics.drawable.Drawable;
import android.os.Bundle;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.VelocityTracker;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.ViewGroup;
import android.view.accessibility.AccessibilityNodeInfo;

import java.util.ArrayList;
import java.util.List;

/**
 * Row's and Carousel's strip of covers (HomeViews): every game's cover, the chosen one large, the others small beside it. Row keeps the chosen one at the
 * left edge, the next ones after it; Carousel keeps it in the middle, its neighbours looking in at the edges. One focusable view for a controller: left and
 * right choose the game before or after it (the covers glide, 150 ms in Row, 200 ms in Carousel; a fade under reduced motion), A is the cover's tap, up and
 * down leave the strip. A finger swipes it (a drag follows the finger, a flick carries on, it settles on a game, never past the ends).
 * A tap chooses a cover and activates it if already selected or if it's a carousel cartridge. A long press is its second action. Covers move by transforms only:
 * a move lays nothing out. TalkBack reads the chosen game and scrolls with its gestures.
 */
final class HomeShelf extends ViewGroup implements FocusGlide.Part {
    /** What the strip tells its owner (Library) */
    interface Listener {
        /** Another game is the chosen one; byUser: a key, a swipe or a tap (not a rebuild) */
        void chosen(int index, boolean byUser);
        void tap(int index);
        void hold(int index);
        /** What TalkBack says for the game at index */
        CharSequence describe(int index);
    }

    private final boolean carousel;
    private final boolean tapCartridges;
    private final float aspect;
    private final RectF selectedBounds = new RectF();
    private final android.graphics.Matrix inverse = new android.graphics.Matrix();
    private final float[] point = new float[2];
    private final Listener listener;
    private final List<View> covers = new ArrayList<>();
    private int big, small, gap;
    private int sel;
    private float pos;   // the strip's place in games: sel when it rests, fractional while it moves
    private ValueAnimator settle;
    private Drawable frame;   // the app's focus frame (PadFocus puts it on the focused view as its foreground): drawn round the chosen cover, not the strip
    private final android.graphics.Rect fr = new android.graphics.Rect();
    private final int slop, minFling;
    private VelocityTracker tracker;
    private float downX, downY, downPos;
    private boolean dragging, pressed;
    private final Runnable longPress;
    private final int[] at = new int[2];

    HomeShelf(Context c, boolean carousel, boolean cartridges, Listener l) {
        super(c);
        this.carousel = carousel;
        tapCartridges = cartridges;
        aspect = cartridges ? HomeViews.CARD_ASPECT : 1f;
        listener = l;
        setFocusable(true);
        setFocusableInTouchMode(false);
        setClipChildren(false);
        setClipToPadding(false);
        setWillNotDraw(false);
        setDescendantFocusability(FOCUS_BLOCK_DESCENDANTS);
        setDefaultFocusHighlightEnabled(false);   // the frame round the chosen cover is the focus: no grey over the whole strip
        ViewConfiguration vc = ViewConfiguration.get(c);
        slop = vc.getScaledTouchSlop();
        minFling = vc.getScaledMinimumFlingVelocity();
        longPress = () -> {
            if (!pressed || dragging) return;
            pressed = false;
            int i = under(downX, downY);
            if (i < 0) return;
            performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS);
            if (i != sel) choose(i, true, true);
            listener.hold(i);
        };
    }

    /** The covers (one per game, in the order shown) and the game chosen; sizes in px */
    void set(List<View> views, int chosen, int bigPx, int smallPx, int gapPx) {
        if (settle != null) { settle.cancel(); settle = null; }
        dragging = false;
        pressed = false;
        removeCallbacks(longPress);
        if (tracker != null) { tracker.recycle(); tracker = null; }
        removeAllViews();
        covers.clear();
        covers.addAll(views);
        big = bigPx; small = smallPx; gap = gapPx;
        for (View v : views) {
            v.setClickable(false);
            v.setFocusable(false);
            v.setLongClickable(false);
            v.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
            addView(v, new LayoutParams(coverWidth(), big));
        }
        sel = covers.isEmpty() ? 0 : Math.max(0, Math.min(covers.size() - 1, chosen));
        pos = sel;
        place();
        describe();
    }

    int chosen() { return sel; }

    /** The covers' sizes again (Library fits the large one to the room the page leaves): laid out anew */
    void resize(int bigPx, int smallPx) {
        if (bigPx == big && smallPx == small) return;
        big = bigPx; small = smallPx;
        for (View v : covers) { ViewGroup.LayoutParams lp = v.getLayoutParams(); lp.width = coverWidth(); lp.height = big; }
        requestLayout();
    }
    int count() { return covers.size(); }
    View cover(int i) { return i >= 0 && i < covers.size() ? covers.get(i) : null; }

    /** Chooses a game: glides there (animate), else jumps; byUser tells the listener a person did it */
    void choose(int i, boolean animate, boolean byUser) {
        if (covers.isEmpty()) return;
        i = Math.max(0, Math.min(covers.size() - 1, i));
        boolean changed = i != sel;
        sel = i;
        if (settle != null) settle.cancel();
        if (animate && Motion.on() && Math.abs(pos - i) > 0.001f) {
            settle = ValueAnimator.ofFloat(pos, i);
            settle.setDuration(carousel ? 200 : 150);
            settle.setInterpolator(Motion.OUT);
            settle.addUpdateListener(x -> { pos = (float) x.getAnimatedValue(); place(); });
            settle.start();
        } else {
            pos = i;
            place();
            if (animate && changed) {   // reduced motion: the new cover fades in where it is, nothing glides
                View v = covers.get(i);
                v.setAlpha(0.35f);
                v.animate().alpha(1f).setDuration(Motion.ENTER).setInterpolator(Motion.OUT);
            }
        }
        describe();
        if (changed) listener.chosen(i, byUser);
    }

    // ---- Layout: every cover is laid out large once; where it shows and how large is its translation and scale ----

    private int coverWidth() { return Math.round(big * aspect); }

    @Override protected void onMeasure(int w, int h) {
        int width = MeasureSpec.getSize(w);
        for (View v : covers) v.measure(MeasureSpec.makeMeasureSpec(coverWidth(), MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(big, MeasureSpec.EXACTLY));
        setMeasuredDimension(width, big);
    }

    @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {
        int width = coverWidth(), left = carousel ? (getWidth() - width) / 2 : 0;
        for (View v : covers) {
            v.layout(left, 0, left + width, big);
            if (tapCartridges) v.setCameraDistance(5.5f * big * getResources().getDisplayMetrics().density);
        }
        place();
    }

    /** Each cover's place for pos: size, then where (Row: bottoms in a line, Carousel: centres); covers far off the screen are not drawn */
    private void place() {
        int w = getWidth();
        if (w == 0 || big == 0) return;
        getLocationInWindow(at);
        float screenLeft = -at[0], screenRight = screenLeft + getRootView().getWidth();
        float width = coverWidth(), thumb = small * aspect;
        for (int i = 0; i < covers.size(); i++) {
            View v = covers.get(i);
            float d = i - pos, s = HomeViews.size(d, big, small), k = s / big;
            float x0;
            if (carousel) {
                v.setPivotX(width / 2f); v.setPivotY(big / 2f);
                v.setTranslationX(HomeViews.carouselX(d, width, thumb, gap));
                // The resting pose also applies when Android disables animation.
                v.setRotationY(tapCartridges ? HomeViews.tilt(d) : 0);
                x0 = (w - width * k) / 2f + v.getTranslationX();
            } else {
                v.setPivotX(0); v.setPivotY(big);
                v.setTranslationX(HomeViews.rowX(d, width, thumb, gap));
                x0 = v.getTranslationX();
            }
            v.setScaleX(k); v.setScaleY(k);
            if (!carousel) v.setAlpha(d < 0 ? Math.max(0f, 1f + d) : 1f);   // Row: the ones before the chosen one fade as they leave at the left
            boolean on = x0 + width * k > screenLeft - width && x0 < screenRight + width && (carousel || d > -1f);
            v.setVisibility(on ? VISIBLE : INVISIBLE);
        }
        invalidate();
    }

    /** The app's focus frame (PadFocus.watch sets it as the focused view's foreground) is kept, and drawn round the chosen cover instead of the strip */
    @Override public void setForeground(Drawable d) {
        if (frame != null) frame.setCallback(null);
        frame = d;
        if (d != null) d.setCallback(this);
        invalidate();
    }

    @Override public Drawable getForeground() { return frame; }

    @Override protected boolean verifyDrawable(Drawable who) {
        return who == frame || super.verifyDrawable(who);
    }

    /** The gliding ring (a theme's parts, FocusGlide) goes round the chosen cover, as the frame below does */
    @Override public boolean focusRect(RectF out) {
        if (covers.isEmpty()) return false;
        View v = covers.get(sel);
        out.set(0, 0, v.getWidth(), v.getHeight());
        v.getMatrix().mapRect(out);
        out.offset(v.getLeft(), v.getTop());
        return true;
    }

    @Override public float focusRadius() { return ThemeParts.radius(getContext(), ThemeParts.Part.COVER, PUi.dp(getContext(), 16)); }

    /** The frame round the chosen cover, 4 dp outside it (as a grid cover's), while a controller is on the strip */
    @Override protected void dispatchDraw(Canvas c) {
        super.dispatchDraw(c);
        if (frame == null || !isFocused() || isInTouchMode() || covers.isEmpty()) return;
        focusRect(selectedBounds);
        int out = PUi.dp(getContext(), 4);
        selectedBounds.round(fr);
        fr.inset(-out, -out);
        frame.setBounds(fr);
        frame.draw(c);
    }

    @Override protected void onFocusChanged(boolean gained, int direction, android.graphics.Rect previous) {
        super.onFocusChanged(gained, direction, previous);
        invalidate();
        if (gained && !covers.isEmpty()) listener.chosen(sel, false);
    }

    // ---- Keys ----

    @Override public boolean onKeyDown(int code, KeyEvent e) {
        switch (code) {
            case KeyEvent.KEYCODE_DPAD_LEFT:
                if (sel > 0) { Motion.held(e.getRepeatCount() > 0); choose(sel - 1, true, true); }
                return true;   // the strip has ends: no wrap, and the focus stays
            case KeyEvent.KEYCODE_DPAD_RIGHT:
                if (sel < covers.size() - 1) { Motion.held(e.getRepeatCount() > 0); choose(sel + 1, true, true); }
                return true;
            case KeyEvent.KEYCODE_DPAD_CENTER: case KeyEvent.KEYCODE_ENTER: case KeyEvent.KEYCODE_BUTTON_A:
                if (e.getRepeatCount() == 0) activate();
                return true;
            default:
                return super.onKeyDown(code, e);
        }
    }

    @Override public boolean onKeyUp(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_DPAD_LEFT || code == KeyEvent.KEYCODE_DPAD_RIGHT) { Motion.held(false); return true; }
        return super.onKeyUp(code, e);
    }

    private void activate() {
        if (covers.isEmpty()) return;
        int chosen = sel;
        pressCover();
        listener.tap(chosen);
    }

    private void pressCover() {
        View v = covers.get(sel);
        if (Motion.on()) v.animate().scaleX(v.getScaleX() * 0.97f).scaleY(v.getScaleY() * 0.97f).setDuration(Motion.SNAP).withEndAction(() -> { if (v.isAttachedToWindow()) place(); });
    }

    // ---- Touch: a drag follows the finger, a flick carries on, it settles on a game ----

    /** The covers take no touch of their own (not clickable): every touch on the strip comes here, and a vertical drag goes on to the page's scroll */
    @Override public boolean onTouchEvent(MotionEvent e) { return track(e); }

    private float step() {
        return (carousel ? (coverWidth() + small * aspect) / 2f : small * aspect) + gap;
    }

    private boolean track(MotionEvent e) {
        if (covers.isEmpty()) return false;
        if (tracker == null) tracker = VelocityTracker.obtain();
        tracker.addMovement(e);
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                downX = e.getX(); downY = e.getY();
                if (settle != null && settle.isRunning()) { settle.cancel(); dragging = true; getParent().requestDisallowInterceptTouchEvent(true); }
                else dragging = false;
                downPos = pos;
                detent = Math.round(Math.max(0, Math.min(covers.size() - 1, pos)));
                pressed = under(downX, downY) >= 0;
                removeCallbacks(longPress);
                if (pressed) postDelayed(longPress, ViewConfiguration.getLongPressTimeout());
                return true;
            case MotionEvent.ACTION_MOVE: {
                float dx = e.getX() - downX, dy = e.getY() - downY;
                if (!dragging && Math.abs(dx) > slop && Math.abs(dx) > Math.abs(dy)) {
                    dragging = true;
                    pressed = false;
                    removeCallbacks(longPress);
                    getParent().requestDisallowInterceptTouchEvent(true);
                    downX = e.getX();
                    downPos = pos;
                    dx = 0;
                }
                if (!dragging && Math.abs(dy) > slop) { pressed = false; removeCallbacks(longPress); }
                if (dragging) {
                    float p = downPos - dx / step(), last = covers.size() - 1;
                    if (p < 0) p = p / 3f;   // past an end the strip gives a little, then less
                    else if (p > last) p = last + (p - last) / 3f;
                    pos = p;
                    place();
                    detent();   // a tick each time the finger carries the strip to the next game
                    return true;
                }
                return false;
            }
            case MotionEvent.ACTION_UP: {
                removeCallbacks(longPress);
                if (dragging) {
                    tracker.computeCurrentVelocity(1000);
                    float vx = tracker.getXVelocity();
                    float v = Math.abs(vx) < minFling ? 0 : -vx / step();
                    finishDrag(HomeViews.settle(pos, v, covers.size()));
                    return true;
                }
                if (pressed && e.getEventTime() - e.getDownTime() < ViewConfiguration.getLongPressTimeout()) {
                    pressed = false;
                    if (tracker != null) { tracker.recycle(); tracker = null; }
                    int i = under(e.getX(), e.getY());
                    if (tapCartridges && i != under(downX, downY)) return true;
                    if (i == sel) activate();
                    else if (tapCartridges && i >= 0) { choose(i, true, true); listener.tap(i); }
                    else if (i >= 0) { Haptics.play(this, Haptics.Word.CLICK); choose(i, true, true); }
                    return true;
                }
                pressed = false;
                if (tracker != null) { tracker.recycle(); tracker = null; }
                return false;
            }
            case MotionEvent.ACTION_CANCEL:
                removeCallbacks(longPress);
                pressed = false;
                if (dragging) finishDrag(Math.round(Math.max(0, Math.min(covers.size() - 1, pos))));
                else if (tracker != null) { tracker.recycle(); tracker = null; }
                return false;
            default:
                return dragging;
        }
    }

    private int detent = -1;   // the game a moving strip is nearest to: each new one is a TICK (a console's carousel clicks into place game by game)

    /** A TICK when the strip, moved by a finger or a flick, comes nearest to another game (Haptics' gap keeps a fast flick from buzzing) */
    private void detent() {
        if (covers.isEmpty()) return;
        int d = Math.round(Math.max(0, Math.min(covers.size() - 1, pos)));
        if (detent >= 0 && d != detent) Haptics.play(this, Haptics.Word.TICK);
        detent = d;
    }

    private void finishDrag(int target) {
        dragging = false;
        if (tracker != null) { tracker.recycle(); tracker = null; }
        boolean changed = target != sel;
        sel = target;
        if (settle != null) settle.cancel();
        float from = pos;
        if (Motion.on() && Math.abs(from - target) > 0.001f) {
            settle = ValueAnimator.ofFloat(from, target);
            settle.setDuration(Math.min(320, 120 + Math.round(Math.abs(from - target) * 90)));
            settle.setInterpolator(Motion.OUT);
            settle.addUpdateListener(x -> { pos = (float) x.getAnimatedValue(); place(); detent(); });   // a flick ticks past each game it passes
            settle.start();
        } else { pos = target; place(); detent(); }
        describe();
        if (changed) listener.chosen(target, true);
    }

    /** The game whose cover is under a point of the strip, the nearer the chosen one first (they overlap while they move); -1 for none */
    private int under(float x, float y) {
        int best = -1;
        float bestD = Float.MAX_VALUE;
        for (int i = 0; i < covers.size(); i++) {
            View v = covers.get(i);
            if (v.getVisibility() != VISIBLE) continue;
            if (!v.getMatrix().invert(inverse)) continue;
            point[0] = x - v.getLeft();
            point[1] = y - v.getTop();
            inverse.mapPoints(point);
            float edge = tapCartridges ? v.getWidth() * HomeViews.edge(v.getRotationY()) : 0;
            if (point[0] >= Math.min(0, edge) && point[0] <= v.getWidth() + Math.max(0, edge)
                    && point[1] >= 0 && point[1] <= v.getHeight()) {
                float d = Math.abs(i - pos);
                if (d < bestD) { bestD = d; best = i; }
            }
        }
        return best;
    }

    // ---- TalkBack ----

    private void describe() {
        if (covers.isEmpty()) return;
        CharSequence d = listener.describe(sel);
        setContentDescription(d + ", " + (sel + 1) + " of " + covers.size());
    }

    @Override public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
        super.onInitializeAccessibilityNodeInfo(info);
        info.setClickable(true);
        info.setLongClickable(true);
        if (sel > 0) info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_BACKWARD);
        if (sel < covers.size() - 1) info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_FORWARD);
    }

    @Override public boolean performAccessibilityAction(int action, Bundle args) {
        if (action == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD && sel < covers.size() - 1) { choose(sel + 1, true, true); return true; }
        if (action == AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD && sel > 0) { choose(sel - 1, true, true); return true; }
        if (action == AccessibilityNodeInfo.ACTION_CLICK && !covers.isEmpty()) { activate(); return true; }
        if (action == AccessibilityNodeInfo.ACTION_LONG_CLICK && !covers.isEmpty()) { listener.hold(sel); return true; }
        return super.performAccessibilityAction(action, args);
    }

    @Override public CharSequence getAccessibilityClassName() { return android.widget.HorizontalScrollView.class.getName(); }

    @Override protected void onDetachedFromWindow() {
        if (settle != null) { settle.cancel(); settle = null; }
        if (tracker != null) { tracker.recycle(); tracker = null; }
        removeCallbacks(longPress);
        super.onDetachedFromWindow();
    }
}
