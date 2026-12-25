package dev.peanuts.app;

import android.content.Context;
import android.os.VibrationAttributes;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.view.InputDevice;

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
 * instead: every TICK_MS the strongest value since the last tick (and the value holding now), easing off by DECAY a tick once the game goes quiet, and a new vibration
 * only when the amplitude moved by a few steps. A square root lifts the game's usual 0.1-0.4 and keeps their order, so the game's own rumble setting still scales it.
 * The vibrators have one motor, so the sharpness (low / high frequency) is not used. DM_RUMBLE=0 in env.txt turns rumble off, DM_RUMBLE_GAIN scales it (0..3, the host's).
 * A controller Peanuts reads over USB itself (UsbPad) has no vibrator in Android: its motors take the same envelope (own, Motor).
 */
final class Rumble {
    /** What a player's rumble drives: a vibrator, or a USB controller's motors (UsbPad); amp 1..255 */
    interface Motor { void vibrate(int amp); void cancel(); }

    /** A vibrator as a Motor: equal for the same vibrator, so a route made again is no change */
    private final class Vib implements Motor {
        final Vibrator v;
        Vib(Vibrator v) { this.v = v; }
        // Finite 2 s one-shot (non-repeating) so a missed cancel can never leave a motor stuck forever
        // Android 12: vibrate(effect, VibrationAttributes) is API 33; below it the vibrator's default usage
        @Override public void vibrate(int amp) {
            if (android.os.Build.VERSION.SDK_INT >= 33) v.vibrate(VibrationEffect.createOneShot(2_000, amp), attrs);
            else v.vibrate(VibrationEffect.createOneShot(2_000, amp));
        }
        @Override public void cancel() { v.cancel(); }
        @Override public boolean equals(Object o) { return o instanceof Vib && ((Vib) o).v == v; }
        @Override public int hashCode() { return System.identityHashCode(v); }
    }

    private final Vibrator phoneVibrator;
    private final Motor phone;
    private final Map<Integer, Motor> byPlayer = new HashMap<>();   // under this
    private volatile java.util.function.IntFunction<Motor> own;   // a device's own motors that are no Android vibrator (UsbPad.motor), null for none
    private final VibrationAttributes attrs = android.os.Build.VERSION.SDK_INT >= 33 ? new VibrationAttributes.Builder().setUsage(VibrationAttributes.USAGE_MEDIA).build() : null;   // Android 12 (API 33 class; null below)
    private static final int TICK_MS = 40, STEP = 6;   // the envelope's rate, and the least amplitude change (of 255) worth a new vibration
    private static final float DECAY = 0.6f;            // a tick's fall once the game goes quiet: about 0.2 s from full to off
    /** Per vibrator (only player 1 falls back to the phone's): the value now, the peak since the last tick, the level sent (0..1, under this) */
    private static final class Env { float now, peak, out; int amp; long sentAt; }
    private static final long RENEW_NS = 1_000_000_000L;   // renew 2 s one-shot every 1 s while a steady rumble holds
    private final Map<Motor, Env> env = new HashMap<>();
    private ScheduledExecutorService ticker;
    private volatile boolean muted;   // the in-game panel's Rumble off (mute): the game's changes are dropped until it is on again

    private final Context context;
    private final Map<Integer, Float> gain = new HashMap<>();   // each player's controller's strength (the Controllers page), under this

    Rumble(Context c) {
        context = c.getApplicationContext();
        VibratorManager vm = context.getSystemService(VibratorManager.class);   // not the activity's: this object lives as long as the process
        Vibrator v = vm != null ? vm.getDefaultVibrator() : null;
        phoneVibrator = v != null && v.hasVibrator() ? v : null;
        phone = phoneVibrator == null ? null : new Vib(phoneVibrator);
    }

    /** The motors of devices Android has no vibrator for (UsbPad.motor): asked first by route */
    void own(java.util.function.IntFunction<Motor> f) { own = f; }

    /** Right after Native.start (the host reads DM_RUMBLE then, and its lines reach the log): installs the listener and gives player 1 the phone (until a controller takes it) */
    boolean start() {
        if (!Native.setRumbleListener(this)) return false;
        set(0, phone);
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
            synchronized (this) { gain.put(p, 1f); }
            if (set(p, m)) Native.note("rumble: player " + (p + 1) + " on the USB controller's motors");
            return;
        }
        InputDevice d = InputDevice.getDevice(device);
        if (d == null) return;
        VibratorManager vm = d.getVibratorManager();
        int[] ids = vm.getVibratorIds();
        Motor v = ids.length > 0 ? new Vib(vm.getDefaultVibrator()) : (p == 0 ? phone : null);
        float g = dev.peanuts.controllers.PadSetup.RUMBLE[dev.peanuts.controllers.PadPrefs.get(context, d).rumble];
        synchronized (this) { gain.put(p, g); }
        if (set(p, v)) Native.note("rumble: player " + (p + 1) + " (" + d.getName() + ") on " + (v == null ? "no vibrator" : ids.length > 0 ? "the controller's vibrator" : "the phone's vibrator"));
    }

    /** The host moved controllers to other players (GameActivity.padPlayers, Native.deviceFirst): every route is made again from the devices' players now */
    void reroute(Iterable<Integer> devices) {
        Integer[] players;
        synchronized (this) { players = byPlayer.keySet().toArray(new Integer[0]); }
        for (int p : players) set(p, p == 0 ? phone : null);
        for (int id : devices) route(id);
    }

    /** A player's vibrator; true when it changed */
    private boolean set(int player, Motor v) {
        Motor was;
        synchronized (this) {   // drop stale envelope when a vibrator is unmapped
            was = byPlayer.get(player);
            if (java.util.Objects.equals(was, v) && byPlayer.containsKey(player)) return false;
            byPlayer.put(player, v);
            if (was != null && !byPlayer.containsValue(was)) env.remove(was);
        }
        if (was != null) was.cancel();
        Native.rumbleRoute(player, v != null);
        return true;
    }

    /** From the host's rumble thread (nxlaunch.c rumble): intensity 0..1, 0 = quiet. Only noted here: tick() drives the vibrator */
    @SuppressWarnings("unused")
    void onRumble(int player, float intensity, float sharpness) {
        if (muted) return;
        Motor v;
        synchronized (this) {
            v = byPlayer.get(player);
            if (v == null) return;
            Env e = env.get(v); if (e == null) env.put(v, e = new Env());
            Float g = gain.get(player);
            e.now = Math.max(0, Math.min(1, intensity * (g == null ? 1f : g))); e.peak = Math.max(e.peak, e.now);
            if (ticker == null && e.now > 0) {
                ticker = Executors.newSingleThreadScheduledExecutor(r -> { Thread t = new Thread(r, "rumble"); t.setDaemon(true); return t; });
                ticker.scheduleAtFixedRate(this::tick, 0, TICK_MS, TimeUnit.MILLISECONDS);
            }
        }
    }

    /** Every TICK_MS: each vibrator to its envelope (the peak since the last tick, else the level easing off) */
    private void tick() {
        Map<Motor, Integer> send = new HashMap<>();
        long nowNs = System.nanoTime();
        synchronized (this) {
            for (Map.Entry<Motor, Env> m : env.entrySet()) {
                Env e = m.getValue();
                float target = Math.max(e.peak, e.now); e.peak = 0;
                e.out = Math.max(target, e.out * DECAY);
                if (e.out < 0.02f) e.out = 0;
                int amp = e.out <= 0 ? 0 : Math.max(1, Math.min(255, Math.round(255 * (float)Math.sqrt(e.out))));
                boolean renew = amp != 0 && e.amp != 0 && nowNs - e.sentAt >= RENEW_NS;
                if (!renew && (amp == e.amp || (amp != 0 && e.amp != 0 && Math.abs(amp - e.amp) < STEP))) continue;
                e.amp = amp; e.sentAt = nowNs; send.put(m.getKey(), amp);
            }
        }
        for (Map.Entry<Motor, Integer> m : send.entrySet()) {
            if (m.getValue() == 0) m.getKey().cancel();
            else m.getKey().vibrate(m.getValue());
        }
    }

    /** The in-game panel's Rumble switch while the game runs: off stops every vibrator at once; on takes the game's next change */
    void mute(boolean m) { muted = m; if (m) stopAll(); }

    /** The screen goes away or the game is suspended: every vibrator stops (the host sends the next change when the game rumbles again) */
    void stopAll() {
        Motor[] all;
        synchronized (this) { all = byPlayer.values().toArray(new Motor[0]); for (Env e : env.values()) { e.now = e.peak = e.out = 0; e.amp = 0; } }
        for (Motor v : all) if (v != null) v.cancel();
    }
}
