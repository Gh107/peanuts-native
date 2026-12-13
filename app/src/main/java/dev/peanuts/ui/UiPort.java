package dev.peanuts.ui;

import android.content.Context;
import android.view.View;

import dev.peanuts.app.Ui;

import java.util.function.IntConsumer;

/**
 * Choice controls from dev.peanuts.app.Ui: Ui.Segmented and Ui.tabs.
 */
public final class UiPort {
    private UiPort() {}

    /** A Segmented of labels with sel picked; pick gets the index the player picks */
    public static View segmented(Context c, String[] labels, int sel, IntConsumer pick) {
        return new Ui.Segmented(c, labels, sel, pick);
    }

    /** Ui.tabs of labels with sel current; pick gets the index of another */
    public static View tabs(Context c, String[] labels, int sel, IntConsumer pick) {
        return Ui.tabs(c, labels, sel, pick);
    }
}
