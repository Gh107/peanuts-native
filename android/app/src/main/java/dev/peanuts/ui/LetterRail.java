package dev.peanuts.ui;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

import dev.peanuts.app.R;

/**
 * The jump by letter (HomeOrder.letters, HomeOrder.jump). By touch: a rail of the letters a long list sorted by name has, at the page's right edge (Grid,
 * Compact and Covers); a finger on it or along it jumps to the first game of the letter under it, with a tick for each new letter. With a controller:
 * ZL and ZR (Library's keys). Both show the letter large in the middle of the page for a moment ({@link #bubble}).
 */
final class LetterRail extends View {
    static final String TAG = "peanuts.letters";

    interface Jump { void to(String letter, int index); }

    private final List<String> letters = new ArrayList<>();
    private final List<Integer> firsts = new ArrayList<>();
    private final Paint ink = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Jump jump;
    private int on = -1;

    private LetterRail(Context c, Map<String, Integer> all, Jump jump) {
        super(c);
        this.jump = jump;
        for (Map.Entry<String, Integer> e : all.entrySet()) { letters.add(e.getKey()); firsts.add(e.getValue()); }
        ink.setTextAlign(Paint.Align.CENTER);
        ink.setTypeface(PUi.face(700));
        ink.setTextSize(PUi.dp(c, 11));
        setContentDescription("Jump to a letter");
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);   // TalkBack moves by the covers themselves
    }

    /** Puts the rail on the page's frame for these letters (each with its first game's index), or takes it away (letters null or fewer than three) */
    static void show(FrameLayout frame, LinkedHashMap<String, Integer> letters, int topPx, int bottomPx, Jump jump) {
        if (frame == null) return;
        View old = frame.findViewWithTag(TAG);
        if (old != null) frame.removeView(old);
        if (letters == null || letters.size() < 3) return;
        Context c = frame.getContext();
        LetterRail r = new LetterRail(c, letters, jump);
        r.setTag(TAG);
        int rowH = PUi.dp(c, 20), h = Math.min(letters.size() * rowH, Math.max(rowH * 3, frame.getHeight() - topPx - bottomPx));
        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(PUi.dp(c, 28), h > 0 ? h : letters.size() * rowH, Gravity.END | Gravity.TOP);
        lp.topMargin = topPx + Math.max(0, (frame.getHeight() - topPx - bottomPx - lp.height) / 2);
        lp.rightMargin = PUi.dp(c, 2);
        r.setBackground(PUi.round((PUi.col(c, R.color.pn_card) & 0x00FFFFFF) | 0xB0000000, PUi.dp(c, 14), 0, 0));
        r.setElevation(PUi.dp(c, 3));
        frame.addView(r, lp);
    }

    @Override protected void onDraw(Canvas c) {
        int n = letters.size();
        if (n == 0) return;
        float row = getHeight() / (float) n;
        for (int i = 0; i < n; i++) {
            ink.setColor(PUi.col(getContext(), i == on ? R.color.pn_accent : R.color.pn_text_2));
            float y = row * i + row / 2f - (ink.descent() + ink.ascent()) / 2f;
            c.drawText(letters.get(i), getWidth() / 2f, y, ink);
        }
    }

    @Override public boolean onTouchEvent(MotionEvent e) {
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                getParent().requestDisallowInterceptTouchEvent(true);   // the page does not scroll under the finger
                // fall through
            case MotionEvent.ACTION_MOVE: {
                int n = letters.size();
                int i = Math.max(0, Math.min(n - 1, (int) (e.getY() / (getHeight() / (float) n))));
                if (i != on) {
                    on = i;
                    invalidate();
                    Haptics.play(this, Haptics.Word.TICK);
                    bubble((FrameLayout) getParent(), letters.get(i));
                    jump.to(letters.get(i), firsts.get(i));
                }
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                on = -1;
                invalidate();
                return true;
            default:
                return super.onTouchEvent(e);
        }
    }

    /** The letter large in the middle of the page for a moment, after a jump */
    static void bubble(FrameLayout frame, String letter) {
        if (frame == null || letter == null) return;
        Context c = frame.getContext();
        View old = frame.findViewWithTag(TAG + ".bubble");
        TextView b;
        if (old instanceof TextView) b = (TextView) old;
        else {
            b = new TextView(c);
            b.setTag(TAG + ".bubble");
            b.setGravity(Gravity.CENTER);
            b.setTypeface(PUi.face(800));
            b.setTextSize(40);
            b.setTextColor(PUi.col(c, R.color.pn_accent));
            int s = PUi.dp(c, 88);
            b.setBackground(PUi.round(PUi.col(c, R.color.pn_card), s / 2f, PUi.col(c, R.color.pn_card_stroke), Math.max(1, PUi.dp(c, 1))));
            b.setElevation(PUi.dp(c, 8));
            b.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            frame.addView(b, new FrameLayout.LayoutParams(s, s, Gravity.CENTER));
        }
        b.setText(letter);
        b.setContentDescription(letter);
        b.animate().cancel();
        b.setAlpha(1f);
        b.animate().alpha(0f).setStartDelay(520).setDuration(Motion.on() ? 220 : 0).withEndAction(() -> {
            if (b.getParent() instanceof ViewGroup && b.getAlpha() == 0f) ((ViewGroup) b.getParent()).removeView(b);
        }).start();
        b.announceForAccessibility(letter);
    }
}
