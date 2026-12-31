package dev.peanuts.app;

import java.nio.ByteBuffer;

/**
 * The host's touch code without a host (libpeanuts_pack.so, crates/android-pack-jni/src/touch_try.rs over crates/rt-horizon/src/touch_controls.rs): what Settings' preview and the
 * layout editor's Try press the controls with, so a hold, a slide, a stick past its edge and two buttons at once feel as in a game. One state per view, in a
 * direct buffer. Where the library is missing (an APK for another processor) the controls are drawn and stay unpressed
 */
final class TouchTry {
    private static final boolean LOADED = load();
    private static boolean load() {
        try { System.loadLibrary("peanuts_pack"); return true; }
        catch (UnsatisfiedLinkError e) { android.util.Log.w("peanuts", "on-screen controls: no Try here: " + e.getMessage()); return false; }
    }

    private final ByteBuffer state = LOADED ? ByteBuffer.allocateDirect(size()) : null;
    TouchTry() { if (LOADED) init(state); }

    /** As Native.touchLayout and Native.touchControlsSet: the controls of a w x h view, six floats each */
    void set(int w, int h, float[] controls) { if (LOADED) set(state, w, h, controls); }
    /** As Native.touchDpadShape, after each set */
    void dpadShape(int i, float wide, float tall, boolean centre) { if (LOADED) dpadShape(state, i, wide, tall, centre); }
    /** As Native.touchTune */
    void tune(int pair, int diagonal, boolean slide, int method, int contact) { if (LOADED) tune(state, pair, diagonal, slide, method, contact); }
    /** As Native.touch2 */
    void touch(int action, int id, float x, float y, float size) { if (LOADED) touch(state, action, id, x, y, size); }
    /** As Native.touchControlsState */
    void state(long[] pressed, float[] sticks) { if (LOADED) state(state, pressed, sticks); }

    private static native int size();
    private static native void init(ByteBuffer state);
    private static native void tune(ByteBuffer state, int pair, int diagonal, boolean slide, int method, int contact);
    private static native void set(ByteBuffer state, float w, float h, float[] controls);
    private static native void dpadShape(ByteBuffer state, int i, float wide, float tall, boolean centre);
    private static native void touch(ByteBuffer state, int action, int id, float x, float y, float size);
    private static native void state(ByteBuffer state, long[] pressed, float[] sticks);
}
