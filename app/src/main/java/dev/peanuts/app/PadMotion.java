package dev.peanuts.app;

import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Handler;
import android.os.HandlerThread;
import android.view.InputDevice;

import dev.peanuts.controllers.JoyCon;
import dev.peanuts.controllers.PadPrefs;
import dev.peanuts.controllers.PadSensors;

import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * A gamepad's gyroscope and accelerometer supply its player's six-axis sensor through InputDevice.getSensorManager() (Android 12+).
 * Native.padMotion passes the samples to nxhost_input_motion, which removes the gyro's rest offset. The host handles the phone's own
 * sensors separately and uses them for player 1 until controller motion arrives. A device change can supply a missing sensor pair.
 * Sensors run only while the screen is resumed and the game is not paused. The rate is 200 Hz, the most Android gives an app
 * without the high-sampling-rate permission.
 */
final class PadMotion {
    private static final int PERIOD_US = 5000;
    // Nintendo's controllers (USB vendor 0x057e: Pro Controller, Joy-Con) through the kernel's hid-nintendo report the controller's own IMU frame (X toward
    // the triggers, Y to the left, Z up out of the buttons; the driver turns the right Joy-Con to match), which is the six-axis sensor's frame turned half a turn about Z:
    // yaw was right, pitch and roll came inverted (issue #117). X and Y of both sensors are negated, a rotation, so the accelerometer's gravity stays consistent with the gyro
    static final int NINTENDO_VENDOR = 0x057e;
    static boolean halfTurn(int vendorId) { return vendorId == NINTENDO_VENDOR; }

    private final Map<Integer, Pad> pads = new HashMap<>();   // main thread only
    private volatile HandlerThread thread;
    private volatile Handler handler;   // read by the sensor thread too
    private boolean on;

    /** One pad: its sensors, and the last accelerometer sample (the gyroscope sample is sent with it) */
    private final class Pad implements SensorEventListener {
        final int id; final String name; final SensorManager sm; final Sensor acc, gyro;
        final float s;   // -1 turns X and Y half a turn about Z (halfTurn), else 1
        final JoyCon joy;   // a single Joy-Con, held sideways: a quarter turn more; null for any other
        private final float[] a = new float[3]; private boolean haveA;   // handler thread
        private volatile boolean registered, dead;
        Pad(int id, String name, SensorManager sm, Sensor acc, Sensor gyro, boolean halfTurn, JoyCon joy) { this.id = id; this.name = name; this.sm = sm; this.acc = acc; this.gyro = gyro; this.s = halfTurn ? -1f : 1f; this.joy = joy; }
        private float x(SensorEvent e) { return s * (joy == null ? e.values[0] : joy.sensorX(e.values[0], e.values[1])); }
        private float y(SensorEvent e) { return s * (joy == null ? e.values[1] : joy.sensorY(e.values[0], e.values[1])); }
        @Override public void onSensorChanged(SensorEvent e) {
            if (dead) return;
            if (e.sensor.getType() == acc.getType()) { a[0] = x(e); a[1] = y(e); a[2] = e.values[2]; haveA = true; }
            else if (e.sensor.getType() == gyro.getType() && haveA && !Native.padMotion(id, a[0], a[1], a[2], x(e), y(e), e.values[2])) {
                dead = true;   // the host takes no controller motion: stop asking
                if (handler != null) handler.post(() -> unregister(this));
            }
        }
        @Override public void onAccuracyChanged(Sensor s, int accuracy) {}
    }

    /** A gamepad with a player (GameActivity.padConnected). half: the right half of a pair of Joy-Cons, whose sensors are the pair's, -1 for any other */
    void attach(int deviceId, int half) {
        if (pads.containsKey(deviceId)) return;
        InputDevice d = InputDevice.getDevice(half < 0 ? deviceId : half);
        if (d == null) return;
        SensorManager sm = d.getSensorManager();
        Sensor acc = PadSensors.acceleration(sm), gyro = PadSensors.rotation(sm);
        if (acc == null || gyro == null) {
            pads.put(deviceId, null);
            List<Sensor> all = sm == null ? null : sm.getSensorList(Sensor.TYPE_ALL);
            Native.note("padmotion: " + d.getName() + " has no " + (gyro == null ? "gyroscope" : "accelerometer") + " through Android (sensors: " + (all == null || all.isEmpty() ? "none" : all.size()) + ")");
            return;
        }
        boolean turn = halfTurn(d.getVendorId());
        JoyCon joy = half < 0 ? PadPrefs.joyCon(d) : null;
        Pad p = new Pad(deviceId, d.getName(), sm, acc, gyro, turn, joy);
        pads.put(deviceId, p);
        Native.note("padmotion: " + p.name + ": gyroscope " + gyro.getName() + ", accelerometer " + acc.getName()
                + (turn ? "; Nintendo controller: X and Y turned half a turn about Z (hid-nintendo's frame)" : "") + (joy != null ? ", and a quarter turn: held sideways" : ""));
        if (on) register(p);
    }

    // The input device can gain sensor capabilities after its first button event.
    void changed(int deviceId, int half) {
        Pad pad = pads.get(deviceId);
        if (pad != null && (pad.registered || pad.dead)) return;
        pads.remove(deviceId);
        attach(deviceId, half);
    }

    /** A gamepad is gone (GameActivity.onInputDeviceRemoved) */
    void detach(int deviceId) {
        Pad p = pads.remove(deviceId);
        if (p != null) unregister(p);
    }

    /** The screen is resumed and the game runs: the sensors on */
    void resume() {
        if (on) return;
        on = true;
        for (Pad p : pads.values()) if (p != null) register(p);
    }

    /** The screen pauses or the game is paused: the sensors off */
    void pause() {
        if (!on) return;
        on = false;
        for (Pad p : pads.values()) if (p != null) unregister(p);
    }

    /** The screen goes */
    void release() {
        pause(); pads.clear();
        if (thread != null) { thread.quitSafely(); thread = null; handler = null; }
    }

    private void register(Pad p) {
        if (p.registered || p.dead) return;
        if (thread == null) { thread = new HandlerThread("pad motion"); thread.start(); handler = new Handler(thread.getLooper()); }
        boolean a = p.sm.registerListener(p, p.acc, PERIOD_US, 0, handler), g = p.sm.registerListener(p, p.gyro, PERIOD_US, 0, handler);
        p.registered = a && g;
        if (a != g) p.sm.unregisterListener(p);
        if (!a || !g) Native.note("padmotion: " + p.name + ": the sensors did not register (accelerometer " + a + ", gyroscope " + g + ")");
    }

    private void unregister(Pad p) {
        p.sm.unregisterListener(p);
        p.registered = false;
    }
}
