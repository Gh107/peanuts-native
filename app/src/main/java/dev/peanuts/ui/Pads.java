package dev.peanuts.ui;

import android.content.Context;
import android.hardware.input.InputManager;
import android.os.Handler;
import android.os.Looper;
import android.view.InputDevice;

import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;

/** Whether a controller is connected, by the game's own rule (GameActivity.gamepadLike), which glyphs its buttons wear, and calls when that changes */
public final class Pads {
    private static InputManager.InputDeviceListener listener;
    private static final List<Runnable> onChange = new CopyOnWriteArrayList<>();

    private Pads() {}

    public static boolean connected(Context c) {
        if (c.getSystemService(InputManager.class) == null) return true;   // unknown: the face buttons, as before
        return pad(c) != null;
    }

    /** The glyphs of the pad in use: an external pad before a handheld's built-in one ({@link PadGlyphs}) */
    static int style(Context c) {
        InputDevice d = pad(c);
        return d == null ? PadGlyphs.LETTERS : PadGlyphs.styleOf(d.getVendorId());
    }

    private static InputDevice pad(Context c) {
        InputManager im = c.getSystemService(InputManager.class);
        if (im == null) return null;
        InputDevice built = null;
        for (int id : im.getInputDeviceIds()) {
            InputDevice d = InputDevice.getDevice(id);
            if (d == null || d.isVirtual() || !(d.supportsSource(InputDevice.SOURCE_GAMEPAD) || d.supportsSource(InputDevice.SOURCE_JOYSTICK))) continue;
            if (d.isExternal()) return d;
            if (built == null) built = d;
        }
        return built;
    }

    /** Once a process for the listener; every change runs on the main thread when a device comes, goes or changes */
    static void watch(Context app, Runnable change) {
        if (!onChange.contains(change)) onChange.add(change);
        if (listener != null) return;
        InputManager im = app.getSystemService(InputManager.class);
        if (im == null) return;
        listener = new InputManager.InputDeviceListener() {
            @Override public void onInputDeviceAdded(int id) { changed(); }
            @Override public void onInputDeviceRemoved(int id) { changed(); }
            @Override public void onInputDeviceChanged(int id) { changed(); }
        };
        im.registerInputDeviceListener(listener, new Handler(Looper.getMainLooper()));
    }

    private static void changed() { for (Runnable r : onChange) r.run(); }
}
