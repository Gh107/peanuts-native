package dev.peanuts.cloud;

import android.content.Context;

import java.util.List;
import java.util.Set;

/**
 * Provider-neutral cloud save backend contract. Implemented by online providers (such as Rustendo),
 * universal self-hosted protocols (WebDAV / Nextcloud), and non-online storage adapters (Synced folder).
 */
public interface CloudSaveBackend {
    enum Kind { ONLINE_PROVIDER, WEBDAV, FOLDER, STORAGE_SERVICE }

    final class Result<T> {
        public final boolean ok;
        public final T value;
        public final String errorCode;
        public final int httpCode;
        public final String message;
        /** The ZIP was stored, but this upload cannot establish a new sync baseline. */
        public final boolean unverifiedUpload;

        private Result(boolean ok, T value, String errorCode, int httpCode, String message, boolean unverifiedUpload) {
            this.ok = ok;
            this.value = value;
            this.errorCode = errorCode == null ? "" : errorCode;
            this.httpCode = httpCode;
            this.message = message == null ? "" : message;
            this.unverifiedUpload = unverifiedUpload;
        }

        public static <T> Result<T> ok(T value) { return ok(value, 200); }
        public static <T> Result<T> ok(T value, int httpCode) { return new Result<>(true, value, "", httpCode, "", false); }
        public static Result<Void> unverifiedUpload(String message) {
            return new Result<>(true, null, "", 200, message, true);
        }
        public static <T> Result<T> fail(String errorCode, int httpCode, String message) {
            return new Result<>(false, null, errorCode, httpCode, message, false);
        }
    }

    String id();
    String displayName();
    Kind kind();
    String subtitle(Context c, String uid);
    String attributionLine();

    boolean enabled();
    boolean configured(Context c, String uid);
    default boolean needsPermission(Context c, String uid) { return false; }
    default String permissionTitle() { return CloudSaveText.TITLE; }
    default String permissionMessage() { return ""; }
    default String permissionDetail() { return ""; }
    default String permissionAction() { return ""; }
    default void requestPermission(android.app.Activity a, String uid, Runnable onUpdated) {}
    Set<CloudSaveCapability> capabilities();
    default boolean has(CloudSaveCapability cap) { return capabilities().contains(cap); }
    long maxSaveBytes();

    // Blocking calls (invoke off the UI thread).
    Result<List<CloudSaveEntry>> list(Context c, String uid);
    default Result<List<CloudSaveEntry>> listForTitle(Context c, String uid, String titleId) {
        return list(c, uid);
    }
    /** Write only into a fresh caller-owned staging file. Restore only on success and discard the file on every exit. */
    Result<Void> download(Context c, String uid, String titleId, java.io.File target);
    Result<Void> upload(Context c, String uid, String titleId, java.io.File archive, CloudSaveEntry meta);
    Result<Void> delete(Context c, String uid, String titleId);
    Result<Void> testConnection(Context c, String uid);
}
