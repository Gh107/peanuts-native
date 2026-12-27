"""Home while nobody uses it (dev.peanuts.ui.Ambient; on the JVM with app/src/jvmtest's AmbientJvmTest, skipped without a JDK): the drifting
background on both screens (PeanutBackgroundView, Classic's peanuts and the moving themes) and the glass that follows it (Glass.watch) drew a frame many
times a second forever. Home's two backgrounds now stand still 15 s after the last touch, key, stick or focus change and move again on the next input,
from where they stopped; they still stop while Home is paused (a game runs) and under reduced motion. The checks below read the sources: what must stay
wired for that."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
UI = APP / 'main/java/dev/peanuts/ui'
BANANA = APP / 'main/java/dev/peanuts/app'
TEST = APP / 'jvmtest/java/dev/peanuts/ui/AmbientJvmTest.java'


def read(p):
    return p.read_text(encoding='utf-8')


def method(src, signature):
    """The body of the method whose declaration contains signature (up to the closing brace at four spaces)"""
    i = src.index(signature)
    j = src.index('\n    }\n', i)
    return src[i:j]


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='ambient_') as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(UI / 'Ambient.java'), str(TEST)], check=True)
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.ui.AmbientJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')


class Ambient(unittest.TestCase):
    def test_pure_java(self):
        src = read(UI / 'Ambient.java')
        self.assertNotIn('import android', src, 'the JVM test compiles it alone')
        self.assertIn('public static final long IDLE_MS = 15_000L;', src)

    def test_background_stops_when_idle(self):
        v = read(BANANA / 'PeanutBackgroundView.java')
        running = method(v, 'private boolean running() {')
        self.assertIn('dev.peanuts.ui.Backdrop.moves(this)', running, 'reduced motion and still themes stay still')
        self.assertIn('(!idleStops || dev.peanuts.ui.Ambient.awake(SystemClock.uptimeMillis()))', running)
        self.assertIn('@Override public void wake() { update(); }', v, 'the next input posts its frame callback again')
        frame = method(v, '@Override public void doFrame(long nowNs) {')
        self.assertIn('if (!running()) return;', frame, 'an idle background asks for no further frame')
        self.assertLess(frame.index('if (!running()) return;'), frame.index('Choreographer.getInstance().postFrameCallback(this);'))

    def test_home_gates_both_screens(self):
        main = read(BANANA / 'MainActivity.java')
        self.assertIn('bananas.stopWhenIdle();', main)
        for hook in ('@Override public boolean dispatchTouchEvent(android.view.MotionEvent e) { awake(); return super.dispatchTouchEvent(e); }',
                     '@Override public boolean dispatchGenericMotionEvent(android.view.MotionEvent e) { awake(); return super.dispatchGenericMotionEvent(e); }',
                     'private static void awake() { dev.peanuts.ui.Ambient.poke(android.os.SystemClock.uptimeMillis()); }'):
            self.assertIn(hook, main)
        keys = method(main, '@Override public boolean dispatchKeyEvent(KeyEvent e) {')
        self.assertLess(keys.index('awake();'), keys.index('return true;'), 'a controller key wakes it before any shortcut returns')
        self.assertIn('awake();', method(main, '@Override public void onWindowFocusChanged(boolean focus) {'))
        resume = method(main, 'private void onResumeViews() {')
        self.assertLess(resume.index('awake();'), resume.index('bananas.setRunning(true);'))
        self.assertIn('bananas.setRunning(false);', method(main, '@Override protected void onPause() {'), 'still stopped while a game runs over Home')
        panel = read(UI / 'BottomPanel.java')
        self.assertIn('bg.stopWhenIdle();', panel)
        self.assertIn('Ambient.poke(android.os.SystemClock.uptimeMillis());   // a touch here', method(panel, 'public boolean dispatchTouchEvent(MotionEvent e) {'))
        self.assertIn('if (on) Ambient.poke(android.os.SystemClock.uptimeMillis());', method(panel, 'void setActive(boolean on) {'))

    def test_others_keep_moving(self):
        """A game's loading screen, a game starting from its cover, the Theme page's preview: never gated (no input reaches the launcher there)"""
        for f in ('GameScreen.java', 'StartCover.java', 'ThemePage.java', 'UpdatePage.java'):
            self.assertNotIn('stopWhenIdle', read(UI / f), f)

    def test_goes_on_where_it_stopped(self):
        flow = read(UI / 'BackgroundFlow.java')
        self.assertIn('return Ambient.gated(v) ? Ambient.clock(now) : now;', flow)
        self.assertIn('phase = ms(v) / 1000.0;', method(flow, 'public static double[] drift('))
        self.assertIn('phase = AnimationUtils.currentAnimationTimeMillis() / 1000.0;', method(flow, 'private static double[] clocked('),
                      'the clock views keep the plain clock: Home\'s layer and the game\'s start screen line up across processes')
        self.assertIn('double t = BackgroundFlow.ms(v) / 1000.0;', method(read(UI / 'Backdrop.java'), 'public static boolean draw(View v, Canvas c) {'))

    def test_extra_pages_animate_seamlessly(self):
        v = read(BANANA / 'PeanutBackgroundView.java')
        self.assertIn('private static double sharedPhase;', v)
        self.assertIn('phase = sharedPhase;', v)
        self.assertIn('sharedPhase = phase;', v)
        lp = read(REPO / 'app/src/main/java/dev/peanuts/local/LocalPage.java')
        self.assertIn('bg.stopWhenIdle();', lp)
        self.assertIn('if (bg != null) bg.setRunning(true);', lp)
        drv = read(UI / 'DriverActivity.java')
        self.assertIn('bg.stopWhenIdle();', drv)
        self.assertIn('if (bg != null) bg.setRunning(true);', drv)
        for f in ('ThemePage.java', 'UpdatePage.java'):
            s = read(UI / f)
            self.assertIn('bg.setRunning(true)', s, f)
            self.assertNotIn('stopWhenIdle', s, f)

    def test_glass_follows_only_a_moving_background(self):
        glass = read(UI / 'Glass.java')
        self.assertIn('boolean live = now - liveAt >= LIVE_MS && Backdrop.live(r);', glass)
        self.assertIn('if (live && at != OFF || was == null || was != at) { e.setValue(at); v.invalidate(); }', glass)
        live = method(read(UI / 'Backdrop.java'), 'static boolean live(View root) {')
        self.assertIn('now - e.getValue()[1] < 100', live, 'a background that stopped drawing stops its glass within 100 ms')


if __name__ == '__main__':
    unittest.main()
