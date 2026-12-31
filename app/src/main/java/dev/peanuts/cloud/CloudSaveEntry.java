package dev.peanuts.cloud;

import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;

/** Immutable metadata for one cloud save archive (one archive per user account per title). Plain Java. */
public final class CloudSaveEntry {
    public static final String INFO_PREFIX = "pn1:";
    private static final int MAX_INFO_LEN = 512;

    public final String titleId;
    public final long sizeBytes;
    public final long modifiedEpochSec;
    public final String sha256;
    public final String deviceName;
    public final int fileCount;
    public final String rawInfo;
    final boolean unverifiedArchive;

    public CloudSaveEntry(String titleId, long sizeBytes, long modifiedEpochSec, String sha256,
                          String deviceName, int fileCount, String rawInfo) {
        this(titleId, sizeBytes, modifiedEpochSec, sha256, deviceName, fileCount, rawInfo, false);
    }

    private CloudSaveEntry(String titleId, long sizeBytes, long modifiedEpochSec, String sha256,
                           String deviceName, int fileCount, String rawInfo, boolean unverifiedArchive) {
        this.unverifiedArchive = unverifiedArchive;
        this.titleId = titleId == null ? "" : titleId.toUpperCase(Locale.ROOT);
        this.sizeBytes = Math.max(0, sizeBytes);
        this.modifiedEpochSec = Math.max(0, modifiedEpochSec);
        this.sha256 = sha256 != null && sha256.matches("[0-9a-fA-F]{64}") ? sha256.toLowerCase(Locale.ROOT) : "";
        this.deviceName = sanitizeDevice(deviceName);
        this.fileCount = Math.max(0, fileCount);
        this.rawInfo = rawInfo == null ? "" : rawInfo;
    }

    public static boolean validTitleId(String s) {
        return s != null && s.matches("[0-9A-Fa-f]{16}");
    }

    public static String sanitizeDevice(String raw) {
        if (raw == null) return "";
        String cleaned = raw.trim().replaceAll("[^A-Za-z0-9._ -]", "");
        return cleaned.length() > 48 ? cleaned.substring(0, 48).trim() : cleaned;
    }

    /** Formats a compact ASCII header value compatible with Rustendo's {@code x-save-info} limit (<= 4096 bytes). */
    public static String formatInfoHeader(long epochSec, String sha256, int fileCount, String deviceName) {
        String sha = sha256 != null && sha256.matches("[0-9a-fA-F]{64}") ? sha256.toLowerCase(Locale.ROOT) : "";
        String dev = sanitizeDevice(deviceName).replace(' ', '_');
        String out = INFO_PREFIX + Math.max(0, epochSec) + ":" + sha + ":" + Math.max(0, fileCount) + ":" + dev;
        return out.length() > MAX_INFO_LEN ? out.substring(0, MAX_INFO_LEN) : out;
    }

    /** Parses a remote save entry from list metadata and optional {@code x-save-info} header string. */
    public static CloudSaveEntry fromInfoHeader(String titleId, long sizeBytes, long modifiedEpochSec, String info) {
        String sha = "";
        int files = 0;
        String device = "";
        long mod = Math.max(0, modifiedEpochSec);
        if (info != null && info.startsWith(INFO_PREFIX)) {
            String[] parts = info.substring(INFO_PREFIX.length()).split(":", 4);
            if (parts.length >= 1) {
                try {
                    long parsed = Long.parseLong(parts[0]);
                    if (parsed > mod) mod = parsed;
                } catch (NumberFormatException e) { /* ignore malformed timestamp */ }
            }
            if (parts.length >= 2 && parts[1].matches("[0-9a-fA-F]{64}")) {
                sha = parts[1].toLowerCase(Locale.ROOT);
            }
            if (parts.length >= 3) {
                try { files = Math.max(0, Integer.parseInt(parts[2])); }
                catch (NumberFormatException e) { /* ignore */ }
            }
            if (parts.length >= 4) {
                device = parts[3].replace('_', ' ');
            }
        }
        return new CloudSaveEntry(titleId, sizeBytes, mod, sha, device, files, info);
    }

    Map<String, Object> toMetaJson(String archiveVersion) {
        Map<String, Object> m = new LinkedHashMap<>();
        m.put("format", 2);
        if (!archiveVersion.isEmpty()) m.put("archive_version", archiveVersion);
        m.put("title_id", titleId);
        m.put("size", sizeBytes);
        m.put("modified", modifiedEpochSec);
        if (!sha256.isEmpty()) m.put("sha256", sha256);
        if (fileCount > 0) m.put("files", fileCount);
        if (!deviceName.isEmpty()) m.put("device", deviceName);
        return m;
    }

    // The save hash names the unpacked contents. Only a separate archive version
    // can prove that a sidecar still belongs to the ZIP currently being listed.
    static CloudSaveEntry fromMetaJson(String titleId, long size, long fallbackMod, Map<String, Object> j,
                                       String archiveVersion) {
        if (j == null || archiveVersion.isEmpty() || !archiveVersion.equals(j.get("archive_version"))
                || !titleId.equals(j.get("title_id")) || size <= 0 || CloudJson.num(j, "size", -1) != size
                || !(j.get("sha256") instanceof String) || !((String) j.get("sha256")).matches("[0-9A-Fa-f]{64}")) {
            return new CloudSaveEntry(titleId, size, fallbackMod, "", "", 0, "", true);
        }
        long mod = CloudJson.num(j, "modified", fallbackMod);
        String sha = CloudJson.str(j, "sha256", 64);
        int files = CloudJson.numInt(j, "files", 0);
        String dev = CloudJson.str(j, "device", 64);
        return new CloudSaveEntry(titleId, size, mod > 0 ? mod : fallbackMod, sha, dev, files, "");
    }
}
