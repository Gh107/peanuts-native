package dev.peanuts.importer;

/** The importer (crates/archives/src/import, through crates/android-pack-jni/src/importer.rs in libpeanuts_pack.so): NSP/XCI/NSZ/XCZ → .nup with the user's own keys, title probing, icons, shared fonts from a firmware folder. */
public final class Native {
    static { System.loadLibrary("peanuts_pack"); }
    private Native() {}
    public interface Progress { void on(String step, long done, long total); }
    public static native int    keys(String prodKeysPath);
    public static native String probe(String file);                                  // JSON array: [{"title_id","app_id","kind","version","programs","has_data","name","publisher","size","unpack","check"}], null on failure
    public static native int    icon(String file, String titleId, String outPng);     // titleId null = the first title with an icon
    public static native int    writeNup(String out, String[] inputs, String baseTitleId, long update, String[] without, Progress cb);   // update: -1 every one, 0 none, else only this version; without: add-ons left out (dev.peanuts.build.FileChoice)
    public static native int    extractExefs(String outDir, String[] inputs, String baseTitleId, Progress cb); // direct NSP/XCI: extracts ExeFS + writes nsp-direct.tsv (zero RomFS copy)
    public static native byte[] readRomfsFile(String spec, String relPath, int maxBytes); // direct NSP/XCI: one-shot read for RomfsCheck
    public static native int    firmwareFonts(String firmwareDir, String outDir);     // writes <outDir>/standard.ttf and nintendo_ext.ttf
    public static native String lastError();
    public static native void   setThreads(int n);                                   // worker threads for writeNup (0 = online CPUs capped at 6)
    public static native void   cancel(boolean on);                                  // Stop: a running writeNup returns -1 within a second; false before an import starts
}
