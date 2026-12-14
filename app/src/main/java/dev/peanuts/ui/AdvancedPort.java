package dev.peanuts.ui;

import android.app.Activity;
import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;

import dev.peanuts.app.AdvancedSettings;
import dev.peanuts.app.AdvancedTable;
import dev.peanuts.app.MainActivity;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * Advanced page helpers for Settings' search (SettingsSearch, SettingsPage).
 */
final class AdvancedPort {
    private AdvancedPort() {}

    /** One of Advanced's rows: its title and its "try this if" line */
    static final class Hit {
        final String title, tryIf;
        Hit(String title, String tryIf) { this.title = title; this.tryIf = tryIf; }
    }

    /** Advanced's rows for every game that match the query, as its own search finds them (at most its SEARCH_MAX); none when the query is blank */
    static List<Hit> find(Context c, String query) {
        if (SettingsSearch.words(query).length == 0) return Collections.emptyList();
        try {
            List<AdvancedTable.Row> hits = AdvancedTable.visible(AdvancedSettings.table(c), null, false, query);
            List<Hit> out = new ArrayList<>();
            for (AdvancedTable.Row r : hits) out.add(new Hit(String.valueOf(r.title()), String.valueOf(r.tryIf)));
            return out;
        } catch (RuntimeException | LinkageError e) {
            android.util.Log.w("peanuts", "settings search: Advanced's rows are not reachable: " + e);
            return Collections.emptyList();
        }
    }

    /** Settings' Advanced page, with the query in its search field; false when it could not be opened */
    static boolean open(Activity a, String query) {
        if (!(a instanceof MainActivity)) return false;
        try {
            ((MainActivity) a).openAdvanced(null, null);
        } catch (RuntimeException e) {
            android.util.Log.w("peanuts", "settings search: Advanced did not open: " + e);
            return false;
        }
        EditText q = firstEdit(a.findViewById(android.R.id.content));
        if (q != null && query != null) { q.setText(query.trim()); q.setSelection(q.getText().length()); }
        return true;
    }

    private static EditText firstEdit(View v) {
        if (v instanceof EditText) return (EditText) v;
        if (v instanceof ViewGroup) for (int i = 0; i < ((ViewGroup) v).getChildCount(); i++) {
            EditText e = firstEdit(((ViewGroup) v).getChildAt(i));
            if (e != null) return e;
        }
        return null;
    }
}
