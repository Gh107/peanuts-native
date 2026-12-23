package dev.peanuts.ingame;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileNotFoundException;

/**
 * The session reports (Session: the app's external files, reports/*.txt and *.json, and the session card's picture), read-only, for the share sheet of the Peanuts tab's Session report:
 * content://<application ID>.reports/<file name>.
 */
public final class ReportProvider extends ContentProvider {
    public static Uri uri(Context c, File f) { return Uri.parse("content://" + c.getPackageName() + ".reports/" + Uri.encode(f.getName())); }

    private static boolean valid(String n) { return n != null && !n.contains("/") && !n.startsWith(".") && (n.endsWith(".txt") || n.endsWith(".json") || n.endsWith(".png")); }

    private File file(Uri uri) throws FileNotFoundException {
        String n = uri.getLastPathSegment();
        if (uri.getPathSegments().size() != 1 || !valid(n)) throw new FileNotFoundException(String.valueOf(uri));
        File f = new File(Session.dir(getContext()), n);
        if (!f.isFile()) throw new FileNotFoundException(n);
        return f;
    }

    @Override public boolean onCreate() { return true; }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) throw new SecurityException("session reports are read-only");
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sort) {
        File f;
        try { f = file(uri); } catch (FileNotFoundException e) { return null; }
        MatrixCursor c = new MatrixCursor(new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
        c.addRow(new Object[] {f.getName(), f.length()});
        return c;
    }

    @Override public String getType(Uri uri) {
        String n = uri.getLastPathSegment();
        return !valid(n) ? null : n.endsWith(".json") ? "application/json" : n.endsWith(".png") ? "image/png" : "text/plain";
    }

    @Override public Uri insert(Uri uri, ContentValues v) { throw new UnsupportedOperationException(); }
    @Override public int delete(Uri uri, String s, String[] a) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri uri, ContentValues v, String s, String[] a) { throw new UnsupportedOperationException(); }
}
