package dev.peanuts.ui;

import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.R;

import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Outline;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.view.Gravity;
import android.view.View;
import android.view.ViewOutlineProvider;
import android.view.animation.LinearInterpolator;
import android.view.animation.PathInterpolator;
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
 * cover with a peanut that cracks open as the count goes up, the game's name, the app's progress strip with the count, and a line saying the first time is the long one.
 */
public final class PrepareCover extends FrameLayout {
    private final Peanut peanut;
    private final ProgressBar bar;
    private final TextView count;
    private final TextView once;
    private final TextView dedup;
    private final PeanutBackgroundView back;
    private final LinearLayout playAction;
    private final LinearLayout playPill;
    private final ImageView playIcon;
    private final Drawable playIconDrawable;
    private final TextView playLabel;
    private final TextView playCaption;
    private final GradientDrawable pillBg;
    private final GradientDrawable pillMask;
    private final int pillCollapsedW, pillExpandedW, labelTargetW, pillH;
    private final int pillIconSize, pillIconPadCollapsed, pillIconPadExpanded, pillLabelGap;
    private final int pillRightMarginCollapsed, pillRightMarginExpanded;
    private final int colTonalFill, colReadyFill, colReadyStroke, colTonalIcon, colReadyIcon;
    private final float pillStrokePx, pillElevPx, pillRadiusCollapsedPx, pillRadiusExpandedPx;
    private final float labelSlidePx, captionSlidePx;
    private float morphT = 0f;
    private ValueAnimator morphAnim;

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

        // Top right, as Home's header: single 44dp play button aligned to Close's icon square that morphs into the golden "Ready to play" pill
        LinearLayout actions = new LinearLayout(a);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        actions.setGravity(Gravity.TOP);
        actions.setClipChildren(false);
        actions.setClipToPadding(false);

        int cellW = PUi.dp(a, Library.HEADER_CELL);
        pillH = PUi.dp(a, 44);
        pillCollapsedW = pillH;
        pillIconSize = PUi.dp(a, 20);
        pillIconPadCollapsed = (pillCollapsedW - pillIconSize) / 2;
        pillIconPadExpanded = PUi.dp(a, 16);
        pillLabelGap = PUi.dp(a, 8);
        pillRightMarginCollapsed = Math.max(0, (cellW - pillCollapsedW) / 2);
        pillRightMarginExpanded = 0;

        colTonalFill = PUi.col(a, R.color.pn_tint);
        colReadyFill = PUi.col(a, R.color.pn_primary);
        colReadyStroke = PUi.col(a, R.color.pn_primary_deep);
        colTonalIcon = PUi.col(a, R.color.pn_text);
        colReadyIcon = PUi.col(a, R.color.pn_on_primary);

        pillStrokePx = PUi.dp(a, 1.5f);
        pillElevPx = PUi.dp(a, 6);
        pillRadiusCollapsedPx = PUi.dp(a, morphPillRadiusDp(0f));
        pillRadiusExpandedPx = PUi.dp(a, morphPillRadiusDp(1f));
        labelSlidePx = PUi.dp(a, 10);
        captionSlidePx = PUi.dp(a, 6);

        playAction = new LinearLayout(a);
        playAction.setOrientation(LinearLayout.VERTICAL);
        playAction.setGravity(Gravity.END);
        playAction.setMinimumWidth(cellW);
        playAction.setClipChildren(false);

        playPill = new LinearLayout(a);
        playPill.setOrientation(LinearLayout.HORIZONTAL);
        playPill.setGravity(Gravity.CENTER_VERTICAL);
        playPill.setClickable(true);
        playPill.setFocusable(true);
        playPill.setClipToOutline(true);
        pillBg = new GradientDrawable();
        pillMask = new GradientDrawable();
        pillMask.setColor(Color.BLACK);
        playPill.setBackground(new RippleDrawable(ColorStateList.valueOf(0x336B4423), pillBg, pillMask));

        playIcon = new ImageView(a);
        playIconDrawable = PUi.icon(a, R.drawable.ic_play, R.color.pn_text);
        playIcon.setImageDrawable(playIconDrawable);
        playIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        LinearLayout.LayoutParams iconLp = new LinearLayout.LayoutParams(pillIconSize, pillIconSize);
        iconLp.leftMargin = pillIconPadCollapsed;
        playPill.addView(playIcon, iconLp);

        playLabel = PUi.text(a, buttonLabel(true), 15, R.color.pn_on_primary, 700);
        playLabel.setSingleLine(true);
        playLabel.setIncludeFontPadding(false);
        playLabel.measure(MeasureSpec.UNSPECIFIED, MeasureSpec.UNSPECIFIED);
        labelTargetW = Math.max(playLabel.getMeasuredWidth(), PUi.dp(a, 96));
        pillExpandedW = pillIconPadExpanded + pillIconSize + pillLabelGap + labelTargetW + PUi.dp(a, 18);
        LinearLayout.LayoutParams labelLp = new LinearLayout.LayoutParams(0, -2);
        labelLp.leftMargin = 0;
        playPill.addView(playLabel, labelLp);

        LinearLayout.LayoutParams pillLp = new LinearLayout.LayoutParams(pillCollapsedW, pillH);
        pillLp.rightMargin = pillRightMarginCollapsed;
        playAction.addView(playPill, pillLp);

        playCaption = PUi.text(a, buttonLabel(false), 10, R.color.pn_accent, 700);
        playCaption.setSingleLine(true);
        playCaption.setGravity(Gravity.CENTER);
        playCaption.setPadding(0, PUi.dp(a, 2), 0, 0);
        playCaption.setMinHeight(PUi.dp(a, 16));
        playCaption.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        playAction.addView(playCaption, new LinearLayout.LayoutParams(cellW, -2));

        View.OnClickListener skipClick = v -> {
            if (skipped) return;
            skipped = true;
            if (morphAnim != null) { morphAnim.cancel(); morphAnim = null; }
            playAction.setAlpha(0.4f);
            playPill.setEnabled(false);
            count.setText("Saving cache, starting game...");
            playAnyway.run();
        };
        playPill.setContentDescription("Play anyway: start the game now and prepare the rest next time");
        playPill.setOnClickListener(skipClick);
        applyMorph(0f);

        LinearLayout.LayoutParams pap = PUi.wrap();
        pap.gravity = Gravity.TOP;
        actions.addView(playAction, pap);

        View shut = Library.headerAction(a, R.drawable.ic_close, "Close", "Close: leave the game. Shaders prepared up to the last half minute are kept", null, v -> { if (closed) return; closed = true; close.run(); });
        LinearLayout.LayoutParams sp = PUi.wrap();
        sp.leftMargin = PUi.dp(a, 4);
        sp.gravity = Gravity.TOP;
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
                : "The first time with a graphics driver takes the longest. After that, this step is short.";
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

    /** Clamps a float into [0, 1]. */
    static float clamp01(float v) { return Math.max(0f, Math.min(1f, v)); }

    /** Linear interpolation clamped to [0, 1]. */
    static float lerp(float a, float b, float t) { return a + (b - a) * clamp01(t); }

    /** Corner radius (dp) of the morphing play button from tonal icon square (14dp) to full pill (22dp). */
    static float morphPillRadiusDp(float t) { return lerp(14f, 22f, clamp01(t)); }

    /** ARGB color interpolation clamped to [0, 1]. */
    static int lerpColor(int from, int to, float t) {
        float c = clamp01(t);
        int a = Math.round(Color.alpha(from) + (Color.alpha(to) - Color.alpha(from)) * c);
        int r = Math.round(Color.red(from) + (Color.red(to) - Color.red(from)) * c);
        int g = Math.round(Color.green(from) + (Color.green(to) - Color.green(from)) * c);
        int b = Math.round(Color.blue(from) + (Color.blue(to) - Color.blue(from)) * c);
        return Color.argb(a, r, g, b);
    }

    private void animateMorph(float target) {
        if (morphAnim != null) { morphAnim.cancel(); morphAnim = null; }
        if (!ValueAnimator.areAnimatorsEnabled() || Math.abs(morphT - target) < 0.001f) {
            applyMorph(target);
            return;
        }
        morphAnim = ValueAnimator.ofFloat(morphT, target);
        morphAnim.setDuration(420);
        morphAnim.setInterpolator(new PathInterpolator(0.2f, 0f, 0f, 1f));
        morphAnim.addUpdateListener(v -> applyMorph((float) v.getAnimatedValue()));
        morphAnim.start();
    }

    private void applyMorph(float rawT) {
        float t = clamp01(rawT);
        morphT = t;
        int w = Math.round(lerp(pillCollapsedW, pillExpandedW, t));
        int rm = Math.round(lerp(pillRightMarginCollapsed, pillRightMarginExpanded, t));
        LinearLayout.LayoutParams plp = (LinearLayout.LayoutParams) playPill.getLayoutParams();
        plp.width = w;
        plp.height = pillH;
        plp.rightMargin = rm;
        playPill.setLayoutParams(plp);

        float r = lerp(pillRadiusCollapsedPx, pillRadiusExpandedPx, t);
        pillBg.setCornerRadius(r);
        pillMask.setCornerRadius(r);
        pillBg.setColor(lerpColor(colTonalFill, colReadyFill, t));
        int strokeAlpha = Math.round(Color.alpha(colReadyStroke) * t);
        pillBg.setStroke(strokeAlpha > 0 ? Math.max(1, Math.round(pillStrokePx)) : 0,
                (strokeAlpha << 24) | (colReadyStroke & 0x00FFFFFF));
        playIconDrawable.setTint(lerpColor(colTonalIcon, colReadyIcon, t));
        playPill.setElevation(pillElevPx * t);

        LinearLayout.LayoutParams ilp = (LinearLayout.LayoutParams) playIcon.getLayoutParams();
        ilp.leftMargin = Math.round(lerp(pillIconPadCollapsed, pillIconPadExpanded, t));
        playIcon.setLayoutParams(ilp);

        float labelT = clamp01((t - 0.18f) / 0.82f);
        if (t <= 0.01f) {
            playLabel.setVisibility(View.GONE);
        } else {
            playLabel.setVisibility(View.VISIBLE);
            LinearLayout.LayoutParams llp = (LinearLayout.LayoutParams) playLabel.getLayoutParams();
            llp.leftMargin = Math.round(pillLabelGap * t);
            llp.width = Math.max(0, Math.round(labelTargetW * labelT));
            playLabel.setLayoutParams(llp);
            playLabel.setAlpha(clamp01((t - 0.28f) / 0.72f));
            playLabel.setTranslationX((1f - labelT) * labelSlidePx);
        }

        float capAlpha = clamp01(1f - t / 0.42f);
        if (capAlpha <= 0.01f) {
            playCaption.setVisibility(View.GONE);
        } else {
            playCaption.setVisibility(View.VISIBLE);
            playCaption.setAlpha(capAlpha);
            playCaption.setTranslationY(-captionSlidePx * (1f - capAlpha));
        }

        float pulse = (t > 0.65f && t < 1f)
                ? 1f + 0.03f * (float) Math.sin(Math.PI * (t - 0.65f) / 0.35f)
                : 1f;
        playPill.setPivotX(w);
        playPill.setPivotY(pillH * 0.5f);
        playPill.setScaleX(pulse);
        playPill.setScaleY(pulse);
        playPill.requestLayout();
    }

    private boolean applyReadyState(boolean readyToPlay) {
        if (readyToPlay == readyShown) return false;
        readyShown = readyToPlay;
        playPill.setContentDescription(readyToPlay
                ? "Ready to play: essential shaders are ready, start the game now"
                : "Play anyway: start the game now and prepare the rest next time");
        once.setText(subtitleText(readyToPlay));
        animateMorph(readyToPlay ? 1f : 0f);
        if (readyToPlay && !isInTouchMode()) playPill.requestFocus();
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

    @Override protected void onDetachedFromWindow() {
        if (morphAnim != null) { morphAnim.cancel(); morphAnim = null; }
        back.setRunning(false);
        super.onDetachedFromWindow();
    }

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
