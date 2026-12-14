package dev.peanuts.ui;

import android.app.Application;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;

/**
 * Puts the chosen theme on a process before its first activity (Themes.start). A provider is made before the application's onCreate, in the process
 * it is declared for, so it needs no line in upstream's NxApp: one entry per process whose screens read pn_* (the launcher's, the readiness check's,
 * the game's: its start cover and the second screen's pages). It serves nothing.
 */
public class ThemeStart extends ContentProvider {
    @Override public boolean onCreate() {
        Context c = getContext();
        if (c instanceof Application) Themes.start((Application) c);
        return true;
    }

    /** The game's process (GameActivity, StartCover, GameScreen) */
    public static final class Game extends ThemeStart {}
    /** The readiness check's process (ReadinessActivity) */
    public static final class Readiness extends ThemeStart {}

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sort) { return null; }
    @Override public String getType(Uri uri) { return null; }
    @Override public Uri insert(Uri uri, ContentValues values) { return null; }
    @Override public int delete(Uri uri, String selection, String[] args) { return 0; }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { return 0; }
}
