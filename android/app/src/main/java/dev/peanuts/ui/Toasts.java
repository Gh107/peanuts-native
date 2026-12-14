package dev.peanuts.ui;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.Window;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityManager;
import android.widget.TextView;
import android.widget.Toast;

import dev.peanuts.app.R;

/**
 * The app's short notes ("Details copied", "Removed ..."): every screen calls Toasts.makeText(context, text, Toast.LENGTH_SHORT or LONG).show() where it
 * called Android's Toast. A theme whose pages are glass or frost (ThemeParts.glassNotes) shows them as a note of glass at the top of the screen it is
 * on: the screen behind it blurred where the device blurs behind windows (Android's cross-window blur), the card's colour over it, the rim lit from
 * above; it comes down from the top edge on Motion's spring and goes back up (it fades under reduced motion). Every other theme, a note while no screen
 * of the app is in front and a call from a thread without the main looper keep Android's own Toast, exactly as before.
 * <p>
 * One note at a time: a new one takes the place of the one showing and its time starts again. The note takes no touch and no focus (the controller and
 * the finger stay with the screen), TalkBack reads it out, and it stays as long as Android's accessibility timeout asks.
 */
public final class Toasts {
    private Toasts() {}

    /** A note made but not shown yet, as Toast.makeText's */
    public static final class Note {
        private final Context context;
        private final CharSequence text;
        private final int duration;

        private Note(Context c, CharSequence text, int duration) { context = c; this.text = text; this.duration = duration; }

        public void show() { Toasts.show(context, text, duration); }
    }

    public static Note makeText(Context c, CharSequence text, int duration) { return new Note(c, text, duration); }

    public static Note makeText(Context c, int text, int duration) { return new Note(c, c.getText(text), duration); }

    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static Dialog showing;
    private static TextView words;
    private static final Runnable GONE = Toasts::dismiss;

    static void show(Context c, CharSequence text, int duration) {
        boolean main = Looper.myLooper() == Looper.getMainLooper();
        Activity a = main ? Themes.resumed() : null;
        if (a == null || a.isFinishing() || a.isDestroyed() || !ThemeParts.glassNotes(a)) { Toast.makeText(c, text, duration).show(); return; }
        note(a, text, duration == Toast.LENGTH_LONG ? 3500 : 2000);
    }

    private static void note(Activity a, CharSequence text, int ms) {
        if (showing != null && showing.isShowing() && showing.getOwnerActivity() == a) {   // in place of the one showing, its time again
            words.setText(text);
            words.announceForAccessibility(text);
            UI.removeCallbacks(GONE);
            UI.postDelayed(GONE, timeout(a, ms));
            return;
        }
        dismiss();
        Dialog d = new Dialog(a, style(a, "PeanutsNoteWindow"));
        d.setOwnerActivity(a);
        Window w = d.getWindow();
        if (w == null) { Toast.makeText(a, text, ms > 2000 ? Toast.LENGTH_LONG : Toast.LENGTH_SHORT).show(); return; }
        w.requestFeature(Window.FEATURE_NO_TITLE);
        TextView t = PUi.text(a, text, 15, R.color.bn_text, 600);
        t.setMaxLines(3);
        t.setEllipsize(TextUtils.TruncateAt.END);
        t.setGravity(Gravity.CENTER);
        t.setPadding(PUi.dp(a, 20), PUi.dp(a, 13), PUi.dp(a, 20), PUi.dp(a, 13));
        t.setMaxWidth(PUi.dp(a, 520));
        d.setContentView(t);
        boolean blur = blurs(a);
        float r = ThemeParts.radius(a, ThemeParts.Part.CARD, PUi.dp(a, 22));
        // the window's own background: its outline's corners are the blur's (DecorView reads them), so the blurred screen ends at the note's edge
        w.setBackgroundDrawable(new Glass.Frost(a, (PUi.col(a, R.color.bn_card) & 0x00FFFFFF) | (blur ? 0x99000000 : 0xF0000000), r, 0, 0, true));
        if (blur) w.setBackgroundBlurRadius(PUi.dp(a, 24));
        w.clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
        w.addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE);
        w.setLayout(WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.WRAP_CONTENT);
        WindowManager.LayoutParams lp = w.getAttributes();
        lp.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
        lp.y = PUi.dp(a, 12);   // below the status bar: a dialog's window is laid out clear of it
        lp.windowAnimations = style(a, Motion.on() ? "PeanutsNote" : "PeanutsNoteReduced");
        lp.setTitle("Peanuts note");
        w.setAttributes(lp);
        d.setCancelable(false);
        try { d.show(); } catch (RuntimeException e) { Toast.makeText(a, text, ms > 2000 ? Toast.LENGTH_LONG : Toast.LENGTH_SHORT).show(); return; }
        showing = d;
        words = t;
        t.announceForAccessibility(text);
        UI.postDelayed(GONE, timeout(a, ms));
    }

    /** The screen in front went away: its note with it (a window may not outlive its activity) */
    static void paused(Activity a) { if (showing != null && showing.getOwnerActivity() == a) dismiss(); }

    private static void dismiss() {
        UI.removeCallbacks(GONE);
        Dialog d = showing;
        showing = null;
        words = null;
        if (d == null) return;
        try { if (d.isShowing()) d.dismiss(); } catch (RuntimeException ignored) {}   // its activity went first: the window is gone already
    }

    private static int timeout(Context c, int ms) {
        AccessibilityManager am = c.getSystemService(AccessibilityManager.class);
        return am == null ? ms : am.getRecommendedTimeoutMillis(ms, AccessibilityManager.FLAG_CONTENT_TEXT);
    }

    /** Whether the device blurs what is behind a window (off with battery saver, on some devices never) */
    private static boolean blurs(Context c) {
        WindowManager wm = c.getSystemService(WindowManager.class);
        return wm != null && wm.isCrossWindowBlurEnabled();
    }

    private static int style(Context c, String name) { return c.getResources().getIdentifier(name, "style", c.getPackageName()); }
}
