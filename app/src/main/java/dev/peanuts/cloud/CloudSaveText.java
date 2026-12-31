package dev.peanuts.cloud;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/**
 * Clean player-facing text for Cloud saves. Follows {@code UI-RULES.md}: no separator glyphs,
 * no em or en dashes, no exclamation marks, and no emoji. Plain Java.
 */
public final class CloudSaveText {
    private CloudSaveText() {}

    public static final String TITLE = "Cloud saves";
    public static final String BACKENDS = "Services";
    public static final String SYNC_SETTINGS = "Sync";
    public static final String SAVED_IN_CLOUD = "Games and saves";
    public static final String DEFAULT_SERVICE = "Default service";
    public static final String AUTO_UPLOAD = "Upload saves after playing";
    public static final String AUTO_UPLOAD_LINE = "Uploads only when the local save is newer and has no conflict. Off by default.";
    public static final String WIFI_ONLY = "Wi-Fi only";
    public static final String WIFI_ONLY_LINE = "Skip automatic uploads on mobile data.";
    public static final String LIST_FAILED = "Could not check cloud saves. Try again.";
    public static final String CHECK_ALL = "Check all";
    public static final String UPLOAD_ALL_NEWER = "Upload newer";
    public static final String CONFIGURE = "Configure";
    public static final String TEST_CONNECTION = "Test connection";
    public static final String DISCONNECT = "Disconnect";
    public static final String SAVE = "Save";
    public static final String CANCEL = "Cancel";
    public static final String CLOSE = "Close";
    public static final String UPLOAD_SAVE = "Upload save";
    public static final String DOWNLOAD_SAVE = "Download save";
    public static final String KEEP_LOCAL = "Keep local (upload)";
    public static final String USE_CLOUD = "Use cloud (download)";
    public static final String REPLACE_TITLE = "Replace cloud save?";
    public static final String DIFFERENT_SAVES = "The local and cloud saves differ";
    public static final String NEWER_CLOUD = "The cloud save is newer";
    public static final String REPLACE_BODY = "Upload this device's save instead? You can recover the previous cloud copy on this device under Restore saves.";
    public static final String REPLACE = "Replace cloud save";
    public static final String DELETE_CLOUD = "Delete from cloud";
    public static final String DELETE_CLOUD_TITLE = "Delete cloud save?";
    public static final String DELETE_CLOUD_BODY = "Removes only the cloud copy. Your local save on this device stays untouched.";
    public static final String DOWNLOAD_NOTE = "Your current local save is backed up automatically before downloading.";
    public static final String FUTURE_BACKENDS_NOTE = "More storage services such as Dropbox or Google Drive can plug into this same screen later without touching online play.";
    public static final String NOT_CONFIGURED = "Not configured";
    public static final String NO_BACKEND_LINE = "Set up Rustendo, WebDAV, or a synced folder";
    public static final String CHECKING = "Checking cloud saves";
    public static final String UPLOADING = "Uploading save";
    public static final String DOWNLOADING = "Downloading save";
    public static final String RESTORING = "Restoring save";
    public static final String DELETING = "Deleting cloud save";
    public static final String NO_SAVES_FOUND = "No local or cloud saves found yet.";
    public static final String LOCAL_LABEL = "On this device";
    public static final String CLOUD_LABEL = "In cloud";
    public static final String NO_LOCAL = "No local save yet";
    public static final String NO_CLOUD = "Not backed up yet";
    public static final String SAVE_BUSY = "A save operation is in progress. Try again when it finishes.";
    public static final String GAME_RUNNING = "Stop the game before uploading or downloading its save.";
    public static final String WEBDAV_TITLE = "WebDAV / Nextcloud";
    public static final String WEBDAV_UPLOAD_UNVERIFIED = "Uploaded to WebDAV. The unverified copy may still show a conflict.";
    public static final String WEBDAV_CONFLICT_NOTE = "Peanuts could not verify this save. Some WebDAV servers omit reliable version tags. Automatic uploads skip this save.";
    public static final String WEBDAV_URL_HINT = "https://cloud.example.org/remote.php/dav/files/name";
    public static final String WEBDAV_PREFIX_HINT = "Folder (default peanuts-saves)";
    public static final String WEBDAV_USER_HINT = "Username";
    public static final String WEBDAV_PASS_HINT = "Password or app password";
    public static final String WEBDAV_URL_BAD = "Enter a valid HTTPS URL, or http://127.0.0.1 with a port for local testing.";
    public static final String FOLDER_TITLE = "Synced folder";
    public static final String FOLDER_HINT = "/storage/emulated/0/PeanutsCloudSaves";
    public static final String FOLDER_HELP = "Works with Syncthing, FolderSync, DriveSync, SD cards, or NAS mounts. Each user gets a subfolder.";
    public static final String CONNECTION_OK = "Connection works.";
    public static final String SAVED_SETTINGS = "Saved.";
    public static final String CONFLICT_TITLE = "Both saves changed";
    public static final String ALL_SERVICES_NOTE = "For WebDAV, synced folders, and automatic upload settings, open Cloud saves in Library settings.";
    public static final String OPEN_ALL_SERVICES = "Open all cloud save settings";

    public static String statusLabel(CloudSaveState.Status s) {
        if (s == null) return "Not checked";
        switch (s) {
            case EMPTY: return "No save";
            case LOCAL_ONLY: return "Not backed up";
            case CLOUD_ONLY: return "Cloud only";
            case SYNCED: return "Synced";
            case LOCAL_NEWER: return "Local is newer";
            case CLOUD_NEWER: return "Cloud is newer";
            case CONFLICT: return "Conflict";
            default: return "Unknown";
        }
    }

    static String uploadSummary(int uploaded, int unverified, int conflicts, int failed) {
        if (unverified == 0) return "Uploaded " + uploaded + ", conflicts " + conflicts + ", failed " + failed + ".";
        String count = "Uploaded " + uploaded + " (" + unverified + " unverified)";
        if (conflicts == 0 && failed == 0) return count + ". Check for conflicts.";
        return count + ", skipped " + conflicts + ", failed " + failed + ".";
    }

    public static String formatSize(long bytes) {
        if (bytes < 1024) return bytes + " B";
        if (bytes < 1024 * 1024) return String.format(Locale.ROOT, "%.1f KB", bytes / 1024.0);
        return String.format(Locale.ROOT, "%.1f MB", bytes / (1024.0 * 1024.0));
    }

    public static String formatDate(long epochSec) {
        if (epochSec <= 0) return "Unknown time";
        return new SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault()).format(new Date(epochSec * 1000L));
    }

    public static String summaryLine(long epochSec, long sizeBytes, int files, String device) {
        StringBuilder sb = new StringBuilder();
        sb.append(formatDate(epochSec)).append(", ").append(formatSize(sizeBytes));
        if (files > 0) sb.append(", ").append(files).append(files == 1 ? " file" : " files");
        if (device != null && !device.isEmpty()) sb.append(", ").append(device);
        return sb.toString();
    }

    public static String conflictBody(String gameName) {
        return "Both the local save for " + gameName + " and the cloud copy changed since the last sync. Choose which one to keep.";
    }
}
