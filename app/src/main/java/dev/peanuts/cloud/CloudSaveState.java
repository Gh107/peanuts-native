package dev.peanuts.cloud;

import java.util.LinkedHashMap;
import java.util.Map;

/** Pure-Java 3-way cloud save comparison engine. Zero Android dependencies. */
public final class CloudSaveState {
    private CloudSaveState() {}

    /** Only a complete listing can establish that a title is missing. */
    static Map<String, CloudSaveEntry> listed(boolean ok, java.util.List<CloudSaveEntry> entries) {
        if (!ok || entries == null) return null;
        Map<String, CloudSaveEntry> index = new LinkedHashMap<>();
        for (CloudSaveEntry entry : entries) {
            if (entry == null || !CloudSaveEntry.validTitleId(entry.titleId)
                    || index.put(entry.titleId, entry) != null) return null;
        }
        return index;
    }

    static boolean sameRemote(CloudSaveEntry expected, CloudSaveEntry current) {
        if (expected == null || current == null) return expected == current;
        return expected.titleId.equals(current.titleId) && expected.sizeBytes == current.sizeBytes
                && expected.modifiedEpochSec == current.modifiedEpochSec && expected.sha256.equals(current.sha256)
                && expected.unverifiedArchive == current.unverifiedArchive && expected.rawInfo.equals(current.rawInfo);
    }

    public enum Status {
        EMPTY,
        LOCAL_ONLY,
        CLOUD_ONLY,
        SYNCED,
        LOCAL_NEWER,
        CLOUD_NEWER,
        CONFLICT
    }

    public static final class LocalSnapshot {
        public final String sha256;
        public final long sizeBytes;
        public final int fileCount;
        public final long modifiedEpochSec;

        public LocalSnapshot(String sha256, long sizeBytes, int fileCount, long modifiedEpochSec) {
            this.sha256 = sha256 == null ? "" : sha256.toLowerCase(java.util.Locale.ROOT);
            this.sizeBytes = Math.max(0, sizeBytes);
            this.fileCount = Math.max(0, fileCount);
            this.modifiedEpochSec = Math.max(0, modifiedEpochSec);
        }
    }

    public static final class LedgerEntry {
        public final String lastSyncedHash;
        public final long lastRemoteModified;
        public final long lastRemoteSize;
        public final String lastRemoteSha256;
        public final long lastSyncedAtMs;
        public final String lastDevice;

        public LedgerEntry(String lastSyncedHash, long lastRemoteModified, long lastRemoteSize,
                           String lastRemoteSha256, long lastSyncedAtMs, String lastDevice) {
            this.lastSyncedHash = lastSyncedHash == null ? "" : lastSyncedHash.toLowerCase(java.util.Locale.ROOT);
            this.lastRemoteModified = Math.max(0, lastRemoteModified);
            this.lastRemoteSize = Math.max(0, lastRemoteSize);
            this.lastRemoteSha256 = lastRemoteSha256 == null ? "" : lastRemoteSha256.toLowerCase(java.util.Locale.ROOT);
            this.lastSyncedAtMs = Math.max(0, lastSyncedAtMs);
            this.lastDevice = CloudSaveEntry.sanitizeDevice(lastDevice);
        }

        Map<String, Object> toJson() {
            Map<String, Object> m = new LinkedHashMap<>();
            m.put("local_hash", lastSyncedHash);
            m.put("remote_mod", lastRemoteModified);
            m.put("remote_size", lastRemoteSize);
            if (!lastRemoteSha256.isEmpty()) m.put("remote_hash", lastRemoteSha256);
            m.put("synced_at", lastSyncedAtMs);
            if (!lastDevice.isEmpty()) m.put("device", lastDevice);
            return m;
        }

        static LedgerEntry fromJson(Map<String, Object> j) {
            if (j == null) return null;
            return new LedgerEntry(
                    CloudJson.str(j, "local_hash", 64),
                    CloudJson.num(j, "remote_mod", 0),
                    CloudJson.num(j, "remote_size", 0),
                    CloudJson.str(j, "remote_hash", 64),
                    CloudJson.num(j, "synced_at", 0),
                    CloudJson.str(j, "device", 64)
            );
        }
    }

    /** Computes the exact 3-way sync status between local save, remote cloud save, and last-synced baseline. */
    public static Status compare(LocalSnapshot local, CloudSaveEntry remote, LedgerEntry ledger) {
        boolean hasLocal = local != null && !local.sha256.isEmpty();
        boolean hasRemote = remote != null;
        if (!hasLocal && !hasRemote) return Status.EMPTY;
        if (hasLocal && !hasRemote) return Status.LOCAL_ONLY;
        if (!hasLocal) return Status.CLOUD_ONLY;
        // A replacement can preserve both the length and the modification time.
        // Never let ledger fallback authorize an overwrite of an unverified ZIP.
        if (remote.unverifiedArchive) return Status.CONFLICT;

        // Content hashes match identically: always synced regardless of clock skew or ledger state.
        if (!remote.sha256.isEmpty() && local.sha256.equals(remote.sha256)) {
            return Status.SYNCED;
        }

        if (ledger == null || ledger.lastSyncedHash.isEmpty()) {
            // No baseline yet and hashes differ (or remote lacks hash): refuse silent overwrite.
            return Status.CONFLICT;
        }

        boolean localChanged = !local.sha256.equals(ledger.lastSyncedHash);
        boolean remoteChanged;
        if (!remote.sha256.isEmpty() && !ledger.lastRemoteSha256.isEmpty()) {
            remoteChanged = !remote.sha256.equals(ledger.lastRemoteSha256);
        } else {
            remoteChanged = remote.modifiedEpochSec != ledger.lastRemoteModified
                    || remote.sizeBytes != ledger.lastRemoteSize;
        }

        if (!localChanged && !remoteChanged) return Status.SYNCED;
        if (localChanged && !remoteChanged) return Status.LOCAL_NEWER;
        if (!localChanged) return Status.CLOUD_NEWER;
        return Status.CONFLICT;
    }
}
