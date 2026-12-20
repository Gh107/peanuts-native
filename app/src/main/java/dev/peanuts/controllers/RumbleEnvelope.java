package dev.peanuts.controllers;

/** Peaks between ticks and motor decay for one phone or controller. */
public final class RumbleEnvelope {
    // Invert dm_haptics_level's logarithmic sharpness at the default 160 and 320 Hz bands.
    private static final float LOW = (float)(Math.log(160.0 / 40) / Math.log(1250.0 / 40));
    private static final float HIGH = (float)(Math.log(320.0 / 40) / Math.log(1250.0 / 40));
    private static final long RENEW_NS = 1_000_000_000L;
    private final Motor strong = new Motor();
    private final Motor weak;
    private long sentAt;

    public RumbleEnvelope(boolean dual) { weak = dual ? new Motor() : null; }

    public void sample(float intensity, float sharpness) {
        float level = Math.max(0, Math.min(1, intensity));
        float mix = weak == null ? 0 : Math.max(0, Math.min(1, (sharpness - LOW) / (HIGH - LOW)));
        strong.sample(level * (1 - mix));
        if (weak != null) weak.sample(level * mix);
    }

    public int strong() { return strong.amp; }
    public int weak() { return weak == null ? 0 : weak.amp; }

    /** Both motors share a two-second effect. Renew a steady level after one second. */
    public boolean tick(long now) {
        boolean changed = strong.tick();
        if (weak != null) changed |= weak.tick();
        if (!changed && ((strong() == 0 && weak() == 0) || now - sentAt < RENEW_NS)) return false;
        sentAt = now;
        return true;
    }

    public void reset() {
        strong.reset();
        if (weak != null) weak.reset();
    }

    private static final class Motor {
        float current, peak, out;
        int amp;

        void sample(float value) { current = value; peak = Math.max(peak, value); }
        void reset() { current = peak = out = 0; amp = 0; }

        boolean tick() {
            out = Math.max(Math.max(peak, current), out * 0.6f);
            peak = 0;
            if (out < 0.02f) out = 0;
            int next = Math.round(255 * (float)Math.sqrt(out));
            if (next == amp || (next != 0 && amp != 0 && Math.abs(next - amp) < 6)) return false;
            amp = next;
            return true;
        }
    }
}
