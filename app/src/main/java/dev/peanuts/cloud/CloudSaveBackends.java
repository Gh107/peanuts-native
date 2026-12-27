package dev.peanuts.cloud;

import android.content.Context;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;

/**
 * Central registry of all cloud save backends (online providers with {@code CLOUD_SAVES} capability plus
 * universal non-online sync backends such as WebDAV / Nextcloud and Synced folder).
 */
public final class CloudSaveBackends {
    private static final List<CloudSaveBackend> ALL = Collections.unmodifiableList(Arrays.asList(
            RustendoCloudBackend.INSTANCE,
            WebDavCloudBackend.INSTANCE,
            FolderCloudBackend.INSTANCE
    ));

    private CloudSaveBackends() {}

    public static List<CloudSaveBackend> all() { return ALL; }

    public static List<CloudSaveBackend> enabled() {
        List<CloudSaveBackend> out = new ArrayList<>();
        for (CloudSaveBackend b : ALL) if (b.enabled()) out.add(b);
        return out;
    }

    public static List<CloudSaveBackend> configured(Context c, String uid) {
        List<CloudSaveBackend> out = new ArrayList<>();
        for (CloudSaveBackend b : ALL) if (b.enabled() && b.configured(c, uid)) out.add(b);
        return out;
    }

    public static CloudSaveBackend byId(String id) {
        if (id == null || id.isEmpty()) return null;
        for (CloudSaveBackend b : ALL) if (b.id().equalsIgnoreCase(id)) return b;
        return null;
    }

    public static CloudSaveBackend selected(Context c, String uid) {
        String saved = CloudSaveStore.activeBackendId(c);
        CloudSaveBackend b = byId(saved);
        if (b != null && b.enabled() && b.configured(c, uid)) return b;
        List<CloudSaveBackend> cfg = configured(c, uid);
        return cfg.isEmpty() ? null : cfg.get(0);
    }
}
