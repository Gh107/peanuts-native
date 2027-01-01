package dev.peanuts.app;

import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.net.Uri;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.EditText;
import android.widget.HorizontalScrollView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.Space;
import android.widget.TextView;
import android.widget.Toast;

import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/**
 * Settings > Developer > Advanced and per-game Advanced pages.
 * Provides a sticky-feel top search bar (first EditText in the view tree for AdvancedPort.firstEdit),
 * category filter chips, a Standard/Experimental/Developer scope selector, quick profiles with
 * diff preview, active override summary with Copy/Export/Import/Reset all, and a responsive
 * 1-column (portrait) or 2-column (600 dp+ landscape/tablet) grid of AdvancedRowView cards.
 */
final class AdvancedPage {
    private AdvancedPage() {}

    private static final int MODE_STANDARD = 0;
    private static final int MODE_EXPERIMENTAL = 1;
    private static final int MODE_DEVELOPER = 2;
    private static final int WIDE_DP = 600;
    private static final int DEV_PAGE_SIZE = 50;

    private static final String[] CHIP_ORDER = {"All", "Active", "Graphics", "Memory", "Shaders", "Pacing", "Diagnostics"};
    private static final String[] SCOPE_LABELS = {"Standard", "Experimental", "Developer"};

    public static final int REQ_EXPORT_ENV = 98, REQ_IMPORT_ENV = 99;
    private static final int MAX_IMPORT_BYTES = 256 * 1024;
    private static final String PREFS = "advanced_picker";
    private static final String PREF_EXPORT_NAME = "export_name";
    private static final String PREF_EXPORT_TEXT = "export_text";
    private static final String PREF_IMPORT_PENDING = "import_pending";
    private static final String PREF_IMPORT_TITLE = "import_title";
    private static final String PREF_IMPORT_SCOPE = "import_scope";

    private static int mode = MODE_STANDARD;
    private static String selectedCategory = "All";
    private static int devVisibleLimit = DEV_PAGE_SIZE;

    private static java.lang.ref.WeakReference<Runnable> pendingImportRefresh;

    /** Opens the page over the current one (titleId null: global Settings page; else that game's). */
    static void show(MainActivity a, String titleId, String name, Runnable done) {
        a.openAdvanced(titleId, name);
    }

    /** Builds the Advanced page inside MainActivity's scrolling column. */
    static void build(MainActivity a, LinearLayout content, String titleId, String name, Runnable back) {
        List<AdvancedTable.Row> rows = AdvancedSettings.table(a);
        Map<String, String> meanings = AdvancedSettings.meanings(a);
        Map<String, String> envSources = AdvancedSettings.envSourceMap(a, titleId);
        List<AdvancedTable.Row> latency = AdvancedTable.visible(rows, titleId, false, "latency");
        boolean wide = a.getResources().getConfiguration().screenWidthDp >= WIDE_DP;
        String scopeName = titleId == null ? "Global" : (name == null || name.isEmpty() ? titleId : name);

        Runnable[] refreshList = new Runnable[1];
        Runnable[] refreshSummary = new Runnable[1];

        // Header: Back, title, scope subtitle in separate view. Profiles lives in the Quick profiles bar below to avoid duplication.
        content.addView(PUi.header(a, PUi.back(a, v -> back.run()), "Advanced", scopeName, null));

        String intro = titleId == null
                ? "Overrides apply to every game. Live switches apply right away, others at next launch. env.txt and Extra environment win."
                : "Overrides apply to " + scopeName + " over Global. env.txt and Extra environment win.";
        PUi.add(content, PUi.small(a, intro), 4);

        // Search bar: MUST remain the first EditText in the view tree for AdvancedPort.firstEdit().
        LinearLayout searchBar = PUi.row(a);
        searchBar.setMinimumHeight(PUi.dp(a, 48));
        searchBar.setPadding(PUi.dp(a, 14), 0, PUi.dp(a, 8), 0);
        searchBar.setBackground(ThemeParts.surface(
                a,
                ThemeParts.Part.FIELD,
                PUi.col(a, R.color.pn_card),
                PUi.dp(a, 999),
                PUi.col(a, R.color.pn_card_stroke),
                PUi.dp(a, 1)));

        ImageView searchIcon = new ImageView(a);
        searchIcon.setImageDrawable(PUi.icon(a, R.drawable.ic_search, R.color.pn_text_2));
        searchIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        LinearLayout.LayoutParams siLp = new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20));
        siLp.setMarginEnd(PUi.dp(a, 10));
        searchBar.addView(searchIcon, siLp);

        EditText searchInput = new EditText(a);
        searchInput.setHint("Search settings, symptoms, or switch names");
        searchInput.setTextSize(15);
        searchInput.setTextColor(PUi.col(a, R.color.pn_text));
        searchInput.setHintTextColor(PUi.col(a, R.color.pn_text_2));
        searchInput.setBackground(null);
        searchInput.setSingleLine(true);
        searchInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        searchInput.setMinHeight(PUi.dp(a, 44));
        searchBar.addView(searchInput, PUi.weight());

        ImageView clearBtn = new ImageView(a);
        clearBtn.setImageDrawable(PUi.icon(a, R.drawable.ic_close, R.color.pn_text_2));
        clearBtn.setScaleType(ImageView.ScaleType.CENTER);
        clearBtn.setContentDescription("Clear search");
        clearBtn.setClickable(true);
        clearBtn.setFocusable(true);
        clearBtn.setVisibility(View.GONE);
        clearBtn.setBackground(ThemeParts.pressable(a, ThemeParts.Part.PILL, Color.TRANSPARENT, PUi.dp(a, 999), 0, 0));
        clearBtn.setOnClickListener(Feel.button(v -> {
            searchInput.setText("");
            searchInput.requestFocus();
        }));
        searchBar.addView(clearBtn, new LinearLayout.LayoutParams(PUi.dp(a, 36), PUi.dp(a, 36)));
        PUi.add(content, searchBar, 8);

        // Horizontal category chip strip.
        HorizontalScrollView chipScroll = new HorizontalScrollView(a);
        chipScroll.setHorizontalScrollBarEnabled(false);
        chipScroll.setOverScrollMode(View.OVER_SCROLL_NEVER);
        LinearLayout chipRow = PUi.row(a);
        chipRow.setPadding(0, PUi.dp(a, 2), 0, PUi.dp(a, 2));
        LinearLayout[] chipViews = new LinearLayout[CHIP_ORDER.length];
        TextView[] chipLabels = new TextView[CHIP_ORDER.length];
        TextView[] activeBadgeHolder = new TextView[1];

        Runnable[] styleChips = new Runnable[1];
        for (int i = 0; i < CHIP_ORDER.length; i++) {
            final String cat = CHIP_ORDER[i];
            LinearLayout chip = PUi.row(a);
            chip.setGravity(Gravity.CENTER_VERTICAL);
            chip.setMinimumHeight(PUi.dp(a, 36));
            chip.setPadding(PUi.dp(a, 14), PUi.dp(a, 6), PUi.dp(a, 14), PUi.dp(a, 6));
            chip.setClickable(true);
            chip.setFocusable(true);

            TextView lbl = PUi.text(a, cat, 13, R.color.pn_text, 700);
            lbl.setSingleLine(true);
            chip.addView(lbl, PUi.wrap());

            if ("Active".equals(cat)) {
                TextView badge = PUi.text(a, "0", 11, R.color.pn_on_primary, 700);
                badge.setPadding(PUi.dp(a, 6), PUi.dp(a, 1), PUi.dp(a, 6), PUi.dp(a, 1));
                badge.setVisibility(View.GONE);
                LinearLayout.LayoutParams blp = PUi.wrap();
                blp.setMarginStart(PUi.dp(a, 6));
                chip.addView(badge, blp);
                activeBadgeHolder[0] = badge;
            }

            chip.setOnClickListener(Feel.button(v -> {
                if (!selectedCategory.equals(cat)) {
                    selectedCategory = cat;
                    devVisibleLimit = DEV_PAGE_SIZE;
                    styleChips[0].run();
                    refreshList[0].run();
                }
            }));
            LinearLayout.LayoutParams clp = PUi.wrap();
            if (i > 0) clp.setMarginStart(PUi.dp(a, 8));
            chipRow.addView(chip, clp);
            chipViews[i] = chip;
            chipLabels[i] = lbl;
        }
        chipScroll.addView(chipRow);
        PUi.add(content, chipScroll, 8);

        styleChips[0] = () -> {
            int activeCount = countActiveRows(a, rows, titleId, envSources);
            for (int i = 0; i < CHIP_ORDER.length; i++) {
                boolean on = CHIP_ORDER[i].equals(selectedCategory);
                chipViews[i].setSelected(on);
                chipViews[i].setBackground(ThemeParts.pressable(
                        a,
                        on ? ThemeParts.Part.PRIMARY : ThemeParts.Part.PILL,
                        PUi.col(a, on ? R.color.pn_primary : R.color.pn_tint),
                        PUi.dp(a, 999),
                        PUi.col(a, on ? R.color.pn_primary : R.color.pn_card_stroke),
                        PUi.dp(a, 1)));
                chipLabels[i].setTextColor(PUi.col(a, on ? R.color.pn_on_primary : R.color.pn_text));
            }
            TextView badge = activeBadgeHolder[0];
            if (badge != null) {
                if (activeCount > 0) {
                    boolean activeOn = "Active".equals(selectedCategory);
                    badge.setText(String.valueOf(activeCount));
                    badge.setTextColor(PUi.col(a, activeOn ? R.color.pn_primary : R.color.pn_on_primary));
                    badge.setBackground(ThemeParts.surface(
                            a,
                            ThemeParts.Part.PILL,
                            PUi.col(a, activeOn ? R.color.pn_on_primary : R.color.pn_primary),
                            PUi.dp(a, 999),
                            0,
                            0));
                    badge.setVisibility(View.VISIBLE);
                } else {
                    badge.setVisibility(View.GONE);
                }
            }
        };

        // Scope selector replacing raw Switch widgets (Standard, Experimental, Developer).
        PUi.Segmented scopeSeg = new PUi.Segmented(a, SCOPE_LABELS, mode, idx -> {
            mode = idx;
            devVisibleLimit = DEV_PAGE_SIZE;
            refreshList[0].run();
        });
        PUi.add(content, scopeSeg, 8);

        // Top summary + Quick Profiles strip (2-column side by side on >= 600 dp).
        LinearLayout topStrip = new LinearLayout(a);
        topStrip.setOrientation(LinearLayout.VERTICAL);
        PUi.add(content, topStrip, 8);

        // Grid / list container.
        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        PUi.add(content, list, 10);

        refreshSummary[0] = () -> {
            styleChips[0].run();
            topStrip.removeAllViews();
            Map<String, String[]> active = AdvancedSettings.active(a, titleId, GameActivity.PROTECTED);
            int gameCount = 0;
            int globalCount = 0;
            for (String[] entry : active.values()) {
                if ("game".equals(entry[1])) gameCount++;
                else globalCount++;
            }
            int envTxtCount = 0;
            int extraCount = 0;
            for (String src : envSources.values()) {
                if ("env.txt".equals(src)) envTxtCount++;
                else extraCount++;
            }
            boolean hasSummary = !active.isEmpty() || envTxtCount > 0 || extraCount > 0;
            View summaryCard = hasSummary
                    ? buildSummaryCard(a, titleId, scopeName, active.size(), gameCount, globalCount, envTxtCount, extraCount, () -> {
                        refreshSummary[0].run();
                        refreshList[0].run();
                    })
                    : null;
            View quickCard = buildQuickProfilesCard(a, rows, titleId, scopeName, !hasSummary, () -> {
                refreshSummary[0].run();
                refreshList[0].run();
            });

            if (summaryCard != null && wide) {
                LinearLayout pair = PUi.row(a);
                pair.setBaselineAligned(false);
                LinearLayout.LayoutParams lpLeft = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1.35f);
                lpLeft.setMarginEnd(PUi.dp(a, 12));
                pair.addView(summaryCard, lpLeft);
                LinearLayout.LayoutParams lpRight = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f);
                pair.addView(quickCard, lpRight);
                topStrip.addView(pair, PUi.fill());
            } else {
                if (summaryCard != null) {
                    topStrip.addView(summaryCard, PUi.fill());
                    PUi.add(topStrip, quickCard, 10);
                } else {
                    topStrip.addView(quickCard, PUi.fill());
                }
            }
        };

        refreshList[0] = () -> {
            list.removeAllViews();
            String query = searchInput.getText().toString().trim();
            clearBtn.setVisibility(query.isEmpty() ? View.GONE : View.VISIBLE);

            boolean allowDev = mode == MODE_DEVELOPER;
            boolean showActiveAllScopes = "Active".equals(selectedCategory);
            List<AdvancedTable.Row> baseHits = AdvancedTable.visible(rows, titleId, allowDev || showActiveAllScopes, query);
            List<AdvancedTable.Row> filtered = filterRows(a, baseHits, titleId, envSources, query);

            boolean showLatency = !latency.isEmpty() && (
                    (!query.isEmpty() && !Collections.disjoint(filtered, latency))
                    || (query.isEmpty() && mode != MODE_STANDARD && ("All".equals(selectedCategory) || "Pacing".equals(selectedCategory))));
            if (showLatency) {
                Button compareBtn = PUi.button(a, "Compare input lag settings", PUi.Kind.TONAL, Feel.button(v -> compareLatency(a, latency)));
                PUi.add(list, compareBtn, 0, PUi.wrap());
            }

            if (filtered.isEmpty()) {
                LinearLayout empty = PUi.card(a);
                String msg;
                if (!query.isEmpty() && !"All".equals(selectedCategory) && !baseHits.isEmpty()) {
                    msg = "No matches in " + selectedCategory + ". There are " + baseHits.size() + " matches in other categories.";
                } else if (!query.isEmpty()) {
                    msg = allowDev ? "No switches match your search." : "No matches in this scope. Select Developer to search every switch.";
                } else if ("Active".equals(selectedCategory)) {
                    msg = "No active overrides yet.";
                } else if (mode == MODE_STANDARD) {
                    msg = "No standard switches in " + selectedCategory + ". Select Experimental or Developer to see more.";
                } else {
                    msg = "No switches in " + selectedCategory + ".";
                }
                empty.addView(PUi.body(a, msg));
                if (!query.isEmpty() && !"All".equals(selectedCategory) && !baseHits.isEmpty()) {
                    Button showAll = PUi.button(a, "Show all categories", PUi.Kind.TONAL, Feel.button(v -> {
                        selectedCategory = "All";
                        styleChips[0].run();
                        refreshList[0].run();
                    }));
                    PUi.add(empty, showAll, 10, PUi.wrap());
                }
                PUi.add(list, empty, list.getChildCount() > 0 ? 10 : 0);
                return;
            }

            int total = filtered.size();
            boolean capDevList = allowDev && query.isEmpty() && !"Active".equals(selectedCategory) && total > devVisibleLimit;
            List<AdvancedTable.Row> toRender = capDevList ? filtered.subList(0, devVisibleLimit) : filtered;

            if (wide) {
                for (int i = 0; i < toRender.size(); i += 2) {
                    LinearLayout rowPair = PUi.row(a);
                    rowPair.setBaselineAligned(false);
                    AdvancedTable.Row left = toRender.get(i);
                    LinearLayout.LayoutParams lpL = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f);
                    lpL.setMarginEnd(PUi.dp(a, 12));
                    rowPair.addView(new AdvancedRowView(a, left, titleId, scopeName, meanings, envSources.get(left.name), refreshSummary[0]), lpL);

                    LinearLayout.LayoutParams lpR = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f);
                    if (i + 1 < toRender.size()) {
                        AdvancedTable.Row right = toRender.get(i + 1);
                        rowPair.addView(new AdvancedRowView(a, right, titleId, scopeName, meanings, envSources.get(right.name), refreshSummary[0]), lpR);
                    } else {
                        rowPair.addView(new Space(a), lpR);
                    }
                    PUi.add(list, rowPair, list.getChildCount() > 0 ? 12 : 0);
                }
            } else {
                for (AdvancedTable.Row r : toRender) {
                    AdvancedRowView card = new AdvancedRowView(a, r, titleId, scopeName, meanings, envSources.get(r.name), refreshSummary[0]);
                    PUi.add(list, card, list.getChildCount() > 0 ? 10 : 0);
                }
            }

            if (capDevList) {
                int remaining = total - toRender.size();
                Button more = PUi.button(a, "Show " + Math.min(DEV_PAGE_SIZE, remaining) + " more (" + remaining + " left)", PUi.Kind.TONAL, Feel.button(v -> {
                    devVisibleLimit += DEV_PAGE_SIZE;
                    refreshList[0].run();
                }));
                PUi.add(list, more, 12);
            }
        };

        searchInput.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable s) {
                devVisibleLimit = DEV_PAGE_SIZE;
                refreshList[0].run();
            }
        });

        refreshSummary[0].run();
        refreshList[0].run();
    }

    private static List<AdvancedTable.Row> filterRows(
            Context c,
            List<AdvancedTable.Row> base,
            String titleId,
            Map<String, String> envSources,
            String query) {
        List<AdvancedTable.Row> out = new ArrayList<>();
        boolean searching = !query.isEmpty();
        boolean activeTab = "Active".equals(selectedCategory);
        for (AdvancedTable.Row r : base) {
            if (activeTab) {
                if (!isRowActive(c, r, titleId, envSources)) continue;
                out.add(r);
                continue;
            }
            if (!searching) {
                if (mode == MODE_STANDARD && (!r.editable() || r.developer() || r.experimental())) continue;
                if (mode == MODE_EXPERIMENTAL && (!r.editable() || r.developer())) continue;
            }
            if (!"All".equals(selectedCategory)) {
                if (!selectedCategory.equals(AdvancedTable.category(r))) continue;
            }
            out.add(r);
        }
        return out;
    }

    private static boolean isRowActive(Context c, AdvancedTable.Row r, String titleId, Map<String, String> envSources) {
        if (!r.forGame(titleId)) return false;
        if (envSources.containsKey(r.name)) return true;
        if (!r.editable() || GameActivity.PROTECTED.contains(r.name)) return false;
        String g = titleId == null ? null : AdvancedSettings.own(c, r.name, titleId);
        String v = g != null ? g : AdvancedSettings.own(c, r.name, null);
        return v != null && r.accepts(v);
    }

    private static int countActiveRows(Context c, List<AdvancedTable.Row> rows, String titleId, Map<String, String> envSources) {
        int count = 0;
        for (AdvancedTable.Row r : rows) {
            if (isRowActive(c, r, titleId, envSources)) count++;
        }
        return count;
    }

    private static View buildSummaryCard(
            MainActivity a,
            String titleId,
            String scopeName,
            int totalActive,
            int gameCount,
            int globalCount,
            int envTxtCount,
            int extraCount,
            Runnable refresh) {
        LinearLayout card = PUi.card(a);
        String headline = totalActive == 0
                ? "No active Advanced overrides"
                : totalActive == 1 ? "1 active override" : totalActive + " active overrides";
        card.addView(PUi.heading(a, headline));

        // Source chips in separate views (no separator glyphs).
        AdvancedRowView.FlowLayout sources = new AdvancedRowView.FlowLayout(a, PUi.dp(a, 6));
        if (gameCount > 0) sources.addView(sourceChip(a, "Game", gameCount, R.color.pn_on_primary, R.color.pn_primary));
        if (globalCount > 0) sources.addView(sourceChip(a, "Global", globalCount, R.color.pn_accent, R.color.pn_tint));
        if (envTxtCount > 0) sources.addView(sourceChip(a, "env.txt", envTxtCount, R.color.pn_danger, R.color.pn_danger_tint));
        if (extraCount > 0) sources.addView(sourceChip(a, "Extra environment", extraCount, R.color.pn_danger, R.color.pn_danger_tint));
        if (sources.getChildCount() > 0) {
            LinearLayout.LayoutParams sp = PUi.fill();
            sp.topMargin = PUi.dp(a, 8);
            card.addView(sources, sp);
        }

        // Action row wrapping cleanly on narrow screens.
        AdvancedRowView.FlowLayout actions = new AdvancedRowView.FlowLayout(a, PUi.dp(a, 8));
        if (totalActive > 0) {
            actions.addView(actionPill(a, "Copy env.txt", PUi.Kind.TONAL, v -> {
                String text = AdvancedSettings.exportEnvText(a, titleId);
                copyText(a, "Peanuts env.txt", text, "Copied env.txt lines");
            }));
            actions.addView(actionPill(a, "Export", PUi.Kind.TONAL, v -> showExportSheet(a, titleId, scopeName)));
        }
        actions.addView(actionPill(a, "Import", PUi.Kind.TONAL, v -> startImport(a, titleId, scopeName, refresh)));
        if (totalActive > 0) {
            actions.addView(actionPill(a, "Reset all", PUi.Kind.DANGER, v -> {
                String msg = titleId == null
                        ? "Every global override under Advanced returns to Auto. Per-game overrides stay."
                        : "Every override set for " + scopeName + " returns to Auto.";
                Ui.confirmDanger(a, "Reset all", msg, "Reset all", () -> {
                    AdvancedSettings.resetScope(a, titleId);
                    refresh.run();
                });
            }));
        }
        LinearLayout.LayoutParams ap = PUi.fill();
        ap.topMargin = PUi.dp(a, 12);
        card.addView(actions, ap);
        return card;
    }

    private static View buildQuickProfilesCard(
            MainActivity a,
            List<AdvancedTable.Row> rows,
            String titleId,
            String scopeName,
            boolean includeImport,
            Runnable refresh) {
        LinearLayout card = PUi.card(a);
        int vPad = PUi.dp(a, 10);
        card.setPadding(PUi.dp(a, 14), vPad, PUi.dp(a, 14), vPad);
        LinearLayout row = PUi.row(a);
        row.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout textCol = new LinearLayout(a);
        textCol.setOrientation(LinearLayout.VERTICAL);
        textCol.addView(PUi.text(a, "Quick profiles", 15, R.color.pn_text, 700));
        textCol.addView(PUi.small(a, "Presets with a change preview."));
        LinearLayout.LayoutParams tlp = PUi.weight();
        tlp.setMarginEnd(PUi.dp(a, 10));
        row.addView(textCol, tlp);
        LinearLayout actions = PUi.row(a);
        actions.setGravity(Gravity.CENTER_VERTICAL);
        actions.addView(actionPill(a, "Profiles", PUi.Kind.PRIMARY, v -> openProfilesSheet(a, rows, titleId, scopeName, refresh)), PUi.wrap());
        if (includeImport) {
            LinearLayout.LayoutParams ip = PUi.wrap();
            ip.setMarginStart(PUi.dp(a, 8));
            actions.addView(actionPill(a, "Import", PUi.Kind.TONAL, v -> startImport(a, titleId, scopeName, refresh)), ip);
        }
        row.addView(actions, PUi.wrap());
        card.addView(row, PUi.fill());
        return card;
    }

    private static View sourceChip(Context c, String label, int count, int textRes, int bgRes) {
        LinearLayout pill = PUi.row(c);
        pill.setPadding(PUi.dp(c, 10), PUi.dp(c, 4), PUi.dp(c, 10), PUi.dp(c, 4));
        pill.setBackground(ThemeParts.surface(c, ThemeParts.Part.PILL, PUi.col(c, bgRes), PUi.dp(c, 999), 0, 0));
        TextView name = PUi.text(c, label, 11, textRes, 700);
        name.setSingleLine(true);
        pill.addView(name, PUi.wrap());
        TextView num = PUi.text(c, String.valueOf(count), 11, textRes, 800);
        num.setSingleLine(true);
        LinearLayout.LayoutParams np = PUi.wrap();
        np.setMarginStart(PUi.dp(c, 6));
        pill.addView(num, np);
        return pill;
    }

    private static Button actionPill(Context c, String label, PUi.Kind kind, View.OnClickListener l) {
        Button b = PUi.button(c, label, kind, Feel.button(l));
        b.setMinHeight(PUi.dp(c, 40));
        b.setMinimumHeight(PUi.dp(c, 40));
        b.setTextSize(13);
        b.setPadding(PUi.dp(c, 14), 0, PUi.dp(c, 14), 0);
        return b;
    }

    private static void openProfilesSheet(
            MainActivity a,
            List<AdvancedTable.Row> rows,
            String titleId,
            String scopeName,
            Runnable refresh) {
        Sheet.Body body = new Sheet.Body(a);
        body.text("Choose a profile for " + scopeName + ". You will see every change before it is applied.");
        Map<String, String> own = AdvancedSettings.ownMap(a, titleId);
        List<AdvancedPresets.Preset> presets = AdvancedPresets.all();
        android.app.AlertDialog[] profilesDialog = new android.app.AlertDialog[1];
        for (AdvancedPresets.Preset preset : presets) {
            LinearLayout card = PUi.card(a);
            int pad = PUi.dp(a, 12);
            card.setPadding(pad, pad, pad, pad);
            card.setFocusable(true);
            card.setClickable(true);
            card.setBackground(ThemeParts.pressable(
                    a,
                    ThemeParts.Part.CARD,
                    PUi.col(a, R.color.pn_tint),
                    PUi.dp(a, 14),
                    PUi.col(a, R.color.pn_card_stroke),
                    PUi.dp(a, 1)));
            card.addView(PUi.text(a, preset.title, 15, R.color.pn_text, 700));
            PUi.add(card, PUi.small(a, preset.summary), 4);
            List<AdvancedPresets.Change> changes = AdvancedPresets.diff(preset, rows, titleId, own);
            String countText = preset.clearsAll
                    ? (changes.isEmpty() ? "Nothing to clear" : changes.size() + " overrides cleared")
                    : (changes.isEmpty() ? "Already matches this profile" : changes.size() + " changes");
            PUi.add(card, PUi.text(a, countText, 12, R.color.pn_accent, 700), 6);
            card.setOnClickListener(Feel.row(v -> confirmPresetSheet(a, preset, changes, titleId, scopeName, profilesDialog[0], refresh)));
            body.add(card, 10);
        }
        profilesDialog[0] = Ui.sheet(a, "Profiles", body)
                .closes()
                .setNegativeButton("Close", null)
                .show();
    }

    private static void confirmPresetSheet(
            MainActivity a,
            AdvancedPresets.Preset preset,
            List<AdvancedPresets.Change> changes,
            String titleId,
            String scopeName,
            android.app.AlertDialog parentDialog,
            Runnable refresh) {
        Sheet.Body body = new Sheet.Body(a);
        body.text(preset.summary);
        if (changes.isEmpty()) {
            body.note("No overrides in " + scopeName + " need to change.");
            Ui.sheet(a, preset.title, body).setPositiveButton("Done", null).show();
            return;
        }
        body.group(PUi.section(a, "Changes in " + scopeName));
        for (AdvancedPresets.Change ch : changes) {
            LinearLayout row = PUi.row(a);
            row.setGravity(Gravity.CENTER_VERTICAL);
            LinearLayout left = new LinearLayout(a);
            left.setOrientation(LinearLayout.VERTICAL);
            left.addView(PUi.text(a, ch.label, 14, R.color.pn_text, 700));
            left.addView(PUi.text(a, "Was " + ch.before, 12, R.color.pn_text_2, 400));
            LinearLayout.LayoutParams llp = PUi.weight();
            llp.setMarginEnd(PUi.dp(a, 10));
            row.addView(left, llp);
            TextView afterPill = PUi.chip(a, ch.after);
            afterPill.setTextColor(PUi.col(a, R.color.pn_accent));
            row.addView(afterPill, PUi.wrap());
            body.add(row, 8);
        }
        Ui.sheet(a, "Apply " + preset.title, body)
                .setPositiveButton("Apply", (d, w) -> {
                    AdvancedSettings.applyPreset(a, titleId, preset);
                    if (parentDialog != null && parentDialog.isShowing()) parentDialog.dismiss();
                    refresh.run();
                    Toast.makeText(a, preset.title + " applied", Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void showExportSheet(MainActivity a, String titleId, String scopeName) {
        String text = AdvancedSettings.exportEnvText(a, titleId);
        String fileName = titleId == null ? "env.txt" : "env-" + titleId + ".txt";
        Sheet.Body body = new Sheet.Body(a);
        body.text("Active overrides for " + scopeName + " formatted as " + fileName + " lines.");
        TextView block = PUi.text(a, text.isEmpty() ? "No active overrides." : text.trim(), 13, R.color.pn_text, 400);
        block.setTypeface(Typeface.MONOSPACE);
        block.setTextIsSelectable(true);
        block.setPadding(PUi.dp(a, 12), PUi.dp(a, 12), PUi.dp(a, 12), PUi.dp(a, 12));
        block.setBackground(ThemeParts.surface(
                a,
                ThemeParts.Part.INNER,
                PUi.col(a, R.color.pn_tint),
                PUi.dp(a, 12),
                PUi.col(a, R.color.pn_card_stroke),
                PUi.dp(a, 1)));
        body.group(block);
        if (!text.isEmpty()) {
            AdvancedRowView.FlowLayout actions = new AdvancedRowView.FlowLayout(a, PUi.dp(a, 8));
            actions.addView(actionPill(a, "Save file", PUi.Kind.PRIMARY, v -> saveEnvFile(a, fileName, text)));
            actions.addView(actionPill(a, "Share", PUi.Kind.TONAL, v -> shareEnvText(a, fileName, scopeName, text)));
            actions.addView(actionPill(a, "Copy", PUi.Kind.TONAL, v -> copyText(a, "Peanuts env.txt", text, "Copied env.txt lines")));
            body.add(actions, 12);
        }
        Ui.sheet(a, "Export " + fileName, body).closes().setNegativeButton("Close", null).show();
    }

    private static void saveEnvFile(MainActivity a, String fileName, String text) {
        a.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putString(PREF_EXPORT_NAME, fileName)
                .putString(PREF_EXPORT_TEXT, text)
                .commit();
        Intent i = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_TITLE, fileName);
        try {
            a.startActivityForResult(i, REQ_EXPORT_ENV);
        } catch (ActivityNotFoundException | SecurityException e) {
            clearPendingExport(a);
            Toast.makeText(a, "This device has no file picker to save with.", Toast.LENGTH_LONG).show();
        }
    }

    private static void clearPendingExport(Context c) {
        c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .remove(PREF_EXPORT_NAME)
                .remove(PREF_EXPORT_TEXT)
                .apply();
    }

    private static void shareEnvText(MainActivity a, String fileName, String scopeName, String text) {
        Intent send = new Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_SUBJECT, "Peanuts Native " + fileName + " (" + scopeName + ")")
                .putExtra(Intent.EXTRA_TEXT, text);
        try {
            a.startActivity(Intent.createChooser(send, "Share " + fileName));
        } catch (ActivityNotFoundException | SecurityException e) {
            Toast.makeText(a, "No app on this device can share text.", Toast.LENGTH_LONG).show();
        }
    }

    private static void pickImportFile(MainActivity a, String titleId, String scopeName, Runnable refresh) {
        a.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putBoolean(PREF_IMPORT_PENDING, true)
                .putString(PREF_IMPORT_TITLE, titleId == null ? "" : titleId)
                .putString(PREF_IMPORT_SCOPE, scopeName == null ? "Global" : scopeName)
                .commit();
        pendingImportRefresh = refresh == null ? null : new java.lang.ref.WeakReference<>(refresh);
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"text/plain", "application/octet-stream"});
        try {
            a.startActivityForResult(i, REQ_IMPORT_ENV);
        } catch (ActivityNotFoundException | SecurityException e) {
            clearPendingImport(a);
            Toast.makeText(a, "This device has no file picker to open with.", Toast.LENGTH_LONG).show();
        }
    }

    private static void clearPendingImport(Context c) {
        pendingImportRefresh = null;
        c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .remove(PREF_IMPORT_PENDING)
                .remove(PREF_IMPORT_TITLE)
                .remove(PREF_IMPORT_SCOPE)
                .apply();
    }

    /** Handles Save file and From file document picker results (called from MainActivity.onActivityResult). */
    static boolean documentResult(MainActivity a, int request, Uri uri) {
        if (request == REQ_EXPORT_ENV) {
            android.content.SharedPreferences sp = a.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
            String fileName = sp.getString(PREF_EXPORT_NAME, "env.txt");
            String text = sp.getString(PREF_EXPORT_TEXT, null);
            clearPendingExport(a);
            if (text == null || uri == null) return true;
            try (OutputStream out = a.getContentResolver().openOutputStream(uri, "wt")) {
                if (out == null) throw new IOException("no output stream");
                out.write(text.getBytes(StandardCharsets.UTF_8));
                Toast.makeText(a, "Saved " + fileName, Toast.LENGTH_SHORT).show();
            } catch (IOException | SecurityException | UnsupportedOperationException | IllegalArgumentException e) {
                Toast.makeText(a, "Could not save " + fileName + ".", Toast.LENGTH_LONG).show();
            }
            return true;
        }
        if (request == REQ_IMPORT_ENV) {
            android.content.SharedPreferences sp = a.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
            boolean hadPending = sp.getBoolean(PREF_IMPORT_PENDING, false);
            String savedTitle = sp.getString(PREF_IMPORT_TITLE, "");
            String savedScope = sp.getString(PREF_IMPORT_SCOPE, "Global");
            Runnable refresh = pendingImportRefresh == null ? null : pendingImportRefresh.get();
            clearPendingImport(a);
            if (!hadPending || uri == null) return true;
            String titleId = savedTitle.isEmpty() ? null : savedTitle;
            String scopeName = savedScope == null || savedScope.isEmpty() ? "Global" : savedScope;
            try (InputStream in = a.getContentResolver().openInputStream(uri)) {
                if (in == null) throw new IOException("no input stream");
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                byte[] chunk = new byte[4096];
                int n;
                while ((n = in.read(chunk)) != -1) {
                    if (buf.size() + n > MAX_IMPORT_BYTES) {
                        Toast.makeText(a, "File is too large for env.txt import (256 KiB limit).", Toast.LENGTH_LONG).show();
                        return true;
                    }
                    buf.write(chunk, 0, n);
                }
                String text = buf.toString(StandardCharsets.UTF_8.name());
                if (text.startsWith("\uFEFF")) text = text.substring(1);
                if (text.trim().isEmpty()) {
                    Toast.makeText(a, "The selected file is empty.", Toast.LENGTH_SHORT).show();
                    return true;
                }
                Runnable onDone = refresh != null ? refresh : () -> {
                    if (a.advancedOpen) a.openAdvanced(titleId, titleId == null ? null : scopeName);
                };
                showImportPreviewSheet(a, text, titleId, scopeName, onDone);
            } catch (IOException | SecurityException | UnsupportedOperationException | IllegalArgumentException e) {
                Toast.makeText(a, "Could not read the selected file.", Toast.LENGTH_LONG).show();
            }
            return true;
        }
        return false;
    }

    private static void startImport(MainActivity a, String titleId, String scopeName, Runnable refresh) {
        String clip = readClipboard(a);
        if (clip == null || clip.trim().isEmpty()) {
            showManualImportSheet(a, titleId, scopeName, refresh);
            return;
        }
        showImportPreviewSheet(a, clip, titleId, scopeName, refresh);
    }

    private static void showManualImportSheet(MainActivity a, String titleId, String scopeName, Runnable refresh) {
        Sheet.Body body = new Sheet.Body(a);
        body.text("Paste KEY=VALUE lines below or open an env.txt file to validate and import into " + scopeName + ".");
        EditText input = new EditText(a);
        input.setHint("DM_VK_IMG_LIMIT_MB=2048");
        input.setMinLines(4);
        input.setGravity(Gravity.TOP | Gravity.START);
        input.setTypeface(Typeface.MONOSPACE);
        input.setTextSize(13);
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        body.group(input);
        Ui.sheet(a, "Import env.txt lines", body)
                .setPositiveButton("Preview", (d, w) -> {
                    String text = input.getText().toString();
                    if (!text.trim().isEmpty()) {
                        showImportPreviewSheet(a, text, titleId, scopeName, refresh);
                    }
                })
                .setNeutralButton("From file", (d, w) -> pickImportFile(a, titleId, scopeName, refresh))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private static void showImportPreviewSheet(MainActivity a, String rawText, String titleId, String scopeName, Runnable refresh) {
        List<AdvancedTable.Row> rows = AdvancedSettings.table(a);
        AdvancedTable.ParsedEnv parsed = AdvancedTable.parseEnvBlock(rawText, rows, GameActivity.PROTECTED);
        java.util.Map<String, String> scopedValid = new java.util.LinkedHashMap<>();
        List<String> skipped = new ArrayList<>(parsed.errors);
        for (Map.Entry<String, String> e : parsed.valid.entrySet()) {
            AdvancedTable.Row r = AdvancedTable.find(rows, e.getKey());
            if (r != null && r.forGame(titleId)) {
                scopedValid.put(e.getKey(), e.getValue());
            } else {
                skipped.add(e.getKey() + " does not apply to " + scopeName + ".");
            }
        }
        Sheet.Body body = new Sheet.Body(a);

        if (scopedValid.isEmpty()) {
            body.text("No valid switch lines were found for " + scopeName + ".");
        } else {
            body.text(scopedValid.size() + (scopedValid.size() == 1 ? " line is ready to import into " : " lines are ready to import into ") + scopeName + ".");
            for (Map.Entry<String, String> e : scopedValid.entrySet()) {
                LinearLayout row = PUi.row(a);
                TextView k = PUi.text(a, e.getKey(), 13, R.color.pn_text, 700);
                k.setTypeface(Typeface.MONOSPACE);
                LinearLayout.LayoutParams klp = PUi.weight();
                klp.setMarginEnd(PUi.dp(a, 10));
                row.addView(k, klp);
                row.addView(PUi.chip(a, e.getValue()), PUi.wrap());
                body.add(row, 6);
            }
        }

        if (!skipped.isEmpty()) {
            body.group(PUi.section(a, "Skipped lines"));
            for (String err : skipped) {
                TextView t = PUi.small(a, err);
                t.setTextColor(PUi.col(a, R.color.pn_danger));
                body.add(t, 4);
            }
        }

        Sheet s = Ui.sheet(a, "Import preview", body)
                .setNeutralButton("Paste / File", (d, w) -> showManualImportSheet(a, titleId, scopeName, refresh))
                .setNegativeButton("Cancel", null);
        if (!scopedValid.isEmpty()) {
            s.setPositiveButton("Import", (d, w) -> {
                int written = AdvancedSettings.importEnvLines(a, titleId, scopedValid);
                refresh.run();
                Toast.makeText(a, written == 1 ? "Imported 1 override" : "Imported " + written + " overrides", Toast.LENGTH_SHORT).show();
            });
        }
        s.show();
    }

    /** Symptom comparison sheet for the input lag settings. */
    private static void compareLatency(MainActivity a, List<AdvancedTable.Row> rows) {
        Sheet.Body body = new Sheet.Body(a);
        body.text("Try one setting at a time. Restart the game and compare the same scene.");
        for (AdvancedTable.Row r : rows) {
            LinearLayout line = PUi.row(a);
            LinearLayout.LayoutParams left = PUi.weight();
            left.weight = 1.5f;
            left.setMarginEnd(PUi.dp(a, 12));
            line.addView(PUi.body(a, "If " + AdvancedRowView.sanitizeCopy(r.tryIf) + "."), left);
            line.addView(PUi.text(a, r.title(), 15, R.color.pn_text, 700), PUi.weight());
            body.group(line);
        }
        body.text("If frame rate drops or motion gets uneven, restore your previous setting.");
        body.note("Leave GPU-side wait off with frame generation to avoid black bands. The other settings have no effect with frame generation or local play.");
        Ui.sheet(a, "Input lag", body).setPositiveButton("Done", null).show();
    }

    private static void copyText(Context c, String label, String text, String toast) {
        ClipboardManager cm = c.getSystemService(ClipboardManager.class);
        if (cm != null && text != null && !text.isEmpty()) {
            cm.setPrimaryClip(ClipData.newPlainText(label, text));
            Toast.makeText(c, toast, Toast.LENGTH_SHORT).show();
        }
    }

    private static String readClipboard(Context c) {
        try {
            ClipboardManager cm = c.getSystemService(ClipboardManager.class);
            if (cm == null || !cm.hasPrimaryClip()) return null;
            ClipData data = cm.getPrimaryClip();
            if (data == null || data.getItemCount() == 0) return null;
            CharSequence seq = data.getItemAt(0).coerceToText(c);
            return seq == null ? null : seq.toString();
        } catch (SecurityException ignored) {
            return null;
        }
    }
}
