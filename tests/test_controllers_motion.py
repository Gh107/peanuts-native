"""Exercise the game's sensor discovery and registration on the JVM with a changing Android input device."""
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
    public static InputDevice getDevice(int id) { return new InputDevice(); }
    public SensorManager getSensorManager() { return manager; }
    public int getVendorId() { return 0; }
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
    'Native': """package dev.peanuts.app;
class Native {
    static float[] sample;
    static boolean padMotion(int id, float... values) { sample = values; return true; }
    static void note(String message) {}
}""",
}


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class PadMotionTest(unittest.TestCase):
    def test_late_sensors(self):
        with tempfile.TemporaryDirectory() as d:
            files = [SRC / 'app/PadMotion.java', SRC / 'controllers/PadSensors.java',
                     APP / 'jvmtest/java/dev/peanuts/app/PadMotionJvmTest.java']
            for name, code in STUBS.items():
                path = Path(d) / (name + '.java')
                path.write_text(code, encoding='utf-8')
                files.append(path)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, files)], check=True)
            subprocess.run(['java', '-ea', '-cp', d, 'dev.peanuts.app.PadMotionJvmTest'], check=True)
