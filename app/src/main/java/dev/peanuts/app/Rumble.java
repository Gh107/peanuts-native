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
import java.util.IdentityHashMap;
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
 * instead: every TICK_MS the strongest value since the last tick (and the value holding now), easing off by DECAY a tick once the game goes quiet, and a new vibration
 * only when the amplitude moved by a few steps. A square root lifts the game's usual 0.1-0.4 and keeps their order, so the game's own rumble setting still scales it.
 * Two-channel controllers use sharpness to blend the strong and weak motors. DM_RUMBLE=0 in env.txt turns rumble off, DM_RUMBLE_GAIN scales it (0..3, the host's).
 */
final class Rumble {
    private final Vibrator phone;
    private final Map<Integer, Vibrator> byPlayer = new HashMap<>();   // under this
    private final VibrationAttributes attrs = android.os.Build.VERSION.SDK_INT >= 33 ? new VibrationAttributes.Builder().setUsage(VibrationAttributes.USAGE_MEDIA).build() : null;   // Android 12 (API 33 class; null below)
    private static final int TICK_MS = 40;

    private static final class Output {
        final VibratorManager manager;
        final int[] ids;
        final RumbleEnvelope levels;

        Output(VibratorManager manager, int[] ids) {
            this.manager = manager;
            this.ids = ids;
            levels = new RumbleEnvelope(manager != null);
        }
    }
    private final Map<Vibrator, Output> env = new IdentityHashMap<>();
    private ScheduledExecutorService ticker;
    private volatile boolean muted;   // the in-game panel's Rumble off (mute): the game's changes are dropped until it is on again

    private final Context context;
    private final Map<Integer, Float> gain = new HashMap<>();   // each player's controller's strength (the Controllers page), under this

    Rumble(Context c) {
        context = c.getApplicationContext();
        VibratorManager vm = c.getSystemService(VibratorManager.class);
        Vibrator v = vm != null ? vm.getDefaultVibrator() : null;
        phone = v != null && v.hasVibrator() ? v : null;
    }

    /** Right after Native.start (the host reads DM_RUMBLE then, and its lines reach the log): installs the listener and gives player 1 the phone (until a controller takes it) */
    boolean start() {
        if (!Native.setRumbleListener(this)) return false;
        set(0, phone, null, null, 1f);
        Native.note("rumble: " + (phone != null ? "the phone's vibrator" + (phone.hasAmplitudeControl() ? "" : " (no amplitude control: full strength)") : "no vibrator in the phone"));
        return true;
    }

    /** A controller has a player (after its first key, or when connected): its own vibrator, else the phone's (player 1 only, never dual-vibrating phone + controller) */
    void route(int device) {
        int p = Native.devicePlayer(device);
        InputDevice d = InputDevice.getDevice(device);
        if (p < 0 || d == null) return;
        VibratorManager vm = d.getVibratorManager();
        int[] ids = vm.getVibratorIds();
        Vibrator v = ids.length > 0 ? vm.getDefaultVibrator() : (p == 0 ? phone : null);
        float g = dev.peanuts.controllers.PadSetup.RUMBLE[dev.peanuts.controllers.PadPrefs.get(context, d).rumble];
        // Android EventHub exposes FF_RUMBLE channels in strong, weak order.
        boolean dual = ids.length == 2;
        if (set(p, v, dual ? vm : null, ids, g)) Native.note("rumble: player " + (p + 1) + " (" + d.getName() + ") on " + (v == null ? "no vibrator" : dual ? "the controller's strong and weak motors" : ids.length > 0 ? "the controller's vibrator" : "the phone's vibrator"));
    }

    /** The host moved controllers to other players (GameActivity.padPlayers, Native.deviceFirst): every route is made again from the devices' players now */
    void reroute(Iterable<Integer> devices) {
        Integer[] players;
        synchronized (this) { players = byPlayer.keySet().toArray(new Integer[0]); }
        for (int p : players) set(p, p == 0 ? phone : null, null, null, 1f);
        for (int id : devices) route(id);
    }

    /** A player's vibrator; true when it changed */
    private boolean set(int player, Vibrator v, VibratorManager manager, int[] ids, float strength) {
        Vibrator was;
        synchronized (this) {   // drop stale envelope when a vibrator is unmapped
            gain.put(player, strength);
            was = byPlayer.get(player);
            if (was == v && byPlayer.containsKey(player)) return false;
            byPlayer.put(player, v);
            if (v != null) env.put(v, new Output(manager, ids));
            if (was != null && !byPlayer.containsValue(was)) env.remove(was);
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
            Vibrator v = byPlayer.get(player);
            if (v == null) return;
            RumbleEnvelope e = env.get(v).levels;
            e.sample(intensity * gain.get(player), sharpness);
            if (ticker == null && intensity > 0) {
                ticker = Executors.newSingleThreadScheduledExecutor(r -> { Thread t = new Thread(r, "rumble"); t.setDaemon(true); return t; });
                ticker.scheduleAtFixedRate(this::tick, 0, TICK_MS, TimeUnit.MILLISECONDS);
            }
        }
    }

    /** Every TICK_MS: each vibrator to its envelope (the peak since the last tick, else the level easing off) */
    // Serialize hardware calls with cancellation without blocking the host callback on Android IPC.
    private final Object hardware = new Object();
    private void tick() {
        synchronized (hardware) { drive(); }
    }

    private void drive() {
        long now = System.nanoTime();
        Map<Vibrator, Output> send = new IdentityHashMap<>();
        synchronized (this) {
            for (Map.Entry<Vibrator, Output> entry : env.entrySet()) {
                if (entry.getValue().levels.tick(now)) send.put(entry.getKey(), entry.getValue());
            }
        }
        for (Map.Entry<Vibrator, Output> entry : send.entrySet()) {
            Output output = entry.getValue();
            RumbleEnvelope levels = output.levels;
            Vibrator v = entry.getKey();
            int strong = levels.strong(), weak = levels.weak();
            // Finite one-shots bound the effect even if the process dies before cancel.
            if (strong == 0 && weak == 0) v.cancel();
            else if (output.manager != null) {
                CombinedVibration.ParallelCombination pair = CombinedVibration.startParallel();
                if (strong > 0) pair.addVibrator(output.ids[0], VibrationEffect.createOneShot(2000, strong));
                if (weak > 0) pair.addVibrator(output.ids[1], VibrationEffect.createOneShot(2000, weak));
                output.manager.vibrate(pair.combine(), attrs);
            } else if (android.os.Build.VERSION.SDK_INT >= 33) v.vibrate(VibrationEffect.createOneShot(2000, strong), attrs);
            else v.vibrate(VibrationEffect.createOneShot(2000, strong));
        }
    }

    /** The in-game panel's Rumble switch while the game runs: off stops every vibrator at once; on takes the game's next change */
    void mute(boolean m) { muted = m; if (m) stopAll(); }

    /** The screen goes away or the game is suspended: every vibrator stops (the host sends the next change when the game rumbles again) */
    void stopAll() {
        synchronized (hardware) { cancelAll(); }
    }

    private void cancelAll() {
        Vibrator[] all;
        synchronized (this) { all = byPlayer.values().toArray(new Vibrator[0]); for (Output output : env.values()) output.levels.reset(); }
        for (Vibrator v : all) if (v != null) v.cancel();
    }
}
