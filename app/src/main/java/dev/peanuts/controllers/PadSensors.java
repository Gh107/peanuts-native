package dev.peanuts.controllers;

import android.hardware.Sensor;
import android.hardware.SensorManager;

/** The Controllers page and the game must agree on the pair needed for six-axis motion.
 * Both sensor variants put XYZ first. The host estimates gyro drift at rest. */
public final class PadSensors {
    private PadSensors() {}

    public static Sensor acceleration(SensorManager manager) {
        return find(manager, Sensor.TYPE_ACCELEROMETER, Sensor.TYPE_ACCELEROMETER_UNCALIBRATED);
    }

    public static Sensor rotation(SensorManager manager) {
        return find(manager, Sensor.TYPE_GYROSCOPE, Sensor.TYPE_GYROSCOPE_UNCALIBRATED);
    }

    private static Sensor find(SensorManager manager, int calibrated, int raw) {
        if (manager == null) return null;
        Sensor sensor = manager.getDefaultSensor(calibrated);
        return sensor != null ? sensor : manager.getDefaultSensor(raw);
    }
}
