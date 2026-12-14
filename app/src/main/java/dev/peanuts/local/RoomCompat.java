package dev.peanuts.local;

import java.util.Locale;

/**
 * Peanuts Local: whether this device can join a room it found (DESIGN 4.3, CONTRACT C3 and C7), from the room's beacon and the local game. The module checks
 * the build and the mods once more at the join (cldn_host_join); this check only says it earlier and in player words. Plain Java: RoomCompatJvmTest.
 *
 * Order: protocol, then the game, then whether it is built (without a pack the local build is not known, and building is the next step anyway), then the
 * build, then the mods. A host that did not know its build ("b=-") is no mismatch: the module skips that comparison too when either side has none.
 */
public enum RoomCompat {
    OK, OTHER_PROTOCOL, OTHER_GAME, OTHER_VERSION, OTHER_MODS, NOT_BUILT;

    /** The local game as the check needs it */
    public static final class Local {
        public final String titleId;   // 16 hex, upper case
        public final String build;     // main's build as the module compares it (16 hex, lower case), null when not known (no pack)
        public final String display;   // the game's version as players know it ("4.0.1"), null when not known
        public final String mods;      // the mods fingerprint (16 hex, lower case)
        public final int modsOn;       // how many mods and cheats are on for its next start (LocalStart.modsForecast), for "None on" and "2 on"
        public final boolean built;    // the game has a pack this device can start

        public Local(String titleId, String build, String display, String mods, int modsOn, boolean built) {
            this.titleId = titleId == null ? "" : titleId.toUpperCase(Locale.ROOT);
            this.build = build != null && build.matches("[0-9A-Fa-f]{16,64}") ? build.substring(0, 16).toLowerCase(Locale.ROOT) : null;
            this.display = display != null && display.matches(RoomTxt.DISPLAY) ? display : null;
            this.mods = mods == null ? RoomTxt.NO_MODS : mods.toLowerCase(Locale.ROOT);
            this.modsOn = Math.max(0, modsOn);
            this.built = built;
        }

        /**
         * The game's version as players know it, from a pack: its pack.tsv "version" row (the version it was made from, pack_android.py) looked up in the
         * pack's own game.tsv (the packer copies the profile in), whose build rows are "build TAB v&lt;version&gt; TAB &lt;display version&gt; TAB module=build
         * ID ...". Null when either names none (a row without a display version has a module in its third column)
         */
        public static String display(Iterable<String> packLines, Iterable<String> gameTsvLines) {
            String version = null;
            for (String l : packLines) if (l.startsWith("version\t")) { version = l.substring(8).trim(); break; }
            if (version == null || !version.matches("v?[0-9]{1,19}")) return null;
            String want = version.startsWith("v") ? version : "v" + version;
            for (String l : gameTsvLines) {
                String[] c = l.split("\t");
                if (c.length > 2 && c[0].equals("build") && c[1].equals(want)) return c[2].matches(RoomTxt.DISPLAY) ? c[2] : null;
            }
            return null;
        }

        /**
         * main's build from a pack's pack.tsv lines, as the host reports it to the module: the pack's "build" row for main (pack_android.py, the NSO
         * header's build ID), or its "mod_build" row when a code mod replaced main (the rewritten main is then the mod's, and dm_main_build() is its ID);
         * the first 16 hex digits, lower case (cldn_ident). Null when the pack names none.
         */
        public static String mainBuild(Iterable<String> packLines) {
            for (String l : packLines) {
                if (!l.startsWith("build\tmain=") && !l.startsWith("mod_build\tmain=")) continue;
                String id = l.substring(l.indexOf('=') + 1).trim();
                return id.matches("[0-9A-Fa-f]{16,64}") ? id.substring(0, 16).toLowerCase(Locale.ROOT) : null;
            }
            return null;
        }
    }

    public static RoomCompat of(RoomTxt room, Local here) {
        if (room.version != RoomTxt.VERSION) return OTHER_PROTOCOL;
        if (!room.titleId.equals(here.titleId)) return OTHER_GAME;
        if (!here.built || here.build == null) return NOT_BUILT;
        if (room.build != null && !room.build.equals(here.build)) return OTHER_VERSION;
        if (!room.mods.equals(here.mods)) return OTHER_MODS;
        return OK;
    }
}
