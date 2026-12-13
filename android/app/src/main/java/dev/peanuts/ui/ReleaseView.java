package dev.peanuts.ui;

import android.app.Activity;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Outline;
import android.graphics.Typeface;
import android.graphics.drawable.StateListDrawable;
import android.text.SpannableString;
import android.text.Spanned;
import android.text.TextPaint;
import android.text.style.ForegroundColorSpan;
import android.text.style.StrikethroughSpan;
import android.text.style.StyleSpan;
import android.text.style.TypefaceSpan;
import android.text.style.URLSpan;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewOutlineProvider;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

import dev.peanuts.app.R;
import dev.peanuts.update.Updates;

/**
 * A release's notes (GitHubText.parseRelease) as views for UpdatePage: runs of text as GitHubTextStyle draws them, headings TalkBack can jump between, tables as
 * rows of cells that wrap, folded sections that are made when they open, and pictures in their place (their alternative text until they are there, and when they
 * cannot be had). A controller stops on each piece and the page scrolls with it.
 */
final class ReleaseView {
    private ReleaseView() {}

    /** The blocks into an empty column */
    static void fill(Activity a, LinearLayout into, List<GitHubText.Block> blocks, Updates.Source pictures) {
        List<GitHubText.Block> run = new ArrayList<>();
        for (int i = 0; i < blocks.size(); i++) {
            GitHubText.Block b = blocks.get(i);
            boolean big = b.kind == GitHubText.Kind.HEADING && b.level <= 3;
            if (!big && b.kind != GitHubText.Kind.IMAGE && b.kind != GitHubText.Kind.DETAILS && b.kind != GitHubText.Kind.ROW) { run.add(b); continue; }
            text(a, into, run);
            if (big) heading(a, into, b);
            else if (b.kind == GitHubText.Kind.IMAGE) picture(a, into, b, i + 1 < blocks.size() ? blocks.get(i + 1).text : "", pictures);
            else if (b.kind == GitHubText.Kind.DETAILS) folded(a, into, b, pictures);
            else {
                int end = i;
                while (end < blocks.size() && blocks.get(end).kind == GitHubText.Kind.ROW && (end == i || !"head".equals(blocks.get(end).label))) end++;
                table(a, into, blocks.subList(i, end));
                i = end - 1;
            }
        }
        text(a, into, run);
    }

    private static void text(Activity a, LinearLayout into, List<GitHubText.Block> run) {
        if (run.isEmpty()) return;
        TextView t = GitHubTextStyle.view(a, new ArrayList<>(run));
        into.addView(t, PUi.fill());
        run.clear();
    }

    private static void heading(Activity a, LinearLayout into, GitHubText.Block b) {
        TextView t = PUi.text(a, b.text, b.level == 1 ? 22 : b.level == 2 ? 20 : 17, R.color.pn_text, 700);
        t.setAccessibilityHeading(true);
        int side = PUi.dp(a, 10);
        t.setPadding(side, PUi.dp(a, into.getChildCount() > 0 ? 14 : 4), side, 0);
        into.addView(t, PUi.fill());
    }

    /** The covers' ring when a controller is on v */
    private static void ring(View v) {
        Context c = v.getContext();
        StateListDrawable d = new StateListDrawable();
        d.addState(new int[] {android.R.attr.state_focused}, PUi.round(Color.TRANSPARENT, PUi.dp(c, 14), PUi.col(c, R.color.pn_primary), PUi.dp(c, 3)));
        v.setBackground(d);
        v.setFocusable(true);
        v.setDefaultFocusHighlightEnabled(false);
    }

    // ---- Tables

    /** Rows of cells: each column's share is what its words need, so short columns stay narrow and long names wrap */
    private static void table(Activity a, LinearLayout into, List<GitHubText.Block> rows) {
        List<CharSequence[]> cells = new ArrayList<>();
        int cols = 0;
        for (GitHubText.Block b : rows) { CharSequence[] r = cells(a, b); cells.add(r); cols = Math.max(cols, r.length); }
        if (cols == 0) return;
        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        int p = PUi.dp(a, 10), gap = PUi.dp(a, 6);
        box.setPadding(p, p, p, p);
        ring(box);
        float[] share = new float[cols];
        TextPaint paint = PUi.text(a, "", 14, R.color.pn_text, 400).getPaint();
        for (CharSequence[] r : cells) for (int k = 0; k < r.length; k++) share[k] = Math.max(share[k], Math.min(paint.measureText(r[k].toString()), PUi.dp(a, 190)));
        for (int k = 0; k < cols; k++) share[k] = Math.max(share[k], PUi.dp(a, 48));
        boolean head = "head".equals(rows.get(0).label);
        for (int i = 0; i < cells.size(); i++) {
            CharSequence[] r = cells.get(i);
            LinearLayout line = new LinearLayout(a);
            StringBuilder said = new StringBuilder();
            for (int k = 0; k < cols; k++) {
                CharSequence s = k < r.length ? r[k] : "";
                TextView t = PUi.text(a, s, 14, head && i == 0 ? R.color.pn_text_2 : R.color.pn_text, head && i == 0 ? 700 : 400);
                t.setPadding(0, gap, gap, gap);
                t.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                t.setOnTouchListener((v, e) -> GitHubTextStyle.tapLink((TextView) v, e));
                line.addView(t, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, share[k]));
                if (s.length() == 0) continue;
                if (said.length() > 0) said.append(", ");
                if (head && i > 0 && k > 0 && k < cells.get(0).length && cells.get(0)[k].length() > 0) said.append(cells.get(0)[k]).append(' ');
                said.append(s);
            }
            line.setContentDescription(said);   // TalkBack reads a row with its columns' names
            line.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
            line.setScreenReaderFocusable(true);
            if (i > 0) box.addView(PUi.divider(a));
            box.addView(line, PUi.fill());
        }
        into.addView(box, PUi.fill());
    }

    private static CharSequence[] cells(Context c, GitHubText.Block row) {
        String[] t = row.text.split("\t", -1);
        CharSequence[] out = new CharSequence[t.length];
        int at = 0;
        for (int k = 0; k < t.length; k++) {
            SpannableString s = new SpannableString(t[k]);
            for (GitHubText.Span x : row.spans) {
                int from = Math.max(x.start - at, 0), to = Math.min(x.end - at, t[k].length());
                if (to <= from) continue;
                Object[] how;
                switch (x.style) {
                    case BOLD: how = new Object[] {new StyleSpan(Typeface.BOLD)}; break;
                    case ITALIC: how = new Object[] {new StyleSpan(Typeface.ITALIC)}; break;
                    case STRIKE: how = new Object[] {new StrikethroughSpan()}; break;
                    case CODE: how = new Object[] {new TypefaceSpan("monospace")}; break;
                    default: how = new Object[] {new URLSpan(x.url), new ForegroundColorSpan(PUi.col(c, R.color.pn_accent))}; break;
                }
                for (Object o : how) s.setSpan(o, from, to, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            }
            out[k] = s;
            at += t[k].length() + 1;
        }
        return out;
    }

    // ---- Folded sections

    /** A row that opens what is folded under it; it is made at the first opening */
    private static void folded(Activity a, LinearLayout into, GitHubText.Block b, Updates.Source pictures) {
        LinearLayout row = PUi.row(a);
        row.setMinimumHeight(PUi.dp(a, 48));
        row.setPadding(PUi.dp(a, 14), PUi.dp(a, 8), PUi.dp(a, 12), PUi.dp(a, 8));
        row.setBackground(PUi.ripple(a, PUi.round(PUi.col(a, R.color.pn_tint), PUi.dp(a, 14), 0, 0)));
        row.addView(PUi.text(a, b.text, 16, R.color.pn_text, 600), PUi.weight());
        ImageView arrow = new ImageView(a);
        arrow.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_accent));
        arrow.setRotation(90);
        arrow.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        row.addView(arrow, new LinearLayout.LayoutParams(PUi.dp(a, 22), PUi.dp(a, 22)));
        LinearLayout inside = new LinearLayout(a);
        inside.setOrientation(LinearLayout.VERTICAL);
        inside.setVisibility(View.GONE);
        row.setClickable(true);
        row.setFocusable(true);
        row.setContentDescription(b.text);
        row.setStateDescription("Closed");
        row.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> {
            boolean open = inside.getVisibility() != View.VISIBLE;
            if (open && inside.getChildCount() == 0) fill(a, inside, b.inside, pictures);
            inside.setVisibility(open ? View.VISIBLE : View.GONE);
            arrow.setRotation(open ? -90 : 90);
            row.setStateDescription(open ? "Open" : "Closed");
        }));
        LinearLayout.LayoutParams lp = PUi.fill();
        lp.topMargin = lp.bottomMargin = PUi.dp(a, 8);
        into.addView(row, lp);
        into.addView(inside, PUi.fill());
    }

    // ---- Pictures

    /** next: the words that follow; a picture that cannot be had leaves its own, unless those say the same (a banner over its title) */
    private static void picture(Activity a, LinearLayout into, GitHubText.Block b, String next, Updates.Source pictures) {
        String alt = b.text.isEmpty() ? "Picture" : b.text;
        LinearLayout hold = new LinearLayout(a);
        hold.setOrientation(LinearLayout.VERTICAL);
        hold.setGravity(Gravity.CENTER_HORIZONTAL);
        int p = PUi.dp(a, 10);
        hold.setPadding(p, p, p, p);
        TextView words = PUi.small(a, "");
        words.setMinHeight(PUi.dp(a, 96));
        words.setContentDescription(alt);
        words.setGravity(Gravity.CENTER);
        words.setPadding(p, PUi.dp(a, 20), p, PUi.dp(a, 20));
        words.setBackground(PUi.round(PUi.col(a, R.color.pn_tint), PUi.dp(a, 12), 0, 0));
        hold.addView(words, PUi.fill());
        into.addView(hold, PUi.fill());
        Runnable none = () -> {
            if (b.text.isEmpty() || b.text.equals(next)) { into.removeView(hold); return; }
            words.setMinHeight(0);
            words.setText(alt);
        };
        if (pictures == null) { none.run(); return; }
        pictures.picture(a, b.url, a.getResources().getDisplayMetrics().widthPixels, bitmap -> {
            if (a.isDestroyed()) return;
            if (bitmap == null) { none.run(); return; }
            hold.removeAllViews();
            hold.addView(image(a, bitmap, alt));
        });
    }

    /** A banner as wide as its column; another picture at its own size, never enlarged, at most 320 dp high; its aspect kept */
    private static ImageView image(Activity a, Bitmap b, String alt) {
        ImageView v = new ImageView(a);
        v.setImageBitmap(b);
        v.setAdjustViewBounds(true);
        boolean banner = b.getWidth() >= 2 * b.getHeight() && b.getWidth() >= PUi.dp(a, 280);
        if (!banner) v.setMaxHeight(PUi.dp(a, 320));
        v.setScaleType(ImageView.ScaleType.FIT_CENTER);
        v.setContentDescription(alt);
        float r = PUi.dp(a, 12);
        v.setOutlineProvider(new ViewOutlineProvider() {
            @Override public void getOutline(View x, Outline o) { o.setRoundRect(0, 0, x.getWidth(), x.getHeight(), r); }
        });
        v.setClipToOutline(true);
        v.setLayoutParams(banner ? PUi.fill() : PUi.wrap());
        return v;
    }
}
