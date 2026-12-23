package dev.peanuts.ingame;

import android.app.Activity;
import android.app.AlertDialog;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Typeface;
import android.os.Handler;
import android.os.Looper;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.HorizontalScrollView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.File;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.util.List;

import dev.peanuts.ui.MenuFeel;
import dev.peanuts.ui.Sheet;

/**
 * The Save timeline's dialog: the game's own saves, newest first, each with the game's picture of that moment. The focus on one shows it large; Go back asks once
 * more, then the game starts again from that save (dev.peanuts.app.SaveBack). These are saves the game wrote, not a frozen moment: the dialog says so.
 */
public final class SaveTimeline {
    private SaveTimeline() {}

    /** One backup of the running save: its folder's name, its picture (a file that may not be there) and whether the player keeps it for good */
    public static final class Save {
        public final String name;
        final File picture;
        boolean kept;
        public Save(String name, File picture, boolean kept) { this.name = name; this.picture = picture; this.kept = kept; }

        String label() { LocalDateTime t = SaveNames.at(name); return t == null ? name : SaveNames.label(t, LocalDate.now()); }
        String spoken() { LocalDateTime t = SaveNames.at(name); return t == null ? name : SaveNames.day(t.toLocalDate(), LocalDate.now()) + ", " + SaveNames.time(t); }
    }

    /** What the dialog asks of the game's side */
    interface Port {
        void keepSave(String name, boolean on);
        /** Starts the game again on this save; why not, null when it is on its way */
        String goBack(String name);
    }

    static void open(Activity a, List<Save> saves, Port port, Runnable closed) {
        if (saves.isEmpty()) return;
        Sheet.Body body = new Sheet.Body(a);
        LinearLayout top = new LinearLayout(a);
        top.setOrientation(LinearLayout.HORIZONTAL);
        top.setGravity(Gravity.CENTER_VERTICAL);
        ImageView big = Cards.picture(a, 14);
        boolean narrow = a.getResources().getDisplayMetrics().widthPixels < Look.dp(a, 560);
        top.addView(big, new LinearLayout.LayoutParams(Look.dp(a, narrow ? 150 : 256), Look.dp(a, narrow ? 84 : 144)));
        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(Look.dp(a, 18), 0, 0, 0);
        TextView time = Pop.text(a, "", 24, Look.TEXT), day = Pop.text(a, "", 14, Look.TAN), kind = Pop.text(a, "", 14, Look.TEXT), say = Pop.text(a, "", 13, Look.QUIET);
        time.setTypeface(Typeface.DEFAULT_BOLD);
        kind.setPadding(0, Look.dp(a, 8), 0, 0);
        say.setPadding(0, Look.dp(a, 6), 0, 0);
        say.setLineSpacing(0, 1.1f);
        say.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        for (TextView t : new TextView[] {time, day, kind, say}) words.addView(t);
        top.addView(words, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        body.group(top);

        LinearLayout strip = new LinearLayout(a);
        strip.setOrientation(LinearLayout.HORIZONTAL);
        HorizontalScrollView scroll = new HorizontalScrollView(a);
        scroll.setHorizontalScrollBarEnabled(false);
        scroll.setFocusable(false);
        scroll.addView(strip);
        body.add(scroll, 12);

        LinearLayout foot = new LinearLayout(a);
        foot.setOrientation(LinearLayout.HORIZONTAL);
        foot.setGravity(Gravity.END);
        TextView keep = PeanutsTab.button(a, "Keep for good", false), go = PeanutsTab.button(a, "Go back to this save", true);
        LinearLayout.LayoutParams kl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, Look.dp(a, 42)), gl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, Look.dp(a, 42));
        gl.leftMargin = Look.dp(a, 8);
        for (TextView b : new TextView[] {keep, go}) b.setPadding(Look.dp(a, 18), 0, Look.dp(a, 18), 0);
        foot.addView(keep, kl);
        foot.addView(go, gl);
        body.add(foot, 12);

        View[] cells = new View[saves.size()];
        Bitmap[] pictures = new Bitmap[saves.size()];
        int[] at = {-1};
        boolean[] sure = {false};
        Runnable plain = () -> {
            sure[0] = false;
            go.setText("Go back to this save");
            say.setText("You start where the game saved, not at the exact moment of the picture.");
            say.setTextColor(Look.QUIET);
        };
        java.util.function.IntConsumer show = i -> {
            if (i == at[0]) return;
            if (at[0] >= 0) cells[at[0]].setBackground(null);
            at[0] = i;
            Save s = saves.get(i);
            cells[i].setBackground(Look.round(Look.PEANUT, Look.dp(a, 12)));
            LocalDateTime t = SaveNames.at(s.name);
            time.setText(t == null ? s.name : SaveNames.time(t));
            day.setText(t == null ? "" : SaveNames.day(t.toLocalDate(), LocalDate.now()));
            kind.setText(SaveNames.kind(s.name));
            big.setImageBitmap(pictures[i]);
            keep.setText(s.kept ? "Kept for good" : "Keep for good");
            keep.setTextColor(s.kept ? Look.YELLOW : Look.TEXT);
            keep.setVisibility(s.name.contains("-guard") ? View.VISIBLE : View.GONE);   // the player's own backups stay anyway
            plain.run();
        };
        ImageView[] small = new ImageView[saves.size()];
        for (int i = 0; i < cells.length; i++) {
            int k = i;
            LinearLayout cell = new LinearLayout(a);
            cell.setOrientation(LinearLayout.VERTICAL);
            cell.setPadding(Look.dp(a, 4), Look.dp(a, 4), Look.dp(a, 4), Look.dp(a, 4));
            cell.setFocusable(true);
            cell.setClickable(true);
            cell.setContentDescription(saves.get(i).spoken());
            small[i] = Cards.picture(a, 9);
            cell.addView(small[i], new LinearLayout.LayoutParams(Look.dp(a, 96), Look.dp(a, 54)));
            TextView l = Pop.text(a, saves.get(i).label(), 12, Look.TEXT);
            l.setGravity(Gravity.CENTER);
            l.setPadding(0, Look.dp(a, 4), 0, 0);
            l.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            cell.addView(l, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            cell.setOnFocusChangeListener((v, on) -> { if (on) show.accept(k); });
            cell.setOnClickListener(v -> { MenuFeel.select(v); show.accept(k); if (!v.isInTouchMode()) go.requestFocus(); });   // A on a save: on to the button that takes it
            LinearLayout.LayoutParams cl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            if (i > 0) cl.leftMargin = Look.dp(a, 4);
            strip.addView(cells[i] = cell, cl);
        }
        show.accept(0);
        AlertDialog d = Pop.show(a, Pop.hints(a, Pop.sheet(a, "saves", "Save timeline").closes().setView(body)), 660, cells[0]);
        d.setOnDismissListener(x -> closed.run());
        keep.setOnClickListener(v -> {
            Save s = saves.get(at[0]);
            s.kept = !s.kept;
            port.keepSave(s.name, s.kept);
            MenuFeel.select(v);
            keep.setText(s.kept ? "Kept for good" : "Keep for good");
            keep.setTextColor(s.kept ? Look.YELLOW : Look.TEXT);
        });
        go.setOnClickListener(v -> {
            MenuFeel.select(v);
            say.setTextColor(Look.YELLOW);
            if (!sure[0]) {
                sure[0] = true;
                go.setText("Yes, start again");
                say.setText("The game closes and starts again from this save. Your save of now stays in the timeline.");
                return;
            }
            String why = port.goBack(saves.get(at[0]).name);
            if (why != null) { plain.run(); say.setText(why); say.setTextColor(Look.BAD); }
        });
        Handler ui = new Handler(Looper.getMainLooper());
        new Thread(() -> {
            for (int i = 0; i < saves.size() && d.isShowing(); i++) {
                Bitmap b = BitmapFactory.decodeFile(saves.get(i).picture.getPath());
                int k = i;
                if (b != null) ui.post(() -> { pictures[k] = b; small[k].setImageBitmap(b); if (at[0] == k) big.setImageBitmap(b); });
            }
        }, "peanuts-save-pictures").start();
    }
}
