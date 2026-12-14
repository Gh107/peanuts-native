package dev.peanuts.ui;

import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.widget.LinearLayout;
import android.widget.ScrollView;

import java.util.ArrayList;
import java.util.List;
import java.util.function.IntFunction;

/**
 * Home's grids (Grid, Covers, Compact) build and draw only the rows near the screen. With 300 games Home built all 300 covers before its first frame
 * (about 1.8 s of each render on the Thor) and the render thread walked all of them every frame, on screen or not (1.9 ms of each frame; 0.35 ms like
 * this). Here the rows that fill a screen from the top are built at once (the view change's glide finds its covers laid out); before each frame the rows
 * up to a screen above and two below the visible part are built (all that shows at once, two more out of sight a frame) and stay built; rows further
 * away are INVISIBLE, so they keep their place in the layout but are not drawn. A row not built yet is as tall as the first row; when a row built above
 * the visible part comes out taller or shorter, the page moves by the difference, so nothing on screen jumps.
 */
final class LazyGrid implements ViewTreeObserver.OnPreDrawListener {
    private final ScrollView page;
    private final ViewGroup column;   // the rows' parent: Home's box, or the split's left column
    private final IntFunction<View> cell;
    private final int count, cols, colGap;
    private final List<Line> lines = new ArrayList<>();
    private boolean stopped;

    /** One row of the grid: empty (as tall as the first row) until it is built */
    private static final class Line extends LinearLayout {
        final int first;
        Line ref;              // the first row, whose height an empty row takes
        boolean built;
        int before = -1;       // built above the visible part: its height before, so the page can make up the difference

        Line(Context c, int first) { super(c); this.first = first; setOrientation(HORIZONTAL); }

        @Override protected void onMeasure(int w, int h) {
            if (built || ref == null) super.onMeasure(w, h);
            else setMeasuredDimension(getDefaultSize(0, w), ref.getMeasuredHeight());
        }
    }

    /**
     * count games in rows of cols; cell(i) makes game i's cell. The rows go into column (rows() hands them out); page is the scroll view around it.
     * rowPx: the least a row is high, for how many rows fill a screen
     */
    LazyGrid(ScrollView page, ViewGroup column, int count, int cols, int colGap, int rowPx, IntFunction<View> cell) {
        this.page = page;
        this.column = column;
        this.count = count;
        this.cols = Math.max(1, cols);
        this.colGap = colGap;
        this.cell = cell;
        Context c = column.getContext();
        for (int i = 0; i < count; i += this.cols) {
            Line l = new Line(c, i);
            l.ref = lines.isEmpty() ? null : lines.get(0);
            lines.add(l);
        }
        int screen = c.getResources().getDisplayMetrics().heightPixels / Math.max(1, rowPx) + 2;
        for (int k = 0; k < Math.min(screen, lines.size()); k++) build(lines.get(k));
        if (page != null) page.getViewTreeObserver().addOnPreDrawListener(this);
    }

    /** The rows, in order, for the caller to add to the column */
    List<? extends View> rows() { return lines; }

    /** Game i's row is built now and shows (a jump to it, the focus put back on it) */
    void show(int i) {
        if (i < 0 || i >= count) return;
        Line l = lines.get(i / cols);
        if (!l.built) build(l);
        l.setVisibility(View.VISIBLE);
    }

    /** Home was drawn again: this grid's rows are gone */
    void stop() {
        stopped = true;
        if (page != null && page.getViewTreeObserver().isAlive()) page.getViewTreeObserver().removeOnPreDrawListener(this);
    }

    @Override public boolean onPreDraw() {
        if (stopped || page == null || !column.isAttachedToWindow()) return true;
        int h = page.getHeight();
        if (h == 0) return true;
        int moved = 0;   // rows built above the visible part in the last pass, now laid out: the page moves by how much they grew
        for (Line l : lines) if (l.before >= 0) { moved += l.getHeight() - l.before; l.before = -1; }
        if (moved != 0) { page.scrollBy(0, moved); return false; }
        int base = 0;   // the column's top in the page's content
        for (View v = column; v != null && v != page; v = v.getParent() instanceof View ? (View) v.getParent() : null) base += v.getTop();
        int top = page.getScrollY(), out = 0;
        boolean redraw = false;
        for (Line l : lines) {
            int y0 = base + l.getTop(), y1 = base + l.getBottom();
            boolean seen = y1 > top && y0 < top + h, near = y1 > top - h && y0 < top + 2 * h;
            if (near && !l.built && (seen || out++ < 2)) {
                if (y1 <= top) l.before = l.getHeight();
                build(l);
                redraw |= seen;   // what shows is drawn built: this frame is drawn again after the layout
            }
            int vis = near || l.hasFocus() ? View.VISIBLE : View.INVISIBLE;
            if (l.getVisibility() != vis) l.setVisibility(vis);
        }
        return !redraw;
    }

    private void build(Line l) {
        l.built = true;
        for (int k = 0; k < cols; k++) l.addView(l.first + k < count ? cell.apply(l.first + k) : filler(l.getContext()), params(l.getContext(), k, colGap));
    }

    /** A grid row's cell k: an equal share of the row, colGap dp after the one before */
    static LinearLayout.LayoutParams params(Context c, int k, int colGap) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1);
        if (k > 0) lp.leftMargin = PUi.dp(c, colGap);
        return lp;
    }

    /**
     * The empty end of a last row. It measures 0 high by itself: a plain View asked to match a row of unknown height takes all the height it is offered,
     * and the row with it (a last Compact row or build card stood as tall as the rest of the page). It still matches the row, so the row takes its height
     * from the other cells
     */
    static View filler(Context c) {
        return new View(c) {
            @Override protected void onMeasure(int w, int h) {
                setMeasuredDimension(getDefaultSize(0, w), MeasureSpec.getMode(h) == MeasureSpec.EXACTLY ? MeasureSpec.getSize(h) : 0);
            }
        };
    }
}
