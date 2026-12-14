package dev.peanuts;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.drawable.ColorDrawable;
import android.os.Bundle;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import dev.peanuts.ingame.Look;

/**
 * Arrange screens (the in-game menu, #1013): where the game and its companion sit while they share the screen (CompanionBeside). Two boxes over the game,
 * the game's and the companion's: a drag moves one, its lower right corner resizes it (the game's keeps 16:9). Swap trades their places, Reset goes back to
 * the automatic layout, Done keeps it for this game and this screen shape (a turn or a fold has its own); Back or B leaves it as it was. The game's surface
 * only moves at Done: moving it with each step would make the game's picture anew each time.
 */
public final class ArrangeScreens extends Dialog {
    private final Activity game;
    private final int w, h;
    private int[] l;

    private ArrangeScreens(Activity game) {
        super(game, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen);
        this.game = game;
        w = CompanionBeside.width();
        h = CompanionBeside.height();
        l = CompanionBeside.layout(w, h).clone();
    }

    /** The in-game menu's Arrange screens, once its menu is closed (CompanionBeside.notArrangeable said it can) */
    public static void open(Activity game) {
        String why = CompanionBeside.notArrangeable(game);
        if (why != null || CompanionBeside.width() <= 0) { android.util.Log.i(Companion.TAG, "Arrange screens: not now (" + (why != null ? why : "no window size") + ")"); return; }
        try { new ArrangeScreens(game).show(); android.util.Log.i(Companion.TAG, "Arrange screens is open"); }
        catch (RuntimeException e) { android.util.Log.w(Companion.TAG, "Arrange screens did not open: " + e); }
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        Context c = getContext();
        getWindow().setBackgroundDrawable(new ColorDrawable(0));
        getWindow().getAttributes().layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;   // as the game's window
        getWindow().setDecorFitsSystemWindows(false);
        FrameLayout root = new FrameLayout(c);
        root.addView(new Board(c), new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        LinearLayout bar = new LinearLayout(c);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        int pad = Look.dp(c, 10);
        bar.setPadding(pad, pad, pad, pad);
        bar.setBackground(Look.round(Look.SHEET, Look.dp(c, 20)));
        TextView hint = label(c, "Drag a box to move it, its corner to resize it", Look.QUIET, 0);
        hint.setPadding(Look.dp(c, 8), 0, Look.dp(c, 14), 0);
        bar.addView(hint);
        bar.addView(button(c, "Swap", false, v -> { l = BesideLayout.swap(l); log("swapped"); root.getChildAt(0).invalidate(); }));
        bar.addView(button(c, "Reset", false, v -> { l = BesideLayout.auto(w, h); log("reset"); root.getChildAt(0).invalidate(); }));
        bar.addView(button(c, "Done", true, v -> done()));
        FrameLayout.LayoutParams bp = new FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        bp.bottomMargin = Look.dp(c, 16);
        root.addView(bar, bp);
        setContentView(root);
        log("open");
        WindowInsetsController ic = getWindow().getInsetsController();   // after setContentView: the window has no decor view before
        if (ic != null) { ic.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE); ic.hide(WindowInsets.Type.systemBars()); }
    }

    /** Kept for this game and screen shape: the automatic layout leaves nothing saved, so a later change of the automatic one still reaches this game */
    private void done() {
        String shape = BesideLayout.shape(w, h, game.getResources().getDisplayMetrics().density);
        boolean auto = java.util.Arrays.equals(l, BesideLayout.auto(w, h));
        PeanutsPrefs.besideLayout(game, CompanionBeside.titleId(), shape, auto ? null : BesideLayout.save(l, w, h));
        android.util.Log.i(Companion.TAG, "Arrange screens: " + (auto ? "the automatic layout" : "the player's own layout") + " for the " + shape + " screen shape");
        CompanionBeside.relayout();
        dismiss();
    }

    private void log(String what) { android.util.Log.i(Companion.TAG, "Arrange screens " + what + ": " + java.util.Arrays.toString(l) + " in " + w + "x" + h); }

    /** B leaves as Back does: a controller has no Back key */
    @Override public boolean onKeyUp(int keyCode, KeyEvent e) {
        if (keyCode == KeyEvent.KEYCODE_BUTTON_B) { cancel(); return true; }
        return super.onKeyUp(keyCode, e);
    }

    private static TextView label(Context c, String s, int color, int bg) {
        TextView t = new TextView(c);
        t.setText(s);
        t.setTextColor(color);
        t.setTextSize(15);
        t.setGravity(Gravity.CENTER);
        if (bg != 0) t.setBackground(Look.round(bg, Look.dp(c, 14)));
        return t;
    }

    private static TextView button(Context c, String s, boolean main, View.OnClickListener l) {
        TextView t = label(c, s, main ? Look.ON_YELLOW : Look.TEXT, main ? Look.YELLOW : Look.CHIP);
        t.setPadding(Look.dp(c, 18), Look.dp(c, 10), Look.dp(c, 18), Look.dp(c, 10));
        t.setOnClickListener(l);
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        p.leftMargin = Look.dp(c, 8);
        t.setLayoutParams(p);
        return t;
    }

    /** The two boxes over the game, in the game window's pixels scaled to this view */
    private final class Board extends View {
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), line = new Paint(Paint.ANTI_ALIAS_FLAG), text = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF r = new RectF();
        private final float handle;
        private int which = -1;          // the box being dragged: 0 the game, 4 the companion
        private boolean resizing;
        private float lastX, lastY;

        Board(Context c) {
            super(c);
            line.setStyle(Paint.Style.STROKE);
            line.setStrokeWidth(Look.dp(c, 3));
            text.setColor(Look.TEXT);
            text.setTextAlign(Paint.Align.CENTER);
            text.setTextSize(Look.dp(c, 18));
            text.setFakeBoldText(true);
            handle = Look.dp(c, 16);
        }

        private float sx() { return getWidth() / (float) w; }
        private float sy() { return getHeight() / (float) h; }

        @Override protected void onDraw(Canvas c) {
            c.drawColor(0x99000000);
            box(c, 0, "Game", Look.ROW);
            box(c, 4, "Companion", Look.PEANUT);
        }

        private void box(Canvas c, int at, String name, int color) {
            r.set(l[at] * sx(), l[at + 1] * sy(), (l[at] + l[at + 2]) * sx(), (l[at + 1] + l[at + 3]) * sy());
            fill.setColor((color & 0x00FFFFFF) | 0xE6000000);
            c.drawRoundRect(r, handle / 2, handle / 2, fill);
            line.setColor(which == at ? Look.YELLOW : Look.TAN);
            c.drawRoundRect(r, handle / 2, handle / 2, line);
            c.drawText(name, r.centerX(), r.centerY() + text.getTextSize() / 3, text);
            fill.setColor(which == at ? Look.YELLOW : Look.TAN);
            c.drawCircle(r.right - handle, r.bottom - handle, handle * 0.6f, fill);
        }

        private boolean nearCorner(int at, float x, float y) {
            float cx = (l[at] + l[at + 2]) * sx() - handle, cy = (l[at + 1] + l[at + 3]) * sy() - handle;
            return Math.hypot(x - cx, y - cy) < handle * 2.2;
        }

        private boolean inside(int at, float x, float y) {
            return x >= l[at] * sx() && x <= (l[at] + l[at + 2]) * sx() && y >= l[at + 1] * sy() && y <= (l[at + 1] + l[at + 3]) * sy();
        }

        @Override public boolean onTouchEvent(MotionEvent e) {
            float x = e.getX(), y = e.getY();
            switch (e.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    which = -1;
                    for (int at : new int[] {4, 0}) {   // the companion is drawn over the game where they meet: it is found first
                        if (nearCorner(at, x, y)) { which = at; resizing = true; break; }
                        if (inside(at, x, y)) { which = at; resizing = false; break; }
                    }
                    lastX = x; lastY = y;
                    invalidate();
                    return which >= 0;
                case MotionEvent.ACTION_MOVE:
                    if (which < 0) return false;
                    if (resizing) l = BesideLayout.resized(l, which, Math.round(x / sx() + handle / sx()), Math.round(y / sy() + handle / sy()), w, h);
                    else { l = BesideLayout.moved(l, which, Math.round((x - lastX) / sx()), Math.round((y - lastY) / sy()), w, h); lastX = x; lastY = y; }
                    invalidate();
                    return true;
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL:
                    if (which >= 0) log(resizing ? "resized" : "moved");
                    which = -1;
                    invalidate();
                    return true;
                default:
                    return true;
            }
        }
    }
}
