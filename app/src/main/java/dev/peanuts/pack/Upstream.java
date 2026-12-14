package dev.peanuts.pack;

import android.content.Context;

import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/**
 * Upstream's launcher classes that {@link PackImport} works with (dev.peanuts.app: PackZip, Pack, BuildCheck, SaveStore, PackUi, SaveUi, Game, GameList,
 * Folders, Prefs, Job, DumpCheck).
 */
final class Upstream {
    private Upstream() {}

    private static String str(Object o) { return o == null ? null : o.toString(); }

    // ---- PackZip: the import's own steps ----

    /** PackZip.titleOf(source): the title ID a zip's or a pack folder's pack.tsv names, upper case */
    static String titleOf(File source) throws IOException, ReflectiveOperationException {
        return str(dev.peanuts.app.PackZip.titleOf(source));
    }

    /** PackZip.stage(source, packs, want): the pack unpacked or copied into &lt;packs&gt;/&lt;title ID&gt;.partial and checked; the Pack (its dir is the .partial folder) */
    static Object stage(File source, File packs, String want) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.PackZip.stage(source, packs, want);
    }

    /** PackZip.swapIn(part, target): the checked .partial folder in place of target, the pack that was there kept until the new one has its name */
    static void swapIn(File part, File target) throws IOException, ReflectiveOperationException {
        dev.peanuts.app.PackZip.swapIn(part, target);
    }

    /** SaveStore.deleteTree(f) */
    static void deleteTree(File f) throws ReflectiveOperationException {
        dev.peanuts.app.SaveStore.deleteTree(f);
    }

    // ---- Pack and its checks ----

    /** A Pack's dir */
    static File packDir(Object pack) throws ReflectiveOperationException { return ((dev.peanuts.app.Pack) pack).dir; }

    /** A Pack's version (pack.tsv's version row) */
    static String packVersion(Object pack) throws ReflectiveOperationException { return str(((dev.peanuts.app.Pack) pack).version); }

    /** BuildCheck.build(pack, game): {kind (OK, OTHER_BUILD, MISSING, UNREADABLE, UNSUPPORTED, ROMFS), message, detail} */
    static String[] buildCheck(Object pack, File game) throws IOException, ReflectiveOperationException {
        dev.peanuts.app.BuildCheck.Result r = dev.peanuts.app.BuildCheck.build((dev.peanuts.app.Pack) pack, game);
        return new String[] {r.kind.name(), str(r.message), str(r.detail)};
    }

    /** Pack.libraryProblem(dir, titleId): null when the pack has this app's shader library, else why not in a sentence */
    static String libraryProblem(File dir, String titleId) throws IOException, ReflectiveOperationException {
        return str(dev.peanuts.app.Pack.libraryProblem(dir, titleId));
    }

    /** Whether the pack's library is an older one the host plays while the app updates it (Pack.playableLibrary, Pack.legacyLibrary) */
    static boolean olderLibrary(File dir, String titleId) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.Pack.playableLibrary(dir, titleId) != null
                || dev.peanuts.app.Pack.legacyLibrary(dir, titleId) != null;
    }

    // ---- Who else works with the pack folder ----

    /** PackUi.busy(titleId): an export or import of this game's pack on its Storage tab is working */
    static boolean packUiBusy(String titleId) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.PackUi.busy(titleId);
    }

    private static dev.peanuts.app.Game game(String titleId, String name, String gameDir, String packDir) {
        return new dev.peanuts.app.Game(titleId, name, gameDir, packDir);
    }

    /** SaveUi.gameRunning(c, game): the game's save is in use, so a game of this title runs (the save folder is the title's: Folders.save) */
    static boolean gameRunning(Context c, String titleId, String name, String gameDir, String packDir) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.SaveUi.gameRunning(c, game(titleId, name, gameDir, packDir));
    }

    /** The launcher's list rows of one title (Game.load): {name, gameDir, packDir} each */
    static List<String[]> listed(Context c, String titleId) throws IOException, ReflectiveOperationException {
        List<String[]> out = new ArrayList<>();
        for (dev.peanuts.app.Game g : dev.peanuts.app.Game.load(c))
            if (titleId.equalsIgnoreCase(str(g.titleId))) out.add(new String[] {str(g.name), str(g.gameDir), str(g.packDir)});
        return out;
    }

    /** Game.put(c, game): the game into the launcher's list with this pack (replacing the entry of the same file or the same title and build) */
    static void addGame(Context c, String titleId, String name, String gameDir, String packDir) throws IOException, ReflectiveOperationException {
        dev.peanuts.app.Game.put(c, game(titleId, name, gameDir, packDir));
    }

    /** GameList.samePath(a, b): the same path once both are canonical */
    static boolean samePath(String a, String b) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.GameList.samePath(a, b);
    }

    // ---- A pack folder picked in Folders (it wins over the imported pack at the next build: Folders.packFor) ----

    /** Folders.pickedPack(c, id): the pack folder picked for this title, null when none */
    static String pickedPack(Context c, String titleId) throws IOException, ReflectiveOperationException {
        return str(dev.peanuts.app.Folders.pickedPack(c, titleId));
    }

    /** Folders.pickedPack(c, id, null): the title's picked pack folder let go (the folder stays on the storage as it is) */
    static void forgetPickedPack(Context c, String titleId) throws IOException, ReflectiveOperationException {
        dev.peanuts.app.Folders.pickedPack(c, titleId, null);
    }

    /** Prefs.folder(c, "pack"): the pack folder picked last (the next pick opens there) */
    static String lastPackFolder(Context c) throws IOException, ReflectiveOperationException {
        return str(dev.peanuts.app.Prefs.folder(c, "pack"));
    }

    /** Prefs.folder(c, "pack", null) */
    static void forgetLastPackFolder(Context c) throws IOException, ReflectiveOperationException {
        dev.peanuts.app.Prefs.folder(c, "pack", null);
    }

    // ---- Prepare jobs (the on-device packer's job.json) ----

    /** DumpCheck.workOf(game, titleId): &lt;the game file's folder&gt;/&lt;title ID&gt;-work, where its job lives */
    static File workOf(File game, String titleId) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.DumpCheck.workOf(game, titleId);
    }

    /** Job.fileOf(work): &lt;work&gt;/ondevice/job.json */
    static File jobFileOf(File work) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.Job.fileOf(work);
    }

    /** Job.remembered(c): the job file Home's Prepare card shows, null when none */
    static File rememberedJob(Context c) throws IOException, ReflectiveOperationException {
        return dev.peanuts.app.Job.remembered(c);
    }

    /** Job.read(f): {state, pack folder} of a job file; IOException when it is not a job of this app's format */
    static String[] job(File f) throws IOException, ReflectiveOperationException {
        dev.peanuts.app.Job j = dev.peanuts.app.Job.read(f);
        return new String[] {str(j.state()), j.pack().getPath()};
    }
}
