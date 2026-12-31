"""Exercise the game's sensor discovery and registration on the JVM with a changing Android input device, and its Joy-Cons, as pairs and held sideways (JoyCons)."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1] / 'app/src'
SRC = APP / 'main/java/dev/peanuts'
STUBS = {
    'Sensor': """package android.hardware;
public class Sensor {
    public static final int TYPE_ALL = -1, TYPE_ACCELEROMETER = 1, TYPE_GYROSCOPE = 4,
        TYPE_GYROSCOPE_UNCALIBRATED = 16, TYPE_ACCELEROMETER_UNCALIBRATED = 35;
    private final int type;
    public Sensor(int type) { this.type = type; }
    public int getType() { return type; }
    public String getName() { return Integer.toString(type); }
}""",
    'SensorEvent': """package android.hardware;
public class SensorEvent {
    public Sensor sensor;
    public float[] values;
    public SensorEvent(Sensor s, float... xyz) { sensor = s; values = xyz; }
}""",
    'SensorEventListener': """package android.hardware;
public interface SensorEventListener {
    void onSensorChanged(SensorEvent e);
    void onAccuracyChanged(Sensor s, int accuracy);
}""",
    'SensorManager': """package android.hardware;
import java.util.*;
public class SensorManager {
    public final Map<Integer, Sensor> sensors = new HashMap<>();
    public final Set<Integer> active = new HashSet<>();
    public SensorEventListener listener;
    public int fail, attempts;
    public void add(int type) { sensors.put(type, new Sensor(type)); }
    public Sensor getDefaultSensor(int type) { return sensors.get(type); }
    public List<Sensor> getSensorList(int type) { return new ArrayList<>(sensors.values()); }
    public boolean registerListener(SensorEventListener l, Sensor s, int period, int latency, android.os.Handler h) {
        attempts++;
        if (s.getType() == fail) return false;
        listener = l;
        return active.add(s.getType());
    }
    public void unregisterListener(SensorEventListener l) { active.clear(); listener = null; }
}""",
    'InputDevice': """package android.view;
import android.hardware.SensorManager;
public class InputDevice {
    public static final SensorManager manager = new SensorManager();
    public static int asked;
    public static InputDevice getDevice(int id) { asked = id; return new InputDevice(); }
    public SensorManager getSensorManager() { return manager; }
    public int getVendorId() { return dev.peanuts.controllers.PadPrefs.joyCon == null ? 0 : 0x057e; }
    public String getName() { return "test pad"; }
}""",
    'Handler': """package android.os;
public class Handler { public Handler(Object o) {} public void post(Runnable r) { r.run(); } }""",
    'HandlerThread': """package android.os;
public class HandlerThread {
    public HandlerThread(String name) {}
    public void start() {}
    public Object getLooper() { return this; }
    public void quitSafely() {}
}""",
    'PadPrefs': """package dev.peanuts.controllers;
public class PadPrefs {
    public static JoyCon joyCon;
    public static JoyCon joyCon(android.view.InputDevice d) { return joyCon; }
}""",
    'KeyEvent': """package android.view;
public class KeyEvent {
    public static final int KEYCODE_UNKNOWN = 0, KEYCODE_BUTTON_A = 96, KEYCODE_BUTTON_B = 97, KEYCODE_BUTTON_X = 99, KEYCODE_BUTTON_Y = 100, KEYCODE_BUTTON_L1 = 102,
        KEYCODE_BUTTON_R1 = 103, KEYCODE_BUTTON_L2 = 104, KEYCODE_BUTTON_R2 = 105, KEYCODE_BUTTON_THUMBL = 106, KEYCODE_BUTTON_START = 108, KEYCODE_BUTTON_MODE = 110,
        KEYCODE_BUTTON_THUMBR = 107, KEYCODE_BUTTON_SELECT = 109, KEYCODE_DPAD_UP = 19, KEYCODE_DPAD_DOWN = 20, KEYCODE_DPAD_LEFT = 21, KEYCODE_DPAD_RIGHT = 22;
}""",
    'Native': """package dev.peanuts.app;
class Native {
    static float[] sample;
    static boolean padMotion(int id, float... values) { sample = values; return true; }
    static void note(String message) {}
}""",
}


JOYCON_STUBS = {
    'InputDevice': """package android.view;
import java.util.*;
public class InputDevice {
    public static final int SOURCE_GAMEPAD = 0x401, SOURCE_JOYSTICK = 0x1000010;
    private static final Map<Integer, InputDevice> all = new TreeMap<>();
    private final int id;
    public final dev.peanuts.controllers.JoyCon side;
    private InputDevice(int id, dev.peanuts.controllers.JoyCon side) { this.id = id; this.side = side; }
    public static void add(int id, dev.peanuts.controllers.JoyCon side) { all.put(id, new InputDevice(id, side)); }
    public static void remove(int id) { all.remove(id); }
    public static InputDevice getDevice(int id) { return all.get(id); }
    public static int[] getDeviceIds() { return all.keySet().stream().mapToInt(i -> i).toArray(); }
    public int getId() { return id; }
    public String getName() { return Integer.toString(id); }
    public String getDescriptor() { return Integer.toString(id); }
}""",
    'KeyEvent': """package android.view;
public class KeyEvent {
    public static final int ACTION_DOWN = 0, ACTION_UP = 1, FLAG_FALLBACK = 0x400, KEYCODE_BACK = 4, KEYCODE_DPAD_CENTER = 23,
        """ + STUBS['KeyEvent'].split('static final int ', 1)[1].rsplit('}', 1)[0] + """
    private final int action, code, repeat, device, scan, flags;
    public KeyEvent(long down, long at, int action, int code, int repeat, int meta, int device, int scan, int flags, int source) {
        this.action = action; this.code = code; this.repeat = repeat; this.device = device; this.scan = scan; this.flags = flags;
    }
    public long getDownTime() { return 0; }
    public long getEventTime() { return 0; }
    public int getAction() { return action; }
    public int getKeyCode() { return code; }
    public int getRepeatCount() { return repeat; }
    public int getMetaState() { return 0; }
    public int getDeviceId() { return device; }
    public int getScanCode() { return scan; }
    public int getFlags() { return flags; }
    public int getSource() { return 0; }
}""",
    'MotionEvent': """package android.view;
public class MotionEvent {
    public static final int AXIS_X = 0, AXIS_Y = 1, AXIS_RX = 12, AXIS_RY = 13;
    public static class PointerProperties {}
    public static class PointerCoords {
        private final float[] v = new float[16];
        public void setAxisValue(int axis, float to) { v[axis] = to; }
    }
    private final int device;
    private final PointerCoords at;
    private MotionEvent(int device, PointerCoords at) { this.device = device; this.at = at; }
    /** A Joy-Con's own: the right one has its stick on RX and RY */
    public MotionEvent(int device, float x, float y) {
        this(device, new PointerCoords());
        boolean right = InputDevice.getDevice(device).side == dev.peanuts.controllers.JoyCon.RIGHT;
        at.v[right ? AXIS_RX : AXIS_X] = x;
        at.v[right ? AXIS_RY : AXIS_Y] = y;
    }
    public int getDeviceId() { return device; }
    public int getSource() { return InputDevice.SOURCE_JOYSTICK; }
    public int getAction() { return 0; }
    public int getFlags() { return 0; }
    public long getDownTime() { return 0; }
    public long getEventTime() { return 0; }
    public float getAxisValue(int axis) { return at.v[axis]; }
    public void getPointerProperties(int i, PointerProperties p) {}
    public static MotionEvent obtain(long down, long at, int action, int n, PointerProperties[] p, PointerCoords[] c, int meta, int buttons, float px, float py,
        int device, int edge, int source, int flags) { return new MotionEvent(device, c[0]); }
}""",
    'PadPrefs': """package dev.peanuts.controllers;
public class PadPrefs { public static JoyCon joyCon(android.view.InputDevice d) { return d == null ? null : d.side; } }""",
    'Prefs': """package dev.peanuts.app;
class Prefs {
    static boolean together = true;
    static String first = "";
    static boolean joyConsTogether(android.content.Context c) { return together; }
    static void joyConsTogether(android.content.Context c, boolean on) { together = on; }
    static java.util.List<String> padOrder(android.content.Context c) { return java.util.List.of(); }
    static String padFirst(android.content.Context c) { return first; }
}""",
    'Context': """package android.content;
public class Context { public <T> T getSystemService(Class<T> c) { return c.cast(new android.view.inputmethod.InputMethodManager()); } }""",
    'View': """package android.view;
public class View {
    public static final java.util.List<KeyEvent> sent = new java.util.ArrayList<>();
    public Runnable later;
    public android.content.Context getContext() { return new android.content.Context(); }
    public boolean postDelayed(Runnable r, long ms) { later = r; return true; }
    public boolean removeCallbacks(Runnable r) { later = null; return true; }
}""",
    'InputMethodManager': """package android.view.inputmethod;
public class InputMethodManager { public void dispatchKeyEventFromInputMethod(android.view.View v, android.view.KeyEvent e) { android.view.View.sent.add(e); } }""",
    'SystemClock': """package android.os;
public class SystemClock { public static long uptimeMillis() { return 0; } }""",
    'Native': STUBS['Native'],
}
JVMTEST = APP / 'jvmtest/java/dev/peanuts'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class ControllersTest(unittest.TestCase):
    def run_java(self, files, stubs, *tests):
        with tempfile.TemporaryDirectory() as d:
            files = [*files, *(JVMTEST / (t.replace('.', '/') + '.java') for t in tests)]
            for name, code in stubs.items():
                path = Path(d) / (name + '.java')
                path.write_text(code, encoding='utf-8')
                files.append(path)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, files)], check=True)
            for t in tests:
                subprocess.run(['java', '-ea', '-cp', d, 'dev.peanuts.' + t], check=True)

    def test_late_sensors(self):
        self.run_java([SRC / 'app/PadMotion.java', SRC / 'controllers/PadSensors.java', SRC / 'controllers/JoyCon.java', SRC / 'controllers/PadKind.java'], STUBS, 'app.PadMotionJvmTest')

    def test_joycons(self):
        self.run_java([SRC / 'app/JoyCons.java', SRC / 'app/JoyConKeys.java', SRC / 'app/JoyConPairs.java', SRC / 'app/PadOrder.java', SRC / 'app/PadPanel.java', SRC / 'app/PadMap.java', SRC / 'controllers/JoyCon.java', SRC / 'controllers/PadKind.java'], JOYCON_STUBS,
                      'controllers.JoyConJvmTest', 'app.JoyConPairsJvmTest', 'app.JoyConsJvmTest', 'app.JoyConKeysJvmTest')
