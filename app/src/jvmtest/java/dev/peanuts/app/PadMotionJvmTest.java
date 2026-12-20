package dev.peanuts.app;

import android.hardware.SensorEvent;
import android.hardware.SensorManager;
import android.view.InputDevice;
import java.util.Arrays;
import java.util.Set;

import static android.hardware.Sensor.*;

/** Android may announce the two sensors in separate device changes. */
public final class PadMotionJvmTest {
    public static void main(String[] args) {
        PadMotion motion = new PadMotion();
        SensorManager sm = InputDevice.manager;
        motion.resume();
        motion.attach(7);
        sm.add(TYPE_ACCELEROMETER_UNCALIBRATED);
        motion.changed(7);
        assert sm.attempts == 0;
        sm.add(TYPE_GYROSCOPE_UNCALIBRATED);
        motion.changed(7);
        assert sm.active.equals(Set.of(TYPE_ACCELEROMETER_UNCALIBRATED, TYPE_GYROSCOPE_UNCALIBRATED));
        motion.changed(7);
        assert sm.attempts == 2 : "a working pair stays registered";
        sm.listener.onSensorChanged(new SensorEvent(sm.getDefaultSensor(TYPE_GYROSCOPE_UNCALIBRATED), 4, 5, 6));
        assert Native.sample == null : "wait for acceleration";
        sm.listener.onSensorChanged(new SensorEvent(sm.getDefaultSensor(TYPE_ACCELEROMETER_UNCALIBRATED), 1, 2, 3, 9, 9, 9));
        sm.listener.onSensorChanged(new SensorEvent(sm.getDefaultSensor(TYPE_GYROSCOPE_UNCALIBRATED), 4, 5, 6, 8, 8, 8));
        assert Arrays.equals(Native.sample, new float[] {1, 2, 3, 4, 5, 6}) : "XYZ without bias fields";

        motion.pause();
        sm.add(TYPE_ACCELEROMETER);
        sm.add(TYPE_GYROSCOPE);
        motion.changed(7);
        assert sm.active.isEmpty();
        sm.fail = TYPE_GYROSCOPE;
        motion.resume();
        assert sm.active.isEmpty() : "no partial registration";
        sm.fail = 0;
        motion.changed(7);
        assert sm.active.equals(Set.of(TYPE_ACCELEROMETER, TYPE_GYROSCOPE)) : "prefer calibrated sensors";
        motion.detach(7);
        assert sm.active.isEmpty();
        motion.release();
    }
}
