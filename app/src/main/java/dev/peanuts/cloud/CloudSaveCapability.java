package dev.peanuts.cloud;

/** Capabilities supported by a {@link CloudSaveBackend}. UI controls gate strictly on these flags. */
public enum CloudSaveCapability {
    LIST,
    UPLOAD,
    DOWNLOAD,
    DELETE,
    METADATA_INFO,
    AUTO_SYNC
}
