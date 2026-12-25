package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;

/**
 * The save of a game of a collection (packer/tests/test_android_savepick.py): the card is a program (…001), the save it plays the application's (…000), as its
 * pack.tsv says. The Saves tab looked under the card's ID: it found no save to back up, and a restore wrote a folder no game reads and said it was done
 */
public final class CollectionSaveJvmTest {
    private static final String APP = "010090C022978000", CARD = "010090C022978001";

    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static void write(File f, String s) throws IOException {
        f.getParentFile().mkdirs();
        Files.write(f.toPath(), s.getBytes(StandardCharsets.UTF_8));
    }

    private static String read(File f) throws IOException { return new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8); }

    public static void main(String[] a) throws IOException {
        File t = new File(a[0]), pack = new File(t, "pack"), saves = new File(t, "saves"), backups = new File(t, "save-backups/" + CARD);
        write(new File(pack, "main.patched.bin"), "code");
        write(new File(pack, "pack.tsv"), "format\t1\ntarget\tandroid\ntitle_id\t" + CARD + "\nname\tGame\nversion\t0\nromfs\tromfs\nmodules\tmain\nbuild\tmain=aa\nprogram\t1\napplication\t" + APP + "\n");
        String id = SavePick.saveId(CARD, Pack.read(pack).application);
        check(id.equals(APP), "the pack names the application's save: " + id);
        File real = new File(saves, id), card = new File(saves, CARD);
        write(new File(real, "slot.sav"), "hours of play");

        // what the Saves tab did with the card's ID: nothing there to back up, and a restore that changes no save the game plays
        check(!SaveStore.hasFiles(card), "nothing under the card's ID");
        SaveStore.Backup b = SaveStore.backup(real, backups, "20261224-120000");
        check(b.files == 1 && new File(b.source).getName().equals(APP), "a backup of the save the game plays: " + b.files + " files of " + b.source);
        write(new File(real, "slot.sav"), "played on");
        SaveStore.Restored r = SaveStore.restore(b.dir, card, backups, "20261224-130000");
        check(r.now.files == 1 && r.before == null && read(new File(real, "slot.sav")).equals("played on"), "restored under the card's ID: said done, the game's save as it was");
        // with the save's ID the game gets it, and the save it replaces is backed up first
        r = SaveStore.restore(b.dir, real, backups, "20261224-140000");
        check(read(new File(real, "slot.sav")).equals("hours of play") && r.before != null && r.before.files == 1, "restored into the game's save, the one before backed up");

        // a running game with no file in its save yet: no empty backup that says it is done
        File fresh = new File(saves, "0100AA0000000000");
        check(new File(fresh, "empty").mkdirs(), "a save folder without a file");
        int before = SaveStore.list(backups).size();
        String why = null;
        try { SaveStore.backupRunning(fresh, backups, "20261224-150000"); } catch (IOException e) { why = e.getMessage(); }
        check(why != null && why.contains("no save folder") && SaveStore.list(backups).size() == before, "an empty save is no backup: " + why);

        check(APP.equals(SavePick.collection(CARD)) && SavePick.collection(APP) == null && SavePick.collection("040015100B514001") == null, "collection");
        check(SavePick.saveId(APP, "").equals(APP), "a game of its own");
        check(SavePick.sharedNote(List.of("A", "B", "C")).endsWith("This changes it for A, B and C too.") && SavePick.sharedNote(List.of("A")).endsWith("for A too.")
                && SavePick.sharedNote(List.of()).endsWith("for its other games too."), "whose save changes");
        System.out.println("ok");
    }
}
