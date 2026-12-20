package dev.peanuts.app;

import android.content.Context;
import android.os.CombinedVibration;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.view.InputDevice;

import dev.peanuts.controllers.RumbleEnvelope;

import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

/**
 * The game's rumble (the host's rumble thread, nxhost_rumble_callback) on a vibrator: a controller's own (InputDevice.getVibratorManager), else the phone's, which is
 * also player 1's without a controller (the on-screen controls). A handheld's built-in pad has no vibrator of its own and need not say it is built in: the AYN Odin 2
 * Portal's is an "Xbox Wireless Controller" on USB that reports itself external, and its motor is the phone's vibrator. The host sends a player's vibration only while
 * route() has given it one (Native.rumbleRoute), and only when it changes.
 * A Switch 2 game streams HD rumble: Donkey Kong Bananza sends 400 values a second, short peaks (0.3-0.55) between near-silence. Passed on one by one, every value
 * cancelled the vibration before it and lasted about 12 ms, too short for a phone's motor to spin up: it ran at 6-9 %. So the vibrator follows the rumble's envelope
 * instead: every TICK_MS the strongest value since the last tick (and the value holding now), easing off each tick once the game goes quiet, and a new vibration
 * only when the amplitude moved by a few steps. A square root lifts the game's usual 0.1-0.4 and keeps their order, so the game's own rumble setting still scales it.
 * Two-channel controllers use sharpness to blend the strong and weak motors. DM_RUMBLE=0 in env.txt turns rumble off, DM_RUMBLE_GAIN scales it (0..3, the host's).
 * A controller Peanuts reads over USB itself (UsbPad) has no vibrator in Android: its motors take the same envelope (own, Motor).
 */
final class Rumble {
    /** The phone or a controller. A zero amplitude silences that channel. */
    interface Motor {
        boolean dual();
        void vibrate(int strong, int weak);
        void cancel();
    }

    private final class Vib implements Motor {
        final Vibrator v;
        final VibratorManager manager;
        final int[] ids;

        Vib(Vibrator v, VibratorManager manager, int[] ids) {
            this.v = v;
            this.manager = manager;
            this.ids = ids;
        }

        @Override public boolean dual() { return ids != null && ids.length == 2; }

        // Finite one-shots bound the effect if a cancel is missed. The phone always uses the mono mix.
        @Override public void vibrate(int strong, int weak) {
            if (dual()) {
                // Android EventHub exposes FF_RUMBLE channels in strong, weak order.
                CombinedVibration.ParallelCombination pair = CombinedVibration.startParallel();
                if (strong > 0) pair.addVibrator(ids[0], VibrationEffect.createOneShot(2_000, strong));
                if (weak > 0) pair.addVibrator(ids[1], VibrationEffect.createOneShot(2_000, weak));
                if (attrs != null) manager.vibrate(pair.combine(), attrs);
                else manager.vibrate(pair.combine());
            } else if (android.os.Build.VERSION.SDK_INT >= 33) v.vibrate(VibrationEffect.createOneShot(2_000, strong), attrs);
            else v.vibrate(VibrationEffect.createOneShot(2_000, strong));
        }
        @Override public void cancel() { if (dual()) manager.cancel(); else v.cancel(); }
        @Override public boolean equals(Object o) { return o instanceof Vib && ((Vib) o).v == v && java.util.Arrays.equals(((Vib) o).ids, ids); }
        @Override public int hashCode() { return System.identityHashCode(v); }
    }

    private final Vibrator phoneVibrator;
    private final Motor phone;
    private final Map<Integer, Motor> byPlayer = new HashMap<>();   // under this
    private volatile java.util.function.IntFunction<Motor> own;   // a device's own motors that are no Android vibrator (UsbPad.motor), null for none
    private final VibrationAttributes attrs = android.os.Build.VERSION.SDK_INT >= 33 ? new VibrationAttributes.Builder().setUsage(VibrationAttributes.USAGE_MEDIA).build() : null;   // Android 12 (API 33 class; null below)
    private static final int TICK_MS = 40;
    private final Map<Motor, RumbleEnvelope> env = new HashMap<>();
    // Serialize hardware calls with cancellation without holding the host callback's lock during Android or USB I/O.
    private final Object hardware = new Object();
    private ScheduledExecutorService ticker;
    private volatile boolean muted;   // the in-game panel's Rumble off (mute): the game's changes are dropped until it is on again

    private final Context context;
    private final Map<Integer, Float> gain = new HashMap<>();   // each player's controller's strength (the Controllers page), under this

    Rumble(Context c) {
        context = c.getApplicationContext();
        VibratorManager vm = context.getSystemService(VibratorManager.class);   // not the activity's: this object lives as long as the process
        Vibrator v = vm != null ? vm.getDefaultVibrator() : null;
        phoneVibrator = v != null && v.hasVibrator() ? v : null;
        phone = phoneVibrator == null ? null : new Vib(phoneVibrator, null, null);
    }

    /** The motors of devices Android has no vibrator for (UsbPad.motor): asked first by route */
    void own(java.util.function.IntFunction<Motor> f) { own = f; }

    /** Right after Native.start (the host reads DM_RUMBLE then, and its lines reach the log): installs the listener and gives player 1 the phone (until a controller takes it) */
    boolean start() {
        if (!Native.setRumbleListener(this)) return false;
        set(0, phone, 1f);
        Native.note("rumble: " + (phone != null ? "the phone's vibrator" + (phoneVibrator.hasAmplitudeControl() ? "" : " (no amplitude control: full strength)") : "no vibrator in the phone"));
        return true;
    }

    /** A controller has a player (after its first key, or when connected): its own vibrator, else the phone's (player 1 only, never dual-vibrating phone + controller) */
    void route(int device) {
        int p = Native.devicePlayer(device);
        if (p < 0) return;
        java.util.function.IntFunction<Motor> f = own;
        Motor m = f == null ? null : f.apply(device);
        if (m != null) {
            if (set(p, m, 1f)) Native.note("rumble: player " + (p + 1) + " on the USB controller's motors");
            return;
        }
        InputDevice d = InputDevice.getDevice(device);
        if (d == null) return;
        VibratorManager vm = d.getVibratorManager();
        int[] ids = vm.getVibratorIds();
        Motor v = ids.length > 0 ? new Vib(vm.getDefaultVibrator(), vm, ids) : (p == 0 ? phone : null);
        float g = dev.peanuts.controllers.PadSetup.RUMBLE[dev.peanuts.controllers.PadPrefs.get(context, d).rumble];
        if (set(p, v, g)) Native.note("rumble: player " + (p + 1) + " (" + d.getName() + ") on " + (v == null ? "no vibrator" : v.dual() ? "the controller's strong and weak motors" : ids.length > 0 ? "the controller's vibrator" : "the phone's vibrator"));
    }

    /** The host moved controllers to other players (GameActivity.padPlayers, Native.deviceFirst): every route is made again from the devices' players now */
    void reroute(Iterable<Integer> devices) {
        Integer[] players;
        synchronized (this) { players = byPlayer.keySet().toArray(new Integer[0]); }
        for (int p : players) set(p, p == 0 ? phone : null, 1f);
        for (int id : devices) route(id);
    }

    /** A player's vibrator; true when it changed */
    private boolean set(int player, Motor v, float strength) {
        Motor was;
        synchronized (this) {   // drop stale envelope when a vibrator is unmapped
            gain.put(player, strength);
            was = byPlayer.get(player);
            if (java.util.Objects.equals(was, v) && byPlayer.containsKey(player)) return false;
            byPlayer.put(player, v);
            if (v != null) env.computeIfAbsent(v, motor -> new RumbleEnvelope(motor.dual()));
            if (was != null && byPlayer.containsValue(was)) was = null;
            if (was != null) env.remove(was);
        }
        if (was != null) synchronized (hardware) { was.cancel(); }
        Native.rumbleRoute(player, v != null);
        return true;
    }

    /** From the host's rumble thread (nxlaunch.c rumble): intensity 0..1, 0 = quiet. Only noted here: tick() drives the vibrator */
    @SuppressWarnings("unused")
    void onRumble(int player, float intensity, float sharpness) {
        synchronized (this) {
            if (muted) return;
            Motor v = byPlayer.get(player);
            if (v == null) return;
            float level = intensity * gain.get(player);
            env.get(v).sample(level, sharpness);
            if (ticker == null && level > 0) {
                ticker = Executors.newSingleThreadScheduledExecutor(r -> { Thread t = new Thread(r, "rumble"); t.setDaemon(true); return t; });
                ticker.scheduleAtFixedRate(this::tick, 0, TICK_MS, TimeUnit.MILLISECONDS);
            }
        }
    }

    /** Every TICK_MS: each vibrator to its envelope (the peak since the last tick, else the level easing off) */
    private void tick() {
        synchronized (hardware) {
            Map<Motor, RumbleEnvelope> send = new HashMap<>();
            long now = System.nanoTime();
            synchronized (this) {
                for (Map.Entry<Motor, RumbleEnvelope> m : env.entrySet()) {
                    if (m.getValue().tick(now)) send.put(m.getKey(), m.getValue());
                }
            }
            for (Map.Entry<Motor, RumbleEnvelope> m : send.entrySet()) {
                int strong = m.getValue().strong(), weak = m.getValue().weak();
                if (strong == 0 && weak == 0) m.getKey().cancel();
                else m.getKey().vibrate(strong, weak);
            }
        }
    }

    /** The in-game panel's Rumble switch while the game runs: off stops every vibrator at once; on takes the game's next change */
    void mute(boolean m) { muted = m; if (m) stopAll(); }

    /** The screen goes away or the game is suspended: every vibrator stops (the host sends the next change when the game rumbles again) */
    void stopAll() {
        synchronized (hardware) {
            Motor[] all;
            synchronized (this) {
                all = env.keySet().toArray(new Motor[0]);
                for (RumbleEnvelope e : env.values()) e.reset();
            }
            for (Motor v : all) v.cancel();
        }
    }
}
