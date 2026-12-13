package dev.peanuts;

import android.content.Context;

import dev.peanuts.app.Game;

import java.io.File;
import java.util.ArrayList;
import java.util.List;

/** The launcher's game list (dev.peanuts.app.Game). */
final class Games {
    static final class Entry {
        final String titleId, name, gameDir, packDir;
        Entry(String titleId, String name, String gameDir, String packDir) { this.titleId = titleId; this.name = name; this.gameDir = gameDir; this.packDir = packDir; }
        /** Where this title's companion packages live: <game>/<title ID>-work/peanuts (beside android-pack), or null without a pack */
        File companionRoot() { return packDir == null || packDir.isEmpty() ? null : new File(new File(packDir).getParentFile(), "peanuts"); }
    }

    private Games() {}

    static List<Entry> load(Context c) {
        List<Entry> out = new ArrayList<>();
        try {
            for (Game g : Game.load(c)) {
                out.add(new Entry(str(g.titleId), str(g.name), str(g.gameDir), str(g.packDir)));
            }
        } catch (RuntimeException e) {
            android.util.Log.w(Companion.TAG, "game list unreadable: " + e);
        }
        return out;
    }

    private static String str(Object o) { return o == null ? "" : o.toString(); }
}
