package dev.peanuts.build;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.TreeSet;

/**
 * What a build takes in from the game's files (GitHub issue #867): which update, and which add-on contents (DLC) stay out, whatever else the files hold. One
 * file can hold the game, its update and its DLC, so a file left out is not enough: the importer takes it from here (import/package.rs Take). No Android class:
 * FileChoiceJvmTest drives it.
 */
public final class FileChoice {
    /** Every update the files hold (its version is not known: no keys yet, a file the probe could not read), and none. Else only the update of that version */
    public static final long ANY = -1, NONE = 0;
    /** Everything the files hold */
    public static final FileChoice ALL = new FileChoice(ANY, Collections.<String>emptyList());

    public final long update;
    /** The title IDs of the DLC left out, in capitals, sorted */
    public final List<String> without;

    public FileChoice(long update, Collection<String> without) {
        this.update = update < 0 ? ANY : update;
        TreeSet<String> w = new TreeSet<>();
        for (String id : without) if (id != null && !id.isEmpty()) w.add(id.toUpperCase(Locale.ROOT));
        this.without = Collections.unmodifiableList(new ArrayList<>(w));
    }

    public boolean all() { return update == ANY && without.isEmpty(); }
    /** Whether the update of this version goes in */
    public boolean update(long version) { return update == ANY || update != NONE && version == update; }
    /** Whether this DLC goes in */
    public boolean dlc(String titleId) { return titleId == null || !without.contains(titleId.toUpperCase(Locale.ROOT)); }

    /**
     * Why the file picked as a game's update cannot be it, in a player's words: it holds updates, and none of them is this game's (GitHub issue #2816: one region's
     * update for the game of another region, whose title ID differs). updatesOf: the games (application title IDs) its updates are for, as read from it. Null when
     * one is this game's, and when none was read (no keys yet, a file the probe could not read): the import then says what is wrong
     */
    public static String otherGames(String file, String game, String titleId, Collection<String> updatesOf) {
        TreeSet<String> other = new TreeSet<>();
        for (String id : updatesOf) if (id.equalsIgnoreCase(titleId)) return null; else other.add(id.toUpperCase(Locale.ROOT));
        if (other.isEmpty()) return null;
        return file + " is an update for another title (" + String.join(", ", other) + "), not for " + game + " (" + titleId + "), so it was not taken. The same game can have"
                + " another title ID in another region or edition, and each needs its own update.";
    }

    /**
     * Why the file picked as a game's DLC cannot be it, in a player's words: it holds DLC, and none of it is this game's (for example, another region's or
     * another game's DLC whose base application title ID differs). dlcsOf: the games (base application title IDs) its DLC is for, as read from it. Null when
     * one is this game's, and when none was read (no keys yet, a file the probe could not read): the build still takes the file so the import says what is wrong
     */
    public static String otherGamesDlc(String file, String game, String titleId, Collection<String> dlcsOf) {
        TreeSet<String> other = new TreeSet<>();
        for (String id : dlcsOf) {
            if (id != null && id.equalsIgnoreCase(titleId)) return null;
            if (id != null && !id.isEmpty()) other.add(id.toUpperCase(Locale.ROOT));
        }
        if (other.isEmpty()) return null;
        return file + " is DLC for another title (" + String.join(", ", other) + "), not for " + game + " (" + titleId + "), so it was not added. The same game can have"
                + " another title ID in another region or edition, and each needs its own DLC.";
    }

    /**
     * Why a file picked as DLC cannot be added when it contains no DLC at all, only another kind of Switch content (a base game or an update).
     * actualKind: e.g. "a base game" or "an update". Null when unknown/empty.
     */
    public static String notDlcFile(String file, String actualKind, String target) {
        if (actualKind == null || actualKind.isEmpty()) return null;
        return file + " is " + actualKind + ", not DLC for " + target + ", so it was not added.";
    }

    /** "all", or "<update>:<title ID>,<title ID>": the queue's file */
    @Override public String toString() { return all() ? "all" : update + ":" + String.join(",", without); }

    /** What {@link #toString} wrote; null or anything else: ALL */
    public static FileChoice parse(String s) {
        int at = s == null ? -1 : s.indexOf(':');
        if (at < 0) return ALL;
        try { return new FileChoice(Long.parseLong(s.substring(0, at)), java.util.Arrays.asList(s.substring(at + 1).split(","))); } catch (NumberFormatException e) { return ALL; }
    }

    /**
     * Whether a build that takes everything in these files (direct NSP/XCI, NspDirect: the newest update, every DLC) gives what this choice takes: nothing
     * picked, or the newest update (none when the files hold none) with no DLC of the files left out. The files not read (empty): false, so the build imports a
     * .nup that honours the choice
     */
    public boolean asAll(Collection<Reimport.Part> files) { return all() || !files.isEmpty() && holds(files, files); }

    /**
     * The .nup must have the requested update and every included DLC, with no excluded DLC.
     * A packaged DLC always has data. Only a newer dump with a data record can replace it
     * (selection_raw::choose). If the files or the .nup could not be read, keep the .nup.
     */
    public boolean holds(Collection<Reimport.Part> nup, Collection<Reimport.Part> files) {
        if (files.isEmpty() || nup.isEmpty()) return true;
        long in = NONE, want = NONE;
        HashMap<String, Long> versions = new HashMap<>();
        for (Reimport.Part p : nup) {
            if (p.kind == Reimport.UPDATE) in = Math.max(in, p.version);
            else if (p.kind == Reimport.DLC) {
                if (!dlc(p.titleId)) return false;
                versions.merge(p.titleId, p.version, Math::max);
            }
        }
        for (Reimport.Part p : files) {
            if (p.kind == Reimport.UPDATE && update(p.version)) want = Math.max(want, p.version);
            else if (p.kind == Reimport.DLC && !p.titleId.isEmpty() && dlc(p.titleId)) {
                Long held = versions.get(p.titleId);
                if (held == null || (p.hasData && p.version > held)) return false;
            }
        }
        // nothing picked (ANY): a .nup with a newer update than the files give stays (its file moved or deleted since), never a downgrade the
        // player did not choose; only a newer update in the files imports again. A picked version or No update must match
        return update == ANY ? want <= in : in == want;
    }
}
