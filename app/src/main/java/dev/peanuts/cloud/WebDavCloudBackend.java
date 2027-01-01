package dev.peanuts.cloud;

import android.content.Context;

import java.io.IOException;
import java.util.Collections;
import java.util.EnumSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/** Universal WebDAV / Nextcloud cloud save backend (works completely independently of online play providers). */
public final class WebDavCloudBackend implements CloudSaveBackend {
    public static final String ID = "webdav";
    public static final WebDavCloudBackend INSTANCE = new WebDavCloudBackend();

    private static final Set<CloudSaveCapability> CAPS = Collections.unmodifiableSet(EnumSet.allOf(CloudSaveCapability.class));

    private WebDavCloudBackend() {}

    @Override public String id() { return ID; }
    @Override public String displayName() { return "WebDAV / Nextcloud"; }
    @Override public Kind kind() { return Kind.WEBDAV; }
    @Override public String attributionLine() { return null; }
    @Override public boolean enabled() { return true; }
    @Override public Set<CloudSaveCapability> capabilities() { return CAPS; }
    @Override public long maxSaveBytes() { return WebDavCloudClient.MAX_SAVE_BYTES; }

    @Override public boolean configured(Context c, String uid) {
        return WebDavCloudClient.validateBaseUrl(CloudSaveStore.webDavUrl(c)) != null;
    }

    @Override public String subtitle(Context c, String uid) {
        String u = WebDavCloudClient.validateBaseUrl(CloudSaveStore.webDavUrl(c));
        return u == null ? "Not configured" : u;
    }

    private WebDavCloudClient client(Context c) {
        String url = CloudSaveStore.webDavUrl(c);
        String prefix = CloudSaveStore.webDavPrefix(c);
        Map<String, Object> creds = CloudSaveStore.readWebDavCreds(c);
        String user = CloudJson.str(creds, "user", 256);
        String pass = CloudJson.str(creds, "pass", 512);
        return new WebDavCloudClient(url, prefix, user, pass == null ? new char[0] : pass.toCharArray());
    }

    @Override public Result<List<CloudSaveEntry>> list(Context c, String uid) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "WebDAV is not configured.");
        try { return Result.ok(client(c).list(uid)); }
        catch (WebDavCloudClient.AuthException e) { return Result.fail("auth", e.httpCode, "WebDAV sign-in failed."); }
        catch (IOException | RuntimeException e) { return Result.fail("network", 0, "Could not list WebDAV saves."); }
    }

    @Override public Result<Void> download(Context c, String uid, String titleId, java.io.File target) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "WebDAV is not configured.");
        try { client(c).download(uid, titleId, maxSaveBytes(), target); return Result.ok(null); }
        catch (WebDavCloudClient.AuthException e) { return Result.fail("auth", e.httpCode, "WebDAV sign-in failed."); }
        catch (IOException | RuntimeException e) { return Result.fail("network", 0, "Could not download WebDAV save."); }
    }

    @Override public Result<Void> upload(Context c, String uid, String titleId, java.io.File archive, CloudSaveEntry meta) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "WebDAV is not configured.");
        try {
            boolean hasStrongTag = client(c).upload(uid, titleId, archive, meta);
            return hasStrongTag ? Result.ok(null) : Result.unverifiedUpload(CloudSaveText.WEBDAV_UPLOAD_UNVERIFIED);
        } catch (WebDavCloudClient.AuthException e) { return Result.fail("auth", e.httpCode, "WebDAV sign-in failed."); }
        catch (IOException | RuntimeException e) { return Result.fail("network", 0, "Could not upload WebDAV save."); }
    }

    @Override public Result<Void> delete(Context c, String uid, String titleId) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "WebDAV is not configured.");
        try { client(c).delete(uid, titleId); return Result.ok(null); }
        catch (WebDavCloudClient.AuthException e) { return Result.fail("auth", e.httpCode, "WebDAV sign-in failed."); }
        catch (IOException | RuntimeException e) { return Result.fail("network", 0, "Could not delete WebDAV save."); }
    }

    @Override public Result<Void> testConnection(Context c, String uid) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "WebDAV is not configured.");
        try {
            int code = client(c).testConnection();
            if (code == 401 || code == 403) return Result.fail("auth", code, "WebDAV sign-in failed.");
            if (code >= 200 && code < 300) return Result.ok(null, code);
            return Result.fail("http", code, "Server answered HTTP " + code + ".");
        } catch (IOException | RuntimeException e) {
            return Result.fail("network", 0, "Could not reach the WebDAV server.");
        }
    }
}
