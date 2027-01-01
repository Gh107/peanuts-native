package dev.peanuts.build;

import android.content.Context;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.zip.ZipFile;

/**
 * On-device storage and profile-index overlay for installed `.pnk` kits (`files/peanuts/pnk/<TITLE_ID>/`).
 * Pure Java (`File` + `InputStream`) in the core methods so JVM unit tests run without Android framework stubs.
 */
public final class PnkStore {
    private PnkStore() {}

    public static final long MAX_PNK_BYTES = 64L << 20;
    private static final String INSTALLED_META = ".installed.json";
    private static final String BASE_SUFFIX = ".pnk-base";   // games/<TITLE_ID>.pnk-base: the game's folder before a kit was placed over it (placeForPack)
    private static final int MIN_INDEX_COLUMNS = 58;
    private static final int CODE_COLUMN = 48;   // Kits.CODE_COLUMN (tests/test_pnk_importer.py holds them equal): this class compiles without Kits in its JVM test

    public static final class InstalledKit {
        public final String titleId;
        public final String id;
        public final String name;
        public final String version;
        public final String tier;
        public final int tierLevel;
        public final String signatureState;
        public final int engineBaseline;
        public final String compatStatus;
        public final String profileBinPath;
        public final long installedAtMs;
        public final String archiveSha256;
        public final String contentSha256;

        public InstalledKit(
                String titleId,
                String id,
                String name,
                String version,
                String tier,
                int tierLevel,
                String signatureState,
                int engineBaseline,
                String compatStatus,
                String profileBinPath,
                long installedAtMs) {
            this(titleId, id, name, version, tier, tierLevel, signatureState, engineBaseline,
                    compatStatus, profileBinPath, installedAtMs, null, null);
        }

        public InstalledKit(
                String titleId,
                String id,
                String name,
                String version,
                String tier,
                int tierLevel,
                String signatureState,
                int engineBaseline,
                String compatStatus,
                String profileBinPath,
                long installedAtMs,
                String archiveSha256,
                String contentSha256) {
            this.titleId = titleId;
            this.id = id;
            this.name = name;
            this.version = version;
            this.tier = tier;
            this.tierLevel = tierLevel;
            this.signatureState = signatureState;
            this.engineBaseline = engineBaseline;
            this.compatStatus = compatStatus;
            this.profileBinPath = profileBinPath;
            this.installedAtMs = installedAtMs;
            this.archiveSha256 = archiveSha256;
            this.contentSha256 = contentSha256;
        }
    }

    /** Optional hook invoked after {@link #remove(Context, String)} removes an installed kit. */
    public interface RemoveListener {
        void onRemoved(Context c, String titleId);
    }

    private static volatile RemoveListener removeListener;

    /** Registers (or clears with {@code null}) the listener invoked after {@link #remove(Context, String)}. */
    public static void setRemoveListener(RemoveListener listener) {
        removeListener = listener;
    }

    /** Returns `true` when `titleId` is 16 hexadecimal characters. */
    public static boolean isValidTitleId(String titleId) {
        if (titleId == null || titleId.length() != 16) return false;
        for (int i = 0; i < 16; i++) {
            char c = titleId.charAt(i);
            boolean hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
            if (!hex) return false;
        }
        return true;
    }

    /** Validates `titleId` and returns its uppercase 16-hex-digit canonical form. */
    public static String requireTitleId(String titleId) {
        if (!isValidTitleId(titleId)) {
            throw new IllegalArgumentException("Invalid title ID: " + titleId);
        }
        return titleId.toUpperCase(Locale.ROOT);
    }

    /** Rejects raw `.bin` / `.profile.bin` files so kit imports strictly accept `.pnk` archives. */
    public static boolean isRejectedRawProfileName(String displayName) {
        if (displayName == null) return false;
        return displayName.trim().toLowerCase(Locale.ROOT).endsWith(".bin");
    }

    /** Returns `true` when the display name ends with `.pnk`. */
    public static boolean isPnkFileName(String displayName) {
        if (displayName == null) return false;
        return displayName.trim().toLowerCase(Locale.ROOT).endsWith(".pnk");
    }

    /**
     * Copies `in` to `destFile` bounded by `maxBytes`, staging through a temporary sibling file
     * and cleaning up any partial or oversized artifact on failure.
     */
    public static File stageStream(InputStream in, File destFile, long maxBytes) throws IOException {
        Objects.requireNonNull(in, "in");
        Objects.requireNonNull(destFile, "destFile");
        if (maxBytes <= 0) {
            throw new IllegalArgumentException("maxBytes must be positive: " + maxBytes);
        }
        File parent = destFile.getParentFile();
        if (parent != null) {
            Files.createDirectories(parent.toPath());
        }
        File tmp = File.createTempFile("pnk-stage-", ".tmp", parent);
        boolean moved = false;
        try {
            long total = 0;
            byte[] buf = new byte[1 << 16];
            try (OutputStream out = new FileOutputStream(tmp)) {
                int n;
                while ((n = in.read(buf)) > 0) {
                    total += n;
                    if (total > maxBytes) {
                        throw new IOException("Kit file exceeds " + (maxBytes >> 20) + " MB limit.");
                    }
                    out.write(buf, 0, n);
                }
            }
            if (total == 0) {
                throw new IOException("Kit file is empty.");
            }
            moveReplacing(tmp, destFile);
            moved = true;
            return destFile;
        } catch (IOException | RuntimeException e) {
            deleteQuietly(destFile);
            throw e;
        } finally {
            if (!moved) {
                deleteQuietly(tmp);
            }
        }
    }

    /** Returns `<pnkRoot>/<TITLE_ID>` after validating `titleId` and confining the canonical path to `pnkRoot`. */
    public static File kitDir(File pnkRoot, String titleId) {
        Objects.requireNonNull(pnkRoot, "pnkRoot");
        String id = requireTitleId(titleId);
        File dir = new File(pnkRoot, id);
        try {
            String rootCanon = pnkRoot.getCanonicalPath();
            String dirCanon = dir.getCanonicalPath();
            String prefix = rootCanon.endsWith(File.separator) ? rootCanon : rootCanon + File.separator;
            if (!dirCanon.startsWith(prefix)) {
                throw new IllegalArgumentException("Kit directory escapes pnkRoot: " + dirCanon);
            }
        } catch (IOException e) {
            throw new IllegalArgumentException("Cannot resolve kit directory for " + id, e);
        }
        return dir;
    }

    /**
     * Installs a probed kit as the game's kit: the library unpacks it into a new folder beside the installed one, its `.installed.json` is written there, and
     * only then it takes the installed one's place. Any failure leaves the kit before as it was (or none), so an install either worked or says why it did not,
     * and an update never keeps a file the new kit dropped. The kit it replaced stays beside it until the next one (previous, goBack)
     */
    public static InstalledKit install(PnkImporter importer, PnkImporter.ProbeResult probe, File pnk, File pnkRoot, boolean allowTier2)
            throws PnkImporter.PnkException, IOException {
        String id = requireTitleId(probe.titleId);
        Files.createDirectories(pnkRoot.toPath());
        File dest = kitDir(pnkRoot, id);
        File fresh = confinedChild(pnkRoot, id + ".new"), old = confinedChild(pnkRoot, id + ".old");
        deleteQuietly(fresh);
        if (old.isDirectory() && !dest.exists()) moveReplacing(old, dest);   // a run that stopped between its two renames: the old folder is the kit
        deleteQuietly(old);
        boolean done = false;
        try {
            PnkImporter.InstallResult result = importer.installKit(probe, pnk, fresh, allowTier2);
            if (!id.equalsIgnoreCase(result.titleId)) throw new IOException("the kit installed is of another game (" + result.titleId + ")");
            for (String name : SHADER_TABLES) {
                if (new File(fresh, "profile/" + name).isFile())
                    throw new IOException("profile/" + name + ": place shader tables under shaders/<set>/");
            }
            File profile = new File(fresh, "profile/game.tsv");
            if (profile.isFile()) {
                String problem = gameTsvSyntax(Files.readAllBytes(profile.toPath()), id);
                if (problem != null) throw new IOException(problem);
            }
            String archiveSha = (pnk != null && pnk.isFile()) ? sha256File(pnk) : null;
            InstalledKit kit = writeMeta(fresh, id, probe, result, archiveSha);
            if (dest.exists()) moveReplacing(dest, old);
            moveReplacing(fresh, dest);
            done = true;
            InstalledKit before = readMeta(old, id);
            if (before != null && !java.util.Objects.equals(before.contentSha256, kit.contentSha256)) {
                File prev = confinedChild(pnkRoot, id + PREVIOUS);
                deleteQuietly(prev);
                try { moveReplacing(old, prev); }
                catch (IOException ignored) { }   // the new kit is in place: it only has nothing to go back to
            }
            return kit;
        } finally {
            if (!done && old.isDirectory() && !dest.exists()) moveReplacing(old, dest);
            deleteQuietly(fresh);
            deleteQuietly(old);
        }
    }

    /** Atomically records `.installed.json` metadata inside `<pnkRoot>/<TITLE_ID>/`. */
    public static InstalledKit recordInstall(
            File pnkRoot,
            PnkImporter.ProbeResult probe,
            PnkImporter.InstallResult result) throws IOException {
        Objects.requireNonNull(pnkRoot, "pnkRoot");
        Objects.requireNonNull(probe, "probe");
        Objects.requireNonNull(result, "result");
        String id = requireTitleId(result.titleId != null ? result.titleId : probe.titleId);
        File dir = kitDir(pnkRoot, id);
        Files.createDirectories(dir.toPath());
        return writeMeta(dir, id, probe, result, null);
    }

    /** SHA-256 (hex) over the kit folder's files, each as its path, NUL, its bytes, in path order; `.installed.json` left out */
    static String contentDigest(File dir) throws IOException {
        List<File> files = new ArrayList<>();
        collectFiles(dir, files);
        files.sort(Comparator.comparing(f -> rel(dir, f)));
        try {
            java.security.MessageDigest md = java.security.MessageDigest.getInstance("SHA-256");
            for (File f : files) {
                if (rel(dir, f).equals(INSTALLED_META)) continue;
                md.update(rel(dir, f).getBytes(StandardCharsets.UTF_8));
                md.update((byte) 0);
                md.update(Files.readAllBytes(f.toPath()));
            }
            StringBuilder out = new StringBuilder(64);
            for (byte x : md.digest()) out.append(String.format(Locale.ROOT, "%02x", x));
            return out.toString();
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static void collectFiles(File dir, List<File> out) {
        File[] children = dir.listFiles();
        if (children == null) return;
        for (File c : children) {
            if (c.isDirectory()) collectFiles(c, out);
            else if (c.isFile()) out.add(c);
        }
    }

    private static String rel(File dir, File f) { return dir.toPath().relativize(f.toPath()).toString().replace(File.separatorChar, '/'); }

    /** The pack's record of the .pnk kit it was built with (identity), written by the packer when it places or unplaces a kit (recordBuilt) */
    public static final String BUILT_WITH = "pnk.tsv";

    /**
     * Which .pnk kit a build of the game uses now: "<kit id> <version> <content SHA-256>", or "none". A pack built with another (recordBuilt, builtWith)
     * needs a build: a kit installed, updated or removed changes what the build places (Kits.fix, Ondevice)
     */
    public static String identity(File pnkRoot, String titleId) {
        InstalledKit meta = installedMeta(pnkRoot, titleId);
        if (meta == null) return "none";
        String digest = meta.contentSha256;
        return meta.id + " " + meta.version + " " + (digest == null ? "unknown" : digest);
    }

    /** The kit a pack was built with ("none": no kit, also a pack from before this record) */
    public static String builtWith(File pack) { return recorded(pack, "kit"); }

    /** Whether a PC built the pack with its .pnk kit (the record's row "made", "pc") */
    public static boolean madeOnPc(File pack) { return "pc".equals(recorded(pack, "made")); }

    /** A row of the pack's record (BUILT_WITH): "none" without one, "unknown" when it cannot be read */
    private static String recorded(File pack, String key) {
        File f = pack == null ? null : new File(pack, BUILT_WITH);
        if (f == null || !f.isFile()) return "none";
        try {
            for (String l : new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8).split("\n")) if (l.startsWith(key + "\t")) return l.substring(key.length() + 1).trim();
        } catch (IOException e) { return "unknown"; }
        return "none";
    }

    /** The kit sheet's line of the installed kit's version and the file's: an update, or the older file replacing it, or the same version again */
    public static String versionLine(String installed, String candidate) {
        int c = compareVersions(candidate, installed);
        return c < 0 ? "Installed version " + installed + ", replacing it with the older " + candidate + "."
                : c == 0 ? "Version " + installed + " is installed; this file replaces it."
                : "Installed version " + installed + " updating to " + candidate + ".";
    }

    /** Dotted versions compared number by number (1.0.10 after 1.0.9); what is no version comes before every one that is, as in pnk-crates */
    public static int compareVersions(String x, String y) {
        boolean a = x.matches("\\d+(\\.\\d+)*([-+].*)?"), b = y.matches("\\d+(\\.\\d+)*([-+].*)?");
        if (a != b) return a ? 1 : -1;
        String[] v = x.split("\\+", 2)[0].split("-", 2), w = y.split("\\+", 2)[0].split("-", 2);   // 1.1.0-rc.1 comes before 1.1.0, and what follows a + says nothing
        int c = compareParts(v[0], w[0]);
        return c != 0 ? c : v.length != w.length ? w.length - v.length : v.length == 1 ? 0 : compareParts(v[1], w[1]);
    }

    private static int compareParts(String x, String y) {
        String[] a = x.split("\\."), b = y.split("\\.");
        for (int i = 0; i < Math.max(a.length, b.length); i++) {
            String p = i < a.length ? a[i] : "0", q = i < b.length ? b[i] : "0";
            int c;
            try { c = Long.compare(Long.parseLong(p), Long.parseLong(q)); } catch (NumberFormatException e) { c = p.compareTo(q); }
            if (c != 0) return c;
        }
        return 0;
    }

    /** What the game's page, Home and the update question say of a pack built with another .pnk kit than the game has now (changedSince) */
    public static final String KIT_CHANGED = "The build kit changed: build the game again.";

    /** What a build records when it starts (recordBuilt): never an identity, so the pack needs a build until the build ends and records the kit it placed */
    public static String pending(String identity) { return "pending " + identity; }

    /**
     * Whether a build that is resumed (Retry) started with another kit than the one placed now: its pack's record is pending with another identity. The steps it
     * finished then used the other kit's tables, so they are made again; else the pack would mix two kits and its record would name only the second
     */
    public static boolean resumedWithOtherKit(String recorded, String identityNow) {
        return recorded != null && recorded.startsWith("pending ") && !recorded.substring("pending ".length()).equals(identityNow);
    }

    /** Records in the pack the kit its build uses (identity); no file for none, so a pack from before keeps meaning "built without a kit" */
    public static void recordBuilt(File pack, String identity) throws IOException {
        File f = new File(pack, BUILT_WITH);
        if ("none".equals(identity)) { Files.deleteIfExists(f.toPath()); return; }
        Files.createDirectories(pack.toPath());
        File tmp = File.createTempFile(".pnk-", ".tmp", pack);
        Files.write(tmp.toPath(), ("# the .pnk build kit this pack was built with (dev.peanuts.build.PnkStore.identity): id, version, content SHA-256\nkit\t" + identity + "\n").getBytes(StandardCharsets.UTF_8));
        moveReplacing(tmp, f);
    }

    /**
     * Whether the game's pack was built with another .pnk kit than the one installed now (or with one, and none is installed now, or the other way round).
     * A pack made on a PC (its record has the row "made", "pc") brings its kit's work with it: the device needs no kit, or may still have an older one
     */
    public static boolean changedSince(File pnkRoot, String titleId, File pack) {
        if (pack == null || !isValidTitleId(titleId)) return false;
        String was = builtWith(pack), now = identity(pnkRoot, titleId);
        return !was.equals(now) && !(madeOnPc(pack) && currentFromPc(was, now));
    }

    /** Whether a PC's build with the kit `was` is current on a device whose kit is `now` (both identity): the device has none, or an older version of the same kit */
    private static boolean currentFromPc(String was, String now) {
        String[] w = was.split(" "), n = now.split(" ");
        return w.length == 3 && ("none".equals(now) || n.length == 3 && w[0].equals(n[0]) && compareVersions(w[1], n[1]) > 0);
    }

    private static InstalledKit writeMeta(
            File dir,
            String id,
            PnkImporter.ProbeResult probe,
            PnkImporter.InstallResult result,
            String archiveSha256) throws IOException {
        String profileBin = result.profileBinPath == null ? null : "profile/profile.bin";   // relative: the library named the folder it unpacked into
        long now = System.currentTimeMillis();
        String contentSha256 = contentDigest(dir);

        JSONObject obj = new JSONObject();
        try {
            obj.put("title_id", id);
            obj.put("id", result.id != null ? result.id : probe.id);
            obj.put("name", probe.name != null ? probe.name : id);
            obj.put("version", result.version != null ? result.version : probe.version);
            obj.put("tier", result.tier.wireName);
            obj.put("tier_level", result.tier.level);
            obj.put("signature_state", probe.signatureState);
            obj.put("engine_baseline", result.engineBaseline);
            obj.put("compat_status", probe.compatStatus != null ? probe.compatStatus : JSONObject.NULL);
            obj.put("profile_bin_path", profileBin != null ? profileBin : JSONObject.NULL);
            obj.put("installed_at_ms", now);
            obj.put("content_sha256", contentSha256);
            obj.put("archive_sha256", archiveSha256 != null ? archiveSha256 : JSONObject.NULL);
        } catch (JSONException e) {
            throw new IOException("Failed to serialize kit metadata", e);
        }

        File metaFile = new File(dir, INSTALLED_META);
        File tmp = File.createTempFile(".installed-", ".tmp", dir);
        boolean moved = false;
        try {
            Files.write(tmp.toPath(), obj.toString().getBytes(StandardCharsets.UTF_8));
            moveReplacing(tmp, metaFile);
            moved = true;
        } finally {
            if (!moved) {
                deleteQuietly(tmp);
            }
        }

        return new InstalledKit(
                id,
                result.id != null ? result.id : probe.id,
                probe.name != null ? probe.name : id,
                result.version != null ? result.version : probe.version,
                result.tier.wireName,
                result.tier.level,
                probe.signatureState,
                result.engineBaseline,
                probe.compatStatus,
                profileBin,
                now,
                archiveSha256,
                contentSha256);
    }

    private static final String PREVIOUS = ".prev";

    /** The kit the installed one replaced, or null: goBack makes it the game's kit again */
    public static InstalledKit previous(File pnkRoot, String titleId) {
        if (pnkRoot == null || installedMeta(pnkRoot, titleId) == null) return null;
        String id = requireTitleId(titleId);
        try { return readMeta(confinedChild(pnkRoot, id + PREVIOUS), id); }
        catch (IOException e) { return null; }
    }

    /** Changes the game's kit back to the one before it, which then is the kit to go back to; the kit in use now, or null when there is none before it */
    public static InstalledKit goBack(File pnkRoot, String titleId) throws IOException {
        if (previous(pnkRoot, titleId) == null) return null;
        String id = requireTitleId(titleId);
        File dest = kitDir(pnkRoot, id), prev = confinedChild(pnkRoot, id + PREVIOUS), old = confinedChild(pnkRoot, id + ".old");
        deleteQuietly(old);
        moveReplacing(dest, old);
        try { moveReplacing(prev, dest); }
        catch (IOException e) { moveReplacing(old, dest); throw e; }
        moveReplacing(old, prev);
        return installedMeta(pnkRoot, id);
    }

    /** Reads `.installed.json` for `titleId`, returning `null` if absent, invalid, or corrupt. */
    public static InstalledKit installedMeta(File pnkRoot, String titleId) {
        if (pnkRoot == null || !isValidTitleId(titleId)) return null;
        String id = requireTitleId(titleId);
        File dir;
        try {
            dir = kitDir(pnkRoot, id);
        } catch (IllegalArgumentException e) {
            return null;
        }
        return readMeta(dir, id);
    }

    private static InstalledKit readMeta(File dir, String id) {
        File metaFile = new File(dir, INSTALLED_META);
        if (!metaFile.isFile()) return null;
        try {
            String raw = new String(Files.readAllBytes(metaFile.toPath()), StandardCharsets.UTF_8);
            JSONObject obj = new JSONObject(raw);
            String recordedId = optNullable(obj, "title_id");
            if (recordedId == null || !id.equalsIgnoreCase(recordedId)) return null;
            String kitId = optNullable(obj, "id");
            String name = optNullable(obj, "name");
            String version = optNullable(obj, "version");
            String tier = optNullable(obj, "tier");
            if (kitId == null || version == null || tier == null) return null;
            return new InstalledKit(
                    id,
                    kitId,
                    name != null ? name : id,
                    version,
                    tier,
                    obj.optInt("tier_level", 2),
                    obj.optString("signature_state", "unsigned"),
                    obj.optInt("engine_baseline", 0),
                    optNullable(obj, "compat_status"),
                    optNullable(obj, "profile_bin_path"),
                    obj.optLong("installed_at_ms", 0L),
                    optNullable(obj, "archive_sha256"),
                    optNullable(obj, "content_sha256"));
        } catch (Exception e) {
            return null;
        }
    }

    /** Lists all valid installed `.pnk` kits under `pnkRoot`, sorted by uppercase title ID. */
    public static List<InstalledKit> listInstalled(File pnkRoot) {
        if (pnkRoot == null || !pnkRoot.isDirectory()) return Collections.emptyList();
        File[] children = pnkRoot.listFiles(File::isDirectory);
        if (children == null || children.length == 0) return Collections.emptyList();
        List<InstalledKit> out = new ArrayList<>();
        for (File child : children) {
            if (!isValidTitleId(child.getName())) continue;
            InstalledKit kit = installedMeta(pnkRoot, child.getName());
            if (kit != null) out.add(kit);
        }
        out.sort(Comparator.comparing(k -> k.titleId));
        return Collections.unmodifiableList(out);
    }

    /**
     * Resolves the installed compiled `profile.bin` inside `<pnkRoot>/<TITLE_ID>/` when `installedMeta` is valid
     * and the file exists and is readable inside that directory.
     */
    public static File profileBinOf(File pnkRoot, String titleId) {
        if (pnkRoot == null || !isValidTitleId(titleId)) return null;
        InstalledKit meta = installedMeta(pnkRoot, titleId);
        if (meta == null) return null;
        File dir = kitDir(pnkRoot, meta.titleId);
        if (meta.profileBinPath != null && !meta.profileBinPath.isEmpty()) {
            File f = new File(meta.profileBinPath);
            if (!f.isAbsolute()) {
                f = new File(dir, meta.profileBinPath);
            }
            if (isReadableInside(dir, f)) return f;
        }
        File nested = new File(dir, "profile/profile.bin");
        if (isReadableInside(dir, nested)) return nested;
        File flat = new File(dir, "profile.bin");
        if (isReadableInside(dir, flat)) return flat;
        return null;
    }

    /**
     * Copies `seeds/vk_prewarm.bin` from the installed `.pnk` kit directory into `dest`, using a small
     * sidecar key (content SHA-256, source length, and mtime) to avoid redundant copies. Removes any
     * stale `dest` and sidecar and returns `null` when the kit is missing or lacks a non-empty seed.
     */
    public static File extractSeed(File pnkRoot, String titleId, File dest) throws IOException {
        if (pnkRoot == null || dest == null || !isValidTitleId(titleId)) return null;
        File parent = dest.getAbsoluteFile().getParentFile();
        File sidecar = new File(parent, dest.getName() + ".key");
        InstalledKit meta = installedMeta(pnkRoot, titleId);
        if (meta == null) {
            deleteQuietly(dest);
            deleteQuietly(sidecar);
            return null;
        }
        File dir = kitDir(pnkRoot, meta.titleId);
        File src = firstReadableInside(dir, new File(dir, "seeds/vk_prewarm.bin"));
        if (src == null) {
            deleteQuietly(dest);
            deleteQuietly(sidecar);
            return null;
        }
        String key = (meta.contentSha256 != null && !meta.contentSha256.isEmpty() ? meta.contentSha256 : "no-sha")
                + ":" + src.length() + ":" + src.lastModified();
        if (dest.isFile() && dest.length() == src.length() && sidecar.isFile()) {
            try {
                String cached = new String(Files.readAllBytes(sidecar.toPath()), StandardCharsets.UTF_8);
                if (key.equals(cached)) return dest;
            } catch (IOException ignored) { }
        }
        if (parent != null) Files.createDirectories(parent.toPath());
        File tmp = File.createTempFile(dest.getName(), ".tmp", parent);
        boolean moved = false;
        try {
            try (InputStream in = new FileInputStream(src)) {
                Files.copy(in, tmp.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
            moveReplacing(tmp, dest);
            moved = true;
        } finally {
            if (!moved) deleteQuietly(tmp);
        }
        File keyTmp = File.createTempFile(sidecar.getName(), ".tmp", parent);
        boolean keyMoved = false;
        try {
            Files.write(keyTmp.toPath(), key.getBytes(StandardCharsets.UTF_8));
            moveReplacing(keyTmp, sidecar);
            keyMoved = true;
        } finally {
            if (!keyMoved) deleteQuietly(keyTmp);
        }
        return dest;
    }

    /** Removes `<pnkRoot>/<TITLE_ID>` and all contents. */
    public static boolean remove(File pnkRoot, String titleId) {
        if (pnkRoot == null || !isValidTitleId(titleId)) return false;
        File dir = kitDir(pnkRoot, titleId);
        if (!dir.exists()) return false;
        deleteQuietly(dir);
        deleteQuietly(new File(pnkRoot, requireTitleId(titleId) + PREVIOUS));
        return !dir.exists();
    }

    /**
     * Whether `file` is a compiled profile rather than a kit: the host's profile.bin (DM_PROFILE_MAGIC 0x504e5052 "PNPR", stored little-endian: "RPNP",
     * engine/peanuts/profile/profile_rt.h) or a kit's compiled one (pnk-profile's "PNKPROF\x01"). Such a file is refused at import: only a .pnk is taken
     */
    public static boolean isRawProfileMagic(File file) {
        if (file == null || !file.isFile() || file.length() < 4) return false;
        byte[] head = new byte[8];
        int off = 0;
        try (InputStream in = new FileInputStream(file)) {
            for (int r; off < head.length && (r = in.read(head, off, head.length - off)) > 0; ) off += r;
        } catch (IOException | RuntimeException e) {
            return false;
        }
        String s = new String(head, 0, off, StandardCharsets.ISO_8859_1);
        return s.startsWith("RPNP") || s.equals("PNKPROF\u0001");
    }

    /**
     * Returns `true` when `file` starts with ZIP local-header magic (`PK\\x03\\x04`) and contains
     * a `kit.toml` entry in its archive directory stream. Inspects entry headers only.
     */
    public static boolean isPnkArchive(File file) {
        if (file == null || !file.isFile() || file.length() < 4) return false;
        byte[] head = new byte[4];
        try (InputStream in = new FileInputStream(file)) {
            int off = 0;
            while (off < 4) {
                int r = in.read(head, off, 4 - off);
                if (r < 0) return false;
                off += r;
            }
        } catch (IOException | RuntimeException e) {
            return false;
        }
        if (head[0] != 0x50 || head[1] != 0x4B || head[2] != 0x03 || head[3] != 0x04) {
            return false;
        }
        try (ZipFile zip = new ZipFile(file)) {
            return zip.getEntry("kit.toml") != null;
        } catch (IOException | RuntimeException e) {
            return false;
        }
    }

    /**
     * Extracts `Profile.parse()` column 4 (`builds`) from `<kitDir>/profile/game.tsv` or `<kitDir>/game.tsv`,
     * matching `app/build.gradle`'s `<ver> [@<disp>] <mod>=<id>...` semicolon-separated format.
     */
    public static String buildsColumnOf(File kitDir) {
        if (kitDir == null || !kitDir.isDirectory()) return "";
        File gameTsv = firstReadableInside(kitDir, new File(kitDir, "profile/game.tsv"));
        if (gameTsv == null) return "";
        try {
            String text = new String(Files.readAllBytes(gameTsv.toPath()), StandardCharsets.UTF_8);
            List<String> rows = new ArrayList<>();
            Pattern digits = Pattern.compile("\\d+");
            for (String rawLine : text.split("\n", -1)) {
                String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
                String trimmed = line.trim();
                if (trimmed.isEmpty() || trimmed.startsWith("#")) continue;
                String[] cols = line.split("\t", -1);
                if (cols.length < 4 || !"build".equals(cols[0].trim())) continue;
                Matcher vm = digits.matcher(cols[1].trim());
                if (!vm.find()) continue;
                String verDigits = vm.group();
                StringBuilder entry = new StringBuilder(verDigits);
                String disp = cols[2].trim();
                if (disp.matches("\\d+(\\.\\d+)+")) {
                    entry.append(" @").append(sanitizeBuildToken(disp));
                }
                int mods = 0;
                for (int i = 3; i < cols.length; i++) {
                    String tok = sanitizeBuildToken(cols[i]);
                    if (!tok.isEmpty()) {
                        entry.append(' ').append(tok);
                        mods++;
                    }
                }
                if (mods > 0) {
                    rows.add(entry.toString());
                }
            }
            return String.join(";", rows);
        } catch (IOException | RuntimeException e) {
            return "";
        }
    }

    /** What a kit that is not signed is refused for when it brings patch tables other than the app's own (Kits.tablesProblem, the #2063 rule) */
    public static final String UNSIGNED_PATCHES = "it is not signed and changes the game's code patches (patches.tsv): only a signed kit may change them";

    /**
     * Why a kit of this tier cannot bring these patch tables, or null: a signed kit (tier 0 or 1) may; a kit that is not signed (tier 2, every kit while the
     * app trusts no key) only the app's own patches.tsv byte for byte, or none. kitPatches: the kit's profile/patches.tsv, null when it has none; ownSha256:
     * the SHA-256 (hex) of the app's own patches.tsv of the game, "" when the app has none. Rows of patches.tsv are written into the game's code
     */
    public static String patchesProblem(int tierLevel, byte[] kitPatches, String ownSha256) {
        if (kitPatches == null || tierLevel < 2) return null;
        if (ownSha256 == null || ownSha256.isEmpty()) return "it is not signed and brings code patches (patches.tsv) for a game this app has none for: only a signed kit may add them";
        return sha256Hex(kitPatches).equals(ownSha256) ? null : UNSIGNED_PATCHES;
    }

    /**
     * The game.tsv keys whose rows change the game's code or write into its memory, which only a signed kit may change (the #2063 rule of patches.tsv, for
     * game.tsv): the rows the rewriter reads besides the build rows (Kits.KEYED_ROWS: fps_decouple, variant, variant_romfs), the rows the host writes into the
     * code from the index (Kits.WRITES_KEYS, and the older names fps_plan and fps_memory), and the rows the host's profile.bin carries as addresses or code words
     * (gen_runtime_profile.py: window_fn, fps_steps, drs_ctl; code_word; option_patch; fpslocker and fps_lock, which feeds its column; fps_step_elapsed; aspect;
     * skip_layers; cheats), and the game's arguments and environment. One list: Kits.WRITES_KEYS and KEYED_ROWS are held to it
     * by tests/test_pnk_importer.py. build rows are not in it: they name a game version, and a kit for a game the app lacks needs them
     */
    public static final List<String> CODE_KEYS = Collections.unmodifiableList(Arrays.asList(
            "fps_decouple", "variant", "variant_romfs",
            "fpslocker_plan", "fps_plan", "fps_plan_120", "aspect_plan", "ue_malloc", "drs_floor",
            "fpslocker", "fps_memory", "fps_lock", "fps_step_elapsed", "aspect", "skip_layers", "window_fn", "fps_steps", "drs_ctl", "code_word", "option_patch", "cheats",
            // and what the game is started with: its arguments and environment, which turn host switches on and off (not code, but no unsigned kit's to set)
            "game_args", "game_env", "fastboot_env"));

    /**
     * Why a kit's game.tsv cannot be placed, or null: it must be UTF-8 text without NUL, every row a key and its values, a title_id or program_id row of this
     * game only (the checks of an unsigned build kit, Kits.unsignedInfo); and a kit that is not signed (tier 2) must have the base's rows of every CODE_KEYS key,
     * cells compared stripped. base: the game.tsv the game's folder has without the kit (the APK's or its build kit's), null when there is none
     */
    public static String gameTsvProblem(int tierLevel, byte[] kitGameTsv, byte[] base, String titleId) {
        if (kitGameTsv == null) return null;
        String problem = gameTsvSyntax(kitGameTsv, titleId);
        if (problem != null) return problem;
        if (tierLevel < 2) return null;
        Map<String, List<String>> mine = codeRows(kitGameTsv), theirs = codeRows(base);
        for (String key : CODE_KEYS)
            // a kit without the app's code_word rows is fine: every start takes them from the app (GenericProfile.appWords)
            if (!(key.equals("code_word") && !mine.containsKey(key)) && !mine.getOrDefault(key, Collections.emptyList()).equals(theirs.getOrDefault(key, Collections.emptyList())))
                return "it is not signed and changes the game's " + key + " rows in game.tsv, which change the game's code or write into its memory: only a signed kit may change them";
        return null;
    }

    private static String gameTsvSyntax(byte[] kitGameTsv, String titleId) {
        String id = requireTitleId(titleId), text;
        try {
            text = StandardCharsets.UTF_8.newDecoder().onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
                    .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT).decode(java.nio.ByteBuffer.wrap(kitGameTsv)).toString();
        } catch (java.nio.charset.CharacterCodingException e) { return "its game.tsv is not UTF-8 text"; }
        for (int i = 0; i < text.length(); i++) {   // games/game.py and patch_nso.py read lines with splitlines(), which also ends one at these
            char ch = text.charAt(i);
            boolean crlf = ch == '\r' && i + 1 < text.length() && text.charAt(i + 1) == '\n';
            if (ch < 0x20 && ch != '\t' && ch != '\n' && !crlf || ch == 0x7f || ch == 0x85 || ch == 0x2028 || ch == 0x2029)
                return String.format(Locale.ROOT, "its game.tsv has a control character (U+%04X) that would end a line for the packer", (int) ch);
        }
        int n = 0;
        Set<String> guestRows = new HashSet<>();
        for (String l : text.split("\n", -1)) {
            n++;
            String line = l.endsWith("\r") ? l.substring(0, l.length() - 1) : l;
            if (line.trim().isEmpty() || line.trim().startsWith("#")) continue;
            String key = line.split("\t", -1)[0].trim();
            if (!key.matches("[a-z][a-z0-9_]*")) return "its game.tsv has a row that is not a key and its values (line " + n + ")";
            String value = line.indexOf('\t') < 0 ? "" : line.substring(line.indexOf('\t') + 1).trim();
            if (key.equals("guest_spirv") || key.equals("guest_vulkan")) {
                List<String[]> rows = Collections.singletonList(line.split("\t", -1));
                String guest = key.equals("guest_spirv") ? formatGuestVulkan(rows, null) : formatGuestVulkan(null, rows);
                if (guest == null || !guestRows.add(key)) return "game.tsv:" + n + ": invalid or repeated " + key;
            }
            String bare = value.regionMatches(true, 0, "0x", 0, 2) ? value.substring(2) : value;
            if ((key.equals("title_id") || key.equals("program_id")) && !bare.equalsIgnoreCase(id)) return "its game.tsv is of another game (" + key + " " + value + ")";
        }
        return null;
    }

    /** game.tsv's rows of each CODE_KEYS key, cells stripped, in file order */
    private static Map<String, List<String>> codeRows(byte[] gameTsv) {
        Map<String, List<String>> out = new java.util.HashMap<>();
        if (gameTsv == null) return out;
        for (String l : new String(gameTsv, StandardCharsets.UTF_8).split("\n")) {
            String[] c = l.split("\t", -1);
            for (int i = 0; i < c.length; i++) c[i] = c[i].trim();
            if (c.length > 0 && CODE_KEYS.contains(c[0])) out.computeIfAbsent(c[0], k -> new ArrayList<>()).add(String.join("\t", c));
        }
        return out;
    }

    /** A .pnk file's profile/game.tsv before it is installed, null when it has none */
    public static byte[] kitGameTsvOf(File pnk) throws IOException {
        byte[] out = null;
        try (ZipFile zip = new ZipFile(pnk)) {
            for (java.util.Enumeration<? extends java.util.zip.ZipEntry> en = zip.entries(); en.hasMoreElements(); ) {
                java.util.zip.ZipEntry e = en.nextElement();
                String n = e.getName();
                if (n.equals("profile/game.tsv")) {
                    try (InputStream in = zip.getInputStream(e)) { out = readAllBytes(in); }
                } else if (n.equals("game.tsv") || n.endsWith("/game.tsv")) {
                    throw new IOException("it holds a game.tsv outside its profile (" + n + ")");
                }
            }
        }
        return out;
    }

    /** The tables a kit's shader set may place (shaders/<set>/, at its top), the names shader_split.py and the shader tools write; anything else is not placed */
    static final Set<String> SHADER_TABLES = new HashSet<>(Arrays.asList(
            "shader_map.tsv", "shader_map.tsv.conflicts.tsv", "shader_facts.tsv", "shader_facts_manual.tsv", "shader_pairs.tsv", "shader_pairs_optional.tsv",
            "shader_files.tsv", "shader_seen.tsv", "shader_optional.tsv", "shader_edits.bin", "shader_edits_optional.bin", "shader_first.tsv", "pso_manifest.tsv", "pso_pairs.tsv",
            "pso_pairs_optional.tsv", "bf_want.tsv", "dual_want.tsv", "gl_capture.tsv", "vk_capture.tsv", "vk_delta.tsv", "geo_mesh.tsv"));
    /** The seeds a kit may place (seeds/, at its top): the Vulkan replay's prewarm seed */
    static final Set<String> SEEDS = new HashSet<>(Arrays.asList("vk_prewarm.bin"));

    /** A .pnk file's profile/patches.tsv before it is installed, null when it has none; a patches.tsv outside profile/ is refused (IOException) */
    public static byte[] kitPatchesOf(File pnk) throws IOException {
        byte[] kitPatches = null;
        try (ZipFile zip = new ZipFile(pnk)) {
            for (java.util.Enumeration<? extends java.util.zip.ZipEntry> en = zip.entries(); en.hasMoreElements(); ) {
                java.util.zip.ZipEntry e = en.nextElement();
                String n = e.getName();
                if (n.equals("profile/patches.tsv")) {
                    try (InputStream in = zip.getInputStream(e)) { kitPatches = readAllBytes(in); }
                } else if (n.equals("patches.tsv") || n.endsWith("/patches.tsv")) {
                    throw new IOException("it holds patch tables outside its profile (" + n + ")");
                }
            }
        }
        return kitPatches;
    }

    /**
     * Places an installed `.pnk` kit over `<repo>/games/<TITLE_ID>/` for the packer: its profile's game.tsv and other tables, the tables of its one shader set
     * (`shaders/<set>/`) and its seeds, at their paths in the game's folder. The game's folder as the APK (or its build kit) had it is kept beside, as
     * `<TITLE_ID>.pnk-base`, and every placing starts from it, so a kit update that drops a file drops it here too, and unplace puts it back when the kit goes.
     * destFresh: the game's folder was just written from the APK's build kit (Kits.place), so it is the new base. No code: a kit with a `.py` file is refused,
     * the APK's own `.py` files stay, and a kit that is not signed may not change patches.tsv (patchesProblem). The kit's compiled profile.bin and its
     * `.toml` files are not placed: nothing in the packer or the host reads them
     */
    public static void placeForPack(File pnkRoot, File repo, String titleId, boolean destFresh) throws IOException {
        placeForPack(pnkRoot, repo, titleId, destFresh, null);
    }

    /**
     * placeForPack; appPatchesSha256: the SHA-256 of the app's own patches.tsv of the game when the game's folder has none to compare with (a remote APK's tools
     * hold none, and no build kit of the game was placed), "" when the app has none, null to go by the folder alone
     */
    public static void placeForPack(File pnkRoot, File repo, String titleId, boolean destFresh, String appPatchesSha256) throws IOException {
        placeForPack(pnkRoot, repo, titleId, destFresh, appPatchesSha256, null);
    }

    public static void placeForPack(File pnkRoot, File repo, String titleId) throws IOException {
        placeForPack(pnkRoot, repo, titleId, false, null, null);
    }

    public static void placeForPack(File pnkRoot, File repo, String titleId, String buildSelector) throws IOException {
        placeForPack(pnkRoot, repo, titleId, false, null, buildSelector);
    }

    public static void placeForPack(Context c, File repo, String titleId) throws IOException {
        placeForPack(dir(c), repo, titleId, false, null, null);
    }

    public static void placeForPack(Context c, File repo, String titleId, String buildSelector) throws IOException {
        placeForPack(dir(c), repo, titleId, false, null, buildSelector);
    }

    /**
     * Materializes an installed `.pnk` kit into `<repo>/games/<TITLE_ID>/` for the requested `buildSelector`
     * (display version, numeric dump version mapped via `game.tsv`, or `main` build ID / >=16-hex prefix).
     * Resolves `.pnk` v1 `shaders/` layouts from `kit.toml` (`base`, `base+<dir>`, `standalone:<dir>`).
     * Falls back to a single `shaders/<set>/` directory when `kit.toml` defines no `[builds]` table.
     */
    public static void placeForPack(File pnkRoot, File repo, String titleId, boolean destFresh, String appPatchesSha256, String buildSelector) throws IOException {
        Objects.requireNonNull(pnkRoot, "pnkRoot");
        Objects.requireNonNull(repo, "repo");
        String id = requireTitleId(titleId);
        InstalledKit meta = installedMeta(pnkRoot, id);
        if (meta == null) {
            throw new IOException("No installed .pnk kit metadata found for " + id);
        }
        File kit = kitDir(pnkRoot, id);
        if (!kit.isDirectory()) {
            throw new IOException("Installed .pnk kit directory is missing for " + id);
        }
        rejectPythonFiles(kit, kit);
        for (String n : new String[] {"game.tsv", "patches.tsv"})
            if (new File(kit, n).exists()) throw new IOException("The .pnk kit of " + id + " holds " + n + " outside its profile");

        File gamesRoot = new File(repo, "games");
        Files.createDirectories(gamesRoot.toPath());
        File dest = confinedChild(gamesRoot, id);
        File base = confinedChild(gamesRoot, id + BASE_SUFFIX);
        File tmp = confinedChild(gamesRoot, id + ".pnk.tmp");
        File backup = confinedChild(gamesRoot, id + ".pnk.bak");
        deleteQuietly(tmp);
        if (backup.isDirectory() && !dest.exists()) moveReplacing(backup, dest);   // a run that stopped between its two moves: the backup is the folder
        deleteQuietly(backup);
        boolean newBase = destFresh || !base.isDirectory();   // the folder as it is now is the one before any kit placed over it
        // the checks, before anything is written: the app's own patch tables are the base's
        File baseNow = newBase ? dest : base;
        File kitPatches = new File(kit, "profile/patches.tsv");
        if (kitPatches.isFile()) {
            File own = new File(baseNow, "patches.tsv");
            String ownSha = own.isFile() ? sha256Hex(Files.readAllBytes(own.toPath())) : appPatchesSha256 != null ? appPatchesSha256 : "";
            String why = patchesProblem(meta.tierLevel, Files.readAllBytes(kitPatches.toPath()), ownSha);
            if (why != null) throw new IOException("The .pnk kit of " + id + " was not used: " + why + ".");
        }
        File kitGame = new File(kit, "profile/game.tsv"), baseGame = new File(baseNow, "game.tsv");
        String gameWhy = gameTsvProblem(meta.tierLevel, kitGame.isFile() ? Files.readAllBytes(kitGame.toPath()) : null,
                baseGame.isFile() ? Files.readAllBytes(baseGame.toPath()) : null, id);
        if (gameWhy != null) throw new IOException("The .pnk kit of " + id + " was not used: " + gameWhy + ".");

        File srcGameTsv = firstReadableInside(kit, kitGame);   // the file checked above, and no other
        List<File> shaderDirs = shaderDirs(kit, id, srcGameTsv, buildSelector);

        if (newBase) {
            File baseTmp = confinedChild(gamesRoot, id + BASE_SUFFIX + ".tmp");
            deleteQuietly(baseTmp);
            Files.createDirectories(baseTmp.toPath());
            if (dest.isDirectory()) copyExistingBaseDir(dest, baseTmp);
            deleteQuietly(base);
            moveReplacing(baseTmp, base);
        }
        Files.createDirectories(tmp.toPath());

        boolean moved = false;
        try {
            copyExistingBaseDir(base, tmp);

            File outGameTsv = confinedChild(tmp, "game.tsv");
            if (srcGameTsv != null) {
                copyGameTsvEnsuringModules(srcGameTsv, outGameTsv);
            } else if (!outGameTsv.isFile()) {
                writeSynthesizedGameTsv(outGameTsv, meta);
            }

            // Deterministic layer order: shaders (base then overlay), seeds, profile (checked game.tsv/patches.tsv last).
            for (File shaderDir : shaderDirs) {
                copyNamed(kit, shaderDir, tmp, SHADER_TABLES);
                joinShaderMap(shaderDir, tmp);
            }
            copyNamed(kit, new File(kit, "seeds"), tmp, SEEDS);
            copyModule(kit, new File(kit, "profile"), tmp, true);
            if (meta.tierLevel < 2) copyCheats(kit, tmp);

            if (dest.exists()) {
                moveReplacing(dest, backup);
            }
            try {
                moveReplacing(tmp, dest);
                moved = true;
            } catch (IOException e) {
                if (backup.exists() && !dest.exists()) {
                    try {
                        moveReplacing(backup, dest);
                    } catch (IOException ignored) {
                    }
                }
                throw e;
            }
            deleteQuietly(backup);
        } finally {
            if (!moved) {
                deleteQuietly(tmp);
            }
        }
    }

    /** The folders of an installed kit whose shader tables a build of buildSelector takes, in their order (null: the kit's package version) */
    private static List<File> shaderDirs(File kit, String id, File gameTsv, String buildSelector) throws IOException {
        Map<String, BuildEntry> kitBuilds = parseKitBuilds(kit);
        if (!kitBuilds.isEmpty()) return resolveShaderDirs(kit, kitBuilds, gameTsv != null ? parseGameTsvMeta(gameTsv) : null, buildSelector);
        File[] sets = new File(kit, "shaders").listFiles(File::isDirectory);
        if (sets != null && sets.length > 1) {
            throw new IOException("The .pnk kit of " + id + " has " + sets.length + " shader sets; this app takes a kit with one unless kit.toml declares [builds]");
        }
        return sets != null && sets.length == 1 ? Collections.singletonList(sets[0]) : Collections.emptyList();
    }

    /**
     * An installed kit's game.tsv and shader tables as a zip with games/&lt;TITLE_ID&gt;/ paths, the form Kits.tables hands out: the tables placeForPack gives the
     * packer. Kept in cacheDir as &lt;TITLE_ID&gt;-&lt;content&gt;.zip, one a game, so another kit or version never reads the one before
     */
    public static InputStream tables(File pnkRoot, File cacheDir, String titleId) throws IOException {
        String id = requireTitleId(titleId);
        InstalledKit meta = installedMeta(pnkRoot, id);
        File kit = kitDir(pnkRoot, id);
        if (meta == null || !kit.isDirectory()) throw new IOException("No installed .pnk kit found for " + id);
        Files.createDirectories(cacheDir.toPath());
        File out = new File(cacheDir, id + "-" + (meta.contentSha256 == null ? "unknown" : meta.contentSha256) + ".zip");
        if (meta.contentSha256 == null || !out.isFile()) {
            File work = Files.createTempDirectory(cacheDir.toPath(), id + ".").toFile(), tmp = File.createTempFile(id + ".", ".tmp", cacheDir);
            try {
                File gameTsv = firstReadableInside(kit, new File(kit, "profile/game.tsv"));
                for (File shaderDir : shaderDirs(kit, id, gameTsv, null)) {
                    copyNamed(kit, shaderDir, work, SHADER_TABLES);
                    joinShaderMap(shaderDir, work);
                }
                if (gameTsv != null) Files.copy(gameTsv.toPath(), new File(work, "game.tsv").toPath());
                try (java.util.zip.ZipOutputStream zip = new java.util.zip.ZipOutputStream(new java.io.BufferedOutputStream(Files.newOutputStream(tmp.toPath())))) {
                    zip.setLevel(java.util.zip.Deflater.BEST_SPEED);
                    File[] files = work.listFiles(File::isFile);
                    if (files == null) throw new IOException("Cannot list the tables of " + id);
                    Arrays.sort(files);
                    for (File f : files) {
                        zip.putNextEntry(new java.util.zip.ZipEntry("games/" + id + "/" + f.getName()));
                        Files.copy(f.toPath(), zip);
                        zip.closeEntry();
                    }
                }
                File[] before = cacheDir.listFiles((d, n) -> n.startsWith(id + "-") && n.endsWith(".zip"));
                moveReplacing(tmp, out);
                if (before != null) for (File f : before) if (!f.equals(out)) deleteQuietly(f);
            } finally {
                deleteQuietly(work);
                deleteQuietly(tmp);
            }
        }
        return new FileInputStream(out);
    }

    /**
     * A build of a game no `.pnk` kit is installed for (any more): the folder a kit was placed over goes back to its base (placeForPack), and the base goes.
     * destFresh: the folder was just written from the APK's build kit, so only the base goes. Nothing happens when no kit was ever placed
     */
    public static void unplace(File repo, String titleId, boolean destFresh) throws IOException {
        String id = requireTitleId(titleId);
        File gamesRoot = new File(repo, "games");
        File base = new File(gamesRoot, id + BASE_SUFFIX);
        if (!base.isDirectory()) return;
        if (!destFresh) {
            File dest = confinedChild(gamesRoot, id);
            File old = confinedChild(gamesRoot, id + ".pnk.bak");
            deleteQuietly(old);
            if (dest.exists()) moveReplacing(dest, old);
            moveReplacing(base, dest);
            deleteQuietly(old);
        }
        deleteQuietly(base);
    }

    /** Deletes a file or directory tree quietly without throwing. */
    public static void deleteQuietly(File file) {
        if (file == null || !file.exists()) return;
        File[] children = file.listFiles();
        if (children != null) {
            for (File child : children) {
                deleteQuietly(child);
            }
        }
        file.delete();
    }

    public static final String FIXES_ID = "fixes";

    public static final class Compat {
        /** "<kit id>@<version>=<the kit's compat folder>", the game's kit first, then the fixes kit */
        public final List<String> load = new ArrayList<>();
        /** [nxlaunch] lines: a kit's table that is not loaded, and why */
        public final List<String> notes = new ArrayList<>();

        /** DM_COMPAT_KITS's value, "" for none */
        public String env() { return String.join(";", load); }
    }

    /**
     * The compat/compat.tsv of the game's installed kit and of the fixes kit. Only a signed kit's table is loaded, as a build kit's patch tables are
     * (BUILD-KITS.md "Trust"): the game's kit with a verified signature (tier 0 or 1), the fixes kit official (tier 0); any other is left out with a line.
     */
    public static Compat compat(File pnkRoot, String titleId) {
        Compat out = new Compat();
        InstalledKit game = isValidTitleId(titleId) ? installedMeta(pnkRoot, titleId) : null;
        if (game != null) addCompat(out, pnkRoot, game, 1);
        for (InstalledKit k : listInstalled(pnkRoot)) {
            if (!isFixesKit(k) || (game != null && k.titleId.equals(game.titleId))) continue;
            addCompat(out, pnkRoot, k, 0);
            break;
        }
        return out;
    }

    public static boolean isFixesKit(InstalledKit k) {
        return k != null && (FIXES_ID.equals(k.id) || k.id.endsWith("/" + FIXES_ID));
    }

    private static void addCompat(Compat out, File pnkRoot, InstalledKit k, int maxTier) {
        File dir = new File(kitDir(pnkRoot, k.titleId), "compat");
        if (!isReadableInside(dir, new File(dir, "compat.tsv"))) return;
        String from = k.id + "@" + k.version;
        if (!from.matches("[^=;\\s]+") || dir.getAbsolutePath().contains(";")) {
            out.notes.add("[nxlaunch] compat " + from.replaceAll("\\s", "_") + ": its kit id or folder cannot be named in DM_COMPAT_KITS; its fix table is not loaded");
            return;
        }
        if (!"verified".equals(k.signatureState) || k.tierLevel > maxTier) {
            out.notes.add("[nxlaunch] compat " + from + ": not loaded, only a signed kit's fix table is (this kit: " + k.tier + ", signature " + k.signatureState
                    + (maxTier == 0 ? "; the fixes kit must be official" : "") + ")");
            return;
        }
        out.load.add(from + "=" + dir.getAbsolutePath());
    }

    public static Compat compat(Context c, String titleId) {
        return compat(dir(c), titleId);
    }

    /**
     * Overlays installed `.pnk` kits onto `apkTable`: installed kits supersede matching built-in rows
     * while preserving columns the kit does not define (including positive shader totals and `CODE_COLUMN`),
     * and populate safe metadata columns from `profile/game.tsv`. Code-writing columns are strictly gated
     * to verified Tier 0/1 kits. Rows rejected by `parses` keep the original APK row (or are skipped if new).
     */
    public static String overlayIndex(File pnkRoot, String apkTable) {
        return overlayIndex(pnkRoot, apkTable, row -> true);
    }

    public static String overlayIndex(File pnkRoot, String apkTable, java.util.function.Predicate<String> parses) {
        if (pnkRoot == null) return apkTable;
        List<InstalledKit> installed = listInstalled(pnkRoot);
        if (installed.isEmpty()) return apkTable;

        String base = apkTable == null ? "" : apkTable;
        Map<String, InstalledKit> byId = new LinkedHashMap<>();
        for (InstalledKit kit : installed) {
            byId.put(kit.titleId.toUpperCase(Locale.ROOT), kit);
        }

        int width = MIN_INDEX_COLUMNS;
        List<String> lines = new ArrayList<>();
        if (!base.isEmpty()) {
            for (String line : base.split("\n", -1)) {
                if (line.isEmpty()) continue;
                lines.add(line);
                String[] cols = line.split("\t", -1);
                if (cols.length >= 5 && isValidTitleId(cols[0])) {
                    width = Math.max(width, cols.length);
                }
            }
        }

        Set<String> superseded = new HashSet<>();
        StringBuilder out = new StringBuilder();
        for (String line : lines) {
            String[] cols = line.split("\t", -1);
            String finalLine = line;
            if (cols.length >= 5 && isValidTitleId(cols[0])) {
                String id = cols[0].toUpperCase(Locale.ROOT);
                InstalledKit kit = byId.get(id);
                if (kit != null) {
                    superseded.add(id);
                    String[] row = Arrays.copyOf(cols, width);
                    for (int i = cols.length; i < width; i++) row[i] = "";
                    applyKitToRow(row, kitDir(pnkRoot, kit.titleId), kit, true);
                    String candidate = String.join("\t", row);
                    if (parses.test(candidate)) {
                        finalLine = candidate;
                    }
                }
            }
            if (out.length() > 0) out.append('\n');
            out.append(finalLine);
        }

        for (InstalledKit kit : installed) {
            if (superseded.contains(kit.titleId.toUpperCase(Locale.ROOT))) continue;
            String[] row = new String[width];
            Arrays.fill(row, "");
            row[0] = kit.titleId;
            row[2] = "0";
            row[3] = "unknown";   // .pnk packs check freshness via pnk.tsv (PnkStore.changedSince); multi-set kits have no single fixed inputs digest
            applyKitToRow(row, kitDir(pnkRoot, kit.titleId), kit, false);
            row[CODE_COLUMN] = "";   // a kit carries no code (no patches.py): Kits.overlay's rule for the games a build kit adds
            String line = String.join("\t", row);
            if (!parses.test(line)) continue;   // a row the launcher's reader refuses (Kits.rowParses) would cost the whole table
            if (out.length() > 0) out.append('\n');
            out.append(line);
        }
        return out.toString();
    }

    private static void applyKitToRow(String[] row, File kitRoot, InstalledKit kit, boolean superseding) {
        String name = sanitizeField(kit.name, kit.titleId);
        row[1] = name;
        String builds = buildsColumnOf(kitRoot);
        if (!builds.isEmpty() || !superseding) {
            row[4] = builds;
        }
        if (!superseding || new File(kitRoot, "shaders").isDirectory()) {
            row[3] = "unknown";   // a .pnk kit carrying shader tables validates freshness via pnk.tsv (PnkStore.changedSince), not an APK-baked inputs digest
        }
        Map<String, List<String[]>> rows = parseGameTsvTableRows(firstReadableInside(kitRoot, new File(kitRoot, "profile/game.tsv")));
        String status = firstColVal(rows, "status");
        if (status != null && !status.isEmpty()) {
            row[6] = sanitizeField(status, "bring-up");
        } else if (!superseding || row[6].isEmpty()) {
            row[6] = "playable".equalsIgnoreCase(kit.compatStatus) ? "playable" : "bring-up";
        }
        // Safe metadata columns matching app/build.gradle nxProfiles wire formats verbatim.
        // scene_arg (DM_GAME_ARGS_ADD) and code/address columns remain gated to verified Tier 0/1 kits.
        String gpuTs = firstColVal(rows, "gpu_timestamps");
        if ("segment".equals(gpuTs) || "submission".equals(gpuTs)) row[11] = gpuTs;
        String fpsLimit = firstColVal(rows, "fps_limit");
        if (fpsLimit != null && fpsLimit.matches("[0-9]+")) row[15] = "0".equals(fpsLimit) ? "" : fpsLimit;
        if (rows.containsKey("dlss_standin")) row[16] = "1";
        if (rows.containsKey("fps_limit_present")) row[17] = "1";
        if (rows.containsKey("mesh_vegetation_cut")) row[19] = "1";
        if (anyCol1Equals(rows, "link_play", "1")) row[27] = "1";
        String fpsLimitMax = firstColVal(rows, "fps_limit_max");
        if ("60".equals(fpsLimitMax) || "90".equals(fpsLimitMax) || "120".equals(fpsLimitMax)) row[31] = fpsLimitMax;
        String fpsLimitMin = firstColVal(rows, "fps_limit_min");
        if ("20".equals(fpsLimitMin) || "30".equals(fpsLimitMin)) row[34] = fpsLimitMin;
        String fpsModes = formatFpsModes(rows.get("fps_modes"));
        if (fpsModes != null) row[35] = fpsModes;
        if (rows.containsKey("fps_owned_default")) row[38] = "1";
        String fpsTarget = firstColVal(rows, "fps_target");
        if (fpsTarget != null && fpsTarget.matches("[1-9][0-9]*")) row[41] = fpsTarget;
        if (rows.containsKey("thermal_cap")) row[43] = "1";
        String localPlay = joinTailSpace(rows.get("local_play"));
        if (localPlay != null) row[45] = localPlay;
        String threadTuning = formatThreadTuning(rows.get("android_thread_tuning"));
        if (threadTuning != null) row[46] = threadTuning;
        if (anyCol1Equals(rows, "op_mode", "handheld")) row[47] = "handheld";
        applyScreenMode(row, rows);
        if (anyCol1Equals(rows, "needs_firmware_fonts", "1")) row[53] = "1";
        String onlinePlay = joinTailSpace(rows.get("online_play"));
        if (onlinePlay != null && !(isLegacyNextendoOnly(onlinePlay) && hasNonLegacyOnlinePlay(row[56]))) {
            row[56] = onlinePlay;
        }

        String presets = formatPresets(rows);
        if (presets != null) row[22] = presets;
        String presetFrom = formatPresetFrom(rows.get("res_preset_from"), row[22]);
        if (presetFrom != null) row[26] = presetFrom;

        // Strictly gate code-writing and address-bearing columns (and derived flags from CODE_KEYS) to verified Tier 0/1 kits.
        boolean trusted = "verified".equals(kit.signatureState) && kit.tierLevel <= 1;
        String scenes = formatScenes(rows, trusted);
        if (scenes != null) row[21] = scenes;
        // Scale rows select DM_GRAPHICS_SCALE and DM_OPMODE. Only a verified kit may request a window patch.
        if (!rows.containsKey("window_fn")) {
            String scale = formatGraphicsScale(rows.get("graphics_scale"));
            if (scale != null) row[9] = scale;
        }
        if (trusted) {
            String guestVk = formatGuestVulkan(rows.get("guest_spirv"), rows.get("guest_vulkan"));
            if (guestVk != null) row[3] = guestVk;
            if (rows.containsKey("window_fn")) row[9] = "window";
            if (rows.containsKey("fps_decouple")) row[13] = "1";
            if (rows.containsKey("drs_ctl")) row[14] = "1";
            String skipLayers = formatSkipLayers(rows.get("skip_layers"));
            if (skipLayers != null) row[23] = skipLayers;
            String variants = formatVariants(rows.get("variant"));
            if (variants != null) row[25] = variants;
            String aspects = formatAspects(rows.get("aspect"));
            if (aspects != null) row[28] = aspects;
            if (rows.containsKey("cheats")) row[30] = "1";
            String fpsLocker = formatFpsLocker(rows.get("fpslocker"), rows.get("fps_memory"));
            if (fpsLocker != null) row[32] = fpsLocker;
            String fpsLockerPlan = formatFourColPlan(rows.get("fpslocker_plan"), rows.get("fps_plan"));
            if (fpsLockerPlan != null) row[33] = fpsLockerPlan;
            String fpsPlan120 = formatFourColPlan(rows.get("fps_plan_120"), null);
            if (fpsPlan120 != null) row[36] = fpsPlan120;
            if (rows.containsKey("fps_step_elapsed")) row[37] = anyCol1Equals(rows, "present_interval", "display") ? "60" : "1";   // build.gradle fpsClockOf
            if (anyCol1Equals(rows, "present_interval", "display")) row[57] = "1";   // beside fpslocker: Automatic's rates come from both
            String aspectPlan = formatAspectPlan(rows.get("aspect_plan"));
            if (aspectPlan != null) row[39] = aspectPlan;
            String ueMalloc = formatUeMalloc(rows.get("ue_malloc"));
            if (ueMalloc != null) row[49] = ueMalloc;
            String fpsLock = formatFpsLock(rows.get("fps_lock"));
            if (fpsLock != null) {
                row[54] = fpsLock;
                row[42] = formatFpsRates(rows.get("build"), rows.get("android_builds"), rows.get("fps_lock"));
            }
            String drsFloor = formatDrsFloor(rows.get("drs_floor"));
            if (drsFloor != null) row[55] = drsFloor;
            // a switch sets the game's environment and may write code words, which no unsigned kit may (CODE_KEYS: game_env, option_patch)
            String options = formatOptions(rows.get("option"), rows.get("option_patch"));
            if (options != null) {
                row[20] = options;
                row[44] = formatOptionGroups(rows.get("option_group"));
            }
        }
        // after the columns above: a recommend row counts only for a setting the game offers
        String recommend = formatRecommend(rows.get("recommend"), row);
        if (recommend != null) row[24] = recommend;
    }

    private static Map<String, List<String[]>> parseGameTsvTableRows(File gameTsv) {
        Map<String, List<String[]>> map = new LinkedHashMap<>();
        if (gameTsv == null) return map;
        try {
            String text = new String(Files.readAllBytes(gameTsv.toPath()), StandardCharsets.UTF_8);
            for (String rawLine : text.split("\n", -1)) {
                String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
                String trimmed = line.trim();
                if (trimmed.isEmpty() || trimmed.startsWith("#")) continue;
                String[] cols = line.split("\t", -1);
                String key = cols[0].trim();
                if (key.isEmpty()) continue;
                for (int i = 0; i < cols.length; i++) cols[i] = cols[i].trim();
                map.computeIfAbsent(key, k -> new ArrayList<>()).add(cols);
            }
        } catch (IOException | RuntimeException ignored) {
        }
        return map;
    }

    private static String firstColVal(Map<String, List<String[]>> rows, String key) {
        List<String[]> list = rows.get(key);
        if (list == null || list.isEmpty()) return null;
        String[] c = list.get(0);
        return c.length >= 2 && !c[1].isEmpty() ? c[1] : null;
    }

    private static boolean anyCol1Equals(Map<String, List<String[]>> rows, String key, String expected) {
        List<String[]> list = rows.get(key);
        if (list == null) return false;
        for (String[] c : list) {
            if (c.length >= 2 && expected.equals(c[1])) return true;
        }
        return false;
    }

    private static String joinTailSpace(List<String[]> list) {
        if (list == null || list.isEmpty() || list.get(0).length < 2) return null;
        String[] c = list.get(0);
        List<String> parts = new ArrayList<>();
        for (int i = 1; i < c.length; i++) {
            String s = c[i].replaceAll("[\\t\\n\\\\\"]", " ").trim();
            if (!s.isEmpty()) parts.add(s);
        }
        return parts.isEmpty() ? null : String.join(" ", parts);
    }

    private static boolean isLegacyNextendoOnly(String raw) {
        if (raw == null) return false;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || "0".equals(trimmed)) return false;
        for (String part : trimmed.split("\\s+")) {
            String tok = part.trim().toLowerCase(Locale.ROOT);
            if (tok.isEmpty() || "tested".equals(tok) || "untested".equals(tok) || "offered".equals(tok) || "maybe".equals(tok)) continue;
            int at = tok.indexOf('@');
            String head = at < 0 ? tok : tok.substring(0, at);
            int colon = head.indexOf(':');
            String id = colon < 0 ? head : head.substring(0, colon);
            if (!"nextendo".equals(id)) return false;
        }
        return true;
    }

    private static boolean hasNonLegacyOnlinePlay(String raw) {
        if (raw == null) return false;
        String trimmed = raw.trim();
        return !trimmed.isEmpty() && !"0".equals(trimmed) && !isLegacyNextendoOnly(trimmed);
    }

    private static void applyScreenMode(String[] row, Map<String, List<String[]>> rows) {
        List<String[]> unified = rows.get("screen_mode");
        if (unified != null && unified.size() == 1 && unified.get(0).length >= 2) {
            String[] c = unified.get(0);
            String mode = c[1];
            if ("free".equals(mode)) {
                row[50] = "1";
                row[51] = "";
            } else if ("always".equals(mode) || "low_ram".equals(mode)) {
                row[50] = "";
                row[51] = mode;
            } else if ("default".equals(mode)) {
                row[50] = "";
                row[51] = "";
            } else {
                return;
            }
            if (c.length >= 3) {
                List<String> note = new ArrayList<>();
                for (int i = 2; i < c.length; i++) {
                    String s = c[i].replaceAll("[\\t\\n\\\\\"]", " ").trim();
                    if (!s.isEmpty()) note.add(s);
                }
                if (!note.isEmpty()) row[52] = String.join(" ", note);
            }
            return;
        }
        if (anyCol1Equals(rows, "screen_mode_free", "1")) row[50] = "1";
        String hh = firstColVal(rows, "screen_mode_handheld");
        if ("always".equals(hh) || "low_ram".equals(hh)) row[51] = hh;
        String note = joinTailSpace(rows.get("screen_mode_note"));
        if (note != null) row[52] = note;
    }

    private static String formatGuestVulkan(List<String[]> spirvRows, List<String[]> vulkanRows) {
        if (spirvRows != null && !spirvRows.isEmpty()) {
            if (spirvRows.size() != 1) return null;
            String[] c = spirvRows.get(0);
            int len = c.length;
            while (len > 1 && c[len - 1].isEmpty()) len--;
            if (len != 5
                    || !c[1].matches("[0-9a-f]{32}")
                    || !c[2].matches("[0-9a-f]{1,8}")
                    || !c[3].matches("[1-9a-f][0-9a-f]{0,7}")
                    || !c[4].matches("[0-9a-f]{64}")) {
                return null;
            }
            return "spirv:" + c[1] + ":" + c[2] + ":" + c[3] + ":" + c[4];
        }
        if (vulkanRows != null && !vulkanRows.isEmpty()) {
            if (vulkanRows.size() != 1) return null;
            String[] c = vulkanRows.get(0);
            int len = c.length;
            while (len > 1 && c[len - 1].isEmpty()) len--;
            if (len != 2 || !c[1].matches("[0-9a-f]{32}")) return null;
            return "vulkan:" + c[1];
        }
        return null;
    }

    private static String formatGraphicsScale(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length < 4 || c[1].isEmpty() || c[2].isEmpty() || c[3].isEmpty()) return null;
            out.add(c[1] + "=" + c[2] + "/" + c[3]);
        }
        return out.isEmpty() ? null : "scale:" + String.join(",", out);
    }

    private static final Pattern REC_COND = Pattern.compile(
            "([A-Za-z0-9_.]+)(?:&(0[xX][0-9a-fA-F]+|[0-9]+))?(\\x21=|>=|<=|=|>|<)([0-9A-Za-z_.]+)");
    private static final Set<String> REC_FACTS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "gpu.vendor", "gpu.device", "driver.id", "driver.version", "vk.api")));
    private static final Set<String> REC_ON_OFF = Collections.unmodifiableSet(new HashSet<>(Arrays.asList("on", "off")));
    private static final Set<String> REC_UPSCALERS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "nearest", "bilinear", "fsr1", "native", "sgsr1")));
    private static final Set<String> REC_DLSS_UPSCALERS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "gsr2", "fsr1", "bilinear", "fsr3")));
    private static final Set<String> REC_LIMITED_CAPS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "60", "45", "40", "30", "20")));
    private static final Set<String> REC_UNLIMITED_CAPS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "own", "60", "30", "20", "15")));
    private static final Set<String> REC_DRS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "off", "80", "70", "60", "50", "40", "30")));

    private static boolean recFactAllowed(String fact) {
        if (REC_FACTS.contains(fact)) return true;
        return (fact.startsWith("feature.") && fact.length() > 8)
                || (fact.startsWith("ext.") && fact.length() > 4)
                || (fact.startsWith("limit.") && fact.length() > 6);
    }

    private static boolean recMatchValid(String match) {
        if ("any".equals(match)) return true;
        String[] conds = match.split(",", -1);
        if (conds.length == 0) return false;
        for (String cond : conds) {
            Matcher m = REC_COND.matcher(cond);
            if (!m.matches() || !recFactAllowed(m.group(1))) return false;
        }
        return true;
    }

    private static Set<String> firstPipeTokens(String col) {
        if (col == null || col.isEmpty()) return Collections.emptySet();
        Set<String> ids = new HashSet<>();
        for (String item : col.split(";")) {
            if (item.isEmpty()) continue;
            int bar = item.indexOf('|');
            String id = bar >= 0 ? item.substring(0, bar) : item;
            if (!id.isEmpty()) ids.add(id);
        }
        return ids;
    }

    private static boolean recSettingValid(String k, String v, int setSize, String[] row, Set<String> presets, Set<String> options) {
        if ("pso_async".equals(k)) return REC_ON_OFF.contains(v);
        if ("driver".equals(k)) {
            return setSize == 1 && ("system".equals(v) || v.matches("[1-9][0-9]*"));
        }
        if ("upscaler".equals(k)) {
            boolean dlss = "1".equals(row[16]);
            return (dlss ? REC_DLSS_UPSCALERS : REC_UPSCALERS).contains(v);
        }
        if ("hold60".equals(k)) return "1".equals(row[18]) && REC_ON_OFF.contains(v);
        if ("fps_cap".equals(k)) {
            boolean limited = "1".equals(row[13]) || !row[15].isEmpty() || "1".equals(row[17]);
            return (limited ? REC_LIMITED_CAPS : REC_UNLIMITED_CAPS).contains(v);
        }
        if ("drs".equals(k)) return "1".equals(row[14]) && REC_DRS.contains(v);
        if ("vegetation".equals(k)) return "1".equals(row[19]) && REC_ON_OFF.contains(v);
        if ("skip_layers".equals(k)) return !row[23].isEmpty() && REC_ON_OFF.contains(v);
        if ("res_preset".equals(k)) return presets.contains(v);
        if (k.startsWith("option.")) {
            return options.contains(k.substring(7)) && REC_ON_OFF.contains(v);
        }
        return false;
    }

    private static String formatRecommend(List<String[]> list, String[] row) {
        if (list == null || list.isEmpty()) return null;
        Set<String> presets = firstPipeTokens(row[22]);
        Set<String> options = firstPipeTokens(row[20]);
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length < 2) continue;
            List<String> words = new ArrayList<>();
            for (int i = 1; i < c.length; i++) {
                String trimmed = c[i].trim();
                if (trimmed.isEmpty()) continue;
                for (String w : trimmed.split("\\s+")) {
                    if (!w.isEmpty()) words.add(w);
                }
            }
            if (words.size() < 2) continue;
            String match = words.get(0);
            if (!recMatchValid(match)) continue;
            List<String> set = words.subList(1, words.size());
            boolean rowOk = true;
            for (String kv : set) {
                int eq = kv.indexOf('=');
                if (eq <= 0 || eq == kv.length() - 1) { rowOk = false; break; }
                String k = kv.substring(0, eq);
                String v = kv.substring(eq + 1);
                if (!recSettingValid(k, v, set.size(), row, presets, options)) { rowOk = false; break; }
            }
            if (rowOk) out.add(match + "|" + String.join(" ", set));
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static String optionText(String s) {
        return s.replaceAll("[\\t\\n\\\\\"]", " ").replaceAll("[;|]", ",").trim();
    }

    private static String joinRange(String[] cols, int start, String sep) {
        StringBuilder sb = new StringBuilder();
        for (int i = start; i < cols.length; i++) {
            String t = cols[i].trim();
            if (t.isEmpty()) continue;
            if (sb.length() > 0) sb.append(sep);
            sb.append(t);
        }
        return sb.toString();
    }

    /** Formats `scene_scale` (when `scene_scale_palette` is present) and trusted `scene_arg` rows matching `app/build.gradle` `sceneOf`. */
    private static String formatScenes(Map<String, List<String[]>> rows, boolean trusted) {
        List<String> out = new ArrayList<>();
        if (rows.containsKey("scene_scale_palette")) {
            List<String[]> scales = rows.get("scene_scale");
            if (scales != null) {
                for (String[] c : scales) {
                    if (c.length < 4) continue;
                    String name = c[1];
                    String scale = c[2];
                    String mode = c[3];
                    if (!name.matches("[A-Za-z0-9_-]+") || scale.isEmpty()
                            || (!"fixed".equals(mode) && !"floor".equals(mode))) {
                        continue;
                    }
                    String label = joinRange(c, 4, " ");
                    if (label.isEmpty()) label = name;
                    out.add(String.join("|", optionText(name), optionText(label), optionText(scale), mode));
                }
            }
        }
        if (trusted) {
            List<String[]> args = rows.get("scene_arg");
            if (args != null) {
                for (String[] c : args) {
                    if (c.length < 5) continue;
                    String name = c[1];
                    String scale = c[2];
                    if (!name.matches("[A-Za-z0-9_-]+")) continue;
                    String rawArg = c[3].replace("{s}", scale);
                    List<String> cleanedParts = new ArrayList<>();
                    for (String p : rawArg.trim().split("\\s+")) {
                        if (!p.isEmpty()) cleanedParts.add(p);
                    }
                    if (cleanedParts.isEmpty()) continue;
                    String argJoined = String.join(" ", cleanedParts);
                    if (!argJoined.startsWith("-")) continue;
                    String label = joinRange(c, 4, " ");
                    if (label.isEmpty()) label = name;
                    out.add(String.join("|", optionText(name), optionText(label), optionText(scale), "arg", optionText(argJoined)));
                }
            }
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    /** Formats `res_preset` rows paired with `scene_output` (and `scene_scale_palette` for `floor`/`fixed`) matching `app/build.gradle` `presetsOf`. */
    private static String formatPresets(Map<String, List<String[]>> rows) {
        List<String[]> presets = rows.get("res_preset");
        if (presets == null || presets.isEmpty()) return null;
        Map<String, String[]> outs = new LinkedHashMap<>();
        List<String[]> outRows = rows.get("scene_output");
        if (outRows != null) {
            for (String[] c : outRows) {
                if (c.length < 4 || c[1].isEmpty() || !c[2].matches("\\d+x\\d+")) continue;
                String[] wh = c[2].split("x", 2);
                outs.put(c[1], new String[] {wh[0], wh[1], c[3].isEmpty() ? "open" : c[3]});
            }
        }
        boolean hasPalette = rows.containsKey("scene_scale_palette");
        Pattern modePat = Pattern.compile("^(floor|fixed):(\\d+)$");
        List<String> out = new ArrayList<>();
        for (String[] c : presets) {
            if (c.length < 4) continue;
            String id = c[1];
            String win = c[2];
            String target = c[3];
            if (!id.matches("[A-Za-z0-9_-]+") || win.isEmpty()) continue;
            String mode;
            String height;
            if ("default".equals(target)) {
                mode = "default";
                height = "0";
            } else {
                Matcher m = modePat.matcher(target);
                if (!m.matches()) continue;
                mode = m.group(1);
                height = m.group(2);
            }
            String[] o = outs.get(win);
            if (!"default".equals(mode)) {
                if (!hasPalette || o == null) continue;
                int h, ow, oh;
                try {
                    h = Integer.parseInt(height);
                    ow = Integer.parseInt(o[0]);
                    oh = Integer.parseInt(o[1]);
                } catch (NumberFormatException e) {
                    continue;
                }
                if (h <= 0 || ow <= 0 || oh <= 0 || h > oh) continue;
            }
            String label = joinRange(c, 4, " ");
            if (label.isEmpty()) label = id;
            String outW = o != null ? o[0] : "0";
            String outH = o != null ? o[1] : "0";
            String status = o != null ? o[2] : "open";
            out.add(String.join("|", optionText(id), optionText(label), optionText(win), mode, height, outW, outH, optionText(status)));
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    /** Formats `res_preset_from` mappings against active preset IDs matching `app/build.gradle` `presetFromOf`. */
    private static String formatPresetFrom(List<String[]> list, String presetsCol) {
        if (list == null || list.isEmpty()) return null;
        Set<String> ids = firstPipeTokens(presetsCol);
        if (ids.isEmpty()) return null;
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length < 3) continue;
            String oldId = c[1];
            String newId = c[2];
            if (!oldId.matches("[A-Za-z0-9_-]+") || !ids.contains(newId) || ids.contains(oldId)) continue;
            out.add(oldId + "=" + newId);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    /** game.tsv option rows with their option_patch words, as app/build.gradle optionsOf writes them (Profile.parseOptions); a row games/game.py refuses is left out. */
    private static String formatOptions(List<String[]> list, List<String[]> patchRows) {
        if (list == null) return null;
        List<String> out = new ArrayList<>();
        Set<String> seen = new HashSet<>();
        for (String[] c : list) {
            if (c.length < 4 || !c[1].matches("[A-Za-z_][A-Za-z0-9_]*") || c[2].isEmpty() || c[3].isEmpty()) continue;
            String mode = "restart", implies = "", needs = "", group = "", value = "";
            boolean seenValue = false;
            boolean ok = true;
            for (int i = 4; i < c.length; i++) {
                for (String tok : c[i].split("\\s+")) {
                    if (tok.isEmpty()) continue;
                    if ("restart".equals(tok) || "live".equals(tok)) mode = tok;
                    else if (tok.matches("implies=[A-Za-z_][A-Za-z0-9_]*")) implies = tok.substring(8);
                    else if (tok.matches("needs=[A-Za-z0-9_]+")) needs = tok.substring(6);
                    else if (tok.matches("group=[a-z0-9_]+")) group = tok.substring(6);
                    else if (tok.startsWith("value=")) {
                        String v = tok.substring(6);
                        if (seenValue || !v.matches("[A-Za-z0-9._:/+-]{1,64}")) ok = false;
                        else { value = v; seenValue = true; }
                    }
                    else ok = false;
                }
            }
            List<String> patches = new ArrayList<>();
            if (patchRows != null) for (String[] p : patchRows) {
                if (p.length < 2 || !p[1].equals(c[1])) continue;
                if (p.length != 6 || !p[2].matches("[0-9a-f]{32}") || !p[3].matches("0x[0-9a-f]+") || !p[4].matches("[0-9a-f]{8}")
                        || !p[5].matches("[0-9a-f]{8}") || "live".equals(mode)) { ok = false; break; }
                patches.add(p[2] + ",m" + p[3] + "," + p[4] + "," + p[5]);
            }
            if (!ok || !seen.add(c[1])) continue;
            out.add(String.join("|", c[1], optionText(c[2]), optionText(c[3]), mode, implies, needs, String.join("~", patches))
                    + (group.isEmpty() ? "" : "|group=" + group)
                    + (value.isEmpty() || "1".equals(value) ? "" : "|value=" + value));
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    /** game.tsv option_group rows, as app/build.gradle optionGroupsOf writes them (Profile.parseOptionGroups). */
    private static String formatOptionGroups(List<String[]> list) {
        if (list == null) return "";
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length != 4 || !c[1].matches("[a-z0-9_]+") || c[2].isEmpty() || c[3].isEmpty()) continue;
            out.add(c[1] + "|" + optionText(c[2]) + "|" + optionText(c[3]));
        }
        return String.join(";", out);
    }

    private static String formatSkipLayers(List<String[]> list) {
        if (list == null || list.isEmpty() || list.get(0).length < 2) return null;
        List<String> out = new ArrayList<>();
        for (int i = 1; i < list.get(0).length; i++) {
            String t = list.get(0)[i].trim();
            if (!t.isEmpty()) out.add(t);
        }
        return out.isEmpty() ? null : String.join(",", out);
    }

    private static String formatVariants(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length < 2 || c[1].isEmpty()) continue;
            String label = (c.length > 3 && !c[3].isEmpty()) ? c[3] : c[1];
            out.add(c[1] + "=" + label.replaceAll("[\\t\\n\\\\\",;]", " ").trim());
        }
        return out.isEmpty() ? null : String.join(",", out);
    }

    private static String formatAspects(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length >= 2 && !c[1].isEmpty()) out.add(c[1]);
        }
        return out.isEmpty() ? null : String.join(",", out);
    }

    private static String formatThreadTuning(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length != 3) return null;
            if (!c[1].matches("[A-Za-z0-9][A-Za-z0-9._ -]*") || !c[2].matches("[0-9a-f]{32}")) return null;
            out.add(c[1] + "|" + c[2]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static String formatFpsModes(List<String[]> list) {
        if (list == null || list.size() != 1 || list.get(0).length != 2) return null;
        String val = list.get(0)[1];
        String[] parts = val.split(",");
        Set<String> allowed = new HashSet<>(Arrays.asList("20", "30", "40", "45", "60", "90", "120"));
        Set<String> seen = new HashSet<>();
        int prev = -1;
        for (String p : parts) {
            if (!allowed.contains(p) || !seen.add(p)) return null;
            int n = Integer.parseInt(p);
            if (n <= prev) return null;
            prev = n;
        }
        return seen.contains("60") ? val : null;
    }

    private static String formatUeMalloc(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        Set<String> layouts = new HashSet<>(Arrays.asList("UE5", "UE4_27", "UE5_6", "UE3", "UE4_20"));
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length != 7) return null;
            if (!c[1].matches("[0-9a-f]{32}") || !layouts.contains(c[2])) return null;
            if (!c[3].matches("0x[0-9a-f]{1,16}") || !c[4].matches("0x[0-9a-f]{1,16}")
                    || !c[5].matches("0x[0-9a-f]{1,16}") || !c[6].matches("0x[0-9a-f]{1,8}")) return null;
            out.add(c[1] + "," + c[2] + "," + c[3] + "," + c[4] + "," + c[5] + "," + c[6]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static String formatFpsLocker(List<String[]> primary, List<String[]> legacy) {
        List<String[]> combined = new ArrayList<>();
        if (primary != null) combined.addAll(primary);
        if (legacy != null) combined.addAll(legacy);
        if (combined.isEmpty()) return null;
        Set<String> kinds = new HashSet<>(Arrays.asList(
                "zero_i32", "target_f32", "frame_ms_f32", "frame_ms2_f32", "vsync_u32",
                "inverse_f32", "frame_scaled_f32", "target_scaled_f32", "time_ratio_f32",
                "flag_cap_u8", "target_i32", "zero_u16", "time_step_pair_f32", "constant_i32",
                "elapsed_fps_f32", "flag_cap_u32_gt", "step_ticks_u32", "target_offset_f32",
                "frame_offset_ms_f32", "vsync_index_u32", "vsync_floor_u32", "zero_u8"));
        List<String> out = new ArrayList<>();
        for (String[] c : combined) {
            if (c.length != 6 || !c[1].matches("[0-9a-f]{32}") || !kinds.contains(c[2])
                    || !c[3].matches("[@%]?0x[0-9a-f]+(/0x[0-9a-f]+){0,4}")
                    || !("1".equals(c[4]) || "2".equals(c[4]))) return null;
            out.add(c[1] + "," + c[2] + "," + c[3] + "," + c[4] + "," + c[5]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static String formatFourColPlan(List<String[]> primary, List<String[]> legacy) {
        List<String[]> combined = new ArrayList<>();
        if (primary != null) combined.addAll(primary);
        if (legacy != null) combined.addAll(legacy);
        if (combined.isEmpty()) return null;
        List<String> out = new ArrayList<>();
        for (String[] c : combined) {
            if (c.length != 5 || !c[1].matches("[0-9a-f]{32}")) return null;
            out.add(c[1] + "," + c[2] + "," + c[3] + "," + c[4]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static String formatAspectPlan(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        Set<String> kinds = new HashSet<>(Arrays.asList(
                "ratio_f32", "width_movz", "width_u32", "area_width_u32", "area_height_u32",
                "nop", "ratio_fmov", "ratio_movz", "ratio_movk"));
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length != 5 || !c[1].matches("[0-9a-f]{32}") || !kinds.contains(c[2])
                    || !c[3].matches("m0x[0-9a-f]+") || !c[4].matches("[0-9a-f]{8}")) return null;
            out.add(c[1] + "," + c[2] + "," + c[3] + "," + c[4]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static final Set<String> FPS_LOCK_VSYNC_KINDS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "vsyncs_i32", "min_vsyncs_i32", "extra_vsyncs_u8", "mode_u32", "ticks_u32",
            "interval_i32", "interval_mode_u32")));

    /**
     * Matches app/build.gradle fpsRatesOf: "40,45" when every Android build's main has at least one
     * non-vsync rate-kind fps_lock row (rt-horizon host_os/fps_lock.rs pn_hz_fps_lock_holds), empty otherwise.
     */
    private static String formatFpsRates(
            List<String[]> buildRows,
            List<String[]> androidBuildRows,
            List<String[]> lockRows) {
        if (buildRows == null || buildRows.isEmpty() || lockRows == null || lockRows.isEmpty()) return "";
        Set<String> only = new HashSet<>();
        if (androidBuildRows != null) {
            for (String[] c : androidBuildRows) {
                for (int i = 1; i < c.length; i++) {
                    for (String tok : c[i].split("\\s+")) {
                        if (!tok.isEmpty()) only.add(tok);
                    }
                }
            }
        }
        Set<String> rateBuilds = new HashSet<>();
        for (String[] c : lockRows) {
            if (c.length > 2 && !FPS_LOCK_VSYNC_KINDS.contains(c[2])) {
                rateBuilds.add(c[1]);
            }
        }
        if (rateBuilds.isEmpty()) return "";
        int mains = 0;
        for (String[] c : buildRows) {
            if (c.length < 4) continue;
            if (!only.isEmpty() && !only.contains(c[1])) continue;
            String mainId = null;
            for (int i = 3; i < c.length; i++) {
                for (String tok : c[i].split("\\s+")) {
                    if (tok.startsWith("main=") && tok.length() > 5) {
                        mainId = tok.substring(5);
                        break;
                    }
                }
                if (mainId != null) break;
            }
            if (mainId == null) continue;
            mains++;
            if (!rateBuilds.contains(mainId)) return "";
        }
        return mains > 0 ? "40,45" : "";
    }

    private static String formatFpsLock(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        Set<String> kinds = new HashSet<>(Arrays.asList(
                "fps_f32", "vsyncs_i32", "ms_f32", "fps_i32", "ticks_u32", "secs_f32",
                "mode_u32", "fps_f64", "min_vsyncs_i32", "extra_vsyncs_u8", "interval_i32",
                "interval_mode_u32"));
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length != 7 || !c[1].matches("[0-9a-f]{32}") || !kinds.contains(c[2])
                    || !c[3].matches("@0x[0-9a-f]+|0x[0-9a-f]+(/0x[0-9a-f]+){1,4}")
                    || !("1".equals(c[4]) || "2".equals(c[4]))
                    || !c[5].matches("[0-9]{1,10}")
                    || !c[6].matches("[A-Za-z0-9 ._/()'+:-]{1,47}")) return null;
            out.add(c[1] + "," + c[2] + "," + c[3] + "," + c[4] + "," + c[5] + "," + c[6]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    private static String formatDrsFloor(List<String[]> list) {
        if (list == null || list.isEmpty()) return null;
        Set<String> builds = new HashSet<>();
        List<String> out = new ArrayList<>();
        for (String[] c : list) {
            if (c.length != 6 || !c[1].matches("[0-9a-f]{32}") || !builds.add(c[1])
                    || !c[2].matches("@0x[0-9a-f]+") || !c[3].matches("0x[0-9a-f]{8}")
                    || !c[4].matches("@0x[0-9a-f]+=0x([0-9a-f]{8}|[0-9a-f]{16})(/@0x[0-9a-f]+=0x([0-9a-f]{8}|[0-9a-f]{16})){0,7}")
                    || !c[5].matches("[A-Za-z0-9 ._()'+:-]{1,47}")) return null;
            out.add(c[1] + "," + c[2] + "," + c[3] + "," + c[4] + "," + c[5]);
        }
        return out.isEmpty() ? null : String.join(";", out);
    }

    // ---- Context helper overloads ----

    public static File dir(Context c) {
        return new File(c.getFilesDir(), "peanuts/pnk");
    }

    public static File stagingDir(Context c) {
        return new File(c.getCacheDir(), "pnk-stage");
    }

    /** The shaders of an installed kit's largest shader set (the rows of its shader_map.tsv), 0 when it has none or cannot be read */
    static int shaderCount(File pnkRoot, String titleId) {
        int most = 0;
        try {
            File[] sets = new File(kitDir(pnkRoot, titleId), "shaders").listFiles(File::isDirectory);
            if (sets == null) return 0;
            for (File set : sets) {
                File map = new File(set, "shader_map.tsv");
                if (!map.isFile()) continue;
                int n = 0;
                try (java.io.BufferedReader r = Files.newBufferedReader(map.toPath(), StandardCharsets.UTF_8)) {
                    for (String l; (l = r.readLine()) != null; ) if (!l.startsWith("#") && l.indexOf(".bin\t") > 0) n++;
                }
                most = Math.max(most, n);
            }
        } catch (IOException | RuntimeException e) {
            return most;   // only the bar's plan: the build itself says what is wrong with the kit
        }
        return most;
    }

    public static File kitDir(Context c, String titleId) {
        return kitDir(dir(c), titleId);
    }

    public static InstalledKit recordInstall(
            Context c,
            PnkImporter.ProbeResult probe,
            PnkImporter.InstallResult result) throws IOException {
        return recordInstall(dir(c), probe, result);
    }

    public static InstalledKit install(Context c, PnkImporter importer, PnkImporter.ProbeResult probe, File pnk, boolean allowTier2)
            throws PnkImporter.PnkException, IOException {
        return install(importer, probe, pnk, dir(c), allowTier2);
    }

    public static InstalledKit installedMeta(Context c, String titleId) {
        return installedMeta(dir(c), titleId);
    }

    public static InstalledKit previous(Context c, String titleId) {
        return previous(dir(c), titleId);
    }

    public static InstalledKit goBack(Context c, String titleId) throws IOException {
        return goBack(dir(c), titleId);
    }

    public static List<InstalledKit> listInstalled(Context c) {
        return listInstalled(dir(c));
    }

    public static File profileBinOf(Context c, String titleId) {
        return profileBinOf(dir(c), titleId);
    }

    public static File extractSeed(Context c, String titleId, File dest) throws IOException {
        return extractSeed(dir(c), titleId, dest);
    }

    public static boolean remove(Context c, String titleId) {
        boolean removed = remove(dir(c), titleId);
        if (removed && isValidTitleId(titleId)) {
            RemoveListener l = removeListener;
            if (l != null) l.onRemoved(c, requireTitleId(titleId));
        }
        return removed;
    }

    public static boolean changedSince(Context c, String titleId, File pack) {
        return changedSince(dir(c), titleId, pack);
    }

    // ---- Internal helpers ----

    private static final String DEFAULT_PACK_MODULES =
            "main rtld sdk subsdk0 subsdk1 subsdk2 subsdk3 subsdk4 subsdk5 subsdk6 subsdk7 subsdk8 subsdk9";

    private static File confinedChild(File root, String name) throws IOException {
        File child = new File(root, name);
        String rootCanon = root.getCanonicalPath();
        String childCanon = child.getCanonicalPath();
        String prefix = rootCanon.endsWith(File.separator) ? rootCanon : rootCanon + File.separator;
        if (!childCanon.startsWith(prefix)) {
            throw new IOException("Path escapes target directory: " + name);
        }
        return child;
    }

    private static File firstReadableInside(File dir, File... candidates) {
        for (File candidate : candidates) {
            if (isReadableInside(dir, candidate)) return candidate;
        }
        return null;
    }

    private static void rejectPythonFiles(File root, File node) throws IOException {
        File[] children = node.listFiles();
        if (children == null) return;
        String rootCanon = root.getCanonicalPath();
        String prefix = rootCanon.endsWith(File.separator) ? rootCanon : rootCanon + File.separator;
        for (File child : children) {
            String childCanon = child.getCanonicalPath();
            if (!childCanon.startsWith(prefix)) {
                throw new IOException("Kit path escapes kit directory: " + child.getName());
            }
            if (child.isDirectory()) {
                rejectPythonFiles(root, child);
            } else if (child.getName().toLowerCase(Locale.ROOT).endsWith(".py")) {
                throw new IOException("Installed kit holds unsupported script file: " + child.getName());
            }
        }
    }

    private static void copyExistingBaseDir(File destDir, File tmpDir) throws IOException {
        File[] children = destDir.listFiles();
        if (children == null) return;
        for (File child : children) {
            if (!child.isDirectory() && !(child.isFile() && isInside(destDir, child))) continue;   // an empty file of the APK's tools is kept too
            File target = confinedChild(tmpDir, child.getName());
            if (child.isDirectory()) {
                Files.createDirectories(target.toPath());
                copyExistingBaseDir(child, target);
            } else if (child.isFile()) {
                Files.copy(child.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
        }
    }

    /**
     * Copies a kit module's data files into the game's folder at their paths under srcDir: `.tsv` tables, and `.bin` seeds outside the profile. game.tsv is
     * placed by placeForPack itself; patches.tsv only from the profile, after its check there
     */
    private static void copyModule(File kitRoot, File srcDir, File tmpDest, boolean profile) throws IOException {
        if (!srcDir.isDirectory()) return;
        if (!isInside(kitRoot, srcDir)) {
            throw new IOException("Kit subdirectory escapes kit directory: " + srcDir.getName());
        }
        copyModule(kitRoot, srcDir, srcDir, tmpDest, profile);
    }

    private static void copyModule(File kitRoot, File top, File dir, File tmpDest, boolean profile) throws IOException {
        File[] children = dir.listFiles();
        if (children == null) return;
        Arrays.sort(children);
        for (File child : children) {
            String rel = top.toPath().relativize(child.toPath()).toString().replace(File.separatorChar, '/');
            if (rel.indexOf(':') >= 0) {
                throw new IOException("The .pnk kit holds a path with ':' (" + rel + ")");
            }
            if (child.isDirectory()) {
                copyModule(kitRoot, top, child, tmpDest, profile);
                continue;
            }
            String lower = child.getName().toLowerCase(Locale.ROOT);
            if (INSTALLED_META.equals(child.getName())) continue;
            reserved(rel, profile);
            if (rel.equals("game.tsv") && profile) continue;   // placed by placeForPack itself, after its check
            if (!(lower.endsWith(".tsv") || !profile && lower.endsWith(".bin"))) continue;
            if (!isReadableInside(kitRoot, child)) continue;
            File target = confinedChild(tmpDest, rel);
            Files.createDirectories(target.getParentFile().toPath());
            Files.copy(child.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }

    /**
     * The cheat files a signed kit's `cheats` rows name (profile/cheats/&lt;first 16 digits of the main build ID&gt;.txt), without which the build stops at the profile's
     * step. They write into the game's memory, so from a kit that is not signed none is placed, not even over the app's own
     */
    private static void copyCheats(File kitRoot, File tmpDest) throws IOException {
        File[] files = new File(kitRoot, "profile/cheats").listFiles((dir, name) -> name.matches("[0-9A-F]{16}\\.txt"));
        if (files == null) return;
        for (File f : files) {
            if (!isReadableInside(kitRoot, f)) continue;
            File target = confinedChild(tmpDest, "cheats/" + f.getName());
            Files.createDirectories(target.getParentFile().toPath());
            Files.copy(f.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }

    /** game.tsv and patches.tsv only at the profile's top: anywhere else they would replace the checked ones in the game's folder */
    private static void reserved(String rel, boolean profile) throws IOException {
        String name = rel.substring(rel.lastIndexOf('/') + 1).toLowerCase(Locale.ROOT);
        if ((name.equals("game.tsv") || name.equals("patches.tsv")) && !(profile && rel.equals(name)))
            throw new IOException("The .pnk kit holds " + name + " outside its profile (" + rel + ")");
    }

    /** A map larger than one kit entry can be split into numbered files in the same shader set.
     * Derive the count from the directory, so a missing part (even the last) cannot leave a partial map. */
    private static void joinShaderMap(File shaderDir, File tmp) throws IOException {
        if (!shaderDir.isDirectory()) return;
        String[] parts = shaderDir.list((dir, name) -> name.startsWith("shader_map.part") && name.endsWith(".tsv"));
        if (parts == null) throw new IOException("Cannot list shader set: " + shaderDir.getName());
        if (parts.length == 0) return;
        if (new File(shaderDir, "shader_map.tsv").exists())
            throw new IOException("Shader set contains both shader_map.tsv and its parts");
        try (OutputStream out = Files.newOutputStream(confinedChild(tmp, "shader_map.tsv").toPath())) {
            for (int i = 1; i <= parts.length; i++) {
                String name = "shader_map.part" + i + "-of-" + parts.length + ".tsv";
                File part = confinedChild(shaderDir, name);
                if (!isReadableInside(shaderDir, part)) throw new IOException("Missing or empty shader map part: " + name);
                Files.copy(part.toPath(), out);
            }
        }
    }

    /** The files of a kit folder whose names are in `names`, at its top, into the game's folder; game.tsv or patches.tsv anywhere in it is refused */
    private static void copyNamed(File kitRoot, File srcDir, File tmpDest, Set<String> names) throws IOException {
        if (!srcDir.isDirectory()) return;
        if (!isInside(kitRoot, srcDir)) throw new IOException("Kit subdirectory escapes kit directory: " + srcDir.getName());
        List<File> all = new ArrayList<>();
        collectFiles(srcDir, all);
        all.sort(Comparator.comparing(f -> rel(srcDir, f)));
        for (File f : all) {
            String r = rel(srcDir, f);
            reserved(r, false);
            if (r.contains("/") || !names.contains(r)) continue;
            // Empty pair tables explicitly clear any pairs inherited from the base.
            if (!isReadableInside(kitRoot, f) && !(r.equals("shader_pairs.tsv") && f.isFile() && f.canRead() && isInside(kitRoot, f))) continue;
            Files.copy(f.toPath(), confinedChild(tmpDest, r).toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }

    /** Computes the lowercase hex SHA-256 digest of a file using streaming reads. */
    public static String sha256File(File file) throws IOException {
        Objects.requireNonNull(file, "file");
        try (InputStream in = new FileInputStream(file)) {
            java.security.MessageDigest md = java.security.MessageDigest.getInstance("SHA-256");
            byte[] buf = new byte[1 << 16];
            for (int n; (n = in.read(buf)) > 0; ) md.update(buf, 0, n);
            StringBuilder out = new StringBuilder(64);
            for (byte x : md.digest()) out.append(String.format(Locale.ROOT, "%02x", x));
            return out.toString();
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String sha256Hex(byte[] b) {
        try {
            byte[] d = java.security.MessageDigest.getInstance("SHA-256").digest(b);
            StringBuilder out = new StringBuilder(64);
            for (byte x : d) out.append(String.format(Locale.ROOT, "%02x", x));
            return out.toString();
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static byte[] readAllBytes(InputStream in) throws IOException {
        java.io.ByteArrayOutputStream out = new java.io.ByteArrayOutputStream();
        byte[] buf = new byte[1 << 16];
        for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
        return out.toByteArray();
    }

    private static void copyGameTsvEnsuringModules(File srcGameTsv, File destGameTsv) throws IOException {
        String text = new String(Files.readAllBytes(srcGameTsv.toPath()), StandardCharsets.UTF_8);
        boolean hasModules = false;
        StringBuilder out = new StringBuilder();
        for (String rawLine : text.split("\n", -1)) {
            String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
            String trimmed = line.trim();
            if (!trimmed.isEmpty() && !trimmed.startsWith("#")) {
                String[] cols = line.split("\t", -1);
                if (cols.length >= 2 && "modules".equals(cols[0].trim()) && !cols[1].trim().isEmpty()) {
                    hasModules = true;
                }
            }
            if (out.length() > 0) out.append('\n');
            out.append(line);
        }
        if (!hasModules) {
            if (out.length() > 0 && out.charAt(out.length() - 1) != '\n') out.append('\n');
            out.append("modules\t").append(DEFAULT_PACK_MODULES).append('\n');
        } else if (out.length() == 0 || out.charAt(out.length() - 1) != '\n') {
            out.append('\n');
        }
        Files.write(destGameTsv.toPath(), out.toString().getBytes(StandardCharsets.UTF_8));
    }

    private static void writeSynthesizedGameTsv(File destGameTsv, InstalledKit meta) throws IOException {
        String status = "playable".equalsIgnoreCase(meta.compatStatus) ? "playable" : "bring-up";
        String name = sanitizeField(meta.name, meta.titleId);
        String content = "title_id\t0x" + meta.titleId + "\n"
                + "name\t" + name + "\n"
                + "status\t" + status + "\n"
                + "modules\t" + DEFAULT_PACK_MODULES + "\n";
        Files.write(destGameTsv.toPath(), content.getBytes(StandardCharsets.UTF_8));
    }

    private static String sanitizeBuildToken(String raw) {
        if (raw == null) return "";
        return raw.replace('\t', ' ').replace('\r', ' ').replace('\n', ' ').replace(';', ' ').trim();
    }

    private static void moveReplacing(File src, File dest) throws IOException {
        try {
            Files.move(src.toPath(), dest.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (AtomicMoveNotSupportedException e) {
            Files.move(src.toPath(), dest.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }

    private static boolean isInside(File dir, File target) {
        try {
            String dirCanon = dir.getCanonicalPath();
            return target.getCanonicalPath().startsWith(dirCanon.endsWith(File.separator) ? dirCanon : dirCanon + File.separator);
        } catch (IOException e) {
            return false;
        }
    }

    static boolean isReadableInside(File dir, File target) {
        try {
            String dirCanon = dir.getCanonicalPath();
            String fileCanon = target.getCanonicalPath();
            String prefix = dirCanon.endsWith(File.separator) ? dirCanon : dirCanon + File.separator;
            return fileCanon.startsWith(prefix) && target.isFile() && target.canRead() && target.length() > 0;
        } catch (IOException e) {
            return false;
        }
    }

    private static String sanitizeField(String raw, String fallback) {
        if (raw == null) return fallback;
        String cleaned = raw.replace('\t', ' ').replace('\r', ' ').replace('\n', ' ').trim();
        return cleaned.isEmpty() ? fallback : cleaned;
    }

    private static final char DQUOTE = 0x22;

    private static final class BuildEntry {
        String mainBuildId;
        String shaders;
    }

    private static final class GameTsvBuild {
        final String numericVer;
        final String displayVer;
        final String mainBuildId;

        GameTsvBuild(String numericVer, String displayVer, String mainBuildId) {
            this.numericVer = numericVer;
            this.displayVer = displayVer;
            this.mainBuildId = mainBuildId;
        }
    }

    private static final class GameTsvMeta {
        final List<GameTsvBuild> builds = new ArrayList<>();
        String packageVer;
    }

    private static final class TomlToken {
        final String value;
        final int next;

        TomlToken(String value, int next) {
            this.value = value;
            this.next = next;
        }
    }

    private static Map<String, BuildEntry> parseKitBuilds(File kitRoot) throws IOException {
        Map<String, BuildEntry> builds = new LinkedHashMap<>();
        File kitToml = firstReadableInside(kitRoot, new File(kitRoot, "kit.toml"));
        if (kitToml == null) return builds;

        String text = new String(Files.readAllBytes(kitToml.toPath()), StandardCharsets.UTF_8);
        if (!text.isEmpty() && text.charAt(0) == '\uFEFF') {
            text = text.substring(1);
        }
        BuildEntry current = null;
        for (String rawLine : text.split("\n", -1)) {
            String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
            String stripped = stripTomlComment(line).trim();
            if (stripped.isEmpty()) continue;

            if (stripped.startsWith("[")) {
                current = null;
                if (stripped.startsWith("[[") || !stripped.endsWith("]")) continue;
                String header = stripped.substring(1, stripped.length() - 1).trim();
                List<String> segs = parseTomlDottedKey(header);
                if (segs != null && segs.size() == 2 && "builds".equals(segs.get(0)) && !segs.get(1).isEmpty()) {
                    String ver = segs.get(1);
                    current = builds.computeIfAbsent(ver, k -> new BuildEntry());
                }
                continue;
            }
            if (current == null) continue;

            TomlToken keyTok = parseTomlKeyToken(stripped, 0);
            if (keyTok == null) continue;
            int pos = skipTomlWs(stripped, keyTok.next);
            if (pos >= stripped.length() || stripped.charAt(pos) != '=') continue;
            pos = skipTomlWs(stripped, pos + 1);
            String rawVal = stripped.substring(pos).trim();

            if ("main".equals(keyTok.value)) {
                String val = parseTomlStringValue(rawVal);
                if (val != null) {
                    current.mainBuildId = val.trim();
                }
            } else if ("shaders".equals(keyTok.value)) {
                String val = parseTomlStringValue(rawVal);
                if (val != null) {
                    current.shaders = val;
                }
            }
        }
        return builds;
    }

    private static String stripTomlComment(String line) {
        boolean inDouble = false;
        boolean inSingle = false;
        for (int i = 0; i < line.length(); i++) {
            char c = line.charAt(i);
            if (inDouble) {
                if (c == '\\' && i + 1 < line.length()) {
                    i++;
                } else if (c == DQUOTE) {
                    inDouble = false;
                }
            } else if (inSingle) {
                if (c == '\'') {
                    inSingle = false;
                }
            } else {
                if (c == DQUOTE) {
                    inDouble = true;
                } else if (c == '\'') {
                    inSingle = true;
                } else if (c == '#') {
                    return line.substring(0, i);
                }
            }
        }
        return line;
    }

    private static int skipTomlWs(String s, int pos) {
        while (pos < s.length()) {
            char c = s.charAt(pos);
            if (c != ' ' && c != '\t') break;
            pos++;
        }
        return pos;
    }

    private static List<String> parseTomlDottedKey(String header) {
        List<String> segs = new ArrayList<>();
        int pos = 0;
        while (true) {
            pos = skipTomlWs(header, pos);
            TomlToken tok = parseTomlKeyToken(header, pos);
            if (tok == null) return null;
            segs.add(tok.value);
            pos = skipTomlWs(header, tok.next);
            if (pos == header.length()) return segs;
            if (header.charAt(pos) != '.') return null;
            pos++;
        }
    }

    private static TomlToken parseTomlKeyToken(String s, int start) {
        if (start >= s.length()) return null;
        char c = s.charAt(start);
        if (c == DQUOTE) {
            if (s.startsWith("\"\"\"", start)) return null;
            return parseTomlBasicString(s, start);
        }
        if (c == '\'') {
            if (s.startsWith("'''", start)) return null;
            return parseTomlLiteralString(s, start);
        }
        int pos = start;
        while (pos < s.length() && isTomlBareKeyChar(s.charAt(pos))) {
            pos++;
        }
        if (pos == start) return null;
        return new TomlToken(s.substring(start, pos), pos);
    }

    private static boolean isTomlBareKeyChar(char c) {
        return (c >= 'A' && c <= 'Z')
                || (c >= 'a' && c <= 'z')
                || (c >= '0' && c <= '9')
                || c == '_'
                || c == '-';
    }

    private static String parseTomlStringValue(String raw) {
        if (raw.isEmpty()) return null;
        TomlToken tok;
        if (raw.startsWith("\"")) {
            if (raw.startsWith("\"\"\"")) return null;
            tok = parseTomlBasicString(raw, 0);
        } else if (raw.startsWith("'")) {
            if (raw.startsWith("'''")) return null;
            tok = parseTomlLiteralString(raw, 0);
        } else {
            return null;
        }
        if (tok == null) return null;
        return skipTomlWs(raw, tok.next) == raw.length() ? tok.value : null;
    }

    private static TomlToken parseTomlBasicString(String s, int start) {
        StringBuilder sb = new StringBuilder();
        int i = start + 1;
        while (i < s.length()) {
            char c = s.charAt(i++);
            if (c == DQUOTE) {
                return new TomlToken(sb.toString(), i);
            }
            if (c == '\\') {
                if (i >= s.length()) return null;
                char e = s.charAt(i++);
                switch (e) {
                    case DQUOTE: sb.append(DQUOTE); break;
                    case '\\': sb.append('\\'); break;
                    case 'b': sb.append('\b'); break;
                    case 'f': sb.append('\f'); break;
                    case 'n': sb.append('\n'); break;
                    case 'r': sb.append('\r'); break;
                    case 't': sb.append('\t'); break;
                    case 'u':
                        if (i + 4 > s.length()) return null;
                        Integer cp4 = parseHexCodePoint(s.substring(i, i + 4));
                        if (cp4 == null) return null;
                        sb.appendCodePoint(cp4);
                        i += 4;
                        break;
                    case 'U':
                        if (i + 8 > s.length()) return null;
                        Integer cp8 = parseHexCodePoint(s.substring(i, i + 8));
                        if (cp8 == null) return null;
                        sb.appendCodePoint(cp8);
                        i += 8;
                        break;
                    default:
                        return null;
                }
            } else {
                sb.append(c);
            }
        }
        return null;
    }

    private static Integer parseHexCodePoint(String hex) {
        if (!isHexString(hex)) return null;
        try {
            int cp = Integer.parseInt(hex, 16);
            return Character.isValidCodePoint(cp) ? cp : null;
        } catch (NumberFormatException e) {
            return null;
        }
    }

    private static TomlToken parseTomlLiteralString(String s, int start) {
        int end = s.indexOf('\'', start + 1);
        if (end < 0) return null;
        return new TomlToken(s.substring(start + 1, end), end + 1);
    }

    private static GameTsvMeta parseGameTsvMeta(File gameTsv) throws IOException {
        GameTsvMeta meta = new GameTsvMeta();
        String text = new String(Files.readAllBytes(gameTsv.toPath()), StandardCharsets.UTF_8);
        for (String rawLine : text.split("\n", -1)) {
            String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
            String trimmed = line.trim();
            if (trimmed.isEmpty() || trimmed.startsWith("#")) continue;
            String[] cols = line.split("\t", -1);
            String tag = cols[0].trim();
            if ("package".equals(tag) && cols.length >= 2) {
                String pkg = cols[1].trim();
                if (!pkg.isEmpty()) {
                    meta.packageVer = pkg;
                }
            } else if ("build".equals(tag) && cols.length >= 3) {
                String numVer = normalizeNumericVersion(cols[1].trim());
                if (numVer == null) continue;
                String disp = cols[2].trim();
                if (disp.isEmpty() || "-".equals(disp)) {
                    disp = null;
                }
                String mainId = null;
                for (int i = 3; i < cols.length; i++) {
                    String col = cols[i].trim();
                    if (col.isEmpty()) continue;
                    for (String tok : col.split("\\s+")) {
                        if (tok.startsWith("main=") && tok.length() > 5) {
                            mainId = tok.substring(5).trim();
                            break;
                        }
                    }
                    if (mainId != null) break;
                }
                meta.builds.add(new GameTsvBuild(numVer, disp, mainId));
            }
        }
        return meta;
    }

    private static List<File> resolveShaderDirs(
            File kitRoot,
            Map<String, BuildEntry> builds,
            GameTsvMeta gameMeta,
            String buildSelector) throws IOException {
        String sel = buildSelector == null ? "" : buildSelector.trim();
        String mode;
        if (!sel.isEmpty()) {
            BuildEntry matched = matchBuild(builds, gameMeta, sel);
            mode = matched != null ? effectiveShaderMode(matched) : "base";
        } else {
            String shared = sharedShaderMode(builds);
            if (shared != null) {
                mode = shared;
            } else if (gameMeta != null && gameMeta.packageVer != null) {
                BuildEntry byPkg = matchBuild(builds, gameMeta, gameMeta.packageVer);
                mode = byPkg != null ? effectiveShaderMode(byPkg) : "base";
            } else {
                mode = "base";
            }
        }
        return resolveShaderModeDirs(kitRoot, mode);
    }

    private static String effectiveShaderMode(BuildEntry entry) {
        return entry.shaders != null ? entry.shaders : "base";
    }

    private static String sharedShaderMode(Map<String, BuildEntry> builds) {
        if (builds.isEmpty()) return null;
        String shared = null;
        for (BuildEntry b : builds.values()) {
            String m = effectiveShaderMode(b);
            if (shared == null) {
                shared = m;
            } else if (!shared.equals(m)) {
                return null;
            }
        }
        return shared;
    }

    private static BuildEntry matchBuild(Map<String, BuildEntry> builds, GameTsvMeta gameMeta, String selector) {
        if (builds.isEmpty() || selector == null || selector.isEmpty()) return null;

        // 1) Exact [builds."<ver>"] key match.
        BuildEntry exact = builds.get(selector);
        if (exact != null) return exact;

        // 2) Match via game.tsv build row mapping numeric version to display version and/or main=<id>.
        String numSel = normalizeNumericVersion(selector);
        if (numSel != null && gameMeta != null) {
            for (GameTsvBuild gb : gameMeta.builds) {
                if (!numSel.equals(gb.numericVer)) continue;
                if (gb.displayVer != null) {
                    BuildEntry byDisp = builds.get(gb.displayVer);
                    if (byDisp != null) return byDisp;
                }
                if (gb.mainBuildId != null) {
                    BuildEntry byMain = matchByMainBuildId(builds, gb.mainBuildId);
                    if (byMain != null) return byMain;
                }
            }
        }

        // 3) Case-insensitive exact or >=16-hex prefix match on main build ID.
        return matchByMainBuildId(builds, selector);
    }

    private static BuildEntry matchByMainBuildId(Map<String, BuildEntry> builds, String candidate) {
        if (candidate == null) return null;
        String normCand = candidate.trim().toLowerCase(Locale.ROOT);
        if (!isHexString(normCand)) return null;

        for (BuildEntry b : builds.values()) {
            if (b.mainBuildId == null) continue;
            String normMain = b.mainBuildId.trim().toLowerCase(Locale.ROOT);
            if (!isHexString(normMain)) continue;
            if (normMain.equals(normCand)) return b;
        }
        for (BuildEntry b : builds.values()) {
            if (b.mainBuildId == null) continue;
            String normMain = b.mainBuildId.trim().toLowerCase(Locale.ROOT);
            if (!isHexString(normMain)) continue;
            int minLen = Math.min(normMain.length(), normCand.length());
            if (minLen >= 16 && (normMain.startsWith(normCand) || normCand.startsWith(normMain))) {
                return b;
            }
        }
        return null;
    }

    private static String normalizeNumericVersion(String raw) {
        if (raw == null || raw.isEmpty()) return null;
        int start = 0;
        char first = raw.charAt(0);
        if (first == 'v' || first == 'V') {
            start = 1;
        }
        if (start >= raw.length()) return null;
        for (int i = start; i < raw.length(); i++) {
            char c = raw.charAt(i);
            if (c < '0' || c > '9') return null;
        }
        return raw.substring(start);
    }

    private static boolean isHexString(String s) {
        if (s == null || s.isEmpty()) return false;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            boolean hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
            if (!hex) return false;
        }
        return true;
    }

    private static List<File> resolveShaderModeDirs(File kitRoot, String mode) throws IOException {
        if (mode == null || mode.isEmpty()) {
            throw new IOException("Unknown shader mode: " + mode);
        }
        List<String> relDirs = new ArrayList<>(2);
        if ("base".equals(mode)) {
            relDirs.add("base");
        } else if (mode.startsWith("base+")) {
            String dir = mode.substring("base+".length());
            validateShaderSubdir(dir, mode);
            if ("base".equals(dir)) {
                throw new IOException("Invalid shader mode (base+base): " + mode);
            }
            relDirs.add("base");
            relDirs.add(dir);
        } else if (mode.startsWith("standalone:")) {
            String dir = mode.substring("standalone:".length());
            validateShaderSubdir(dir, mode);
            relDirs.add(dir);
        } else {
            throw new IOException("Unknown shader mode: " + mode);
        }

        String kitCanon = kitRoot.getCanonicalPath();
        String kitPrefix = kitCanon.endsWith(File.separator) ? kitCanon : kitCanon + File.separator;
        File shadersRoot = new File(kitRoot, "shaders");
        String shadersCanon = shadersRoot.getCanonicalPath();
        if (!shadersCanon.startsWith(kitPrefix)) {
            throw new IOException("Shaders directory escapes kit directory");
        }
        String shadersPrefix = shadersCanon.endsWith(File.separator) ? shadersCanon : shadersCanon + File.separator;

        List<File> resolved = new ArrayList<>(relDirs.size());
        for (String rel : relDirs) {
            File target = new File(shadersRoot, rel);
            String targetCanon = target.getCanonicalPath();
            if (!targetCanon.startsWith(shadersPrefix)) {
                throw new IOException("Shader directory escapes shaders root: " + rel);
            }
            resolved.add(target);
        }
        return resolved;
    }

    private static void validateShaderSubdir(String dir, String mode) throws IOException {
        if (dir == null || dir.isEmpty() || !dir.equals(dir.trim())) {
            throw new IOException("Invalid shader directory in mode: " + mode);
        }
        if (dir.indexOf('\0') >= 0 || dir.indexOf('\\') >= 0 || dir.indexOf('\r') >= 0 || dir.indexOf('\n') >= 0 || dir.indexOf(':') >= 0) {
            throw new IOException("Invalid shader directory in mode: " + mode);
        }
        if (dir.startsWith("/") || dir.endsWith("/") || dir.contains("//")) {
            throw new IOException("Invalid shader directory in mode: " + mode);
        }
        String[] segs = dir.split("/", -1);
        for (String seg : segs) {
            if (seg.isEmpty() || ".".equals(seg) || "..".equals(seg)) {
                throw new IOException("Invalid shader directory segment in mode: " + mode);
            }
        }
    }

    private static String optNullable(JSONObject obj, String key) {
        if (!obj.has(key) || obj.isNull(key)) return null;
        String v = obj.optString(key, null);
        return v == null || v.isEmpty() ? null : v;
    }

    /** Generic keys permitted from a kit's `profile/runtime.toml` `[legacy_env]` table and unconditional `[[driver_rules]]`. */
    public static final Set<String> RUNTIME_LEGACY_ENV_ALLOWLIST = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "DM_VK_OCCLUSION",
            "DM_VK_RC_GPU",
            "DM_VK_RAWLOAD",
            "DM_VK_PROFILE_EDITS",
            "DM_VK_MESH_PAYLOAD_DIRECT",
            "DM_VK_IMG_PARK",
            "DM_VK_UNPLACE_ASYNC",
            "DM_VK_PREWARM",
            "DM_VK_PSO_SLOTS",
            "DM_VK_PRESENT_SCALE",
            "DM_QOS_MAP",
            "DM_VK_PUSH_DELTA",
            "DM_VK_TS_GAIN",
            "DM_RES_SCALE",
            "DM_FPS_LIMIT",
            "DM_VK_POOL_BLOCKS",
            "DM_VK_EVENT_WAIT",
            "DM_VK_NDSR_INPUT",
            "DM_VK_PLACE_PART_MB",
            "DM_VK_PRESENT_SGSR",
            "DM_VK_INSTANCE",
            "DM_VK_CUBE_EVERY",
            "DM_VK_VEGETATION",
            "DM_VK_GIDENT",
            "DM_VK_LIGHT_ATLAS_PREFETCH")));

    // Mirrors dev.peanuts.app.RamSaver.ENV_LINES without importing app-package classes.
    private static final List<String> RAM_SAVER_DEFAULT_ENV = Collections.unmodifiableList(Arrays.asList(
            "DM_MEM_FILEBACK=1",
            "DM_MEM_FILEBACK_KINDS=shader,texture",
            "DM_VK_IMG_DEAD=1",
            "DM_VK_IMG_COLD=1",
            "DM_VK_PRUNE_MS=4",
            "DM_VK_POOL_BLOCKS=1"));

    /** Emits safe generic runtime env lines from an installed kit's `profile/runtime.toml`, skipping keys in {@code alreadySet}. */
    public static List<String> runtimeEnvLines(File pnkRoot, String titleId, Set<String> alreadySet) {
        return runtimeEnvLines(pnkRoot, titleId, alreadySet, false);
    }

    /** Same as {@link #runtimeEnvLines(File, String, Set)}; when {@code ramSaverExplicit} is true, `ram_saver = "on"` is not emitted. */
    public static List<String> runtimeEnvLines(File pnkRoot, String titleId, Set<String> alreadySet, boolean ramSaverExplicit) {
        if (pnkRoot == null || !isValidTitleId(titleId) || installedMeta(pnkRoot, titleId) == null) {
            return Collections.emptyList();
        }
        return runtimeEnvLinesOfKit(kitDir(pnkRoot, titleId), alreadySet, ramSaverExplicit);
    }

    /** Reads `<kitDir>/profile/runtime.toml` (confined to {@code kitDir}) and converts supported generic fields to `KEY=VALUE` lines. */
    public static List<String> runtimeEnvLinesOfKit(File kitDir, Set<String> alreadySet) {
        return runtimeEnvLinesOfKit(kitDir, alreadySet, false);
    }

    /** Returns `<kitDir>/profile/runtime.toml` for an installed `.pnk` kit when readable and within the size cap. */
    static File runtimeTomlFile(Context c, String titleId) {
        if (c == null || !isValidTitleId(titleId) || installedMeta(c, titleId) == null) {
            return null;
        }
        File kd = kitDir(dir(c), titleId);
        File rtFile = new File(kd, "profile/runtime.toml");
        if (!isReadableInside(kd, rtFile)) return null;
        long len = rtFile.length();
        return (len > 0 && len <= 256L * 1024L) ? rtFile : null;
    }

    /** Reads `<kitDir>/profile/runtime.toml` with optional suppression of `ram_saver = "on"` defaults when the user made an explicit choice. */
    public static List<String> runtimeEnvLinesOfKit(File kitDir, Set<String> alreadySet, boolean ramSaverExplicit) {
        if (kitDir == null || !kitDir.isDirectory()) return Collections.emptyList();
        File rtFile = new File(kitDir, "profile/runtime.toml");
        if (!isReadableInside(kitDir, rtFile)) return Collections.emptyList();
        try {
            String text = new String(Files.readAllBytes(rtFile.toPath()), StandardCharsets.UTF_8);
            return parseRuntimeEnvLines(text, alreadySet, ramSaverExplicit);
        } catch (IOException | RuntimeException e) {
            return Collections.emptyList();
        }
    }

    /** Returns true when `<kitDir>/profile/runtime.toml` requests `[policies.host] ram_saver = "on"`. */
    public static boolean runtimeRamSaverRequested(File kitDir) {
        if (kitDir == null || !kitDir.isDirectory()) return false;
        File rtFile = new File(kitDir, "profile/runtime.toml");
        if (!isReadableInside(kitDir, rtFile)) return false;
        try {
            String text = new String(Files.readAllBytes(rtFile.toPath()), StandardCharsets.UTF_8);
            return parseRuntimeRamSaverRequested(text);
        } catch (IOException | RuntimeException e) {
            return false;
        }
    }

    /** Pure-Java conversion of `profile/runtime.toml` text to `KEY=VALUE` lines, skipping any key present in {@code alreadySet}. */
    public static List<String> parseRuntimeEnvLines(String toml, Set<String> alreadySet) {
        return parseRuntimeEnvLines(toml, alreadySet, false);
    }

    /** Pure-Java conversion of `profile/runtime.toml` text with explicit user RAM saver override handling. */
    public static List<String> parseRuntimeEnvLines(String toml, Set<String> alreadySet, boolean ramSaverExplicit) {
        if (toml == null || toml.isEmpty()) return Collections.emptyList();
        Set<String> blocked = alreadySet == null ? Collections.emptySet() : alreadySet;
        Map<String, Map<String, String>> sections = parseTomlSections(toml);
        Map<String, String> out = new LinkedHashMap<>();

        Map<String, String> hints = sections.get("shader_hints");
        if (hints != null) {
            String fsNanZero = parseHexKeyListValue(hints.get("fs_nan_zero"));
            if (!fsNanZero.isEmpty() && !blocked.contains("DM_VK_FS_NAN_ZERO")) {
                out.put("DM_VK_FS_NAN_ZERO", fsNanZero);
            }
        }

        Map<String, String> gpu = sections.get("policies.gpu");
        if (gpu != null && parseTomlBool(gpu.get("tex_mip_writeback")) && !blocked.contains("DM_VK_TEX_MIP_WRITEBACK")) {
            out.put("DM_VK_TEX_MIP_WRITEBACK", "1");
        }

        if (!ramSaverExplicit && isRamSaverOn(sections.get("policies.host"))) {
            for (String line : RAM_SAVER_DEFAULT_ENV) {
                int eq = line.indexOf('=');
                if (eq <= 0) continue;
                String k = line.substring(0, eq);
                String v = line.substring(eq + 1);
                if (!blocked.contains(k) && !out.containsKey(k)) {
                    out.put(k, v);
                }
            }
        }

        Map<String, String> legacy = sections.get("legacy_env");
        if (legacy != null) {
            for (Map.Entry<String, String> e : legacy.entrySet()) {
                String k = e.getKey().trim();
                if (!RUNTIME_LEGACY_ENV_ALLOWLIST.contains(k) || blocked.contains(k) || out.containsKey(k)) {
                    continue;
                }
                String v = unquoteTomlScalar(e.getValue());
                if (v == null || v.indexOf('\n') >= 0 || v.indexOf('\r') >= 0 || v.indexOf('\0') >= 0) {
                    continue;
                }
                out.put(k, v);
            }
        }

        // Unconditional [[driver_rules]] (when.any = true) take precedence over stale [legacy_env] defaults,
        // while explicit caller/user keys in `blocked` always win.
        applyUnconditionalDriverRules(toml, blocked, out);

        if (out.isEmpty()) return Collections.emptyList();
        List<String> lines = new ArrayList<>(out.size());
        for (Map.Entry<String, String> e : out.entrySet()) {
            lines.add(e.getKey() + "=" + e.getValue());
        }
        return lines;
    }

    private static final class ParsedDriverRule {
        boolean any;
        boolean hasCondition;
        String setOption;
        String setPolicy;
        final List<Map<String, String>> actions = new ArrayList<>();
    }

    private static void applyUnconditionalDriverRules(String toml, Set<String> blocked, Map<String, String> out) {
        List<ParsedDriverRule> rules = parseDriverRules(toml);
        for (ParsedDriverRule rule : rules) {
            if (!rule.any || rule.hasCondition) continue;
            if (rule.setPolicy != null) {
                for (String tok : rule.setPolicy.trim().split("\\s+")) {
                    int eq = tok.indexOf('=');
                    if (eq > 0 && eq < tok.length() - 1) {
                        applyDriverSettingAction(tok.substring(0, eq), tok.substring(eq + 1), blocked, out);
                    }
                }
            }
            if (rule.setOption != null) {
                for (String tok : rule.setOption.trim().split("\\s+")) {
                    if (tok.isEmpty()) continue;
                    if (tok.startsWith("option.")) tok = tok.substring(7);   // pnk-profile strips the first of several options only
                    int eq = tok.indexOf('=');
                    if (eq > 0) {
                        applyDriverOptionAction(tok.substring(0, eq), tok.substring(eq + 1), blocked, out);
                    } else {
                        applyDriverOptionAction(tok, "on", blocked, out);
                    }
                }
            }
            for (Map<String, String> act : rule.actions) {
                String kind = unquoteTomlScalar(act.get("kind"));
                if ("option".equals(kind)) {
                    String name = unquoteTomlScalar(act.get("name"));
                    String value = unquoteTomlScalar(act.get("value"));
                    if (name != null) applyDriverOptionAction(name, value == null ? "on" : value, blocked, out);
                } else if ("setting".equals(kind)) {
                    String key = unquoteTomlScalar(act.get("key"));
                    String value = unquoteTomlScalar(act.get("value"));
                    if (key != null && value != null) applyDriverSettingAction(key, value, blocked, out);
                }
            }
        }
    }

    private static void applyDriverOptionAction(String rawName, String rawValue, Set<String> blocked, Map<String, String> out) {
        String name = rawName.trim();
        if (!RUNTIME_LEGACY_ENV_ALLOWLIST.contains(name) || blocked.contains(name)) return;
        String val = rawValue.trim();
        if ("on".equalsIgnoreCase(val)) val = "1";
        else if ("off".equalsIgnoreCase(val)) val = "0";
        if (val.isEmpty() || val.indexOf('\n') >= 0 || val.indexOf('\r') >= 0 || val.indexOf('\0') >= 0) return;
        out.put(name, val);
    }

    private static void applyDriverSettingAction(String rawKey, String rawValue, Set<String> blocked, Map<String, String> out) {
        String key = rawKey.trim();
        String val = rawValue.trim();
        if ("fps_cap".equals(key) && val.matches("[1-9][0-9]*") && !blocked.contains("DM_FPS_LIMIT")) {
            out.put("DM_FPS_LIMIT", val);
        } else if ("upscaler".equals(key) && "sgsr1".equals(val) && !blocked.contains("DM_VK_PRESENT_SGSR")) {
            out.put("DM_VK_PRESENT_SGSR", "1");
        }
    }

    private static List<ParsedDriverRule> parseDriverRules(String toml) {
        List<ParsedDriverRule> rules = new ArrayList<>();
        ParsedDriverRule current = null;
        String subSection = "";
        Map<String, String> currentAction = null;
        String[] rawLines = toml.split("\n", -1);
        for (int i = 0; i < rawLines.length; i++) {
            String raw = rawLines[i].endsWith("\r") ? rawLines[i].substring(0, rawLines[i].length() - 1) : rawLines[i];
            String line = stripTomlComment(raw).trim();
            if (line.isEmpty()) continue;
            if (line.startsWith("[[") && line.endsWith("]]")) {
                String hdr = line.substring(2, line.length() - 2).trim();
                currentAction = null;
                if ("driver_rules".equals(hdr)) {
                    current = new ParsedDriverRule();
                    rules.add(current);
                    subSection = "";
                } else if ("driver_rules.actions".equals(hdr) && current != null) {
                    currentAction = new LinkedHashMap<>();
                    current.actions.add(currentAction);
                    subSection = "actions";
                } else {
                    if (hdr.startsWith("driver_rules.when.") && current != null) {
                        current.hasCondition = true;
                    }
                    current = null;
                    subSection = "";
                }
                continue;
            }
            if (line.startsWith("[") && line.endsWith("]")) {
                String hdr = line.substring(1, line.length() - 1).trim();
                currentAction = null;
                if ("driver_rules.when".equals(hdr) && current != null) {
                    subSection = "when";
                } else {
                    if (hdr.startsWith("driver_rules.when.") && current != null) {
                        current.hasCondition = true;
                    }
                    current = null;
                    subSection = "";
                }
                continue;
            }
            if (current == null) continue;
            int eq = line.indexOf('=');
            if (eq <= 0) continue;
            String key = unquoteTomlKey(line.substring(0, eq).trim());
            String val = line.substring(eq + 1).trim();
            if ((val.startsWith("[") && !isBalancedOutsideQuotes(val, '[', ']'))
                    || (val.startsWith("{") && !isBalancedOutsideQuotes(val, '{', '}'))) {
                char open = val.charAt(0);
                char close = open == '[' ? ']' : '}';
                StringBuilder buf = new StringBuilder(val);
                while (i + 1 < rawLines.length) {
                    i++;
                    String contRaw = rawLines[i].endsWith("\r") ? rawLines[i].substring(0, rawLines[i].length() - 1) : rawLines[i];
                    String cont = stripTomlComment(contRaw).trim();
                    if (!cont.isEmpty()) {
                        buf.append(' ').append(cont);
                        if (isBalancedOutsideQuotes(buf.toString(), open, close)) break;
                    }
                }
                val = buf.toString();
            }
            if ("when".equals(subSection)) {
                applyRulePredicateField(current, key, val);
            } else if ("actions".equals(subSection) && currentAction != null) {
                currentAction.put(key, val);
            } else if ("when".equals(key) && val.startsWith("{") && val.endsWith("}")) {
                for (Map.Entry<String, String> e : parseInlineTableEntries(val).entrySet()) {
                    applyRulePredicateField(current, e.getKey(), e.getValue());
                }
            } else if ("actions".equals(key) && val.startsWith("[") && val.endsWith("]")) {
                for (Map<String, String> act : parseInlineTableArray(val)) {
                    current.actions.add(act);
                }
            } else if ("set_option".equals(key)) {
                current.setOption = unquoteTomlScalar(val);
            } else if ("set_policy".equals(key)) {
                current.setPolicy = unquoteTomlScalar(val);
            }
        }
        return rules;
    }

    private static void applyRulePredicateField(ParsedDriverRule rule, String key, String val) {
        if ("any".equals(key)) {
            if ("true".equals(val.trim())) rule.any = true;
        } else if ("raw_terms".equals(key)) {
            String inner = val.trim();
            if (inner.startsWith("[") && inner.endsWith("]")) {
                inner = inner.substring(1, inner.length() - 1).trim();
                if (!inner.isEmpty()) rule.hasCondition = true;
            } else {
                rule.hasCondition = true;
            }
        } else {
            rule.hasCondition = true;
        }
    }

    private static List<Map<String, String>> parseInlineTableArray(String raw) {
        List<Map<String, String>> out = new ArrayList<>();
        String inner = raw.substring(1, raw.length() - 1);
        int depth = 0;
        int start = -1;
        boolean inDouble = false;
        boolean inSingle = false;
        for (int i = 0; i < inner.length(); i++) {
            char c = inner.charAt(i);
            if (c == '\\' && inDouble && i + 1 < inner.length()) { i++; continue; }
            if (c == DQUOTE && !inSingle) inDouble = !inDouble;
            else if (c == '\'' && !inDouble) inSingle = !inSingle;
            else if (!inDouble && !inSingle) {
                if (c == '{') {
                    if (depth == 0) start = i;
                    depth++;
                } else if (c == '}') {
                    depth--;
                    if (depth == 0 && start >= 0) {
                        out.add(parseInlineTableEntries(inner.substring(start, i + 1)));
                        start = -1;
                    }
                }
            }
        }
        return out;
    }

    private static Map<String, String> parseInlineTableEntries(String raw) {
        Map<String, String> out = new LinkedHashMap<>();
        String inner = raw.substring(1, raw.length() - 1).trim();
        if (inner.isEmpty()) return out;
        List<String> parts = new ArrayList<>();
        int start = 0;
        boolean inDouble = false;
        boolean inSingle = false;
        int depth = 0;
        for (int i = 0; i < inner.length(); i++) {
            char c = inner.charAt(i);
            if (c == '\\' && inDouble && i + 1 < inner.length()) { i++; continue; }
            if (c == DQUOTE && !inSingle) inDouble = !inDouble;
            else if (c == '\'' && !inDouble) inSingle = !inSingle;
            else if (!inDouble && !inSingle) {
                if (c == '[' || c == '{') depth++;
                else if (c == ']' || c == '}') depth--;
                else if (c == ',' && depth == 0) {
                    parts.add(inner.substring(start, i));
                    start = i + 1;
                }
            }
        }
        parts.add(inner.substring(start));
        for (String p : parts) {
            int eq = p.indexOf('=');
            if (eq <= 0) continue;
            out.put(unquoteTomlKey(p.substring(0, eq).trim()), p.substring(eq + 1).trim());
        }
        return out;
    }

    private static boolean isBalancedOutsideQuotes(String s, char open, char close) {
        int depth = 0;
        boolean inDouble = false;
        boolean inSingle = false;
        boolean sawOpen = false;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\' && inDouble && i + 1 < s.length()) {
                i++;
                continue;
            }
            if (c == DQUOTE && !inSingle) inDouble = !inDouble;
            else if (c == '\'' && !inDouble) inSingle = !inSingle;
            else if (!inDouble && !inSingle) {
                if (c == open) {
                    depth++;
                    sawOpen = true;
                } else if (c == close) {
                    depth--;
                    if (depth == 0 && sawOpen) return true;
                    if (depth < 0) return false;
                }
            }
        }
        return sawOpen && depth == 0;
    }

    private static boolean parseRuntimeRamSaverRequested(String toml) {
        return isRamSaverOn(parseTomlSections(toml).get("policies.host"));
    }

    private static boolean isRamSaverOn(Map<String, String> host) {
        if (host == null) return false;
        String raw = unquoteTomlScalar(host.get("ram_saver"));
        if (raw == null) return false;
        String lower = raw.trim().toLowerCase(Locale.ROOT);
        return "on".equals(lower) || "true".equals(lower) || "1".equals(lower);
    }

    private static Map<String, Map<String, String>> parseTomlSections(String toml) {
        Map<String, Map<String, String>> sections = new LinkedHashMap<>();
        String current = "";
        String[] rawLines = toml.split("\n", -1);
        for (int i = 0; i < rawLines.length; i++) {
            String raw = rawLines[i].endsWith("\r") ? rawLines[i].substring(0, rawLines[i].length() - 1) : rawLines[i];
            String line = stripTomlComment(raw).trim();
            if (line.isEmpty()) continue;
            if (line.startsWith("[[") && line.endsWith("]]")) {
                current = null;
                continue;
            }
            if (line.startsWith("[") && line.endsWith("]")) {
                current = line.substring(1, line.length() - 1).trim();
                sections.computeIfAbsent(current, k -> new LinkedHashMap<>());
                continue;
            }
            if (current == null) continue;
            int eq = line.indexOf('=');
            if (eq <= 0) continue;
            String key = unquoteTomlKey(line.substring(0, eq).trim());
            String val = line.substring(eq + 1).trim();
            if (val.startsWith("[") && !hasClosingBracketOutsideQuotes(val)) {
                StringBuilder buf = new StringBuilder(val);
                while (i + 1 < rawLines.length) {
                    i++;
                    String contRaw = rawLines[i].endsWith("\r") ? rawLines[i].substring(0, rawLines[i].length() - 1) : rawLines[i];
                    String cont = stripTomlComment(contRaw).trim();
                    if (!cont.isEmpty()) {
                        buf.append(' ').append(cont);
                        if (hasClosingBracketOutsideQuotes(cont)) break;
                    }
                }
                val = buf.toString();
            }
            sections.computeIfAbsent(current, k -> new LinkedHashMap<>()).put(key, val);
        }
        return sections;
    }

    private static boolean hasClosingBracketOutsideQuotes(String s) {
        boolean inDouble = false;
        boolean inSingle = false;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\' && inDouble && i + 1 < s.length()) {
                i++;
                continue;
            }
            if (c == DQUOTE && !inSingle) inDouble = !inDouble;
            else if (c == '\'' && !inDouble) inSingle = !inSingle;
            else if (c == ']' && !inDouble && !inSingle) return true;
        }
        return false;
    }

    private static String unquoteTomlKey(String key) {
        String u = unquoteTomlScalar(key);
        return u != null ? u : key;
    }

    private static String unquoteTomlScalar(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        if (s.length() >= 2 && s.startsWith("\"") && s.endsWith("\"")) {
            StringBuilder out = new StringBuilder(s.length() - 2);
            for (int i = 1; i < s.length() - 1; i++) {
                char c = s.charAt(i);
                if (c == '\\' && i + 1 < s.length() - 1) {
                    char next = s.charAt(++i);
                    if (next == '\\' || next == DQUOTE) out.append(next);
                    else if (next == 'n') out.append('\n');
                    else if (next == 'r') out.append('\r');
                    else if (next == 't') out.append('\t');
                    else out.append(next);
                } else {
                    out.append(c);
                }
            }
            return out.toString();
        }
        if (s.length() >= 2 && s.startsWith("'") && s.endsWith("'")) {
            return s.substring(1, s.length() - 1);
        }
        return s;
    }

    private static boolean parseTomlBool(String raw) {
        String s = unquoteTomlScalar(raw);
        return s != null && "true".equalsIgnoreCase(s.trim());
    }

    private static final int MAX_SHADER_HINT_KEYS = 32;

    private static String parseHexKeyListValue(String raw) {
        if (raw == null) return "";
        String s = raw.trim();
        if (!s.startsWith("[") || !s.endsWith("]")) return "";
        String inner = s.substring(1, s.length() - 1).trim();
        if (inner.isEmpty()) return "";
        List<String> keys = new ArrayList<>();
        for (String part : inner.split(",")) {
            if (keys.size() >= MAX_SHADER_HINT_KEYS) break;
            String tok = unquoteTomlScalar(part);
            if (tok == null) continue;
            tok = tok.trim();
            if (tok.isEmpty()) continue;
            String hex = tok.startsWith("0x") || tok.startsWith("0X") ? tok.substring(2) : tok;
            if (hex.length() < 8 || hex.length() > 16) continue;
            boolean valid = true;
            for (int i = 0; i < hex.length(); i++) {
                char c = hex.charAt(i);
                boolean isHex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
                if (!isHex) {
                    valid = false;
                    break;
                }
            }
            if (valid) keys.add(hex.toLowerCase(Locale.ROOT));
        }
        return String.join(",", keys);
    }
}
