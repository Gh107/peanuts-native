package dev.peanuts.ui;

import android.util.Log;

import dev.peanuts.importer.Native;

/**
 * The library's face of the importer (dev.peanuts.importer.Native: crates/archives/src/import through JNI). If libpeanuts_pack.so is not present or fails to load,
 * {@link #available()} is false and the library shows NSP/XCI files by their file names, without icons.
 */
public interface ImporterPort {
    boolean available();
    int keys(String prodKeysPath);
    String probe(String file);
    int icon(String file, String titleId, String outPng);
    int firmwareFonts(String firmwareDir, String outDir);
    String lastError();

    /** The importer when its native library loads, else the stub */
    static ImporterPort get() { return Holder.PORT; }

    /** Loads the user's prod.keys into the importer once per process (probe/icon/writeNup need them); false when there is no keys file or it does not load */
    static boolean ensureKeys(android.content.Context c) {
        if (Holder.KEYS_OK) return true;
        java.io.File k = dev.peanuts.PeanutsPrefs.keysFile(c);
        if (!k.isFile() || !get().available()) return false;
        if (get().keys(k.getPath()) == 0) { Holder.KEYS_OK = true; return true; }
        android.util.Log.w("peanuts", "keys: " + get().lastError());
        return false;
    }

    final class Holder {
        static final ImporterPort PORT = make();
        static volatile boolean KEYS_OK;
        private Holder() {}
        private static ImporterPort make() {
            try {
                Native.lastError();
                return new Direct();
            } catch (Throwable t) {   // UnsatisfiedLinkError from Native's static initializer: the library is not in this build
                Log.i("peanuts", "importer not available: " + t);
                return new Stub();
            }
        }
    }

    /** No importer in this build */
    final class Stub implements ImporterPort {
        @Override public boolean available() { return false; }
        @Override public int keys(String p) { return -1; }
        @Override public String probe(String f) { return null; }
        @Override public int icon(String f, String t, String o) { return -1; }
        @Override public int firmwareFonts(String d, String o) { return -1; }
        @Override public String lastError() { return "importer not available in this build"; }
    }

    /** Direct calls into dev.peanuts.importer.Native */
    final class Direct implements ImporterPort {
        private volatile String err = "";

        @Override public boolean available() { return true; }
        @Override public int keys(String p) {
            try { err = ""; return Native.keys(p); }
            catch (Throwable t) { err = t.toString(); Log.w("peanuts", "importer keys: " + t); return -1; }
        }
        @Override public String probe(String f) {
            try { err = ""; return Native.probe(f); }
            catch (Throwable t) { err = t.toString(); Log.w("peanuts", "importer probe: " + t); return null; }
        }
        @Override public int icon(String f, String t, String o) {
            try { err = ""; return Native.icon(f, t, o); }
            catch (Throwable ex) { err = ex.toString(); Log.w("peanuts", "importer icon: " + ex); return -1; }
        }
        @Override public int firmwareFonts(String d, String o) {
            try { err = ""; return Native.firmwareFonts(d, o); }
            catch (Throwable t) { err = t.toString(); Log.w("peanuts", "importer firmwareFonts: " + t); return -1; }
        }
        @Override public String lastError() {
            if (!err.isEmpty()) return err;
            try { String s = Native.lastError(); return s == null ? "" : s; }
            catch (Throwable t) { return ""; }
        }
    }
}
