package dev.peanuts.cloud;

import android.app.Activity;
import android.content.Context;

import java.util.ArrayList;
import java.util.Collections;
import java.util.EnumSet;
import java.util.List;
import java.util.Set;

import dev.peanuts.online.OnlineText;
import dev.peanuts.online.RustendoProvider;

/** Bridge exposing Rustendo's {@code /api/saves} ({@code scsi}) cloud saves through the neutral {@link CloudSaveBackend} contract. */
public final class RustendoCloudBackend implements CloudSaveBackend {
    public static final String ID = "rustendo";
    public static final RustendoCloudBackend INSTANCE = new RustendoCloudBackend();
    public static final long MAX_SAVE_BYTES = 40L * 1024 * 1024;

    private static final Set<CloudSaveCapability> CAPS = Collections.unmodifiableSet(EnumSet.allOf(CloudSaveCapability.class));

    private RustendoCloudBackend() {}

    @Override public String id() { return ID; }
    @Override public String displayName() { return "Rustendo"; }
    @Override public Kind kind() { return Kind.ONLINE_PROVIDER; }
    @Override public String attributionLine() { return "Service provided by Rustendo"; }
    @Override public boolean enabled() { return dev.peanuts.app.BuildConfig.RUSTENDO; }
    @Override public Set<CloudSaveCapability> capabilities() { return CAPS; }
    @Override public long maxSaveBytes() { return MAX_SAVE_BYTES; }

    @Override public boolean configured(Context c, String uid) {
        return RustendoProvider.cloudConfigured(c, uid);
    }

    @Override public boolean needsPermission(Context c, String uid) {
        return RustendoProvider.cloudNeedsPermission(c, uid);
    }

    @Override public String permissionTitle() { return OnlineText.scopeTitle("saves"); }
    @Override public String permissionMessage() { return OnlineText.featureNeedsPermission("saves", "Rustendo"); }
    @Override public String permissionDetail() { return OnlineText.scopeSummary("saves"); }
    @Override public String permissionAction() { return OnlineText.UPDATE_PERMISSIONS; }

    @Override public void requestPermission(Activity a, String uid, Runnable onUpdated) {
        RustendoProvider.upgradePermissionsFromCloud(a, uid, onUpdated);
    }

    @Override public String subtitle(Context c, String uid) {
        return RustendoProvider.cloudSubtitle(c, uid);
    }

    @Override public Result<List<CloudSaveEntry>> list(Context c, String uid) {
        RustendoProvider.CloudResult<List<RustendoProvider.CloudEntryData>> r = RustendoProvider.cloudList(c, uid);
        if (!r.ok) return Result.fail(r.outcome, r.httpCode, errorMessage(r.outcome, "list"));
        List<CloudSaveEntry> out = new ArrayList<>();
        for (RustendoProvider.CloudEntryData d : r.value) {
            out.add(CloudSaveEntry.fromInfoHeader(d.titleId, d.sizeBytes, d.modifiedEpochSec, d.info));
        }
        return Result.ok(out, r.httpCode);
    }

    @Override public Result<Void> download(Context c, String uid, String titleId, java.io.File target) {
        RustendoProvider.CloudResult<Void> r = RustendoProvider.cloudDownload(c, uid, titleId, target);
        if (!r.ok) return Result.fail(r.outcome, r.httpCode, errorMessage(r.outcome, "download"));
        return Result.ok(r.value, r.httpCode);
    }

    @Override public Result<Void> upload(Context c, String uid, String titleId, java.io.File archive, CloudSaveEntry meta) {
        String info = meta == null ? null : CloudSaveEntry.formatInfoHeader(
                meta.modifiedEpochSec, meta.sha256, meta.fileCount, meta.deviceName);
        RustendoProvider.CloudResult<Void> r = RustendoProvider.cloudUpload(c, uid, titleId, archive, info);
        if (!r.ok) return Result.fail(r.outcome, r.httpCode, errorMessage(r.outcome, "upload"));
        return Result.ok(null, r.httpCode);
    }

    @Override public Result<Void> delete(Context c, String uid, String titleId) {
        RustendoProvider.CloudResult<Void> r = RustendoProvider.cloudDelete(c, uid, titleId);
        if (!r.ok) return Result.fail(r.outcome, r.httpCode, errorMessage(r.outcome, "delete"));
        return Result.ok(null, r.httpCode);
    }

    @Override public Result<Void> testConnection(Context c, String uid) {
        Result<List<CloudSaveEntry>> r = list(c, uid);
        return r.ok ? Result.ok(null, r.httpCode) : Result.fail(r.errorCode, r.httpCode, r.message);
    }

    private static String errorMessage(String outcome, String action) {
        if ("MISSING_PERMISSION".equals(outcome)) return OnlineText.featureNeedsPermission("saves", "Rustendo");
        if ("NOT_GRANTED".equals(outcome)) return "Sign in again to allow Rustendo cloud saves.";
        if ("SIGNED_OUT".equals(outcome)) return "Sign in to Rustendo under Users first.";
        if ("WAITING".equals(outcome)) return "Rustendo asked Peanuts to wait a moment.";
        if ("NETWORK".equals(outcome) || "UNAVAILABLE".equals(outcome)) return "Rustendo did not answer.";
        return "Could not " + action + " the Rustendo cloud save.";
    }
}
