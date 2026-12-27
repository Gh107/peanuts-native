package dev.peanuts.ui;

import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.R;

import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Outline;
import android.view.Gravity;
import android.view.View;
import android.view.ViewOutlineProvider;
import android.view.animation.LinearInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.io.File;
import java.util.Locale;

/**
 * The screen over the game while its shaders are prepared before it starts (GameActivity.prewarmTick: the startup prewarm's pipelines, then the shader
 * parts of the game's programs, rt-vk-backend pipeline/prepare.rs; minutes for a large game, once per GPU driver). The home screen's drifting background, the game's
 * cover with a peanut that cracks open as the count goes up, the game's name, the app's progress strip with the count, and a line saying it happens once.
 */
public final class PrepareCover extends FrameLayout {
    private final Peanut peanut;
    private final ProgressBar bar;
    private final TextView count;
    private final TextView once;
    private final TextView dedup;
    private final PeanutBackgroundView back;
    private final View playSubtle;
    private final LinearLayout playReady;

    private boolean readyShown, skipped, closed;
    private int lastStage = -1, lastDone = -1, lastTotal = -1, lastEta = -1, lastDedup = -1;

    /** driver: the GPU driver's name as the settings show it, null for the system's; playAnyway: the step stops and the game starts; close: the game is left */
    public PrepareCover(Activity a, String titleId, String name, String driver, Runnable playAnyway, Runnable close) {
        super(a);
        setClickable(true);   // nothing under it takes a touch
        setBackgroundColor(PUi.col(a, R.color.pn_bg));
        back = new PeanutBackgroundView(a);
        addView(back, new LayoutParams(-1, -1));
        back.setRunning(true);

        int screenWdp = a.getResources().getConfiguration().screenWidthDp;
        int screenHdp = a.getResources().getConfiguration().screenHeightDp;
        boolean compact = screenHdp > 0 && screenHdp < 400;
        boolean narrow = screenWdp > 0 && screenWdp < 680;
        boolean tight = compact || narrow;

        LinearLayout col = new LinearLayout(a);
        col.setOrientation(LinearLayout.VERTICAL);
        col.setGravity(Gravity.CENTER_HORIZONTAL);
        int padH = PUi.dp(a, compact ? 16 : 24);
        int padV = PUi.dp(a, compact ? 6 : tight ? 16 : 24);
        col.setPadding(padH, padV, padH, padV);

        // The cover, the peanut over its lower right corner (alone and larger when the game has no cover yet)
        Bitmap icon = cover(a, titleId);
        int side = PUi.dp(a, compact ? 96 : tight ? 136 : 176);
        int nut = PUi.dp(a, icon != null ? (compact ? 58 : tight ? 80 : 104) : (compact ? 88 : tight ? 112 : 140));
        int out = PUi.dp(a, compact ? 22 : tight ? 32 : 44);
        FrameLayout art = new FrameLayout(a);
        if (icon != null) {
            ImageView img = new ImageView(a);
            img.setImageBitmap(icon);
            img.setScaleType(ImageView.ScaleType.CENTER_CROP);
            final float r = PUi.dp(a, 18);
            img.setOutlineProvider(new ViewOutlineProvider() { @Override public void getOutline(View v, Outline o) { o.setRoundRect(0, 0, v.getWidth(), v.getHeight(), r); } });
            img.setClipToOutline(true);
            img.setElevation(PUi.dp(a, 6));
            LayoutParams ip = new LayoutParams(side, side);
            ip.rightMargin = out; ip.bottomMargin = out * 2 / 3;
            art.addView(img, ip);
        }
        peanut = new Peanut(a);
        // on a round card of its own, so it reads on any cover
        peanut.setBackground(PUi.round(PUi.col(a, R.color.pn_card), nut / 2f, PUi.col(a, R.color.pn_primary_deep), PUi.dp(a, 3)));
        peanut.setElevation(PUi.dp(a, 10));
        art.addView(peanut, new LayoutParams(nut, nut, icon != null ? Gravity.BOTTOM | Gravity.END : Gravity.CENTER));
        col.addView(art, new LinearLayout.LayoutParams(-2, -2));

        if (name != null && !name.isEmpty() && !"null".equals(name)) {
            TextView title = PUi.text(a, name, compact ? 18 : tight ? 20 : 22, R.color.pn_text, 700);
            title.setGravity(Gravity.CENTER);
            title.setMaxLines(compact ? 1 : 2);
            int titleW = Math.min(PUi.dp(a, 420), PUi.dp(a, Math.max(240, screenWdp - 64)));
            LinearLayout.LayoutParams tp = new LinearLayout.LayoutParams(titleW, -2);
            tp.topMargin = PUi.dp(a, compact ? 8 : tight ? 12 : 18);
            col.addView(title, tp);
        }
        bar = Strip.of(a, PUi.col(a, R.color.pn_card_stroke), false);
        int barW = Math.min(PUi.dp(a, 340), PUi.dp(a, Math.max(220, screenWdp - 72)));
        LinearLayout.LayoutParams bp = new LinearLayout.LayoutParams(barW, -2);
        bp.topMargin = PUi.dp(a, compact ? 8 : tight ? 12 : 16);
        col.addView(bar, bp);
        count = PUi.text(a, stageHeading(0, false), compact ? 14 : 15, R.color.pn_text, 500);
        count.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams cp = new LinearLayout.LayoutParams(-2, -2);
        cp.topMargin = PUi.dp(a, compact ? 6 : 10);
        col.addView(count, cp);
        dedup = PUi.text(a, "", compact ? 11 : 12, R.color.pn_text_2, 500);
        dedup.setGravity(Gravity.CENTER);
        dedup.setVisibility(View.GONE);
        LinearLayout.LayoutParams ddp = new LinearLayout.LayoutParams(-2, -2);
        ddp.topMargin = PUi.dp(a, compact ? 2 : 4);
        col.addView(dedup, ddp);
        TextView drv = PUi.text(a, driver == null ? "For the system's graphics driver" : "For the graphics driver " + driver, compact ? 13 : 14, R.color.pn_text_2, 500);
        drv.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams dp = new LinearLayout.LayoutParams(-2, -2);
        dp.topMargin = PUi.dp(a, compact ? 4 : 6);
        col.addView(drv, dp);
        once = PUi.small(a, subtitleText(false));
        once.setGravity(Gravity.CENTER);
        once.setMaxWidth(Math.min(PUi.dp(a, 460), PUi.dp(a, Math.max(240, screenWdp - 48))));
        LinearLayout.LayoutParams op = new LinearLayout.LayoutParams(-2, -2);
        op.topMargin = PUi.dp(a, compact ? 6 : tight ? 10 : 14);
        col.addView(once, op);

        // Keep col centered in the space below the top-right actions bar on compact/4:3 displays so the icon never overlaps the pill button.
        if (tight) {
            FrameLayout slot = new FrameLayout(a);
            slot.setPadding(0, PUi.dp(a, compact ? 64 : 76), 0, 0);
            slot.addView(col, new LayoutParams(-2, -2, Gravity.CENTER));
            addView(slot, new LayoutParams(-1, -1));
        } else {
            addView(col, new LayoutParams(-2, -2, Gravity.CENTER));
        }

        // Top right, as Home's header: subtle "Play anyway" in Stage 1, upgraded primary "Ready to play" pill once essential shaders are ready, plus Close
        LinearLayout actions = new LinearLayout(a);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        actions.setGravity(Gravity.CENTER_VERTICAL);
        final View[] playRef = new View[2];
        View.OnClickListener skipClick = v -> {
            if (skipped) return;
            skipped = true;
            playRef[0].setAlpha(0.4f);
            playRef[1].setAlpha(0.4f);
            playRef[1].setEnabled(false);
            if (playRef[0] instanceof android.view.ViewGroup && ((android.view.ViewGroup) playRef[0]).getChildCount() > 0)
                ((android.view.ViewGroup) playRef[0]).getChildAt(0).setEnabled(false);
            count.setText("Saving cache, starting game...");
            playAnyway.run();
        };
        playSubtle = Library.headerAction(a, R.drawable.ic_play, buttonLabel(false),
                "Play anyway: start the game now and prepare the rest next time", null, skipClick);
        playRef[0] = playSubtle;
        LinearLayout.LayoutParams psp = PUi.wrap();
        psp.gravity = Gravity.CENTER_VERTICAL;
        actions.addView(playSubtle, psp);

        playReady = new LinearLayout(a);
        playReady.setOrientation(LinearLayout.HORIZONTAL);
        playReady.setGravity(Gravity.CENTER);
        playReady.setMinimumHeight(PUi.dp(a, 44));
        playReady.setPadding(PUi.dp(a, 18), PUi.dp(a, 10), PUi.dp(a, 18), PUi.dp(a, 10));
        playReady.setBackground(ThemeParts.pressable(a, ThemeParts.Part.PRIMARY, PUi.col(a, R.color.pn_primary), PUi.dp(a, 999), PUi.col(a, R.color.pn_primary_deep), PUi.dp(a, 1.5f)));
        playReady.setElevation(PUi.dp(a, 6));
        playReady.setClickable(true);
        playReady.setFocusable(true);
        ImageView readyIcon = new ImageView(a);
        readyIcon.setImageDrawable(PUi.icon(a, R.drawable.ic_play, R.color.pn_on_primary));
        readyIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        playReady.addView(readyIcon, new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20)));
        TextView readyText = PUi.text(a, buttonLabel(true), 15, R.color.pn_on_primary, 700);
        readyText.setSingleLine(true);
        readyText.setIncludeFontPadding(false);
        LinearLayout.LayoutParams rtp = PUi.wrap();
        rtp.leftMargin = PUi.dp(a, 8);
        playReady.addView(readyText, rtp);
        playReady.setContentDescription("Ready to play: essential shaders are ready, start the game now");
        playReady.setOnClickListener(skipClick);
        playReady.setVisibility(View.GONE);
        playRef[1] = playReady;
        LinearLayout.LayoutParams prp = PUi.wrap();
        prp.gravity = Gravity.CENTER_VERTICAL;
        actions.addView(playReady, prp);

        View shut = Library.headerAction(a, R.drawable.ic_close, "Close", "Close: leave the game. Shaders prepared up to the last half minute are kept", null, v -> { if (closed) return; closed = true; close.run(); });
        LinearLayout.LayoutParams sp = PUi.wrap();
        sp.leftMargin = PUi.dp(a, 14);
        sp.gravity = Gravity.CENTER_VERTICAL;
        actions.addView(shut, sp);
        LayoutParams ap = new LayoutParams(-2, -2, Gravity.TOP | Gravity.END);
        ap.topMargin = PUi.dp(a, compact ? 8 : tight ? 12 : 16); ap.rightMargin = PUi.dp(a, tight ? 16 : 20);
        addView(actions, ap);
    }

    /** Formats a positive ETA in seconds as a compact label (e.g. "~35s left", "~1m 20s left", "~1h 2m left"), or "" when unknown. */
    public static String formatEta(int etaSec) {
        if (etaSec <= 0) return "";
        if (etaSec < 60) return "~" + etaSec + "s left";
        if (etaSec < 3600) {
            int m = etaSec / 60;
            int s = etaSec % 60;
            return s == 0 ? "~" + m + "m left" : "~" + m + "m " + s + "s left";
        }
        int h = etaSec / 3600;
        int m = (etaSec % 3600) / 60;
        return m == 0 ? "~" + h + "h left" : "~" + h + "h " + m + "m left";
    }

    /** Heading for the current prewarm stage. */
    public static String stageHeading(int stage, boolean readyToPlay) {
        if (readyToPlay || stage == 2) return "Full shader cache";
        if (stage == 1) return "Preparing essential shaders";
        return "Preparing shaders";
    }

    /** Label for the top-right start action. */
    public static String buttonLabel(boolean readyToPlay) {
        return readyToPlay ? "Ready to play" : "Play anyway";
    }

    /** Subtitle explaining the current prewarm choice. */
    public static String subtitleText(boolean readyToPlay) {
        return readyToPlay
                ? "Essential shaders ready. Tap Ready to play now, or wait for 100% cache."
                : "This happens once for each graphics driver, and once more after some app updates.";
    }

    private static int clampDone(int done, int total) { return Math.max(0, Math.min(done, total)); }
    private static int percent(int clamped, int total) { return (int) (100L * clamped / total); }
    private static String formatProgressCount(int clamped, int total) { return String.format(Locale.US, "%,d of %,d", clamped, total); }

    /** Plain-text count line for the current prewarm stage and optional ETA. */
    public static String formatCountLine(int stage, boolean readyToPlay, int done, int total, int etaSec) {
        String heading = stageHeading(stage, readyToPlay);
        if (total <= 0) return heading;
        int clamped = clampDone(done, total);
        String eta = formatEta(etaSec);
        StringBuilder sb = new StringBuilder();
        sb.append(heading).append(" | ").append(formatProgressCount(clamped, total)).append(" | ").append(percent(clamped, total)).append('%');
        if (!eta.isEmpty()) sb.append(" | ").append(eta);
        return sb.toString();
    }

    private boolean applyReadyState(boolean readyToPlay) {
        if (readyToPlay == readyShown) return false;
        readyShown = readyToPlay;
        playSubtle.setVisibility(readyToPlay ? View.GONE : View.VISIBLE);
        playReady.setVisibility(readyToPlay ? View.VISIBLE : View.GONE);
        once.setText(subtitleText(readyToPlay));
        if (readyToPlay && !isInTouchMode()) playReady.requestFocus();
        return true;
    }

    private void updateDedup(int dedupSaved) {
        if (dedupSaved == lastDedup) return;
        lastDedup = dedupSaved;
        if (dedupSaved > 0) {
            dedup.setText(String.format(Locale.US, "%,d duplicate shaders skipped", dedupSaved));
            dedup.setVisibility(View.VISIBLE);
        } else {
            dedup.setVisibility(View.GONE);
        }
    }

    /** Structured status from the host (Native.prewarmStatus). */
    public void setStatus(int stage, boolean readyToPlay, int done, int total, int etaSec, int dedupSaved) {
        if (skipped) return;
        boolean readyChanged = applyReadyState(readyToPlay);
        if (total <= 0) {
            updateDedup(0);
            if (readyChanged || stage != lastStage || lastTotal != 0) {
                count.setText(stageHeading(stage, readyToPlay));
                lastStage = stage;
                lastDone = 0;
                lastTotal = 0;
                lastEta = 0;
            }
            return;
        }
        int clamped = clampDone(done, total);
        if (total != lastTotal) bar.setMax(total);
        if (clamped != lastDone || total != lastTotal) {
            bar.setProgress(clamped);
            peanut.open(clamped / (float) total);
        }
        if (readyChanged || stage != lastStage || clamped != lastDone || total != lastTotal || etaSec != lastEta) {
            String eta = formatEta(etaSec);
            String heading = stageHeading(stage, readyToPlay);
            String progressText = formatProgressCount(clamped, total);
            String pctText = percent(clamped, total) + "%";
            count.setText(eta.isEmpty()
                    ? PUi.joined(heading, progressText, pctText)
                    : PUi.joined(heading, progressText, pctText, eta));
            lastStage = stage;
            lastDone = clamped;
            lastTotal = total;
            lastEta = etaSec;
        }
        updateDedup(dedupSaved);
    }

    /** done of total, from the host (Native.prewarmProgress) */
    public void set(int done, int total) {
        if (total <= 0 || skipped) return;
        int clamped = clampDone(done, total);
        updateDedup(0);
        if (total != lastTotal) bar.setMax(total);
        if (clamped != lastDone || total != lastTotal) {
            bar.setProgress(clamped);
            peanut.open(clamped / (float) total);
        }
        if (lastStage != 0 || clamped != lastDone || total != lastTotal || lastEta != 0) {
            count.setText(PUi.joined(stageHeading(0, false), formatProgressCount(clamped, total), percent(clamped, total) + "%"));
            lastStage = 0;
            lastDone = clamped;
            lastTotal = total;
            lastEta = 0;
        }
    }

    @Override protected void onDetachedFromWindow() { back.setRunning(false); super.onDetachedFromWindow(); }

    private static Bitmap cover(Context c, String titleId) {
        if (titleId == null || titleId.isEmpty() || "null".equals(titleId)) return null;
        File f = new File(c.getFilesDir(), "icons/" + titleId + ".png");
        if (!f.isFile()) return null;
        // about twice the 176 dp it is shown at: a full-size icon is not decoded whole
        int target = Math.round(352 * c.getResources().getDisplayMetrics().density);
        BitmapFactory.Options b = new BitmapFactory.Options(); b.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(f.getPath(), b);
        BitmapFactory.Options o = new BitmapFactory.Options(); o.inSampleSize = 1;
        while (o.inSampleSize < 16 && b.outWidth / (o.inSampleSize * 2) >= target && b.outHeight / (o.inSampleSize * 2) >= target) o.inSampleSize *= 2;
        return BitmapFactory.decodeFile(f.getPath(), o);
    }

    /**
     * The app's peanut (PeanutArt: the shell of res/drawable/ic_peanut.xml of the peanuts source set, 108 units across) split along its seam: a crack runs down it
     * over the first two fifths of the progress, then the halves swing apart about the foot and show the two kernels. It rocks a little all the while, so the
     * screen is seen to be alive between two counts (still when the system's animations are off).
     */
    private static final class Peanut extends View {
        private final PeanutArt art = new PeanutArt();
        private float open, shown;   // the progress asked for, and the one drawn (eased towards it)
        private float rock;
        private ValueAnimator anim;

        Peanut(Context c) {
            super(c);
            setLayerType(LAYER_TYPE_SOFTWARE, null);   // clipPath of the halves, on every device
        }

        void open(float p) { open = Math.max(0f, Math.min(1f, p)); if (anim == null) { shown = open; invalidate(); } }

        @Override protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            if (!ValueAnimator.areAnimatorsEnabled()) return;
            anim = ValueAnimator.ofFloat(0f, (float) (2 * Math.PI));
            anim.setDuration(1600); anim.setRepeatCount(ValueAnimator.INFINITE); anim.setInterpolator(new LinearInterpolator());
            anim.addUpdateListener(v -> { rock = (float) v.getAnimatedValue(); shown += (open - shown) * 0.12f; invalidate(); });
            anim.start();
        }
        @Override protected void onDetachedFromWindow() { if (anim != null) { anim.cancel(); anim = null; } super.onDetachedFromWindow(); }

        @Override protected void onDraw(Canvas c) {
            float s = Math.min(getWidth(), getHeight()) / 108f * 1.16f;   // (the shell is 70 of the 108 units high: most of its round card)
            c.save();
            c.translate(getWidth() / 2f - 54 * s, getHeight() / 2f - 55 * s);
            c.scale(s, s);
            // a knock every turn of the clock: two quick rocks, then still
            float k = (float) (Math.sin(rock * 3) * Math.max(0, Math.sin(rock)) * 3.5);
            c.rotate(k, 54, 90);
            float crackT = Math.min(1f, shown / 0.4f), swing = Math.max(0f, (shown - 0.4f) / 0.6f);
            float deg = 30f * swing * swing * (3 - 2 * swing);   // eased
            art.draw(c, crackT, swing, deg, 255);
            c.restore();
        }
    }
}
