"""A wired Xbox 360 kind of controller Android makes no gamepad of (UsbPad, Xbox360Report, UsbAttach): GameSir's in its Xbox mode on a kernel whose xpad does not
know vendor 0x3537. Peanuts reads its reports over USB while a game runs, as an Android controller's events, and sends the game's rumble to its motors.
The report is checked on the JVM (Xbox360ReportJvmTest, skipped without a JDK); the wiring by reading the sources."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP = REPO / 'app/src/main/java/dev/peanuts/app'
SRC = APP / 'Xbox360Report.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/Xbox360ReportJvmTest.java'


def read(p):
    return p.read_text(encoding='utf-8')


class Wiring(unittest.TestCase):
    def test_constants_match_android(self):
        t = read(SRC)
        # KeyEvent.KEYCODE_BUTTON_* and MotionEvent.AXIS_*
        self.assertIn('KEY_A = 96, KEY_B = 97, KEY_X = 99, KEY_Y = 100, KEY_L1 = 102, KEY_R1 = 103, KEY_THUMBL = 106, KEY_THUMBR = 107, KEY_START = 108', t)
        self.assertIn('KEY_SELECT = 109, KEY_MODE = 110', t)
        self.assertIn('AXIS_X = 0, AXIS_Y = 1, AXIS_Z = 11, AXIS_RZ = 14, AXIS_HAT_X = 15, AXIS_HAT_Y = 16, AXIS_LTRIGGER = 17, AXIS_RTRIGGER = 18', t)

    def test_only_an_xbox_360_interface_android_does_not_drive(self):
        t = read(APP / 'UsbPad.java')
        self.assertIn('USB_CLASS_VENDOR_SPEC && f.getInterfaceSubclass() == 0x5d && f.getInterfaceProtocol() == 1', t)
        self.assertIn('i.supportsSource(InputDevice.SOURCE_GAMEPAD)', t)   # a controller Android drives is left to it
        self.assertRegex(t, r'if \(android\(d\)\) \{[^}]*return; \}')

    def test_a_kept_answer_is_waited_for_before_asking(self):
        t = read(APP / 'UsbPad.java')
        i = t.index('private void offer(')
        offer = t[i:t.index('\n    }\n', i)]
        self.assertLess(offer.index('usb.hasPermission(d)'), offer.index('ui.postDelayed('))   # Android's grant after the attach broadcast
        self.assertLess(offer.index('ui.postDelayed('), offer.index('usb.requestPermission('))
        self.assertIn('if (!asked.add(d.getDeviceName())) return;', offer)                       # once per connection
        self.assertIn('offer(d, SystemClock.uptimeMillis() + KEPT_WAIT_MS)', t)
        self.assertIn('PendingIntent.FLAG_MUTABLE', t)                                           # Android adds the device and the answer
        self.assertIn('new Intent(GRANT).setPackage(a.getPackageName())', t)

    def test_manifest_keeps_the_answer(self):
        m = read(REPO / 'app/src/main/AndroidManifest.xml')
        a = re.search(r'<activity android:name="\.UsbAttach"[^>]*>(.*?)</activity>', m, re.S)
        self.assertIsNotNone(a)
        self.assertIn('Theme.NoDisplay', a.group(0))
        self.assertIn('android.hardware.usb.action.USB_DEVICE_ATTACHED', a.group(1))
        self.assertIn('android:resource="@xml/usb_pads"', a.group(1))
        f = read(REPO / 'app/src/main/res/xml/usb_pads.xml')
        self.assertIn('<usb-device vendor-id="13623" class="255" subclass="93" protocol="1" />', f)   # GameSir only: Microsoft's own stays Android's
        self.assertIn('finish();', read(APP / 'UsbAttach.java'))

    def test_game_activity(self):
        t = read(APP / 'GameActivity.java')
        self.assertIn('usbPads.start();', t)
        self.assertIn('if (usbPads != null) { usbPads.stop(); usbPads = null; }', t[t.index('protected void onDestroy()'):])
        self.assertIn('@Override public void key(KeyEvent e) { if (dev.peanuts.ingame.Pop.showing()) dev.peanuts.ingame.Pop.feed(e); else dispatchKeyEvent(e); }', t)   # the same path as Android's controllers; a dialog of the in-game menu is a window of its own
        self.assertIn('@Override public void motion(MotionEvent e) { if (dev.peanuts.ingame.Pop.showing()) dev.peanuts.ingame.Pop.feed(e); else dispatchGenericMotionEvent(e); }', t)
        self.assertIn('@Override public void gone(int id) { onInputDeviceRemoved(id); }', t)
        self.assertIn('int[] have = usb != null ? Xbox360Report.AXES : axesOf(e.getDevice(), e.getSource());', t)
        self.assertIn('if (usbPads != null) usbPads.lights();', t)

    def test_no_input_behind_a_dialog_or_another_app(self):
        # Android sends its own controllers' events to the focused window only; these are made here, so the reader lets everything go itself
        g = read(APP / 'GameActivity.java')
        self.assertIn('if (usbPads != null) usbPads.focus(resumedNow && (hasFocus || dev.peanuts.ingame.Pop.showing()));', g)   # but the in-game menu's own dialogs, which take them through Pop.feed
        self.assertIn('if (usbPads != null) usbPads.focus(false);', g[g.index('protected void onPause()'):g.index('protected void onPause()') + 400])   # another app in front of such a dialog
        t = read(APP / 'UsbPad.java')
        self.assertIn('byte[] now = focused ? last : rest;', t)
        self.assertIn('Xbox360Report.buttons(now)', t)
        self.assertIn('Xbox360Report.axes(now, ax);', t)

    def test_rumble_motors(self):
        t = read(APP / 'Rumble.java')
        usb = read(APP / 'UsbPad.java')
        self.assertIn('boolean dual() { return true; }', usb)
        self.assertIn('send(Xbox360Report.rumble(strong, weak))', usb)
        self.assertIn('send(Xbox360Report.rumble(0, 0))', usb)
        self.assertIn('new RumbleEnvelope(motor.dual())', t)
        self.assertNotIn('IdentityHashMap', t)   # a Vib is equal for the same vibrator, so a route made again is no change
        self.assertIn('VibrationEffect.createOneShot(2_000, strong)', t)   # the vibrator's finite one-shot as before
        i = t.index('void route(int device)')
        route = t[i:t.index('\n    }\n', i)]
        self.assertLess(route.index('f.apply(device)'), route.index('InputDevice.getDevice(device)'))   # a USB controller's motors before Android's devices

    def test_every_rumble_knows_the_motors(self):
        # on from the game's start, or turned on in the in-game panel: one place makes the Rumble, and gives it the USB controllers' motors before the first route
        t = read(APP / 'GameActivity.java')
        self.assertEqual(t.count('new Rumble('), 1)
        i = t.index('private void startRumble()')
        make = t[i:t.index('\n    }\n', i)]
        steps = [make.index(s) for s in ('new Rumble(', 'r.own(d -> usbPads == null ? null : usbPads.motor(d));', 'r.start()', 'r.route(p)')]
        self.assertEqual(steps, sorted(steps))
        self.assertIn('if (Prefs.rumble(this, id)) startRumble();', t)
        i = t.index('void rumble(boolean on)')
        self.assertIn('if (rumble == null && on) startRumble();', t[i:t.index('\n    }\n', i)])


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Xbox360ReportJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.Xbox360ReportJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
