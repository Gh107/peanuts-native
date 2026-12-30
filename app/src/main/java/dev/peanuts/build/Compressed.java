package dev.peanuts.build;

import java.io.File;
import java.util.Locale;

/**
 * Compressed game files, .nsz and .xcz (issue #149): what the build says about them. The importer (crates/archives/src/import, ncz.rs) does the work: it unpacks a
 * solid file into a temporary file beside the .nup and checks it before it writes (one in blocks as it writes), reporting that as the steps
 * "unpack/&lt;file&gt;" and "check/&lt;file&gt;" ahead of the writer's own. Plain Java (JVM-tested: tests/test_compressed.py).
 */
public final class Compressed {
    private Compressed() {}

    /** An .nsz or .xcz file: imported like an .nsp or .xci, rebuilt and checked on the way */
    public static boolean is(File f) {
        if (f == null) return false;
        String n = f.getName().toLowerCase(Locale.ROOT);
        return n.endsWith(".nsz") || n.endsWith(".xcz");
    }

    /** The type in the game sheet's words: "NSZ", "XCZ", "XCI", or "" for an NSP */
    public static String kind(File f) {
        String n = f == null ? "" : f.getName().toLowerCase(Locale.ROOT);
        return n.endsWith(".nsz") ? "NSZ" : n.endsWith(".xcz") ? "XCZ" : n.endsWith(".xci") ? "XCI" : "";
    }

    static boolean prep(String step) { return step != null && (step.startsWith("unpack/") || step.startsWith("check/")); }

    /**
     * The card's detail for an importer step: "Unpacking Game.nsz: 37 %", "Checking Game.xcz: 12 %", "Reading the game files" (probe), else "Importing the game
     * files: 25 %". The writer's own steps (base/romfs, update/&lt;v&gt;/exefs, addon/&lt;id&gt;/romfs, toc) take turns as it writes, so they share one sentence
     */
    public static String stepText(String step, long done, long total) {
        String pct = total > 0 ? String.format(Locale.ROOT, ": %d %%", Math.min(100, done * 100 / total)) : "";
        if (step != null && step.startsWith("unpack/")) return "Unpacking " + step.substring(7) + pct;
        if (step != null && step.startsWith("check/")) return "Checking " + step.substring(6) + pct;
        if ("probe".equals(step)) return "Reading the game files" + pct;
        return "Importing the game files" + pct;
    }

    /**
     * Where the import is on the bar (0 to end - 1): unpacking and checking first, in proportion to their bytes against the .nup's (nupBytes, the probe's
     * size; 0 unknown: they then take a third), then the writer. The writer's own done/total count only its bytes, so the two parts never meet in the middle.
     */
    public static int percent(String step, long done, long total, long prepBytes, long nupBytes, int end) {
        int last = end - 1;
        int share = prepBytes <= 0 ? 0 : nupBytes <= 0 ? last / 3 : (int) Math.min(last - 1, Math.max(1, last * prepBytes / (prepBytes + nupBytes)));
        long frac = total > 0 ? Math.max(0, Math.min(total, done)) : 0, of = Math.max(1, total);
        if (prep(step)) return (int) (share * frac / of);
        if ("probe".equals(step)) return 0;   // before anything: the bar starts at its start
        if (total <= 0) return share;
        return share + (int) ((last - share) * frac / of);
    }

    /** What the importer's messages about a game file whose bytes do not match its own checksums say after the file and its part (import/verify.rs, package.rs) */
    static final String DAMAGED = " is damaged: ";

    /**
     * An importer error about a compressed file, or about a game file that was cut off, is damaged or is no dump at all, in a player's words (what did not finish, that nothing
     * changed when unchanged, what to do), or null when it is not one. The importer's own message goes to the log as it is.
     */
    public static String failure(String message, String name, boolean unchanged) {
        if (message == null) return null;
        String m = message.toLowerCase(Locale.ROOT), file = fileIn(message);
        String game = name == null || name.isEmpty() ? "the game" : name, same = unchanged ? " Nothing was changed." : "";
        // any game file shorter than the contents its own table lists (nx/nca.rs): Retry cannot help, a new copy does (issues #488, #674)
        if (m.contains("lies outside its file"))
            return fileIn(message, "A game file") + " is cut off, so " + game + " was not imported." + same
                    + " The file is shorter than its own contents say, so it was not copied or downloaded completely. Copy the file again, then build the game again.";
        // #1524: a file that does not begin as a dump does (nx/container.rs: no PFS0, XCI or NCA header, "<path>: not an NSP, XCI or NCA"): the same file
        // stops the same way at every Retry, and the card said only "Tap Retry". The importer names the file by its path; the card by its name
        if (m.contains(": not an nsp, xci or nca")) {
            return fileIn(message, "A game file") + " is not a game dump the app can read, so " + game + " was not imported." + same
                    + " It does not begin as an NSP, XCI or NCA file does: it may be another kind of file with a game's name, or a download that has not finished."
                    + " Copy the file from your own dump again, then build the game again.";
        }
        // #1662, #2559, #2682: an NCA with a rights id whose ticket the file does not have (nx/nca.rs, nx/direct.rs): the same file stops the same way at
        // every Retry, and only a dump with its ticket helps. A personalized one is the console's own, which no other device can use
        if (m.contains("personalized"))
            return fileIn(message, "A game file") + " has a ticket that works only on the console it was made for, so " + game + " was not imported." + same
                    + " Dump that file again from your console with a common ticket, then build the game again.";
        if (m.contains("no ticket for its rights id"))
            return fileIn(message, "A game file") + " has no ticket in it, so " + game + " was not imported." + same
                    + " The app needs the ticket to read the game's data, and it was left out when the file was made. Dump that file again from your console with its"
                    + " ticket, then build the game again.";
        boolean compressed = m.contains(".ncz") || m.contains(".nsz") || m.contains(".xcz") || m.contains("compressed");
        // an uncompressed game file whose bytes do not match the checksums its own hash layers hold ("<file>: the update v<n> is damaged: <why>", issue #561):
        // the same file stops the same way at every Retry
        if (!compressed && m.contains(DAMAGED))
            return fileIn(message, "A game file") + " is damaged, so " + game + " was not imported." + same
                    + " Its contents do not match the checksums inside it, so it changed when it was copied or downloaded. Copy the file again, or dump it again from"
                    + " your console, then build the game again.";
        // #1697, #1745, #1750: a title's meta NCA that does not read as an NCA, which the importer tells apart by the file's other NCAs (nx/titles.rs
        // meta_not_nca). The card said "Tap Retry", which never helps; one whose keys read none of the file's NCAs is Compressed.keys'
        if (m.contains("does not read as an nca") && m.contains("other ncas read with the same keys"))
            return fileIn(message, "A game file") + " is damaged, so " + game + " was not imported." + same + " One part of it does not read as game data, while its"
                    + " other parts read with your keys, so your keys are fine. It likely changed when it was copied or downloaded. Copy the file again, or dump it again"
                    + " from your console, then build the game again.";
        if (m.contains("does not read as an nca") && m.contains("header is not encrypted"))
            return fileIn(message, "A game file") + " was changed by a tool after it was dumped, so " + game + " was not imported." + same + " Its parts are stored"
                    + " decrypted, and the app reads game files only as the console dumps them. Dump the game again from your console, then build the game again.";
        if (!compressed) return null;
        if (m.contains("keys inside"))
            return file + " does not match your keys, so " + game + " was not imported." + same + " Compress the game again from your own dump, or build from the uncompressed file.";
        if (m.contains("zstd window") || m.contains("ncz layout") || m.contains("block layout") || m.contains("blocks, more than"))
            return file + " was compressed with settings the app cannot read, so " + game + " was not imported." + same + " Compress it again with nsz's default settings, or build from the uncompressed file.";
        if (m.contains("checksum") || m.contains("cut off") || m.contains("damaged") || m.contains("does not decompress") || m.contains("not a compressed nca"))
            return file + " is damaged or incomplete, so " + game + " was not imported." + same + " Copy or compress the file again, or build from the uncompressed file.";
        return null;
    }

    /**
     * An importer error about a game file the player's prod.keys cannot open ("&lt;file&gt;: &lt;nca&gt;: prod.keys has no key_area_key_application_0c", issue #1427) in a
     * player's words, or null when it is not one. The same keys stop the same way at every Retry: new keys mend it, then Retry
     */
    public static String keys(String message, String name, boolean unchanged) {
        if (message == null) return null;
        // #1697, #1745, #1750: no NCA of the file reads with the keys' header key (nx/titles.rs meta_not_nca): the keys, or a file that is no dump.
        // A player whose keys build other games has the second; new keys mend the first, then Retry
        if (message.contains("(wrong header key, or not a dump?)")) {
            String game = name == null || name.isEmpty() ? "the game" : name;
            return fileIn(message, "A game file") + " does not open with your keys, so " + game + " was not imported." + (unchanged ? " Nothing was changed." : "")
                    + " None of its parts read with your keys. If those keys build your other games, the file is not a dump the app can"
                    + " read, so dump the game again from your console. If no game builds, dump the keys again from your console, pick them in Settings › Console ›"
                    + " Keys, then tap Retry.";
        }
        int k = message.indexOf("prod.keys has no ");
        if (k < 0) return null;
        String key = message.substring(k + 17).split("[\\s(]", 2)[0], game = name == null || name.isEmpty() ? "the game" : name;
        return fileIn(message, "A game file") + " needs a key your prod.keys does not have (" + key + "), so " + game + " was not imported." + (unchanged ? " Nothing was changed." : "")
                + " Your keys come from an older firmware than this file needs. Dump the keys again from your console after updating it, pick them in Settings › Console › Keys,"
                + " then tap Retry.";
    }

    /**
     * The importer's "the update v262144 that was picked is not in the game's files" in a player's words, or null when it is another message (GitHub issue #2816).
     * No Retry mends it: the picked file holds another title's update (another region's), or was replaced since it was picked
     */
    public static String notItsUpdate(String message, String name, boolean unchanged) {
        if (message == null || !message.contains("that was picked is not in the game's files")) return null;
        String game = name == null || name.isEmpty() ? "the game" : name;
        return "The update picked for " + game + " is not an update of this game, so " + game + " was not imported." + (unchanged ? " Nothing was changed." : "")
                + " Its file may hold the update of another region or edition, which has another title ID, or it was replaced since. On the game's page, tap Update and pick"
                + " this game's own update, or No update, then build again.";
    }

    /** The file an importer message names first (its messages start "<file name>: " or "<file name> is"), else "The compressed game file" */
    static String fileIn(String message) { return fileIn(message, "The compressed game file"); }

    /** The same, with another name for a file it cannot name. "<nca> in <path>: ..." (import/package.rs) names the file by its path: its own name is taken */
    static String fileIn(String message, String otherwise) {
        int c = message.indexOf(": "), s = message.indexOf(" is ");
        int end = c < 0 ? s : s < 0 ? c : Math.min(c, s);
        String f = end > 0 ? message.substring(0, end).trim() : "";
        f = f.substring(Math.max(f.lastIndexOf('/'), f.lastIndexOf('\\')) + 1);
        String l = f.toLowerCase(Locale.ROOT);
        return l.endsWith(".nsz") || l.endsWith(".xcz") || l.endsWith(".nsp") || l.endsWith(".xci") ? f : otherwise;
    }
}
