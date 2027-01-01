package dev.peanuts.build;

import android.content.Context;
import android.content.pm.PackageManager;
import android.content.res.AssetFileDescriptor;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.Collections;
import java.util.List;

import dev.peanuts.app.BuildConfig;

/** Makes the generic host's per-title APK assets, and the game's pairs and recorded programs from tools.zip, available as ordinary files to the game and pack processes. */
public final class GenericProfile {
    private GenericProfile() {}

    private static final String TOOLS = "pack/tools.zip";

    public static List<String> envLines(Context c, String titleId) throws IOException {
        return envLines(c, titleId, null);
    }

    /** A modded pack can supply its own module list in profile.bin. Its pipeline seed still comes from the APK. */
    public static List<String> envLines(Context c, String titleId, File packDir) throws IOException {
        if (!BuildConfig.NX_GENERIC_HOST || titleId == null || titleId.isEmpty()) return Collections.emptyList();
        File dir = new File(c.getFilesDir(), "peanuts/profiles");
        Files.createDirectories(dir.toPath());
        long installed;
        try {
            installed = c.getPackageManager().getPackageInfo(c.getPackageName(), 0).lastUpdateTime;
        } catch (PackageManager.NameNotFoundException e) {
            installed = 0;   // Still usable. Refresh the assets on this launch.
        }

        byte[] own = packDir == null ? null : own(c, titleId, packDir, new File(packDir, "profile.bin"));
        boolean kept = plays(c, titleId, packDir);
        File[] kit = kept ? null : kitPlay(c, titleId, dir);   // a game a build kit added (Kits.overlay), before its pack keeps the kit's: the APK has no play files of it
        boolean pnkInstalled = PnkStore.installedMeta(c, titleId) != null;
        File profile;
        if (own != null) {
            profile = install(new ByteArrayInputStream(appWords(c, titleId, own)), new File(dir, titleId + ".mod.profile.bin"), 0);
        } else if (kept) {   // a remote build's own, from its build kit (a fix of the play files replaces it)
            profile = Kits.kept(packDir, Kits.PROFILE);
            byte[] was = Files.readAllBytes(profile.toPath()), now = asHost(c, titleId, was);
            byte[] play = now == null ? was : appWords(c, titleId, now);
            if (play != was) profile = install(new ByteArrayInputStream(play), new File(dir, titleId + ".mod.profile.bin"), 0);
        } else if (kit != null) {
            profile = kit[0];
        } else {
            profile = asset(c, new File(dir, titleId + ".profile.bin"), installed, !pnkInstalled);
        }
        if (profile == null) {
            // Brand-new .pnk-only game before --own-profile writes the host profile.bin; skip DM_PROFILE_PATH cleanly.
            return Collections.emptyList();
        }
        File seed = seed(c, new File(dir, titleId + ".seed"), installed, titleId, packDir, pnkInstalled, kept, kit);
        // The game's programs (vertex and pixel shader pairs): their shader parts are compiled before the game starts (rt-vk-backend pipeline/prepare.rs).
        File pairs = pairs(c, new File(dir, titleId + ".pairs"), installed, titleId, packDir);
        File programs = kept ? Kits.kept(packDir, Kits.PROGRAMS) : kit != null ? kit[2] : asset(c, new File(dir, titleId + ".programs"), installed, false);
        // and the programs recorded in real play (pso_manifest.tsv's R rows), 64-byte records of the host's program list
        File manifest = manifest(c, new File(dir, titleId + ".manifest"), installed, titleId, packDir);
        List<String> out = new java.util.ArrayList<>(java.util.Arrays.asList(
                "DM_PROFILE_PATH=" + profile.getPath(),
                "DM_PROFILE_SEED=" + (seed != null && seed.length() > 0 ? seed.getPath() : ""),
                "DM_PROFILE_PAIRS=" + (pairs != null && pairs.length() > 0 ? pairs.getPath() : ""),
                "DM_PROFILE_PROGRAMS=" + (programs != null && programs.length() > 0 ? programs.getPath() : ""),
                "DM_PROFILE_MANIFEST=" + (manifest != null && manifest.length() > 0 ? manifest.getPath() : "")));
        File edits = profileEdits(packDir, "shader_edits.bin");
        if (edits != null) out.add("DM_VK_PROFILE_EDITS_PATH=" + edits.getAbsolutePath());
        File optEdits = profileEdits(packDir, "shader_edits_optional.bin");
        if (optEdits != null) out.add("DM_VK_PROFILE_EDITS_OPT_PATH=" + optEdits.getAbsolutePath());
        File tune = pnkTune(packDir);
        if (tune != null) out.add("DM_PNK_TUNE_PATH=" + tune.getAbsolutePath());
        File rtToml = runtimeToml(c, titleId, packDir);
        if (rtToml != null) out.add("DM_RUNTIME_TOML_PATH=" + rtToml.getAbsolutePath());
        return out;
    }

    private static final long MAX_RUNTIME_TOML_BYTES = 256L * 1024L;

    private static File runtimeToml(Context c, String titleId, File packDir) {
        if (packDir != null) {
            for (String rel : new String[] {"profile/runtime.toml", "runtime.toml"}) {
                File f = new File(packDir, rel);
                if (PnkStore.isReadableInside(packDir, f) && f.length() <= MAX_RUNTIME_TOML_BYTES) return f;
            }
        }
        return PnkStore.runtimeTomlFile(c, titleId);
    }

    private static File pnkTune(File packDir) {
        if (packDir == null) return null;
        for (String rel : new String[] {
                "tune.tsv",
                "profile/tune.tsv",
                "tuning.tsv",
                "profile/tuning.tsv",
                "pnk_tune.tsv",
                "profile/pnk_tune.tsv",
                "tuning/pnk_tune.tsv",
        }) {
            File f = new File(packDir, rel);
            if (f.isFile() && f.length() > 0) return f;
        }
        return null;
    }

    private static File profileEdits(File packDir, String name) {
        if (packDir == null) return null;
        for (String rel : new String[] {name, "shaders/base/" + name, "profile/" + name}) {
            File f = new File(packDir, rel);
            if (f.isFile() && f.length() > 0) return f;
        }
        return null;
    }

    /** Launch-only `.pnk` `profile/runtime.toml` environment lines (never called from `PackService` so pack jobs stay isolated). */
    public static List<String> runtimeEnvLines(Context c, String titleId, java.util.Set<String> existingKeys, boolean ramSaverExplicit) {
        if (!BuildConfig.NX_GENERIC_HOST || titleId == null || titleId.isEmpty()) return Collections.emptyList();
        if (PnkStore.installedMeta(c, titleId) == null) return Collections.emptyList();
        return PnkStore.runtimeEnvLines(PnkStore.dir(c), titleId, existingKeys, ramSaverExplicit);
    }

    /**
     * A profile in the form this app's host reads (ProfileForm; the host refuses to start with any other), null when it cannot be brought there. All profiles of an
     * APK have one form, so one of a game the APK lacks is held against any of them
     */
    private static byte[] asHost(Context c, String titleId, byte[] profile) throws IOException {
        String mine = titleId + ".profile.bin", any = null;
        String[] names = c.getAssets().list("profiles");
        if (names != null) for (String n : names) if (n.endsWith(".profile.bin") && (any == null || n.equals(mine))) any = n;
        if (any == null) return profile;   // nothing to hold it against
        try (InputStream in = c.getAssets().open("profiles/" + any)) { return ProfileForm.as(profile, form(in)); }
    }

    /**
     * What the pack's own profile (written by the app version that built it) plays with: itself, or brought to this version's form; null without one, when it cannot
     * be, and for a built-in game built with a .pnk kit under another version: the app's own profile is the newer one then
     */
    private static byte[] own(Context c, String titleId, File packDir, File file) throws IOException {
        if (!file.isFile()) return null;
        byte[] was = Files.readAllBytes(file.toPath()), now = asHost(c, titleId, was);
        if (now == was) return now;
        boolean apps = apps(c, titleId, packDir);
        android.util.Log.i("PeanutsKits", titleId + ": the pack's profile is of another app version, " + (apps ? "the app's own plays" : now != null ? "brought to this one's form" : "it cannot be read") + " (" + file + ")");
        return apps ? null : now;
    }

    /**
     * A pack's profile with the app's own code_word rows of the game: a fix there reaches every pack, whatever kit or app version it was built with. The host writes
     * a row only where the game's code is the one the row names, so a mod that changed the place keeps it. profile itself when they are the same or the app lacks the game
     */
    private static byte[] appWords(Context c, String titleId, byte[] profile) throws IOException {
        if (profile.length != ProfileForm.SIZE) return profile;
        byte[] app;
        try (InputStream in = c.getAssets().open("profiles/" + titleId + ".profile.bin")) { app = Kits.readAll(in); }
        catch (FileNotFoundException e) { return profile; }
        if (app.length != ProfileForm.SIZE) return profile;
        byte[] out = profile.clone();
        System.arraycopy(app, ProfileForm.WORDS, out, ProfileForm.WORDS, ProfileForm.WORDS_SIZE);
        return java.util.Arrays.equals(out, profile) ? profile : out;
    }

    /** Whether the app has a profile of the game that can stand in for the pack's: not for a build with mods, whose own names the modules the mods add */
    private static boolean apps(Context c, String titleId, File packDir) throws IOException {
        if (ModdedBuild.isVariantPack(packDir) || "none".equals(PnkStore.builtWith(packDir))) return false;   // no kit wrote it, so mods did
        try (InputStream in = c.getAssets().open("profiles/" + titleId + ".profile.bin")) { return true; }
        catch (FileNotFoundException e) { return false; }   // a game that only a kit knows
    }

    /** Whether a build has nothing to do for the pack's own profile: none, or one this app version wrote (Prepare; an older one lacks what its kit or mods say now) */
    static boolean fresh(Context c, String titleId, File packDir) {
        try {
            File own = new File(packDir, "profile.bin");
            if (!BuildConfig.NX_GENERIC_HOST || !own.isFile()) return true;
            byte[] was = Files.readAllBytes(own.toPath());
            return asHost(c, titleId, was) == was;
        } catch (IOException e) { return true; }
    }

    /** Whether the pack starts with a profile (outdated). One that cannot be judged counts as fitting */
    public static boolean current(Context c, String titleId, File packDir) {
        try { return outdated(c, titleId, packDir) == null; } catch (IOException e) { return true; }
    }

    /** Why a pack cannot be started because its own profile is of an app version whose form cannot be brought to this one's, null when it can */
    public static String outdated(Context c, String titleId, File packDir) throws IOException {
        if (!BuildConfig.NX_GENERIC_HOST) return null;
        File own = new File(packDir, "profile.bin"), kept = Kits.remote() ? Kits.kept(packDir, Kits.PROFILE) : null;
        boolean mods = own.isFile() && (ModdedBuild.isVariantPack(packDir) || "none".equals(PnkStore.builtWith(packDir)));
        if (own.isFile() ? own(c, titleId, packDir, own) != null || apps(c, titleId, packDir) : kept == null || !plays(c, titleId, packDir) || asHost(c, titleId, Files.readAllBytes(kept.toPath())) != null) return null;
        return "Another version of this app made this build. Build the game again" + (mods ? " with its mods" : "") + " to play it. Your saves are kept, and what did not change is not made again.";
    }

    /**
     * Whether the game plays with the files its build kept from its kit (&lt;pack&gt;/kit/). Not in a bundled app, whose own files are the newer ones whenever it
     * comes after a remote one. In a remote app only while the kept profile has the form this app's host reads (profile_rt.h: magic and schema, its first eight
     * bytes; the host refuses any other): a newer app plays with its own, which every APK carries, until the pack has the newer kit's.
     */
    private static boolean plays(Context c, String titleId, File packDir) throws IOException {
        File f = Kits.kept(packDir, Kits.PROFILE);
        if (f == null || !Kits.remote()) return false;
        byte[] own;
        try (InputStream in = c.getAssets().open("profiles/" + titleId + ".profile.bin")) { own = form(in); }
        catch (FileNotFoundException e) { return true; }   // nothing else to play with
        try (InputStream in = new FileInputStream(f)) { return java.util.Arrays.equals(own, form(in)); }
    }

    /**
     * A game a build kit added (no profile.bin of it in the APK, Kits.overlay): its kit's profile.bin, seed and programs (null for one the kit lacks) as files, for the
     * packer's steps (PackService) and a start before the pack keeps them (Kits.keep). null in a bundled APK, for a game the APK has, or without its kit (asset then
     * says the file is missing, as before)
     */
    private static File[] kitPlay(Context c, String titleId, File dir) throws IOException {
        if (!Kits.remote()) return null;
        try (InputStream in = c.getAssets().open("profiles/" + titleId + ".profile.bin")) { return null; }   // the APK's own game: its assets, as before
        catch (FileNotFoundException e) { /* a game the APK lacks */ }
        File kit = Kits.kit(c, titleId);
        if (kit == null) return null;
        java.util.Map<String, byte[]> got = Kits.playFiles(kit, titleId);
        if (!got.containsKey(Kits.PROFILE)) return null;
        String[] names = {Kits.PROFILE, Kits.SEED, Kits.PROGRAMS};
        File[] out = new File[3];
        for (int i = 0; i < 3; i++)
            if (got.containsKey(names[i])) out[i] = install(new ByteArrayInputStream(got.get(names[i])), new File(dir, titleId + ".kit." + names[i]), 0);
        return out;
    }

    private static byte[] form(InputStream in) throws IOException {
        byte[] b = new byte[8];
        int n = 0;
        for (int k; n < b.length && (k = in.read(b, n, b.length - n)) > 0; ) n += k;
        return java.util.Arrays.copyOf(b, n);
    }

    /** A build in a bundled app: what an earlier remote app kept from a build kit (&lt;pack&gt;/kit/) is of the build it replaced */
    static void forget(File pack) {
        File d = pack == null ? null : new File(pack, Kits.PACK_KIT);
        File[] l = d == null ? null : d.listFiles();
        if (l == null) return;
        for (File f : l) f.delete();
        d.delete();
    }

    private static File asset(Context c, File dest, long installed, boolean required) throws IOException {
        // The install time also changes when a development APK reuses its version code.
        if (installed > 0 && dest.isFile() && dest.lastModified() == installed) return dest;
        String path = "profiles/" + dest.getName();
        InputStream stream;
        try {
            stream = c.getAssets().open(path);
        } catch (FileNotFoundException e) {
            if (!required) return null;
            throw new IOException("This app version is missing a file it needs for this game. Install the app again, then tap Retry.\nNo generic host profile at assets/" + path, e);
        }
        try (InputStream in = stream) {
            return install(in, dest, installed);
        }
    }

    /**
     * The lists a start prepares its shaders from (envLines), made from the tables a build with a .pnk kit placed, into the pack: an APK that downloads its
     * kits has no tables of its own, and the kit's may be newer than the APK's. game: the folder with the placed tables, null when the build used no .pnk kit
     */
    public static void keepLists(File pack, File game) throws IOException {
        File d = new File(pack, Kits.PACK_KIT);
        if (game == null) {
            Files.deleteIfExists(new File(d, Kits.MANIFEST).toPath());   // (the pairs of a build with a release's own kit are written over: Kits.keep)
            if (!Kits.remote()) Files.deleteIfExists(new File(d, Kits.PAIRS).toPath());
            return;
        }
        Files.createDirectories(d.toPath());
        // What a build with a kit of the releases page left (Kits.keep): this one used none of it, and its record may say "unsigned", which stops a start
        for (String old : new String[] {Kits.RECORD, Kits.PROFILE, Kits.SEED, Kits.PROGRAMS}) Files.deleteIfExists(new File(d, old).toPath());
        File pnkSeed = new File(game, "vk_prewarm.bin");
        if (pnkSeed.isFile() && pnkSeed.length() > 0) {
            Files.copy(pnkSeed.toPath(), new File(d, Kits.SEED).toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
        InputStream[] t = new InputStream[ProfilePairs.TABLES.length];
        try {
            for (int i = 0; i < t.length; i++) { File f = new File(game, ProfilePairs.TABLES[i]); t[i] = f.isFile() ? new FileInputStream(f) : null; }
            Files.write(new File(d, Kits.PAIRS).toPath(), ProfilePairs.of(t));
        } finally { for (InputStream i : t) if (i != null) i.close(); }
        File m = new File(game, ProfileManifest.TABLE);
        try (InputStream in = m.isFile() ? new FileInputStream(m) : null) { Files.write(new File(d, Kits.MANIFEST).toPath(), ProfileManifest.of(in, null)); }
    }

    /** A list the pack keeps of the .pnk kit it was built with (keepLists), else null */
    private static File ofPnk(File packDir, String name) { return packDir == null || "none".equals(PnkStore.builtWith(packDir)) ? null : Kits.kept(packDir, name); }

    /**
     * Resolves the prewarm seed: the seed kept in `&lt;pack&gt;/kit/seed.bin` by keepLists, else `seeds/vk_prewarm.bin`
     * from an installed `.pnk` kit, else the release kit's or APK asset's seed.
     */
    private static File seed(Context c, File dest, long installed, String titleId, File packDir, boolean pnkInstalled, boolean kept, File[] kit) throws IOException {
        File of = ofPnk(packDir, Kits.SEED);
        if (of != null && of.length() > 0) return of;
        if (pnkInstalled) {
            File fromPnk = PnkStore.extractSeed(c, titleId, new File(dest.getParentFile(), titleId + ".pnk.seed"));
            if (fromPnk != null && fromPnk.length() > 0) return fromPnk;
        }
        return kept ? Kits.kept(packDir, Kits.SEED) : kit != null ? kit[1] : asset(c, dest, installed, false);
    }

    /**
     * The game's pairs, made from its profile's tables in the APK's tools.zip (ProfilePairs) once per installed APK, as an asset is copied;
     * null in an APK without the packer's tools (-PnxPackEngine=fake). Empty when the profile has no pairs.
     */
    private static File pairs(Context c, File dest, long installed, String titleId, File packDir) throws IOException {
        File of = ofPnk(packDir, Kits.PAIRS);
        if (of != null) return of;
        if (Kits.remote()) {   // a remote APK's tools.zip has no tables: the pairs its build kept in the pack, else the cached build kit's
            File kept = Kits.kept(packDir, Kits.PAIRS);
            if (kept != null) return kept;
            File kit = Kits.kit(c, titleId);
            if (kit == null) return dest.length() > 0 ? dest : null;   // built by an app that carried the tables: the list it made is still here
            try (FileInputStream in = new FileInputStream(kit)) {
                return install(new ByteArrayInputStream(ProfilePairs.fromZip(in.getChannel(), 0, kit.length(), titleId)), dest, 0);
            } catch (IOException e) {
                return null;   // a damaged kit in the cache: the game starts without the preparing list (its next build downloads the kit again)
            }
        }
        if (installed > 0 && dest.isFile() && dest.lastModified() == installed) return dest;
        byte[] bytes;
        try (AssetFileDescriptor fd = c.getAssets().openFd(TOOLS); FileInputStream in = fd.createInputStream()) {
            bytes = ProfilePairs.fromZip(in.getChannel(), fd.getStartOffset(), fd.getLength(), titleId);
        } catch (FileNotFoundException notStored) {
            // build.gradle stores the zips (noCompress), so this is an APK without tools.zip, or one that compressed it
            try (InputStream in = c.getAssets().open(TOOLS)) {
                bytes = ProfilePairs.fromStream(in, titleId);
            } catch (FileNotFoundException none) {
                return null;
            }
        }
        return install(new ByteArrayInputStream(bytes), dest, installed);
    }

    /**
     * The game's recorded programs, made from its profile's pso_manifest.tsv in the APK's tools.zip (ProfileManifest) once per installed APK, as the pairs are;
     * null in an APK without the packer's tools. Empty when the profile has no manifest or no row of it maps to a program. A remote APK's tools.zip has no
     * tables: made from the cached build kit, else the list an earlier launch made is kept.
     */
    private static File manifest(Context c, File dest, long installed, String titleId, File packDir) throws IOException {
        File of = ofPnk(packDir, Kits.MANIFEST);
        if (of != null) return of;
        if (Kits.remote()) {
            File kit = Kits.kit(c, titleId);
            if (kit == null) return dest.length() > 0 ? dest : null;
            try (FileInputStream in = new FileInputStream(kit)) {
                return install(new ByteArrayInputStream(ProfileManifest.fromZip(in.getChannel(), 0, kit.length(), titleId)), dest, 0);
            } catch (IOException e) {
                return null;   // a damaged kit in the cache: the game starts without these programs
            }
        }
        if (installed > 0 && dest.isFile() && dest.lastModified() == installed) return dest;
        byte[] bytes;
        try (AssetFileDescriptor fd = c.getAssets().openFd(TOOLS); FileInputStream in = fd.createInputStream()) {
            bytes = ProfileManifest.fromZip(in.getChannel(), fd.getStartOffset(), fd.getLength(), titleId);
        } catch (FileNotFoundException notStored) {
            try (InputStream in = c.getAssets().open(TOOLS)) {
                bytes = ProfileManifest.fromStream(in, titleId);
            } catch (FileNotFoundException none) {
                return null;
            }
        }
        return install(new ByteArrayInputStream(bytes), dest, installed);
    }

    private static File install(InputStream in, File dest, long installed) throws IOException {
        File tmp = File.createTempFile(dest.getName(), ".tmp", dest.getParentFile());
        try {
            Files.copy(in, tmp.toPath(), StandardCopyOption.REPLACE_EXISTING);
            if (installed > 0) tmp.setLastModified(installed);   // On failure the next launch copies it again.
            Files.move(tmp.toPath(), dest.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            return dest;
        } finally {
            Files.deleteIfExists(tmp.toPath());
        }
    }
}
