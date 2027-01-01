package dev.peanuts.online;

import java.io.File;
import java.io.IOException;

/** Exercise the same binary transport used by RustendoAccount against the test server. */
public final class SaveDownloadHttp {
    private SaveDownloadHttp() {}

    public static void get(String base, int cap, File file) throws IOException {
        NextendoApi api = new NextendoApi(base, "", (warning, text) -> {}, new NextendoApi.Wait() {
            public long until() { return 0; }
            public void until(long time) {}
        }, System::currentTimeMillis);
        if (!api.callBytes("GET", "/archive", null, null, null, null, cap, file).ok()) {
            throw new AssertionError("download failed");
        }
    }
}
