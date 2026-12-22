"""The in-game overlay's label / value table (Hud, HudSettings, FrameStats, HistogramSpan in app/src/main/java/dev/peanuts/overlay; the hooks in
Overlay.java, MainActivity.java, SidePanel.java, GameActivity.java): the hooks are there, the settings' label table mirrors Overlay.ITEMS, the preferences file is
Prefs', the maths run on a JVM, and the Android classes compile against android.jar. The JVM parts are skipped without a JDK, the compile check without android.jar."""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP = REPO / 'app/src'
PEA = APP / 'main/java/dev/peanuts'
OV = PEA / 'overlay'
NX = APP / 'main/java/dev/peanuts/app'
TEST = APP / 'jvmtest/java/dev/peanuts/overlay/FrameStatsJvmTest.java'
ANDROID_JAR = Path.home() / 'Library/Android/sdk/platforms/android-36/android.jar'


def jar():
    j = os.environ.get('ANDROID_JAR')
    if j and Path(j).exists():
        return Path(j)
    if ANDROID_JAR.exists():
        return ANDROID_JAR
    for sdk in (os.environ.get('ANDROID_HOME'), os.environ.get('ANDROID_SDK_ROOT')):   # a machine whose SDK is elsewhere: its newest platform
        jars = sorted(Path(sdk).glob('platforms/android-*/android.jar')) if sdk else []
        if jars:
            return jars[-1]
    return None


class Wiring(unittest.TestCase):
    def test_hooks(self):
        o = (NX / 'Overlay.java').read_text()
        self.assertIn('{"graph", "Frame time graph and 1% low"},', o)
        self.assertIn('{"driver", "GPU driver"},', o)
        self.assertIn('&& !dev.peanuts.overlay.Hud.extra(ctx)) return null;', o)
        self.assertIn("boolean classic = dev.peanuts.overlay.Hud.classic(ctx);", o)
        self.assertIn("if (bat || !classic) readBattery();", o)
        self.assertIn('return dev.peanuts.overlay.Hud.table(ctx, s, rate, fresh, level, mainCap(), batTemp, batLevel, charging, rss, memTotal, memAvail, memLow);', o)
        for f, ctx in (('MainActivity.java', 'this'), ('SidePanel.java', 'act')):
            t = (NX / f).read_text()
            self.assertRegex(t, r'Overlay\.rows\(%s, box, null\);\n\s*dev\.peanuts\.overlay\.HudSettings\.rows\(%s, box\);' % (ctx, ctx), f)
        sp = (NX / 'SidePanel.java').read_text()
        self.assertRegex(sp, r'dev\.peanuts\.ui\.PanelPolish\.apply\(box\);')
        g = (NX / 'GameActivity.java').read_text()
        self.assertRegex(g, r'dev\.peanuts\.overlay\.Hud\.driver\(.*\);')
        for f, n in (('Overlay.java', 10), ('MainActivity.java', 1), ('SidePanel.java', 1), ('GameActivity.java', 3)):   # the hooks in upstream's files, and no other line
            self.assertEqual(sum('dev.peanuts.overlay.Hud' in l for l in (NX / f).read_text().splitlines()), n, f + ': a hook added or gone; change the count with the hook')
        b = (PEA / 'Bridge.java').read_text()
        self.assertIn('public static native int frameTimes(float[] out);', b)
        self.assertIn('public static native void graphRect(int x, int y, int w, int h);', b)
        self.assertIn('public static native void graphBars(int n);', b)
        self.assertIn('Bridge.graphBars(bars)', (OV / 'HistogramSpan.java').read_text())
        self.assertIn('Java_dev_peanuts_Bridge_graphBars', (REPO / 'engine' / 'peanuts' / 'peanuts_graph.c').read_text())
        self.assertIn('dev.peanuts.overlay.Hud.generator(gen);', o)   # the generator's name for the table and the pill (Native.frameGenBackend)
        self.assertIn('PILL_BARS = 6, PILL_FRAMES = 20;', (OV / 'Hud.java').read_text())
        self.assertIn('SECONDARY_SIZE = 1f, GRAPH_SIZE = 1f;', (OV / 'Hud.java').read_text())   # the pill in the in-game menu's look (#1201)
        self.assertIn('new ChipSpan(col)', (OV / 'Hud.java').read_text())
        self.assertIn('view.setBackground(new PillBg(radius));', (OV / 'Hud.java').read_text())
        self.assertIn('EDGE = dev.peanuts.ingame.Look.HAIRLINE', (OV / 'PillBg.java').read_text())   # the pill in the in-game menu's look (#1201)

    def test_graph_hook(self):
        n = (REPO / 'app' / 'src' / 'main' / 'cpp' / 'nxlaunch.c').read_text()
        self.assertRegex(n, r'#pragma weak peanuts_ovl_block')
        self.assertRegex(n, r'if \(peanuts_ovl_block\) peanuts_ovl_block\(slot, \(void \*\)p, p \? w : 0, p \? h : 0, stride\);')
        self.assertLess(n.index('if (peanuts_ovl_block)'), n.index('return nxhost_overlay_set(slot'))
        self.assertRegex((REPO / 'app' / 'host' / 'libnxhost.map').read_text(), r'peanuts_ovl_block;')
        self.assertIn('peanuts_graph.c', (REPO / 'app' / 'host' / 'CMakeLists.txt').read_text())
        self.assertIn('pn_graph_frame();', (REPO / 'engine' / 'peanuts' / 'peanuts.c').read_text())
        v = (REPO / 'engine' / 'gfx' / 'vk_android' / 'vka_present.c').read_text()
        self.assertRegex(v, r'__attribute__\(\(weak\)\) int peanuts_ovl_corner\(int slot, int dflt\);')
        self.assertIn('(peanuts_ovl_corner ? peanuts_ovl_corner(s, g_ocorner[s]) : g_ocorner[s])', v)
        self.assertIn('public static native void overlayCorner(int corner);', (PEA / 'Bridge.java').read_text())
        h = (OV / 'Hud.java').read_text()
        for k in ('"pn_overlay_corner"', '"pn_overlay_scale"', '{"tl", "tr", "bl", "br", "tc", "bc"}', '{0, 1, 2, 3, 4, 6}', 'Bridge.overlayCorner(c)', 'new RelativeSizeSpan(scale / 100f)'):
            self.assertIn(k, h)
        self.assertIn('Java_dev_peanuts_Bridge_overlayCorner', (REPO / 'engine' / 'peanuts' / 'peanuts_graph.c').read_text())
        self.assertIn('VKO_TOP_LEFT = 0, VKO_TOP_RIGHT = 1, VKO_BOTTOM_LEFT = 2, VKO_BOTTOM_RIGHT = 3', (REPO / 'engine' / 'gfx' / 'vk_android' / 'vka_ovl.h').read_text())
        self.assertIn('Java_dev_peanuts_Bridge_graphRect', (REPO / 'engine' / 'peanuts' / 'peanuts_graph.c').read_text())
        o = (REPO / 'engine' / 'gfx' / 'vk_android' / 'vka_ovl.h').read_text()
        self.assertRegex(o, r'enum \{ VKO_CENTER = 4, VKO_TOP_CENTER = 4, VKO_BOTTOM_CENTER = 6 \};')
        self.assertRegex(o, r'if \(corner & VKO_CENTER\) dx = \(ew - bw\) / 2;')
        self.assertIn('corner == 6', (REPO / 'engine' / 'peanuts' / 'peanuts_graph.c').read_text())

    def test_pill_tag_keeps_the_table_tag(self):
        # #538 landing: the pill hides the build tag without writing overlay_tag=false for the table (a false set for the pill is taken back)
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('if (pill && !on) p.edit().remove("overlay_tag").commit();', s)
        self.assertIn('if ("tag".equals(l[0])) tagBox(p, b, want, pill); else b.setChecked(want);', s)
        self.assertIn('v -> { p.edit().putString(Hud.STYLE, v).apply(); syncTag(c, p, box); sync[0].run(); }', s)   # the pill hides the throttle switch (#1201)
        self.assertNotIn('((CheckBox) v).setChecked(Hud.tagOn(c))', s)

    def test_pill(self):
        h = (OV / 'Hud.java').read_text()
        self.assertIn('return p.getString(STYLE, "table");', h)
        self.assertIn('return p.getString(CORNER, "pill".equals(style(p)) ? "tc" : "tr");', h)
        self.assertIn('return p.getString(PRESET, "pill".equals(style(p)) ? "normal" : HudSettings.DEFAULT_PRESET);', h)
        self.assertIn('if ("pill".equals(style)) return fit(c, pill(', h)
        self.assertIn('return fit(c, pill(c, p, rate, fresh, level, batTemp, batLevel, charging, memTotal, memAvail, memLow), Math.round(scale * PILL_BASE));', h)
        self.assertIn('PILL_MAX_WIDTH = 0.75f;', h)
        self.assertIn('getCurrentWindowMetrics().getBounds().width()', h)
        self.assertIn('if (pill) fitTo(view, view.getMeasuredWidth());', h)
        self.assertIn('return p.contains("overlay_tag") ? p.getBoolean("overlay_tag", true) : !"pill".equals(style(p));', h)
        g = (NX / 'GameActivity.java').read_text()
        self.assertEqual(g.count('dev.peanuts.overlay.Hud.tagOn(this)'), 2)
        self.assertNotIn('Prefs.overlayItem(this, "tag")', g)
        self.assertIn('PILL_BASE = 1.5f;', h)
        o = (NX / 'Overlay.java').read_text()
        self.assertIn('int[] pm = slot == 1 ? dev.peanuts.overlay.Hud.margins(view, h, this.inL, this.inT, this.inR) : null;', o)
        self.assertLess(o.index('Hud.margins(view'), o.index('int bw = w + inL + inR, bh = h + inT;'))
        self.assertIn('public static int[] margins(android.view.View view, int h, int l, int t, int r)', h)
        for k in ('icon(d, IconSpan.TEMP, lv)', 'icon(d, IconSpan.BATTERY, lv)', 'icon(d, IconSpan.RAM, lv)', 'GREY = dev.peanuts.ingame.Look.QUIET, ICON = dev.peanuts.ingame.Look.TEXT'):   # the pill in the in-game menu's look (#1201)
            self.assertIn(k, h)
        span = (OV / 'HistogramSpan.java').read_text()
        self.assertIn('{0xFF4CAF50, 0xFFFFC107, 0xFFF44336}', span)
        self.assertIn('PLAIN = 0xFFBDBDBD', span)                       # light grey bars for the pill and the table
        self.assertIn('new HistogramSpan(PILL_BARS, true)', (OV / 'Hud.java').read_text())
        self.assertIn('(solid ? 0xFFD54F : plain ? 0xBDBDBD : 0x4CAF50)', (REPO / 'engine' / 'peanuts' / 'peanuts_graph.c').read_text())   # the pill in the in-game menu's look (#1201)
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('PILL_MINIMAL = {"fps"}', s)
        self.assertIn('PILL_NORMAL = {"fps", "soc"}', s)   # the pill in the in-game menu's look (#1201)
        self.assertIn('PILL_FULL = {"fps", "graph", "low", "soc", "battery", "power", "memory"}', s)
        self.assertIn('new String[] {"Pill", "Table", "Classic"}, new String[] {"pill", "table", "classic"}, () -> Hud.style(p)', s)
        self.assertIn('new String[] {"t", "b"}, () -> Hud.corner(p).substring(0, 1)', s)
        self.assertIn('new String[] {"l", "c", "r"}, () -> Hud.corner(p).substring(1)', s)
        labels = set(re.findall(r'\{"(\w+)", "[^"]*"\}', s[s.index('LABELS = {'):s.index('};', s.index('LABELS = {'))]))
        for name in ('PILL_MINIMAL', 'PILL_NORMAL', 'PILL_FULL'):
            block = s[s.index(name + ' = {'):]
            self.assertLessEqual(set(re.findall(r'"(\w+)"', block[:block.index('}')])), labels | {'low'}, name)

    def test_table(self):
        # the table in the pill's look: its background with firmer corners, floating, the presets' rows, the power row, no throttle dot
        h = (OV / 'Hud.java').read_text()
        self.assertIn('radius = pill ? -1f : TABLE_CORNER_DP * dp;', h)
        self.assertIn('int gap = pill || table ? Math.round(FLOAT_DP * dp) : 0, side = Math.max(l, r);', h)
        self.assertIn('if (table) tableFitTo(view, view.getMeasuredHeight());', h)
        self.assertIn('java.util.Set<String> on = HudSettings.tableItems(preset(p));', h)
        self.assertIn('new RowSpan(r.label, r.value, r.icon, GREY, r.color, r.big, tableEm, lead, first, last)', h)
        self.assertIn('new HistogramSpan(tableEm / GRAPH_LINE, RowSpan.PAD / GRAPH_LINE, BARS, first, last)', h)
        self.assertIn('Bridge.graphSolid(solid)', (OV / 'HistogramSpan.java').read_text())
        self.assertIn('public static native void graphSolid(boolean on);', (PEA / 'Bridge.java').read_text())
        self.assertIn('Java_dev_peanuts_Bridge_graphSolid', (REPO / 'engine' / 'peanuts' / 'peanuts_graph.c').read_text())
        rs = (OV / 'RowSpan.java').read_text()
        self.assertNotIn('BIG', rs)   # the fps value is the rows' size, medium
        self.assertIn('static int edge(float size)', rs)   # the same room above, below and at the sides
        self.assertIn('new Row(2, "", drv)', h)   # the driver: a centred caption, not counted in the width
        for k in ('IconSpan.TEMP', 'IconSpan.POWER', 'IconSpan.BATTERY', 'IconSpan.GAME', 'IconSpan.RAM'):
            self.assertIn(k, h)
        self.assertNotIn('TypefaceSpan("monospace")', h)
        self.assertIn('POWER = 3, GAME = 4', (OV / 'IconSpan.java').read_text())
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('TABLE_MINIMAL = {"fps", "graph"}', s)
        self.assertIn('TABLE_NORMAL = {"fps", "graph", "low", "frame", "soc", "power", "battery"}', s)
        self.assertIn('noDot = !"classic".equals(Hud.style(p))', s)
        self.assertNotIn('noPower', s)
        self.assertIn('float w = has.test("power") ? power(c, charging) : Float.NaN;', h)
        self.assertIn('Prefs.overlayItem(ctx, "power") && classic', (NX / 'Overlay.java').read_text())
        self.assertIn('{"power", "Power draw (W)"}', s.split('LABELS = {')[1].split('};')[0].splitlines()[11])   # LABELS[10]
        labels = set(re.findall(r'\{"(\w+)", "[^"]*"\}', s[s.index('LABELS = {'):s.index('};', s.index('LABELS = {'))]))
        for name in ('TABLE_MINIMAL', 'TABLE_NORMAL', 'TABLE_FULL', 'NORMAL'):
            block = s[s.index('    static final String[] ' + name + ' = {'):]
            self.assertLessEqual(set(re.findall(r'"(\w+)"', block[:block.index('}')])), labels | {'low', 'frame'}, name)
        # the switches a table preset ticks read what its rows show
        norm = s[s.index('    static final String[] NORMAL = {'):]
        for k in ('fps', 'graph', 'soc', 'battery', 'power'):
            self.assertIn('"%s"' % k, norm[:norm.index('}')])

    def test_peanuts_md(self):
        # the hook list and the status log were one file, PEANUTS.md: Bridge.frameTimes is named in the log only
        t = (REPO / 'peanuts-docs/development/hooks.md').read_text() + (REPO / 'peanuts-docs/project/status-log.md').read_text()
        for w in ('Hud.extra', 'Hud.table', 'HudSettings.rows', 'Hud.driver', 'SidePanel.java', 'Bridge.frameTimes', 'peanuts_ovl_block', 'peanuts_graph.c', 'peanuts_ovl_corner'):
            self.assertIn(w, t)

    def test_label_table_matches_items(self):
        o = (NX / 'Overlay.java').read_text()
        block = o[o.index('ITEMS = {'):]
        block = block[:block.index('};')]
        items = re.findall(r'\{"(\w+)", "([^"]*)"\}', block)
        h = (OV / 'HudSettings.java').read_text()
        block = h[h.index('LABELS = {'):]
        block = block[:block.index('};')]
        labels = re.findall(r'\{"(\w+)", "([^"]*)"\}', block)
        self.assertEqual(sorted(items), sorted(labels))
        self.assertEqual(len(items), 11)

    def test_prefs_file_name(self):
        p = (NX / 'Prefs.java').read_text()
        m = re.search(r'static SharedPreferences of\(Context c\) \{ return open\(c, "(\w+)"\); \}', p)
        self.assertIsNotNone(m)
        self.assertIn('PREFS = "%s";' % m.group(1), (OV / 'Hud.java').read_text())
        self.assertIn('return c.getSharedPreferences(name, Context.MODE_MULTI_PROCESS)', p)
        self.assertIn('"overlay_" + key', p)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class FrameStatsJvm(unittest.TestCase):
    def test_stats(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(OV / 'FrameStats.java'), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.overlay.FrameStatsJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


@unittest.skipUnless(shutil.which('javac') and jar(), 'no JDK or android.jar')
class Compiles(unittest.TestCase):
    def test_android_classes(self):
        srcs = [OV / n for n in ('Hud.java', 'HudSettings.java', 'HistogramSpan.java', 'IconSpan.java', 'RowSpan.java', 'ChipSpan.java', 'PillBg.java', 'SocTemp.java', 'SocZones.java', 'FrameStats.java')] + [PEA / 'Bridge.java', PEA / 'ui/PanelPolish.java', PEA / 'ingame/Look.java']   # the pill in the in-game menu's look (#1201)
        srcs.append(PEA / 'ui/GameStats.java')   # the table's power row reads watts as the bottom stats page does
        srcs.append(PEA / 'ui/DeviceStats.java')   # Hud.gpuText reads kgsl load % and clock via DeviceStats
        srcs.append(PEA / 'local/RoomState.java')   # Bridge.localRoomSafe parses with dev.peanuts.local.RoomState (Peanuts Local)
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:-deprecation', '-cp', str(jar()), '-d', d] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)


if __name__ == '__main__':
    unittest.main()
