package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;

import dev.peanuts.app.R;

import java.util.Locale;

/**
 * Modal sheet for Lossless Scaling frame generation settings, GPU readiness,
 * and Lossless.dll selection.
 */
public final class FrameGenSheet {
    private FrameGenSheet() {}

    public static final int[] MULTS = {2, 3, 4};
    public static final int[] TARGETS = {0, 60, 90, 120};
    public static final int[] TARGET_CHOICES = {60, 90, 120};
    public static final int[] FLOWS = {25, 50, 75, 100}, FLOWS_AUTO = {0, 25, 50, 75, 100};

    public enum ReadinessStatus {
        READY,
        READY_DUMMY_FALLBACK,
        MISSING_DLL,
        UNAVAILABLE,
        DISABLED_BUILD
    }

    public static final class ReadinessInput {
        public boolean buildEnabled = true;
        public boolean dllFound;
        public boolean gpuChecked;
        public boolean shaderFloat16 = true;
        public boolean storageExtended = true;
        public boolean storageFormatsOk = true;
        public boolean hasNullDescriptor = true;
        public int panelMaxHz = 120;
        public String backendLabel = "Vulkan";
    }

    public static final class ReadinessReport {
        public final ReadinessStatus status;
        public final String badgeText;
        public final String detailText;
        public final boolean cappedAt60Hz;

        public ReadinessReport(ReadinessStatus status, String badgeText, String detailText, boolean cappedAt60Hz) {
            this.status = status;
            this.badgeText = badgeText;
            this.detailText = detailText;
            this.cappedAt60Hz = cappedAt60Hz;
        }
    }

    public static final class State {
        public boolean buildEnabled = true;
        public boolean enabled;
        public int multiplier = 2;
        public int targetRate = 0;
        /** 0: Auto, where autoFlow offers it (LSFG 4) */
        public int flowPercent = 50;
        public boolean autoFlow;
        public boolean dllInstalled;
        /** The player picked it, and it stays until they take it back */
        public boolean dllPicked;
        public String dllSummary = "";
        public String backendLabel = "Vulkan";
        public ReadinessInput readiness = new ReadinessInput();
    }

    public interface Actions {
        void onToggle(boolean enabled);
        void onMultiplierChanged(int multiplier);
        void onTargetRateChanged(int targetRate);
        void onFlowChanged(int flowPercent);
        void onPickDll();
        void onForgetDll();
        void onDone();
    }

    public static int clampMultiplier(int mult) {
        for (int m : MULTS) {
            if (m == mult) return m;
        }
        return 2;
    }

    public static int clampFlow(int flow) {
        for (int f : FLOWS) {
            if (f == flow) return f;
        }
        return 50;
    }

    public static int indexOf(int[] values, int target, int fallbackIdx) {
        for (int i = 0; i < values.length; i++) {
            if (values[i] == target) return i;
        }
        return fallbackIdx;
    }

    public static ReadinessReport evaluateReadiness(ReadinessInput in) {
        if (in == null) in = new ReadinessInput();
        boolean capped60 = in.panelMaxHz > 0 && in.panelMaxHz <= 60;
        if (!in.buildEnabled) {
            return new ReadinessReport(
                    ReadinessStatus.DISABLED_BUILD,
                    "Not in this build",
                    "Frame generation was disabled at build time",
                    capped60
            );
        }
        if (!in.dllFound) {
            return new ReadinessReport(
                    ReadinessStatus.MISSING_DLL,
                    "Lossless.dll missing",
                    "Pick Lossless.dll below or place it in Documents/Emulation/bios or Switch2",
                    capped60
            );
        }
        if (in.gpuChecked && (!in.shaderFloat16 || !in.storageExtended || !in.storageFormatsOk)) {
            return new ReadinessReport(
                    ReadinessStatus.UNAVAILABLE,
                    "GPU unsupported",
                    "This GPU driver lacks float16 or storage image features needed for frame generation",
                    capped60
            );
        }
        if (in.gpuChecked && !in.hasNullDescriptor) {
            String capNote = capped60 ? " Display is 60 Hz, so output stays capped at 60 FPS." : "";
            return new ReadinessReport(
                    ReadinessStatus.READY_DUMMY_FALLBACK,
                    "Ready with fallback",
                    "Uses 1x1 zeroed dummy descriptor fallback on this Vulkan driver." + capNote,
                    capped60
            );
        }
        String detail = capped60
                ? "GPU ready. Display caps output at 60 FPS."
                : "GPU and Vulkan driver ready for frame generation.";
        return new ReadinessReport(ReadinessStatus.READY, "Ready", detail, capped60);
    }

    public static String summaryText(State s) {
        if (s == null || !s.buildEnabled) return "Not in this build";
        if (!s.enabled) return "Off";
        String dllSuffix = s.dllInstalled ? "" : ", Lossless.dll missing";
        if (s.targetRate > 0) {
            return String.format(Locale.US, "On (%d FPS%s)", s.targetRate, dllSuffix);
        }
        return String.format(Locale.US, "On (%dx%s)", clampMultiplier(s.multiplier), dllSuffix);
    }

    private static LinearLayout vcol(Context c) {
        LinearLayout l = new LinearLayout(c);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }

    private static int badgeColor(ReadinessStatus st) {
        switch (st) {
            case READY:
            case READY_DUMMY_FALLBACK:
                return R.color.pn_leaf;
            case MISSING_DLL:
                return R.color.pn_accent;
            case UNAVAILABLE:
            case DISABLED_BUILD:
            default:
                return R.color.pn_danger;
        }
    }

    public static Sheet.Body buildBody(Context c, State initial, Actions actions, Runnable dismissSheet) {
        State st = initial != null ? initial : new State();
        if (st.readiness == null) st.readiness = new ReadinessInput();
        ReadinessReport report = evaluateReadiness(st.readiness);

        Sheet.Body body = new Sheet.Body(c);

        // 1. Status and GPU readiness card
        LinearLayout statusCard = PUi.card(c);
        LinearLayout statusHead = PUi.row(c);
        statusHead.setGravity(Gravity.CENTER_VERTICAL);
        statusHead.addView(PUi.heading(c, "Status and GPU readiness"), PUi.weight());
        statusHead.addView(PUi.status(c, report.badgeText, badgeColor(report.status)), PUi.wrap());
        PUi.add(statusCard, statusHead, 0);

        LinearLayout readinessBox = PUi.inner(c, R.color.pn_tint);
        String backend = (st.backendLabel == null || st.backendLabel.trim().isEmpty())
                ? "Vulkan" : st.backendLabel.trim();
        PUi.add(readinessBox, PUi.text(c, "Driver: " + backend, 13, R.color.pn_text, 600), 0);
        PUi.add(readinessBox, PUi.small(c, report.detailText), 4);
        PUi.add(statusCard, readinessBox, 10);
        body.group(statusCard);

        // 2. Enable switch and mode / multiplier / target rate / flow quality card
        LinearLayout controlsCard = PUi.card(c);
        LinearLayout switchRow = PUi.row(c);
        switchRow.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout switchCopy = vcol(c);
        switchCopy.addView(PUi.heading(c, "Frame generation"), PUi.fill());
        PUi.add(switchCopy, PUi.small(c, "Generate extra frames between rendered game frames"), 2);
        switchRow.addView(switchCopy, PUi.weight());

        Switch toggle = new Switch(c);
        toggle.setEnabled(st.buildEnabled);
        toggle.setChecked(st.buildEnabled && st.enabled);
        LinearLayout.LayoutParams swLp = PUi.wrap();
        swLp.leftMargin = PUi.dp(c, 12);
        switchRow.addView(toggle, swLp);
        PUi.add(controlsCard, switchRow, 0);

        LinearLayout opts = vcol(c);
        LinearLayout multBox = vcol(c);
        LinearLayout targetBox = vcol(c);

        Runnable syncVisibility = () -> {
            boolean active = st.buildEnabled && st.enabled;
            opts.setVisibility(active ? View.VISIBLE : View.GONE);
            multBox.setVisibility(st.targetRate == 0 ? View.VISIBLE : View.GONE);
            targetBox.setVisibility(st.targetRate > 0 ? View.VISIBLE : View.GONE);
        };

        toggle.setOnCheckedChangeListener((b, on) -> {
            Feel.toggled(b, on);
            st.enabled = on;
            syncVisibility.run();
            if (actions != null) actions.onToggle(on);
        });
        switchRow.setClickable(true);
        switchRow.setFocusable(true);
        switchRow.setBackground(ThemeParts.pressable(
                c, ThemeParts.Part.ROW, android.graphics.Color.TRANSPARENT, PUi.dp(c, 12), 0, 0));
        switchRow.setOnClickListener(v -> {
            if (toggle.isEnabled()) toggle.toggle();
        });

        PUi.add(opts, PUi.divider(c), 12);

        PUi.add(opts, PUi.text(c, "Mode", 13, R.color.pn_text_2, 600), 12);
        int modeSel = st.targetRate > 0 ? 1 : 0;
        PUi.Segmented modeTabs = Sheet.tabs(c, new String[]{"Fixed multiplier", "Target FPS"}, modeSel, idx -> {
            if (idx == 0) {
                st.targetRate = 0;
                syncVisibility.run();
                if (actions != null) actions.onTargetRateChanged(0);
            } else {
                if (st.targetRate <= 0) st.targetRate = 60;
                syncVisibility.run();
                if (actions != null) actions.onTargetRateChanged(st.targetRate);
            }
        });
        PUi.add(opts, modeTabs, 6);

        PUi.add(multBox, PUi.text(c, "Multiplier", 13, R.color.pn_text_2, 600), 12);
        int multIdx = indexOf(MULTS, clampMultiplier(st.multiplier), 0);
        PUi.Segmented multTabs = Sheet.tabs(c, new String[]{"2x", "3x", "4x"}, multIdx, idx -> {
            st.multiplier = MULTS[idx];
            if (actions != null) actions.onMultiplierChanged(st.multiplier);
        });
        PUi.add(multBox, multTabs, 6);
        PUi.add(opts, multBox, 0);

        PUi.add(targetBox, PUi.text(c, "Target frame rate", 13, R.color.pn_text_2, 600), 12);
        int targetIdx = indexOf(TARGET_CHOICES, st.targetRate, 0);
        PUi.Segmented targetTabs = Sheet.tabs(c, new String[]{"60", "90", "120"}, targetIdx, idx -> {
            st.targetRate = TARGET_CHOICES[idx];
            if (actions != null) actions.onTargetRateChanged(st.targetRate);
        });
        PUi.add(targetBox, targetTabs, 6);
        PUi.add(opts, targetBox, 0);

        PUi.add(opts, PUi.text(c, "Flow quality", 13, R.color.pn_text_2, 600), 12);
        int[] flows = st.autoFlow ? FLOWS_AUTO : FLOWS;
        String[] flowNames = st.autoFlow ? new String[]{"Auto", "25%", "50%", "75%", "100%"} : new String[]{"25%", "50%", "75%", "100%"};
        int flowIdx = indexOf(flows, st.autoFlow && st.flowPercent == 0 ? 0 : clampFlow(st.flowPercent), 1);
        PUi.Segmented flowTabs = Sheet.tabs(c, flowNames, flowIdx, idx -> {
            st.flowPercent = flows[idx];
            if (actions != null) actions.onFlowChanged(st.flowPercent);
        });
        PUi.add(opts, flowTabs, 6);
        PUi.add(opts, PUi.small(c, st.autoFlow ? "Auto takes the highest quality your GPU has time for." : "Lower flow quality uses less GPU bandwidth on mobile devices."), 6);

        PUi.add(controlsCard, opts, 0);
        syncVisibility.run();
        body.group(controlsCard);

        // 3. Lossless.dll source card
        LinearLayout dllCard = PUi.card(c);
        PUi.add(dllCard, PUi.heading(c, "Lossless.dll source"), 0);
        String dllText = (st.dllSummary == null || st.dllSummary.trim().isEmpty())
                ? "Lossless.dll not installed."
                : st.dllSummary.trim();
        PUi.add(dllCard, PUi.small(c, dllText), 6);
        View pickBtn = PUi.button(c, "Pick Lossless.dll", PUi.Kind.TONAL, v -> {
            if (dismissSheet != null) dismissSheet.run();
            if (actions != null) actions.onPickDll();
        });
        PUi.add(dllCard, pickBtn, 12);
        if (st.dllPicked) PUi.add(dllCard, PUi.button(c, "Remove the picked file", PUi.Kind.TONAL, v -> {
            if (dismissSheet != null) dismissSheet.run();
            if (actions != null) actions.onForgetDll();
        }), 8);
        PUi.add(dllCard, PUi.small(c, "Ported from Eden (GPL-3.0-or-later). Lossless.dll is yours and is never part of the app."), 10);
        body.group(dllCard);

        return body;
    }

    public static AlertDialog show(Activity a, State initial, Actions actions) {
        final AlertDialog[] holder = new AlertDialog[1];
        Sheet.Body body = buildBody(a, initial, actions, () -> {
            if (holder[0] != null) holder[0].dismiss();
        });
        Sheet sheet = PUi.sheet(a, "Frame generation", body)
                .setPositiveButton("Done", null)
                .setOnDismissListener(d -> {
                    if (actions != null) actions.onDone();
                });
        AlertDialog dialog = sheet.show();
        holder[0] = dialog;
        return dialog;
    }
}
