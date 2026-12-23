"""A controller without a Select button (the Logitech F310: Android calls its left menu button BACK) has its − on Back, in a game and in the controller
set-up (GitHub issue #2983): the rule on the JVM (BackAsMinusJvmTest over stand-ins of android.view), and the places that use it. The JVM part is skipped
without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
CTL = APP / 'main/java/dev/peanuts/controllers'
NX = APP / 'main/java/dev/peanuts/app'

# The parts of android.view the rule reads, with Android's own numbers
STUBS = {
    'KeyCharacterMap': '''package android.view;
public class KeyCharacterMap { public static final int VIRTUAL_KEYBOARD = -1; }
''',
    'InputDevice': '''package android.view;
import java.util.*;
public final class InputDevice {
    public static final int SOURCE_GAMEPAD = 0x401;
    private static final Map<Integer, InputDevice> ALL = new HashMap<>();
    private final boolean virtual; private final int sources; private final Set<Integer> keys = new HashSet<>();
    private InputDevice(boolean virtual, int sources) { this.virtual = virtual; this.sources = sources; }
    public static void add(int id, boolean virtual, int sources, int... keys) {
        InputDevice d = new InputDevice(virtual, sources);
        for (int k : keys) d.keys.add(k);
        ALL.put(id, d);
    }
    public static InputDevice getDevice(int id) { return ALL.get(id); }
    public boolean isVirtual() { return virtual; }
    public boolean supportsSource(int s) { return (sources & s) == s; }
    public boolean[] hasKeys(int... k) { boolean[] r = new boolean[k.length]; for (int i = 0; i < k.length; i++) r[i] = keys.contains(k[i]); return r; }
}
''',
    'KeyEvent': '''package android.view;
public class KeyEvent {
    public static final int ACTION_DOWN = 0, ACTION_UP = 1, KEYCODE_BACK = 4, KEYCODE_BUTTON_B = 97, KEYCODE_BUTTON_START = 108, KEYCODE_BUTTON_SELECT = 109, FLAG_FALLBACK = 0x400;
    private final long down, at; private final int action, code, repeat, meta, device, scan, flags, source;
    public KeyEvent(long down, long at, int action, int code, int repeat, int meta, int device, int scan, int flags, int source) {
        this.down = down; this.at = at; this.action = action; this.code = code; this.repeat = repeat; this.meta = meta; this.device = device; this.scan = scan;
        this.flags = flags; this.source = source;
    }
    public long getDownTime() { return down; }
    public long getEventTime() { return at; }
    public int getAction() { return action; }
    public int getKeyCode() { return code; }
    public int getRepeatCount() { return repeat; }
    public int getMetaState() { return meta; }
    public int getDeviceId() { return device; }
    public int getScanCode() { return scan; }
    public int getFlags() { return flags; }
    public int getSource() { return source; }
    public InputDevice getDevice() { return InputDevice.getDevice(device); }
}
''',
}


class Source(unittest.TestCase):
    def test_the_game_reads_it_first(self):
        g = (NX / 'GameActivity.java').read_text(encoding='utf-8')
        keys = g[g.index('@Override public boolean dispatchKeyEvent(KeyEvent e) {'):]
        at = keys.index('e = InGamePanel.minusKey(this, e, ')
        self.assertLess(at, keys.index('int k = e.getKeyCode();'), 'every later reader of the key sees Select')
        self.assertLess(at, keys.index('InGamePanel.backKey('), 'before the in-game menus take Back')
        self.assertLess(keys.index('if (panel == null)'), at, 'not on the message of a game that did not start')
        p = (NX / 'InGamePanel.java').read_text(encoding='utf-8')
        rule = p[p.index('static KeyEvent minusKey('):]
        rule = rule[:rule.index('\n    }\n')]
        for what in ('one() != null', 'p.isOpen()', 'menu.isOpen()', 'AmiiboWatch.up()', 'backBelongsElsewhere(a, elsewhere)'):
            self.assertIn(what, rule, 'Back stays Back there')

    def test_the_controllers_page(self):
        s = (CTL / 'ControllersActivity.java').read_text(encoding='utf-8')
        keys = s[s.index('@Override public boolean dispatchKeyEvent(KeyEvent e) {'):]
        self.assertIn('if (mode == TEST || mode == WIZARD || mode == DONE || mode == BUTTONS && capture != null) e = pad;', keys, 'only where a button is asked for')
        self.assertLess(keys.index('e = pad;'), keys.index('int code = e.getKeyCode();'))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_rule(self):
        with tempfile.TemporaryDirectory() as d:
            src = Path(d, 'src/android/view')
            src.mkdir(parents=True)
            for name, text in STUBS.items(): (src / f'{name}.java').write_text(text, encoding='utf-8')
            files = [*src.glob('*.java'), CTL / 'BackAsMinus.java', CTL / 'PadSetup.java', CTL / 'PadKind.java', CTL / 'SetupSteps.java',
                     APP / 'jvmtest/java/dev/peanuts/controllers/BackAsMinusJvmTest.java']
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, files)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.controllers.BackAsMinusJvmTest'], capture_output=True, text=True, timeout=60)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
