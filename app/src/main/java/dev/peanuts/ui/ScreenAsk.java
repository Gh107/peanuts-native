package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Presentation;
import android.content.Context;
import android.graphics.Color;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.Display;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.LinearLayout;
import android.widget.TextView;

import dev.peanuts.PeanutsPrefs;
import dev.peanuts.app.R;
import dev.peanuts.companion.Companion;
import dev.peanuts.ingame.Pop;

/**
 * What a TV, monitor or projector shows, asked when one is connected while a game plays (dev.peanuts.companion.CompanionDisplayController) and from the in-game
 * menu's TV row. Each choice is a picture of both screens (DeviceScreens, as on Settings › Screens) with its words. The other screen says meanwhile what it
 * would show, so it is plain which is which. A new screen gets the game by itself after {@link #WAIT_S} seconds, unless the player moves through the choices.
 */
public final class ScreenAsk {
    private static final int WAIT_S = 15, EARLY_MS = 700;
    private static final String LATER = "TV in the in-game menu changes it later.";

    /** what: PeanutsPrefs.TV_GAME, TV_COMPANION or TV_SYSTEM; picked: the player chose it, so it is kept for that screen */
    public interface Done { void done(String what, boolean picked); }

    /** What the screen shows in a word (also the in-game menu's TV row); empty: not answered yet */
    public static String word(String what) {
        return PeanutsPrefs.TV_GAME.equals(what) ? "Game" : PeanutsPrefs.TV_COMPANION.equals(what) ? "Companion" : PeanutsPrefs.TV_SYSTEM.equals(what) ? "Same picture" : "";
    }

    private final Display screen;
    private final boolean fresh;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private AlertDialog dialog;
    private There there;
    private TextView wait;
    private View first;
    private Done done;
    private int left = -1;
    private long shownAt;

    /** fresh: nothing is known about the screen yet, so the time runs */
    public ScreenAsk(Display screen, boolean fresh, Done done) { this.screen = screen; this.fresh = fresh; this.done = done; }

    /** Whether the question is about display id */
    public boolean on(int id) { return screen.getDisplayId() == id; }

    /** Taken off without an answer: the screen went, or the game left the front */
    public void close() { done = null; dismiss(); }

    /** over: whose window it opens over; tell: the other screen says meanwhile what it would show (not while the game is there); companion: the game has one;
     *  shows: what the screen shows now */
    public void show(Activity over, boolean tell, boolean companion, String shows) {
        String now = fresh ? PeanutsPrefs.TV_GAME : shows;
        Sheet.Body body = new Sheet.Body(over);
        if (fresh) wait = body.note(LATER);
        LinearLayout list = new LinearLayout(over);
        list.setOrientation(LinearLayout.VERTICAL);
        choice(over, list, PeanutsPrefs.TV_GAME, "Game on the TV", companion ? "The companion is on this device." : "This device's screen is off.", now, companion);
        if (companion) choice(over, list, PeanutsPrefs.TV_COMPANION, "Companion on the TV", "The game stays on this device.", now, true);
        choice(over, list, PeanutsPrefs.TV_SYSTEM, "Same picture on both", "The TV copies this device's screen.", now, companion);
        body.add(list, 4);
        Sheet s = Pop.sheet(over, "tv", fresh ? "What should the new screen show?" : "What the TV shows").setView(body)
                .setOnCancelListener(d -> { if (fresh) finish(PeanutsPrefs.TV_GAME, false); else close(); });
        shownAt = SystemClock.uptimeMillis();
        try { dialog = Pop.show(over, s, 440, first, (d, key, e) -> {
            if (early()) return true;
            if (first != null && !list.hasFocus()) first.requestFocusFromTouch();   // after a touch nothing has the focus: the controller's first A takes the marked choice
            return false;
        }); }
        catch (RuntimeException e) { Log.w(Companion.TAG, "what the screen shows was not asked: " + e); close(); return; }
        dialog.setCanceledOnTouchOutside(false);   // a thumb on the game's touch controls is no answer
        if (tell) {
            try { there = new There(over, screen); there.show(); there.says(now); }
            catch (RuntimeException e) { Log.i(Companion.TAG, "the question is on the device's screen only: " + e); there = null; }
        }
        if (fresh) { left = WAIT_S; tick(); }
    }

    /** It opens in the middle of play: a button or a tap meant for the game is no answer */
    private boolean early() { return fresh && SystemClock.uptimeMillis() - shownAt < EARLY_MS; }

    private void tick() {
        if (dialog == null || left < 0) return;
        if (left == 0) { finish(PeanutsPrefs.TV_GAME, false); return; }
        wait.setText("The game goes there in " + left + " s. " + LATER);
        left--;
        ui.postDelayed(this::tick, 1000);
    }

    /** The player is choosing: no hurry */
    private void stay() {
        if (left < 0) return;
        left = -1;
        ui.removeCallbacksAndMessages(null);
        wait.setText(LATER);
    }

    private void choice(Activity a, LinearLayout list, String what, String title, String line, String now, boolean companion) {
        LinearLayout row = PUi.row(a);
        row.setPadding(PUi.dp(a, 10), PUi.dp(a, 5), PUi.dp(a, 14), PUi.dp(a, 5));
        boolean is = what.equals(now);
        row.setBackground(PUi.ripple(a, PUi.round(PUi.col(a, R.color.pn_card), PUi.dp(a, 14), PUi.col(a, is ? R.color.pn_primary : R.color.pn_card_stroke), PUi.dp(a, is ? 2 : 1))));
        DeviceScreens.State s = new DeviceScreens.State();
        s.tv = true;
        s.tvPlay = PeanutsPrefs.TV_GAME.equals(what);
        s.tvCompanion = PeanutsPrefs.TV_COMPANION.equals(what);
        s.tvSame = PeanutsPrefs.TV_SYSTEM.equals(what);
        s.noCompanion = !companion;
        row.addView(ScreensCard.picture(a, s), new LinearLayout.LayoutParams(PUi.dp(a, 120), ViewGroup.LayoutParams.WRAP_CONTENT));
        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 16), 0, 0, 0);
        words.addView(PUi.text(a, title, 16, R.color.pn_text, 700));
        words.addView(PUi.small(a, line));
        row.addView(words, PUi.weight());
        row.setFocusable(true);
        row.setClickable(true);
        row.setContentDescription(title + ". " + line);
        if (is) first = row;
        row.setOnClickListener(Haptics.on(Haptics.Word.CLICK, v -> { if (!early()) finish(what, true); }));
        row.setOnFocusChangeListener((v, on) -> {
            if (!on) return;
            if (!is) stay();
            if (there != null) there.says(what);
        });
        PUi.add(list, row, 6);
    }

    private void finish(String what, boolean picked) {
        Done d = done;
        done = null;
        dismiss();
        if (d != null) d.done(what, picked);
    }

    private void dismiss() {
        ui.removeCallbacksAndMessages(null);
        AlertDialog d = dialog;
        There t = there;
        dialog = null;
        there = null;
        try { if (t != null) t.dismiss(); } catch (RuntimeException ignored) {}
        try { if (d != null) d.dismiss(); } catch (RuntimeException ignored) {}
    }

    /** The other screen meanwhile: what it would show, in large words to be read across a room */
    private static final class There extends Presentation {
        private TextView word;

        There(Context c, Display d) { super(c, d, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen); }

        @Override protected void onCreate(Bundle saved) {
            super.onCreate(saved);
            Context c = getContext();
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM);   // the controller stays with the question; a keyboard goes over this window (CompanionPage)
            getWindow().setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
            int h = getContext().getResources().getDisplayMetrics().heightPixels;   // sizes by the picture's height: a projector's density tells nothing
            LinearLayout col = new LinearLayout(c);
            col.setOrientation(LinearLayout.VERTICAL);
            col.setGravity(Gravity.CENTER);
            col.setBackgroundColor(Color.BLACK);
            line(col, "This screen shows", h / 18f, 0xB3FFFFFF, 0);
            word = line(col, "", h / 7f, Color.WHITE, h / 60);
            line(col, "Choose on your device", h / 24f, 0xB3FFFFFF, h / 14);
            setContentView(col);
        }

        private static TextView line(LinearLayout col, String s, float px, int ink, int gap) {
            TextView t = new TextView(col.getContext());
            t.setText(s);
            t.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, px);
            t.setTextColor(ink);
            t.setTypeface(PUi.face(700));
            t.setGravity(Gravity.CENTER);
            LinearLayout.LayoutParams lp = PUi.fill();
            lp.topMargin = gap;
            col.addView(t, lp);
            return t;
        }

        void says(String what) {
            word.setText(ScreenAsk.word(what));
        }
    }
}
