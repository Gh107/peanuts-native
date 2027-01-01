package dev.peanuts.app;

import android.content.Context;
import android.graphics.Color;
import android.graphics.Typeface;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;
import dev.peanuts.ui.Toasts;

import java.util.List;
import java.util.Map;

/**
 * Card view for a single switch on Settings > Developer > Advanced and per-game Advanced pages.
 * Uses only Peanuts toolkit primitives (PUi, Ui, ThemeParts, Sheet, Feel, pn_* colors).
 * Supports inline segmented controls for toggles/short choices, steppers for numbers,
 * sheet editors for text/large choices, and a full Details sheet via button or long press.
 */
final class AdvancedRowView extends LinearLayout {
    private final MainActivity activity;
    private final AdvancedTable.Row row;
    private final String titleId;
    private final String gameName;
    private final boolean live;
    private final String rawMeaning;
    private final String envSource;
    private final Runnable onChanged;

    private final FlowLayout badges;
    private final TextView metaLine;
    private final LinearLayout controlSlot;

    AdvancedRowView(
            MainActivity activity,
            AdvancedTable.Row row,
            String titleId,
            String gameName,
            Map<String, String> meanings,
            String envSource,
            Runnable onChanged) {
        super(activity);
        this.activity = activity;
        this.row = row;
        this.titleId = titleId;
        this.gameName = gameName;
        this.rawMeaning = meanings == null ? null : meanings.get(row.name);
        this.live = AdvancedTable.isLive(rawMeaning);
        this.envSource = envSource;
        this.onChanged = onChanged;

        setOrientation(VERTICAL);
        int pad = PUi.dp(activity, 14);
        setPadding(pad, PUi.dp(activity, 12), pad, PUi.dp(activity, 12));
        setMinimumHeight(PUi.dp(activity, 88));
        setOnLongClickListener(v -> {
            showDetails();
            return true;
        });

        // Header line: sentence-case title (or switch name for developer rows) + Details action.
        LinearLayout top = PUi.row(activity);
        top.setGravity(Gravity.TOP);
        TextView title = PUi.text(
                activity,
                row.developer() ? row.name : row.title(),
                row.developer() ? 14 : 15,
                R.color.pn_text,
                700);
        if (row.developer()) {
            title.setTypeface(Typeface.create(Typeface.MONOSPACE, Typeface.BOLD));
        }
        title.setLineSpacing(0, 1.15f);
        title.setOnClickListener(Feel.row(v -> showDetails()));
        LinearLayout.LayoutParams titleLp = PUi.weight();
        titleLp.setMarginEnd(PUi.dp(activity, 8));
        top.addView(title, titleLp);

        TextView detailsBtn = PUi.text(activity, "Details", 12, R.color.pn_accent, 700);
        detailsBtn.setPadding(PUi.dp(activity, 10), PUi.dp(activity, 6), PUi.dp(activity, 10), PUi.dp(activity, 6));
        detailsBtn.setMinimumHeight(PUi.dp(activity, 32));
        detailsBtn.setGravity(Gravity.CENTER);
        detailsBtn.setFocusable(true);
        detailsBtn.setClickable(true);
        detailsBtn.setContentDescription("Details for " + (row.developer() ? row.name : row.title()));
        detailsBtn.setBackground(ThemeParts.pressable(
                activity,
                ThemeParts.Part.PILL,
                Color.TRANSPARENT,
                PUi.dp(activity, 999),
                PUi.col(activity, R.color.pn_card_stroke),
                PUi.dp(activity, 1)));
        detailsBtn.setOnClickListener(Feel.button(v -> showDetails()));
        top.addView(detailsBtn, PUi.wrap());
        addView(top, PUi.fill());

        // Badge strip: separate rounded chips, never joined with separator glyphs.
        badges = new FlowLayout(activity, PUi.dp(activity, 6));
        LinearLayout.LayoutParams bp = PUi.fill();
        bp.topMargin = PUi.dp(activity, 8);
        addView(badges, bp);

        // Concise 1-sentence description without ellipsis.
        String desc = descriptionText();
        if (!desc.isEmpty()) {
            TextView d = PUi.small(activity, desc);
            d.setLineSpacing(0, 1.2f);
            LinearLayout.LayoutParams dpLp = PUi.fill();
            dpLp.topMargin = PUi.dp(activity, 8);
            addView(d, dpLp);
        }

        // Default and global inheritance note.
        metaLine = PUi.text(activity, "", 12, R.color.pn_text_2, 400);
        metaLine.setLineSpacing(0, 1.15f);
        LinearLayout.LayoutParams mp = PUi.fill();
        mp.topMargin = PUi.dp(activity, 4);
        addView(metaLine, mp);

        if (row.experimental() && !row.warn.isEmpty()) {
            TextView warn = PUi.text(activity, sanitizeCopy(row.warn), 12, R.color.pn_danger, 600);
            warn.setLineSpacing(0, 1.15f);
            LinearLayout.LayoutParams wp = PUi.fill();
            wp.topMargin = PUi.dp(activity, 4);
            addView(warn, wp);
        }

        // Typed inline control slot.
        controlSlot = new LinearLayout(activity);
        controlSlot.setOrientation(VERTICAL);
        LinearLayout.LayoutParams cp = PUi.fill();
        cp.topMargin = PUi.dp(activity, 10);
        addView(controlSlot, cp);

        refreshState();
    }

    private String descriptionText() {
        if (row.owned()) {
            return "Managed in " + row.owner + ".";
        }
        if (row.developer()) {
            return firstCleanSentence(rawMeaning);
        }
        if (!row.tryIf.isEmpty()) {
            return "Try this if " + sanitizeCopy(row.tryIf) + ".";
        }
        return firstCleanSentence(rawMeaning);
    }

    private void refreshState() {
        String own = AdvancedSettings.own(activity, row.name, titleId);
        String glob = titleId == null ? null : AdvancedSettings.own(activity, row.name, null);
        boolean localModified = own != null;
        boolean inheritedGlobal = own == null && glob != null;

        int strokeColor = localModified
                ? PUi.col(activity, R.color.pn_primary)
                : inheritedGlobal
                        ? PUi.col(activity, R.color.pn_accent)
                        : PUi.col(activity, R.color.pn_card_stroke);
        int strokePx = PUi.dp(activity, localModified ? 2f : inheritedGlobal ? 1.5f : 1f);
        setBackground(ThemeParts.surface(
                activity,
                ThemeParts.Part.CARD,
                PUi.col(activity, R.color.pn_card),
                PUi.dp(activity, 18),
                strokeColor,
                strokePx));

        badges.removeAllViews();
        badges.addView(chip(
                live ? "Live" : "Restart",
                live ? R.color.pn_leaf : R.color.pn_text_2,
                R.color.pn_tint));
        if (localModified) {
            badges.addView(chip("Changed", R.color.pn_on_primary, R.color.pn_primary));
        } else if (inheritedGlobal) {
            badges.addView(chip("Global", R.color.pn_accent, R.color.pn_tint));
        }
        if (row.experimental()) {
            badges.addView(chip("Experimental", R.color.pn_danger, R.color.pn_warn_tint));
        }
        if (envSource != null) {
            badges.addView(chip(envSource, R.color.pn_danger, R.color.pn_danger_tint));
        }

        StringBuilder meta = new StringBuilder();
        if (!row.deflt.isEmpty()) {
            meta.append("Auto: ").append(sanitizeCopy(row.deflt));
            if (!row.deflt.endsWith(".")) meta.append('.');
        }
        if (glob != null && titleId != null) {
            if (meta.length() > 0) meta.append(' ');
            meta.append("Global: ").append(row.optionLabel(glob)).append('.');
        }
        if (envSource != null) {
            if (meta.length() > 0) meta.append(' ');
            meta.append("Overridden by ").append(envSource).append('.');
        }
        metaLine.setText(meta.toString());
        metaLine.setVisibility(meta.length() == 0 ? GONE : VISIBLE);

        View focused = controlSlot.findFocus();
        Object focusTag = focused == null ? null : focused.getTag();
        controlSlot.removeAllViews();
        View control = buildControl(own, glob);
        controlSlot.addView(control, PUi.fill());
        if (focusTag != null) {
            View restore = control.findViewWithTag(focusTag);
            if (restore == null && "reset".equals(focusTag)) restore = control.findViewWithTag("value");
            if (restore != null) restore.requestFocus();
        }
    }

    private View buildControl(String own, String glob) {
        if (row.owned()) {
            Button b = PUi.button(
                    activity,
                    "Open in " + row.owner,
                    PUi.Kind.TONAL,
                    Feel.button(v -> new Sheet(activity)
                            .setTitle(row.title())
                            .setMessage("This switch has its own control in " + row.owner + ".")
                            .setPositiveButton("Done", null)
                            .show()));
            return b;
        }
        if (row.developer()) {
            return buildPickerButton(own, glob, v -> showEditSheet());
        }
        if ("toggle".equals(row.type)) {
            List<String[]> opts = row.options();
            if (opts.size() == 2) {
                return buildSegmented(opts, own);
            }
        }
        if ("choice".equals(row.type)) {
            List<String[]> opts = row.options();
            if (opts.size() >= 1 && opts.size() <= 4) {
                return buildSegmented(opts, own);
            }
            if (!opts.isEmpty()) {
                return buildChoicePicker(opts, own, glob);
            }
        }
        if ("number".equals(row.type)) {
            return buildNumberControl(own, glob);
        }
        return buildPickerButton(own, glob, v -> showEditSheet());
    }

    private View buildSegmented(List<String[]> opts, String own) {
        String[] labels = new String[opts.size() + 1];
        String[] values = new String[opts.size() + 1];
        labels[0] = "Auto";
        values[0] = "";
        int sel = 0;
        for (int i = 0; i < opts.size(); i++) {
            labels[i + 1] = opts.get(i)[0];
            values[i + 1] = opts.get(i)[1];
            if (values[i + 1].equals(own)) sel = i + 1;
        }
        PUi.Segmented seg = new PUi.Segmented(activity, labels, sel, idx -> {
            String v = values[idx];
            AdvancedSettings.set(activity, row.name, titleId, v.isEmpty() ? null : v);
            refreshState();
            notifyChanged();
        });
        for (int i = 0; i < seg.getChildCount(); i++) seg.getChildAt(i).setTag("seg:" + i);
        return seg;
    }

    private View buildChoicePicker(List<String[]> opts, String own, String glob) {
        return buildPickerButton(own, glob, v -> {
            CharSequence[] labels = new CharSequence[opts.size() + 1];
            String[] values = new String[opts.size() + 1];
            labels[0] = "Auto" + (row.deflt.isEmpty() ? "" : ": " + sanitizeCopy(row.deflt));
            values[0] = "";
            int checked = 0;
            for (int i = 0; i < opts.size(); i++) {
                labels[i + 1] = opts.get(i)[0];
                values[i + 1] = opts.get(i)[1];
                if (values[i + 1].equals(own)) checked = i + 1;
            }
            new Sheet(activity)
                    .setTitle(row.title())
                    .setSingleChoiceItems(labels, checked, (dialog, which) -> {
                        String picked = values[which];
                        AdvancedSettings.set(activity, row.name, titleId, picked.isEmpty() ? null : picked);
                        dialog.dismiss();
                        refreshState();
                        notifyChanged();
                    })
                    .setNegativeButton("Cancel", null)
                    .show();
        });
    }

    private View buildNumberControl(String own, String glob) {
        double[] range = row.range();
        if (range == null) {
            return buildPickerButton(own, glob, v -> showEditSheet());
        }
        double step = stepSize(range[0], range[1]);
        LinearLayout bar = PUi.row(activity);
        bar.setGravity(Gravity.CENTER_VERTICAL);

        TextView minus = stepButton("-", "Decrease " + row.title(), v -> stepNumber(range, -step));
        minus.setTag("minus");
        bar.addView(minus, new LinearLayout.LayoutParams(PUi.dp(activity, 44), PUi.dp(activity, 44)));

        String textVal = own != null
                ? row.optionLabel(own)
                : glob != null ? row.optionLabel(glob) : "Auto";
        TextView valuePill = PUi.text(
                activity,
                textVal,
                14,
                own != null ? R.color.pn_on_primary : R.color.pn_text,
                700);
        valuePill.setGravity(Gravity.CENTER);
        valuePill.setMinHeight(PUi.dp(activity, 44));
        valuePill.setPadding(PUi.dp(activity, 12), 0, PUi.dp(activity, 12), 0);
        valuePill.setSingleLine(true);
        valuePill.setFocusable(true);
        valuePill.setClickable(true);
        valuePill.setContentDescription(row.title() + " value: " + textVal + ". Activate to edit.");
        valuePill.setBackground(ThemeParts.pressable(
                activity,
                own != null ? ThemeParts.Part.PRIMARY : ThemeParts.Part.PILL,
                PUi.col(activity, own != null ? R.color.pn_primary : R.color.pn_tint),
                PUi.dp(activity, 12),
                PUi.col(activity, own != null ? R.color.pn_primary : R.color.pn_card_stroke),
                PUi.dp(activity, 1)));
        valuePill.setOnClickListener(Feel.row(v -> showEditSheet()));
        valuePill.setTag("value");
        LinearLayout.LayoutParams vp = PUi.weight();
        vp.setMarginStart(PUi.dp(activity, 8));
        vp.setMarginEnd(PUi.dp(activity, 8));
        bar.addView(valuePill, vp);

        TextView plus = stepButton("+", "Increase " + row.title(), v -> stepNumber(range, step));
        plus.setTag("plus");
        bar.addView(plus, new LinearLayout.LayoutParams(PUi.dp(activity, 44), PUi.dp(activity, 44)));

        if (own != null) {
            TextView resetBtn = PUi.text(activity, "Auto", 12, R.color.pn_accent, 700);
            resetBtn.setGravity(Gravity.CENTER);
            resetBtn.setMinHeight(PUi.dp(activity, 44));
            resetBtn.setPadding(PUi.dp(activity, 10), 0, PUi.dp(activity, 10), 0);
            resetBtn.setFocusable(true);
            resetBtn.setClickable(true);
            resetBtn.setContentDescription("Reset " + row.title() + " to Auto");
            resetBtn.setBackground(ThemeParts.pressable(
                    activity,
                    ThemeParts.Part.PILL,
                    Color.TRANSPARENT,
                    PUi.dp(activity, 12),
                    PUi.col(activity, R.color.pn_card_stroke),
                    PUi.dp(activity, 1)));
            resetBtn.setOnClickListener(Feel.button(v -> {
                AdvancedSettings.resetOne(activity, row.name, titleId);
                refreshState();
                notifyChanged();
            }));
            resetBtn.setTag("reset");
            LinearLayout.LayoutParams rp = PUi.wrap();
            rp.setMarginStart(PUi.dp(activity, 8));
            bar.addView(resetBtn, rp);
        }
        return bar;
    }

    private TextView stepButton(String glyph, String contentDesc, View.OnClickListener listener) {
        TextView b = PUi.text(activity, glyph, 18, R.color.pn_text, 700);
        b.setGravity(Gravity.CENTER);
        b.setIncludeFontPadding(false);
        b.setFocusable(true);
        b.setClickable(true);
        b.setContentDescription(contentDesc);
        b.setBackground(ThemeParts.pressable(
                activity,
                ThemeParts.Part.BUTTON,
                PUi.col(activity, R.color.pn_tint),
                PUi.dp(activity, 12),
                PUi.col(activity, R.color.pn_card_stroke),
                PUi.dp(activity, 1)));
        b.setOnClickListener(Feel.button(listener));
        return b;
    }

    private void stepNumber(double[] range, double delta) {
        String cur = AdvancedSettings.own(activity, row.name, titleId);
        double base;
        if (cur != null) {
            try {
                base = Double.parseDouble(cur);
            } catch (NumberFormatException e) {
                base = defaultNumberSeed(range);
            }
            base += delta;
        } else {
            base = defaultNumberSeed(range);
        }
        double clamped = Math.max(range[0], Math.min(range[1], base));
        String out = trimNumber(clamped);
        if (row.accepts(out)) {
            AdvancedSettings.set(activity, row.name, titleId, out);
            refreshState();
            notifyChanged();
        }
    }

    private double defaultNumberSeed(double[] range) {
        List<String> presets = row.presets();
        if (!presets.isEmpty()) {
            try {
                return Double.parseDouble(presets.get(Math.min(1, presets.size() - 1)));
            } catch (NumberFormatException ignored) {
                // Fall back to midpoint below.
            }
        }
        double mid = (range[0] + range[1]) / 2.0;
        double step = stepSize(range[0], range[1]);
        return Math.round(mid / step) * step;
    }

    private View buildPickerButton(String own, String glob, View.OnClickListener listener) {
        String label = own != null
                ? row.optionLabel(own)
                : glob != null ? "Global: " + row.optionLabel(glob) : "Auto";
        Button b = PUi.button(
                activity,
                label,
                own != null ? PUi.Kind.PRIMARY : PUi.Kind.TONAL,
                Feel.row(listener));
        return b;
    }

    private void showEditSheet() {
        String cur = AdvancedSettings.own(activity, row.name, titleId);
        Sheet.Body body = new Sheet.Body(activity);
        double[] range = row.range();
        String hint;
        if ("number".equals(row.type) && range != null) {
            hint = "Enter a number from " + trimNumber(range[0]) + " to " + trimNumber(range[1])
                    + (row.unit().isEmpty() ? "" : " " + row.unit()) + ". Leave empty for Auto.";
        } else {
            hint = "Value for " + row.name + ". Leave empty for Auto.";
        }
        body.text(hint);
        if (row.experimental() && !row.warn.isEmpty()) {
            TextView w = PUi.small(activity, sanitizeCopy(row.warn));
            w.setTextColor(PUi.col(activity, R.color.pn_danger));
            body.note(w.getText());
        }

        EditText field = new EditText(activity);
        field.setSingleLine(true);
        field.setTextSize(15);
        field.setTypeface("number".equals(row.type) ? Typeface.SANS_SERIF : Typeface.MONOSPACE);
        field.setInputType("number".equals(row.type)
                ? InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_DECIMAL
                : InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        if (cur != null) {
            field.setText(cur);
            field.setSelection(cur.length());
        }
        body.group(field);

        if ("number".equals(row.type) && range != null) {
            double step = stepSize(range[0], range[1]);
            int count = (int) Math.round((range[1] - range[0]) / step) + 1;
            if (count >= 2 && count <= 65 && Math.abs(range[0] + (count - 1) * step - range[1]) < 0.001) {
                String[] names = new String[count];
                int startIdx = 0;
                double curVal = defaultNumberSeed(range);
                if (cur != null) {
                    try {
                        curVal = Double.parseDouble(cur);
                    } catch (NumberFormatException ignored) {
                        // Use seed above.
                    }
                }
                for (int i = 0; i < count; i++) {
                    double v = range[0] + i * step;
                    String num = trimNumber(v);
                    names[i] = row.unit().isEmpty() ? num : num + " " + row.unit();
                    if (Math.abs(v - curVal) <= step / 2.0) startIdx = i;
                }
                Sheet.Slider slider = Sheet.slider(
                        activity,
                        "Quick pick",
                        names,
                        startIdx,
                        names[0],
                        names[count - 1],
                        idx -> {
                            String nv = trimNumber(range[0] + idx * step);
                            field.setText(nv);
                            field.setSelection(nv.length());
                        });
                body.group(slider);
            }
        }

        Ui.sheet(activity, row.developer() ? row.name : row.title(), body)
                .setPositiveButton("Save", (d, w) -> {
                    String v = field.getText().toString().trim();
                    if (v.isEmpty()) {
                        AdvancedSettings.resetOne(activity, row.name, titleId);
                    } else if (row.accepts(v)) {
                        AdvancedSettings.set(activity, row.name, titleId, v);
                    } else {
                        Toasts.makeText(activity, "This switch does not accept that value", Toast.LENGTH_SHORT).show();
                        return;
                    }
                    refreshState();
                    notifyChanged();
                })
                .setNeutralButton("Auto", (d, w) -> {
                    AdvancedSettings.resetOne(activity, row.name, titleId);
                    refreshState();
                    notifyChanged();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    void showDetails() {
        String own = AdvancedSettings.own(activity, row.name, titleId);
        String glob = titleId == null ? null : AdvancedSettings.own(activity, row.name, null);
        Sheet.Body body = new Sheet.Body(activity);

        TextView switchLabel = PUi.section(activity, "Switch name");
        body.group(switchLabel);
        TextView switchName = PUi.text(activity, row.name, 14, R.color.pn_text, 700);
        switchName.setTypeface(Typeface.MONOSPACE);
        switchName.setTextIsSelectable(true);
        body.under(switchName);

        body.group(PUi.section(activity, "When it applies"));
        body.under(PUi.body(activity, live ? "Applies immediately while the game runs." : "Applies at next launch."));

        body.group(PUi.section(activity, "Category"));
        body.under(PUi.body(activity, AdvancedTable.category(row)));

        String desc = rawMeaning != null && !rawMeaning.isEmpty()
                ? sanitizeCopy(rawMeaning)
                : descriptionText();
        if (!desc.isEmpty()) {
            body.group(PUi.section(activity, "Description"));
            body.under(PUi.body(activity, desc));
        }

        String validText = validValuesText();
        if (!validText.isEmpty()) {
            body.group(PUi.section(activity, "Accepted values"));
            body.under(PUi.body(activity, validText));
        }

        body.group(PUi.section(activity, "Precedence"));
        String prec;
        if (envSource != null) {
            prec = "Currently overridden by " + envSource + ", which takes priority over Advanced settings.";
        } else if (titleId != null && gameName != null) {
            prec = "Order: env.txt and Extra environment, then " + gameName + ", then Global.";
        } else {
            prec = "Order: env.txt and Extra environment, then per-game overrides, then Global.";
        }
        body.under(PUi.body(activity, prec));

        if (own != null || glob != null) {
            String currentText = own != null
                    ? "This scope: " + row.optionLabel(own) + "."
                    : "Inherited from Global: " + row.optionLabel(glob) + ".";
            body.note(currentText);
        }

        if (row.experimental() && !row.warn.isEmpty()) {
            body.note(sanitizeCopy(row.warn));
        }

        Sheet s = Ui.sheet(activity, row.developer() ? row.name : row.title(), body)
                .closes()
                .setPositiveButton("Done", null);
        if (own != null && row.editable()) {
            s.setNeutralButton("Reset to Auto", (d, w) -> {
                AdvancedSettings.resetOne(activity, row.name, titleId);
                refreshState();
                notifyChanged();
            });
        }
        s.show();
    }

    private String validValuesText() {
        if ("number".equals(row.type)) {
            double[] r = row.range();
            if (r == null) return "";
            String base = trimNumber(r[0]) + " to " + trimNumber(r[1]);
            return row.unit().isEmpty() ? base : base + " " + row.unit();
        }
        if ("toggle".equals(row.type) || "choice".equals(row.type)) {
            List<String[]> opts = row.options();
            if (opts.isEmpty()) return "";
            StringBuilder sb = new StringBuilder();
            for (int i = 0; i < opts.size(); i++) {
                if (i > 0) sb.append(", ");
                sb.append(opts.get(i)[0]).append(" (").append(opts.get(i)[1]).append(')');
            }
            return sb.toString();
        }
        return "Single-line text value.";
    }

    private TextView chip(String label, int textColorRes, int bgColorRes) {
        TextView t = PUi.text(activity, label, 11, textColorRes, 700);
        t.setSingleLine(true);
        t.setPadding(PUi.dp(activity, 8), PUi.dp(activity, 3), PUi.dp(activity, 8), PUi.dp(activity, 3));
        t.setBackground(ThemeParts.surface(
                activity,
                ThemeParts.Part.PILL,
                PUi.col(activity, bgColorRes),
                PUi.dp(activity, 999),
                0,
                0));
        return t;
    }

    private void notifyChanged() {
        if (onChanged != null) onChanged.run();
    }

    static double stepSize(double min, double max) {
        double span = max - min;
        if (span <= 10) return 1;
        if (span <= 120) return 5;
        if (span <= 1000) return 50;
        return 256;
    }

    static String trimNumber(double d) {
        return d == Math.rint(d) ? Long.toString((long) d) : Double.toString(d);
    }

    static String sanitizeCopy(String s) {
        if (s == null) return "";
        return s.replace("`", "")
                .replace("\u2014", ", ")
                .replace("\u2013", "-")
                .replace("\u2026", "...")
                .replace("\u00B7", ", ")
                .replace("\u2022", ", ")
                .trim();
    }

    private static String firstCleanSentence(String raw) {
        String s = sanitizeCopy(raw);
        if (s.startsWith("=")) s = s.substring(1).trim();
        if (s.isEmpty()) return "";
        int end = s.indexOf(". ");
        if (end > 0 && end < 160) return s.substring(0, end + 1);
        if (s.length() <= 160) return s;
        int cut = s.lastIndexOf(' ', 156);
        if (cut < 60) cut = 156;
        String head = s.substring(0, cut).trim();
        String[] stop = {" a", " an", " the", " or", " and", " to", " of", " in", " for", " with", " by"};
        boolean trimmed = true;
        while (trimmed) {
            trimmed = false;
            while (head.endsWith(",") || head.endsWith(";") || head.endsWith(":")) {
                head = head.substring(0, head.length() - 1).trim();
            }
            String lower = head.toLowerCase(java.util.Locale.ROOT);
            for (String w : stop) {
                if (lower.endsWith(w) && head.length() > w.length() + 40) {
                    head = head.substring(0, head.length() - w.length()).trim();
                    trimmed = true;
                    break;
                }
            }
        }
        return head + "...";
    }

    /** Wraps child views onto the next line when horizontal space runs out. */
    static final class FlowLayout extends ViewGroup {
        private final int gap;

        FlowLayout(Context c, int gap) {
            super(c);
            this.gap = gap;
        }

        @Override protected void onMeasure(int wSpec, int hSpec) {
            int maxW = MeasureSpec.getSize(wSpec);
            int mode = MeasureSpec.getMode(wSpec);
            int x = 0;
            int usedW = 0;
            int y = 0;
            int rowH = 0;
            for (int i = 0; i < getChildCount(); i++) {
                View c = getChildAt(i);
                if (c.getVisibility() == GONE) continue;
                c.measure(MeasureSpec.makeMeasureSpec(maxW, MeasureSpec.AT_MOST), MeasureSpec.UNSPECIFIED);
                if (x > 0 && x + c.getMeasuredWidth() > maxW) {
                    usedW = Math.max(usedW, x - gap);
                    x = 0;
                    y += rowH + gap;
                    rowH = 0;
                }
                x += c.getMeasuredWidth() + gap;
                rowH = Math.max(rowH, c.getMeasuredHeight());
            }
            if (x > 0) usedW = Math.max(usedW, x - gap);
            int outW = mode == MeasureSpec.EXACTLY ? maxW : Math.min(maxW, usedW);
            setMeasuredDimension(outW, y + rowH);
        }

        @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {
            int maxW = r - l;
            int x = 0;
            int y = 0;
            int rowH = 0;
            for (int i = 0; i < getChildCount(); i++) {
                View c = getChildAt(i);
                if (c.getVisibility() == GONE) continue;
                if (x > 0 && x + c.getMeasuredWidth() > maxW) {
                    x = 0;
                    y += rowH + gap;
                    rowH = 0;
                }
                c.layout(x, y, x + c.getMeasuredWidth(), y + c.getMeasuredHeight());
                x += c.getMeasuredWidth() + gap;
                rowH = Math.max(rowH, c.getMeasuredHeight());
            }
        }
    }
}
