package dev.peanuts.build;

import java.io.File;
import java.io.IOException;
import java.util.List;

/**
 * The .nup importer's Java face (dev.peanuts.importer.Native, the JNI over crates/archives/src/import): without the native library, {@link #available()} is false
 * and an NSP/XCI build says so.
 */
public final class Importer {
    interface Progress { void on(String step, long done, long total); }

    private Importer() {}

    static boolean available() {
        try { dev.peanuts.importer.Native.lastError(); return true; } catch (Throwable t) { return false; }
    }

    static String lastError() {
        try {
            String s = dev.peanuts.importer.Native.lastError();
            return s == null ? "" : s;
        } catch (Throwable t) {
            return "";
        }
    }

    /** 0 ok, else the importer's code (lastError says why) */
    static int keys(File prodKeys) throws ReflectiveOperationException {
        try { return dev.peanuts.importer.Native.keys(prodKeys.getPath()); }
        catch (LinkageError e) { throw new ReflectiveOperationException(e); }
    }

    static String probe(File f) throws ReflectiveOperationException {
        try {
            String s = dev.peanuts.importer.Native.probe(f.getPath());
            return s == null ? "" : s;
        } catch (LinkageError e) { throw new ReflectiveOperationException(e); }
    }

    public static byte[] readRomfsFileWithKeys(String spec, String clean, int maxBytes, String keysPath) throws IOException {
        try {
            byte[] data = dev.peanuts.importer.Native.readRomfsFile(spec, clean, maxBytes);
            if (data == null && keysPath != null && new File(keysPath).isFile()) {
                if (dev.peanuts.importer.Native.keys(keysPath) == 0) {
                    data = dev.peanuts.importer.Native.readRomfsFile(spec, clean, maxBytes);
                }
            }
            return data;
        } catch (Throwable t) {
            throw new IOException("cannot read " + clean + " from " + spec + ": " + t.getMessage(), t);
        }
    }

    /** Stop (on), or clear a Stop meant for an earlier import (off, before one starts). An older importer without it: nothing (Stop then waits for the end) */
    static void cancel(boolean on) {
        try { dev.peanuts.importer.Native.cancel(on); } catch (LinkageError t) { /* no such native method: the import runs to its end, as before */ }
    }

    /**
     * What an import of these files takes, from the probe (the importer loaded with keys): {the .nup's bytes (the CNMT's sizes of the titles of appId), the
     * bytes of solid compressed files it unpacks into a temporary file, the bytes it reads once more to check: 0 since blocks are checked as they are written}. A file the probe cannot
     * size (an older importer, no title of appId in it) counts with its own length. An update or DLC that stays out (take) counts nothing
     */
    static long[] sizes(List<File> inputs, String appId, FileChoice take) {
        long[] s = new long[3];
        for (File f : inputs) {
            long nup = -1;
            try {
                org.json.JSONArray a = new org.json.JSONArray(probe(f));
                for (int i = 0; i < a.length(); i++) {
                    org.json.JSONObject o = a.getJSONObject(i);
                    if (!o.has("size") || !appId.equalsIgnoreCase(o.optString("app_id"))) continue;
                    nup = Math.max(0, nup);
                    if (!takes(take, o)) continue;
                    nup += o.optLong("size"); s[1] += o.optLong("unpack"); s[2] += o.optLong("check");
                }
            } catch (Exception | LinkageError t) { /* not sized: its length below */ }
            s[0] += nup >= 0 ? nup : f.length();
        }
        return s;
    }

    private static boolean takes(FileChoice take, org.json.JSONObject o) {
        int kind = o.optInt("kind");
        return kind == Reimport.UPDATE ? take.update(o.optLong("version")) : kind != Reimport.DLC || take.dlc(o.optString("title_id"));
    }

    /** The titles of appId these files hold (the importer loaded with keys); empty when one of them cannot be read */
    static List<Reimport.Part> parts(List<File> inputs, String appId) {
        List<Reimport.Part> out = new java.util.ArrayList<>();
        try {
            for (File f : inputs) {
                org.json.JSONArray a = new org.json.JSONArray(probe(f));
                for (int i = 0; i < a.length(); i++) {
                    org.json.JSONObject o = a.getJSONObject(i);
                    if (appId.equalsIgnoreCase(o.optString("app_id"))) out.add(new Reimport.Part(o.optInt("kind"), o.optString("title_id"), o.optLong("version"), f, o.optBoolean("has_data", true)));
                }
            }
        } catch (Exception | LinkageError t) { return new java.util.ArrayList<>(); }
        return out;
    }

    static int writeNup(File out, List<File> inputs, String baseTitleId, FileChoice take, Progress cb) throws ReflectiveOperationException {
        // A direct call: the callback must be a real class implementing Native.Progress (ART's CheckJNI aborts a CallVoidMethod on a java.lang.reflect.Proxy)
        String[] in = new String[inputs.size()];
        for (int i = 0; i < in.length; i++) in[i] = inputs.get(i).getPath();
        return dev.peanuts.importer.Native.writeNup(out.getPath(), in, baseTitleId, take.update, take.without.toArray(new String[0]), (step, done, total) -> cb.on(step, done, total));
    }

    static int extractExefs(File outDir, List<File> inputs, String baseTitleId, Progress cb) throws ReflectiveOperationException {
        String[] in = new String[inputs.size()];
        for (int i = 0; i < in.length; i++) in[i] = inputs.get(i).getPath();
        return dev.peanuts.importer.Native.extractExefs(outDir.getPath(), in, baseTitleId, cb == null ? null : (step, done, total) -> cb.on(step, done, total));
    }
}
