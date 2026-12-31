package dev.peanuts.build;

import java.io.File;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * Import again: a game's .nup made anew from the dumps it came from, with the update and the add-on content (DLC) found now. Nothing else imports a game a
 * second time: Build and Rebuild use the .nup that is there. This class is the decision and its words, with no Android class (the JVM tests drive it):
 * <ul>
 * <li>{@link #plan}: which dumps go in, or why it cannot be done. Every package inside the old .nup must be found as a dump again (its base, an update at least
 *     as new, each add-on content), so an import never gives the game less than it had unless the player left it out on the game page (FileChoice, issue
 *     #867: {@link #confirm} then says what goes); what is missing is named with the folders that were looked in.</li>
 * <li>the free space: the new file is written beside the old one, which is replaced only when the import is complete, so both are there for a while
 *     ({@link Plan#lowSpace}); deleting the old one first is a second choice with its risk said ({@link #lowSpace}, {@link #deleteFirst}).</li>
 * <li>{@link #confirm}: what is deleted, what is kept and what was found, before anything is done.</li>
 * </ul>
 * {@link BuildService}'s import step does the work ({@link BuildRequest#replaceNup}).
 */
public final class Reimport {
    private Reimport() {}

    public static final int BASE = 0, UPDATE = 1, DLC = 2;

    /** A package inside the .nup (file: null), or a dump found for the game (an NSP or XCI) */
    public static final class Part {
        public final int kind; public final String titleId; public final long version; public final File file;
        /** A packaged DLC has data. A dump may only announce the title and version. */
        public final boolean hasData;
        public Part(int kind, String titleId, long version, File file) { this(kind, titleId, version, file, true); }
        public Part(int kind, String titleId, long version, File file, boolean hasData) {
            this.kind = kind;
            this.titleId = titleId == null ? "" : titleId.toUpperCase(Locale.ROOT);
            this.version = version;
            this.file = file;
            this.hasData = hasData;
        }
    }

    /** What an import again would do; missing != null: nothing, and why */
    public static final class Plan {
        public String missing;
        public File nup, base, update;
        public long updateVersion;
        public final List<File> dlcs = new ArrayList<>();
        /** What goes in from these files, and what the .nup has now and the new one will not, in words */
        public FileChoice take = FileChoice.ALL;
        public final List<String> leaves = new ArrayList<>();
        /** The old file's size, what the new one needs (the dumps' sizes together, as the first import's check counts it) and what is free where it goes */
        public long oldBytes, needBytes, freeBytes;

        /** The new file does not fit beside the old one */
        public boolean lowSpace() { return freeBytes < needBytes; }
        /** It would fit with the old file deleted first */
        public boolean fitsWithoutOld() { return oldBytes >= needBytes - freeBytes; }   // not free + old: an unknown free space is Long.MAX_VALUE

        /** The dumps as the importer takes them, the base first, each file once */
        public List<File> inputs() {
            java.util.LinkedHashSet<File> l = new java.util.LinkedHashSet<>();
            if (base != null) l.add(base);
            if (update != null) l.add(update);
            l.addAll(dlcs);
            return new ArrayList<>(l);
        }
    }

    /**
     * nup: the file to make again; inside: its packages; found: the dumps the library found for the game (and the files the player added in its sheet);
     * chosenUpdate: the update file picked in the sheet (null: the newest found); choice: what the player chose there (update ANY: no version picked); roots:
     * the folders the library reads; freeBytes: free where the .nup is
     */
    public static Plan plan(File nup, List<Part> inside, List<Part> found, File chosenUpdate, FileChoice choice, List<File> roots, long freeBytes) {
        Plan p = new Plan();
        p.nup = nup;
        p.oldBytes = nup == null ? 0 : nup.length();
        p.freeBytes = freeBytes;
        List<String> gone = new ArrayList<>();
        for (Part f : found) if (f.kind == BASE && f.file != null && f.file.isFile() && p.base == null) p.base = f.file;
        if (p.base == null) gone.add("the base game's file (an .nsp, .nsz, .xci or .xcz file)");
        // the update: the one picked in the sheet, else the newest found; older than the one the .nup has, or none, only when the player chose that
        long had = -1;
        for (Part i : inside) if (i.kind == UPDATE) had = Math.max(had, i.version);
        Part up = null;
        boolean picked = choice.update != FileChoice.ANY;
        for (Part f : found) {
            if (f.kind != UPDATE || f.file == null || !f.file.isFile()) continue;
            if (picked) { if (choice.update(f.version) && (up == null || f.file.equals(chosenUpdate))) up = f; continue; }
            if (chosenUpdate != null && f.file.equals(chosenUpdate)) { up = f; break; }
            if (up == null || f.version > up.version) up = f;
        }
        if (picked && up == null && choice.update != FileChoice.NONE) gone.add("the update picked on the game page (" + version(choice.update) + ")");
        else if (picked) {
            if (up != null) { p.update = up.file; p.updateVersion = up.version; }
            if (had > (up == null ? 0 : up.version)) p.leaves.add("the update the .nup has (" + version(had) + ")");
        } else if (up == null && had >= 0) gone.add("the update the .nup has (" + version(had) + ")");
        else if (up != null && had >= 0 && up.version != 0 && up.version < had)
            gone.add("an update as new as the one the .nup has (" + version(had) + "; " + up.file.getName() + " is " + version(up.version) + ")");
        else if (up != null) { p.update = up.file; p.updateVersion = up.version; }
        // the add-on content: every one the .nup has, and whatever else was found
        List<String> have = new ArrayList<>();
        for (Part f : found) {
            if (f.kind != DLC || f.file == null || !f.file.isFile() || !choice.dlc(f.titleId)) continue;
            if (!p.dlcs.contains(f.file)) p.dlcs.add(f.file);
            have.add(f.titleId);
        }
        List<String> lost = new ArrayList<>();
        int left = 0;
        for (Part i : inside) if (i.kind == DLC) { if (!choice.dlc(i.titleId)) left++; else if (!have.contains(i.titleId) && !lost.contains(i.titleId)) lost.add(i.titleId); }
        if (left > 0) p.leaves.add(left + " of the DLC the .nup has");
        p.take = new FileChoice(p.update == null ? choice.update : p.updateVersion > 0 ? p.updateVersion : FileChoice.ANY, choice.without);
        if (!lost.isEmpty()) gone.add(lost.size() + " of the DLC the .nup has (" + String.join(", ", lost) + ")");
        for (File f : p.inputs()) p.needBytes += f.length();
        if (!gone.isEmpty()) {
            List<String> where = new ArrayList<>();
            if (roots != null) for (File r : roots) where.add(r.getPath());
            p.missing = "Import again makes the .nup from your game files, and not all of them were found. Missing: " + String.join("; ", gone) + ". Looked in "
                    + (where.isEmpty() ? "no folder (none is set in Settings › Library)" : String.join(", ", where))
                    + ", two folders deep, and at the files added on the game page. Put the files back, or set their folders in Settings › Library, then tap "
                    + "Import again. Nothing was changed.";
        }
        return p;
    }

    /**
     * Whether a .nup holds everything a dump file does (Free up space: only then may the file go). A cartridge dump can hold a second game, an update or
     * add-on content that this .nup was not made with, or a second program an older import left out. An update or
     * add-on content of a newer version stands for an older one. Nothing known of either: false
     */
    public static boolean holds(List<Part> inside, List<Part> dump) {
        for (Part d : dump) {
            boolean in = false;
            for (Part i : inside) in |= i.kind == d.kind && i.titleId.equals(d.titleId) && (d.kind == BASE || i.version >= d.version)
                    || d.kind == BASE && i.kind == UPDATE && !d.titleId.endsWith("0") && i.titleId.equals(program(d.titleId, 0x800));   // another program's update that holds all of it
            if (!in) return false;
        }
        return !dump.isEmpty();
    }

    /** The title ID of program n (1-15) of a base or update; n 0x800: a base program's update */
    public static String program(String titleId, int n) { return String.format(Locale.ROOT, "%016X", Long.parseUnsignedLong(titleId, 16) + n); }

    /** The question before anything is done: what is deleted, what is kept, what was found */
    public static String confirm(Plan p, String name) {
        return "This makes the .nup of " + name + " again from your game files, with the DLC found now, then builds the game again. It takes about 25 minutes, in the background.\n\n"
                + "Deleted: the .nup that is there now (" + size(p.oldBytes) + ", " + p.nup.getPath() + "). It is replaced only when the new one is complete: if the "
                + "import fails or is stopped, the game stays as it is.\n\n"
                + "Kept: your saves, mods and settings, and the built game until the new build replaces it.\n\n"
                + (p.leaves.isEmpty() ? "" : "Left out, as you chose on the game page: " + String.join(", ", p.leaves) + ".\n\n")
                + "Found: " + found(p) + ". These files must stay in their folders until the import is done.";
    }

    /** The dumps in words: "the base game (Game.nsp), update v3 (Update.nsp), 2 DLC" */
    public static String found(Plan p) {
        return "the base game (" + p.base.getName() + "), " + (p.update == null ? "no update" : "update " + version(p.updateVersion) + " (" + p.update.getName() + ")") + ", "
                + (p.dlcs.isEmpty() ? "no DLC" : p.dlcs.size() + " DLC");
    }

    /** The new file does not fit beside the old one: how much is needed, and the second choice when deleting the old one first makes room */
    public static String lowSpace(Plan p) {
        File dir = p.nup.getParentFile();
        String s = "Import again keeps the old .nup until the new one is complete, so both are on the storage for a while. The new one needs about " + size(p.needBytes)
                + " free in " + (dir == null ? "its folder" : dir.getPath()) + ", and " + size(p.freeBytes) + " is free now. Free up " + size(p.needBytes - p.freeBytes)
                + " and tap Import again. Nothing was changed.";
        if (p.fitsWithoutOld()) s += "\n\nOr delete the old .nup first (" + size(p.oldBytes) + "): then there is room. The risk: if the import fails or is stopped, the "
                + "game has no .nup and cannot be played until a build from its sheet has made one.";
        return s;
    }

    /** The second choice's own question: the old file goes before the new one is made */
    public static String deleteFirst(Plan p, String name) {
        return p.nup.getPath() + " (" + size(p.oldBytes) + ") is deleted before the new one is made. If the import fails or is stopped, " + name + " cannot be played "
                + "until a build from its sheet has made the .nup again. Your saves, mods and settings are kept.";
    }

    /** A version as the game sheet writes it: the Switch form when it is one (upper 16 bits = release), else the number */
    static String version(long v) { return v == 0 ? "v0" : (v & 0xFFFF) == 0 ? "v" + (v >> 16) : "v" + v; }

    /** A size in words: "6.2 GB", "310 MB" */
    public static String size(long bytes) {
        if (bytes < 0) bytes = 0;
        if (bytes == Long.MAX_VALUE) return "an unknown amount";
        return bytes >= 1L << 30 ? String.format(Locale.US, "%.1f GB", bytes / (double) (1L << 30)) : String.format(Locale.US, "%.0f MB", Math.ceil(bytes / (double) (1L << 20)));
    }
}
