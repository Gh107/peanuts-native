package dev.peanuts.app;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.os.Handler;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.util.Arrays;
import java.util.HashMap;
import java.util.Map;

/**
 * A wired controller of the Xbox 360 kind (its USB interface: class 0xff, subclass 0x5d, protocol 1) that Android makes no gamepad of: the phone's kernel drives
 * such a controller (xpad) only for the vendors it knows, so a newer one (GameSir's, vendor 0x3537) is a keyboard at most, with no buttons, sticks or rumble for the
 * game. Peanuts then reads it itself while a game runs: Android asks once per connection whether Peanuts may use the device, then its reports (Xbox360Report) become
 * key and motion events of a device id of its own (ID_BASE and the USB device's id), which go through GameActivity's dispatchKeyEvent and onGenericMotionEvent as an
 * Android controller's do: players, the in-game menus, pause. The game's rumble goes to its motors (Rumble.Motor) and its ring of lights shows its player.
 * A controller Android does drive (a gamepad input device with the same vendor and product) is left to Android.
 */
final class UsbPad {
    /** The device ids of these controllers: never an Android input device's (small positive numbers) */
    static final int ID_BASE = 0x40000000;
    private static final String GRANT = "dev.peanuts.app.USB_PAD_GRANT";

    /** What a controller does in the game (GameActivity) */
    interface Host {
        void connected(PadOrder.Pad p);
        void key(KeyEvent e);
        void motion(MotionEvent e);
        void gone(int id);
    }

    private final Activity a;
    private final Handler ui;
    private final Host host;
    private final UsbManager usb;
    private final Map<Integer, Link> links = new HashMap<>();   // by id, on the UI thread
    private final java.util.Set<String> asked = new java.util.HashSet<>();   // the connections (device names) Android was asked about, once each
    private boolean started;
    private volatile boolean focused;   // the game's window has the focus: only then a controller's input is the game's, as Android's own events (focus)
    /** After a plug-in, how long to wait for the permission Android gives with a kept answer (it starts UsbAttach after the attach broadcast) before asking */
    private static final long KEPT_WAIT_MS = 2000, KEPT_STEP_MS = 250;

    UsbPad(Activity a, Handler ui, Host host) {
        this.a = a; this.ui = ui; this.host = host;
        usb = a.getSystemService(UsbManager.class);
    }

    static boolean owns(int id) { return id >= ID_BASE; }

    /** The controller of a device id, null when it is none of these */
    PadOrder.Pad pad(int id) { Link l = owns(id) ? links.get(id) : null; return l == null ? null : l.pad; }

    /** Its motors for the game's rumble, null when it is none of these */
    Rumble.Motor motor(int id) { Link l = owns(id) ? links.get(id) : null; return l == null || l.out == null ? null : l; }

    void start() {
        if (usb == null || started) return;
        started = true;
        focused = a.hasWindowFocus();
        IntentFilter f = new IntentFilter(UsbManager.ACTION_USB_DEVICE_ATTACHED);
        f.addAction(UsbManager.ACTION_USB_DEVICE_DETACHED);
        f.addAction(GRANT);
        dev.peanuts.InternalBroadcast.register(a, receiver, f);   // the system's attach and detach still come; GRANT is this app's own (its PendingIntent goes out as this app)
        for (UsbDevice d : usb.getDeviceList().values()) offer(d, 0);
    }

    void stop() {
        if (!started) return;
        started = false;
        try { a.unregisterReceiver(receiver); } catch (RuntimeException e) { /* not registered */ }
        for (Link l : links.values()) l.close();
        links.clear();
        asked.clear();
    }

    /** GameActivity's window got or lost the focus: behind a dialog or another app every button is let go and every stick centred until it is back */
    void focus(boolean has) { focused = has; }

    /** Once a second (GameActivity.padPlayers): each ring shows its controller's player */
    void lights() { for (Link l : links.values()) l.lights(Native.devicePlayer(l.pad.id)); }

    private final BroadcastReceiver receiver = new BroadcastReceiver() {
        @Override public void onReceive(Context c, Intent i) {
            UsbDevice d = device(i);
            if (d == null || !started) return;
            String act = i.getAction();
            if (UsbManager.ACTION_USB_DEVICE_ATTACHED.equals(act)) offer(d, SystemClock.uptimeMillis() + KEPT_WAIT_MS);
            else if (UsbManager.ACTION_USB_DEVICE_DETACHED.equals(act)) {
                asked.remove(d.getDeviceName());
                Link l = links.remove(id(d));
                if (l != null) { l.close(); host.gone(l.pad.id); Native.note("input: USB controller " + l.pad.name + " gone"); }
            } else if (GRANT.equals(act)) {
                if (i.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)) open(d);
                else Native.note("input: USB controller " + name(d) + ": not allowed (Android's question was answered no)");
            }
        }
    };

    @SuppressWarnings("deprecation")   // the typed call is API 33
    private static UsbDevice device(Intent i) { return i.getParcelableExtra(UsbManager.EXTRA_DEVICE); }

    private static int id(UsbDevice d) { return ID_BASE | d.getDeviceId(); }

    /** Its product name (none until Peanuts may use it) */
    private static String name(UsbDevice d) { String n = d.getProductName(); return n == null ? "USB controller" : n; }

    /** The Xbox 360 interface of a device, null for none */
    static UsbInterface xinput(UsbDevice d) {
        for (int i = 0; i < d.getInterfaceCount(); i++) {
            UsbInterface f = d.getInterface(i);
            if (f.getInterfaceClass() == UsbConstants.USB_CLASS_VENDOR_SPEC && f.getInterfaceSubclass() == 0x5d && f.getInterfaceProtocol() == 1) return f;
        }
        return null;
    }

    /** Android drives it itself: an input device of the same vendor and product that is a gamepad */
    private static boolean android(UsbDevice d) {
        for (int id : InputDevice.getDeviceIds()) {
            InputDevice i = InputDevice.getDevice(id);
            if (i != null && i.getVendorId() == d.getVendorId() && i.getProductId() == d.getProductId() && i.supportsSource(InputDevice.SOURCE_GAMEPAD)) return true;
        }
        return false;
    }

    /** A controller found (at the start, or plugged in: then Android's own permission, from an answer it kept, may still come until waitUntil) */
    private void offer(UsbDevice d, long waitUntil) {
        if (!started || xinput(d) == null || links.containsKey(id(d)) || !usb.getDeviceList().containsKey(d.getDeviceName())) return;
        if (android(d)) { Native.note("input: USB controller " + name(d) + ": Android drives it"); return; }
        if (usb.hasPermission(d)) { open(d); return; }
        if (SystemClock.uptimeMillis() < waitUntil) { ui.postDelayed(() -> offer(d, waitUntil), KEPT_STEP_MS); return; }
        if (!asked.add(d.getDeviceName())) return;   // asked already for this connection
        Native.note("input: USB controller " + name(d) + String.format(" (%04x:%04x)", d.getVendorId(), d.getProductId()) + ": Android makes no gamepad of it, asking to use it");
        Intent i = new Intent(GRANT).setPackage(a.getPackageName());
        usb.requestPermission(d, PendingIntent.getBroadcast(a, 0, i, PendingIntent.FLAG_MUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));   // mutable: Android adds the device and the answer
    }

    private void open(UsbDevice d) {
        if (links.containsKey(id(d))) return;
        UsbInterface f = xinput(d);
        UsbDeviceConnection c = f == null ? null : usb.openDevice(d);
        if (c == null) { Native.note("input: USB controller " + name(d) + ": could not be opened"); return; }
        if (!c.claimInterface(f, true)) { c.close(); Native.note("input: USB controller " + name(d) + ": its interface is taken"); return; }
        UsbEndpoint in = null, out = null;
        for (int e = 0; e < f.getEndpointCount(); e++) {
            UsbEndpoint p = f.getEndpoint(e);
            if (p.getType() != UsbConstants.USB_ENDPOINT_XFER_INT) continue;
            if (p.getDirection() == UsbConstants.USB_DIR_IN) { if (in == null) in = p; } else if (out == null) out = p;
        }
        if (in == null) { c.releaseInterface(f); c.close(); Native.note("input: USB controller " + name(d) + ": no input endpoint"); return; }
        String name = name(d);
        String serial;
        try { serial = d.getSerialNumber(); } catch (SecurityException e) { serial = null; }
        PadOrder.Pad p = new PadOrder.Pad(id(d), "usb:" + d.getVendorId() + ":" + d.getProductId() + ":" + (serial == null ? d.getDeviceName() : serial), name, true, true, d.getVendorId());
        Link l = new Link(p, c, f, in, out);
        links.put(p.id, l);
        Native.note("input: USB controller " + name + String.format(" (%04x:%04x)", d.getVendorId(), d.getProductId()) + " read by Peanuts" + (out == null ? " (no motors)" : ""));
        host.connected(p);
        l.lights(-1);
        l.reader.start();
    }

    /** One controller: its reads on a thread of their own, its events on the UI thread */
    private final class Link implements Rumble.Motor {
        final PadOrder.Pad pad;
        final UsbDeviceConnection c;
        final UsbInterface f;
        final UsbEndpoint in, out;
        final Thread reader;
        volatile boolean open = true;
        int shown = -2;   // the ring's player, -2 before the first

        Link(PadOrder.Pad pad, UsbDeviceConnection c, UsbInterface f, UsbEndpoint in, UsbEndpoint out) {
            this.pad = pad; this.c = c; this.f = f; this.in = in; this.out = out;
            reader = new Thread(this::read, "usbpad");
            reader.setDaemon(true);
        }

        private void read() {
            byte[] r = new byte[Math.max(32, in.getMaxPacketSize())], last = Xbox360Report.rest(), rest = Xbox360Report.rest();
            int held = 0;
            float[] ax = new float[Xbox360Report.AXES.length], was = new float[ax.length];
            while (open) {
                long t0 = SystemClock.uptimeMillis();
                int n = c.bulkTransfer(in, r, r.length, 250);   // an interrupt endpoint; -1 also when nothing came in 250 ms
                long t = SystemClock.uptimeMillis();
                if (n < 0 && t - t0 < 20) SystemClock.sleep(20);   // refused at once (unplugged, the detach still to come): no busy loop
                if (Xbox360Report.input(r, n)) System.arraycopy(r, 0, last, 0, last.length);
                else if (n >= 0) continue;
                byte[] now = focused ? last : rest;   // checked after a quiet wait too, so a held button is let go when the focus goes
                int b = Xbox360Report.buttons(now), changed = b ^ held;
                held = b;
                for (int i = 0; i < 16; i++) {
                    int code = Xbox360Report.KEYS[i];
                    if (code == 0 || (changed & 1 << i) == 0) continue;
                    KeyEvent e = new KeyEvent(t, t, (b & 1 << i) != 0 ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, code, 0, 0, pad.id, 0, 0, InputDevice.SOURCE_GAMEPAD);
                    ui.post(() -> { if (open) host.key(e); });
                }
                Xbox360Report.axes(now, ax);
                if (Arrays.equals(ax, was)) continue;
                System.arraycopy(ax, 0, was, 0, ax.length);
                MotionEvent m = motion(t, ax);
                ui.post(() -> { if (open) host.motion(m); m.recycle(); });
            }
        }

        private MotionEvent motion(long t, float[] ax) {
            MotionEvent.PointerProperties[] pp = {new MotionEvent.PointerProperties()};
            pp[0].id = 0; pp[0].toolType = MotionEvent.TOOL_TYPE_UNKNOWN;
            MotionEvent.PointerCoords[] pc = {new MotionEvent.PointerCoords()};
            for (int i = 0; i < ax.length; i++) pc[0].setAxisValue(Xbox360Report.AXES[i], ax[i]);
            return MotionEvent.obtain(t, t, MotionEvent.ACTION_MOVE, 1, pp, pc, 0, 0, 1, 1, pad.id, 0, InputDevice.SOURCE_JOYSTICK, 0);
        }

        private synchronized void send(byte[] b) { if (open && out != null) c.bulkTransfer(out, b, b.length, 100); }

        void lights(int player) { if (player != shown) { shown = player; send(Xbox360Report.lights(player)); } }

        @Override public boolean dual() { return true; }
        @Override public void vibrate(int strong, int weak) { send(Xbox360Report.rumble(strong, weak)); }
        @Override public void cancel() { send(Xbox360Report.rumble(0, 0)); }

        void close() {
            cancel();
            open = false;
            synchronized (this) { c.releaseInterface(f); c.close(); }
        }
    }
}
