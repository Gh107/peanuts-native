"""Every on-screen button on its own: the layout is one document (dev.peanuts.touch.ControlsDoc, touch_controls pref "layout") with each control's centre,
size and whether it is shown, per screen shape; a shape nobody placed takes the default P1 / P2 (Defaults); a shape whose groups were moved before is moved
over pixel for pixel (LegacyLayout, checked against numbers from the code before it); the editor places each control (EditorModel); the colours come from the layout's look
(Colors). The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOUCH = ROOT / 'app/src/main/java/dev/peanuts/touch'
JSON = ROOT / 'app/src/main/java/dev/peanuts/ctl/Json.java'
TESTS = ROOT / 'app/src/jvmtest/java/dev/peanuts/touch'
SNAPSHOTS = ROOT / 'app/src/jvmtest/touch-legacy-layout.txt'
VIEW = ROOT / 'app/src/main/java/dev/peanuts/app/TouchControls.java'


class Wiring(unittest.TestCase):
    def test_pure(self):
        for f in TOUCH.glob('*.java'):
            self.assertNotIn('import android.', f.read_text(encoding='utf-8'), f.name)

    def test_view_keeps_the_layout_in_its_pref(self):
        t = VIEW.read_text(encoding='utf-8')
        self.assertIn('public static final String ALL = "layout";', (TOUCH / 'GameLayouts.java').read_text(encoding='utf-8'))
        self.assertIn('prefs().getString(key, null)', t)
        self.assertIn('doc = readDoc(GameLayouts.ALL);', t)
        self.assertIn('prefs().edit().putString(GameLayouts.ALL, d.write()).commit()', t)   # commit: Stop ends the game's process
        # the old keys are read for the move-over and never written or removed; only a game's own layout is ever removed (Reset › This game)
        self.assertIn('prefs().getString("group" + k + "@" + prof, null)', t)
        self.assertEqual(re.findall(r'put\w+\("group', t), [])
        # prefs: only a game's own layout is ever removed, and the pref of its other named layouts once it holds none (usePresets)
        self.assertEqual(re.findall(r'(?:edit\(\)|\be)\.remove\((?!gameKey\)|Presets\.key\(titleId\)\))', t), [])
        self.assertIn('putString("picture@" + prof', t)
        # a layout that cannot be read is kept as layout.bak and the move-over does not write over it
        self.assertIn('putString("layout.bak", s)', t)
        self.assertIn('if (!s.equals(bak))', t)   # a later, different unreadable text is kept too
        self.assertIn('putString("layout.bak2", bak)', t)   # and the one before it rotates to bak2
        self.assertIn('pictureKnown && !unreadable', t)

    def test_quick_menu_writes_only_what_moved_and_the_page_has_a_reset(self):
        t = VIEW.read_text(encoding='utf-8')
        self.assertIn('void opacityPct(int v) { opacity = v / 100f; invalidate(); save(true, false); }', t)
        self.assertIn('void sizePct(int v) { scale = v / 100f; relayout(); save(false, true); }', t)
        # in a game the quick menu's rows are the game's own ("<key>@<title ID>"); the page in Settings has them for every game
        self.assertIn('if (opacityMoved) e.putFloat(ControllerSettings.gameKey("opacity", titleId), opacity);', t)
        self.assertIn('if (sizeMoved) e.putFloat(ControllerSettings.gameKey("scale", titleId), scale);', t)
        self.assertIn('prefs().edit().putInt(ControllerSettings.gameKey("mode", titleId), m).commit();', t)
        refresh = t.split('void refreshPrefs()')[1].split('private boolean w2l')[0]
        self.assertIn('layoutRead', refresh)   # the layout pref changed on the page: read again
        self.assertIn('scale != scaleBefore || fit != fitBefore', refresh)   # layout() (which lets go of held fingers) only when something layout-relevant changed
        self.assertIn('invalidate();', refresh)
        side = (VIEW.parent / 'SidePanel.java').read_text(encoding='utf-8')
        self.assertLess(side.index('t.refreshPrefs();'), side.index('t.opacityPct()'))   # the rows read the page's changes first
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        self.assertIn('"Reset the controls"', page)
        self.assertIn('this::resetSettings', page)

    def test_view_keeps_a_game_layout_in_its_own_pref(self):
        t = VIEW.read_text(encoding='utf-8')
        self.assertIn('void setGame(String titleId) { gameKey = GameLayouts.key(titleId);', t)
        self.assertIn('prefs().edit().putString(gameKey, game.write()).putString(KitLayouts.choiceKey(titleId), KitLayouts.OWN).commit();', t)
        # a build kit's layouts (KitLayouts): the game draws the player's choice, and an edit of a kit layout goes into a copy, the player's own
        self.assertIn('game = gameKey == null ? null : chosenDoc();', t)
        self.assertIn('game = GameLayouts.with(ownBase(), prof, cs);', t)
        self.assertIn('Presets.Set s = Presets.saveAs(presets(), game, game.name);', t)
        self.assertIn('|| gameKey != null && !choiceNow().equals(choiceRead));', t)
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        self.assertIn('List<ControlsDoc> layouts = KitLayouts.collect(games, id);', page)
        self.assertIn('KitLayouts.install(p.getAll(), id, kitName, layouts)', page)
        self.assertNotIn('ux/controls.pnc"', page)   # every ux/*.pnc, never the game's own layout
        # the player's own import of a game's layout is drawn; a kit update whose files cannot be read keeps the kit's layouts before
        self.assertIn('if (choice != null) edits.put(choice, KitLayouts.OWN);', page)
        self.assertIn('if (layouts.isEmpty() && !notes.isEmpty())', page)
        settings = (VIEW.parent / 'GameSettings.java').read_text(encoding='utf-8')
        self.assertIn('if (dev.peanuts.touch.KitLayouts.offered(touch, id))', settings)
        self.assertIn('p.edit().putString(dev.peanuts.touch.KitLayouts.choiceKey(g.titleId), choices.get(w)).commit();', settings)
        self.assertIn('if (forGame && gameKey != null) saveGame(editor.controls()); else saveScreen(editor.controls());', t)
        self.assertIn('controls.setGame(titleId());', (VIEW.parent / 'GameActivity.java').read_text(encoding='utf-8'))
        # Settings' editor edits the layout for all games; opened from a game's page (its title ID) that game's own layout
        editor = (VIEW.parent / 'TouchEditor.java').read_text(encoding='utf-8')
        self.assertIn('if (titleId != null) controls.setGame(titleId);', editor)

    def test_a_game_has_its_own_settings(self):
        t = VIEW.read_text(encoding='utf-8')
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        game = (VIEW.parent / 'GameActivity.java').read_text(encoding='utf-8')
        # the game page's Controls open the page for that game; what it sets is the game's own and the rest follows every game's
        self.assertIn('"On-screen controller", v -> TouchPage.open(a, id, g.name)', (VIEW.parent / 'GameSettings.java').read_text(encoding='utf-8'))
        self.assertIn('private String k(String key) { return ControllerSettings.gameKey(key, titleId); }', page)
        self.assertIn('private String r(String key) { return ControllerSettings.own(prefs().getAll().keySet(), key, titleId); }', page)
        self.assertIn('for (String own : ControllerSettings.owned(prefs().getAll().keySet(), titleId)) e.remove(own);', page)
        # the game reads its own first: Show at the start, the rest in readPrefs, a stick's mode over the layout's
        self.assertIn('controls.setMode(TouchControls.mode(this, titleId()));', game)
        self.assertIn('opacity = p.getFloat(own(p, "opacity"), ControllerSettings.OPACITY);', t)
        self.assertIn('smode[right ? 1 : 0] = StickFloat.mode(gm != null ? gm : c.mode);', t)
        # the preview keeps its own layout params, so it stays centred
        self.assertIn('PUi.add(content, box, 8, (LinearLayout.LayoutParams) box.getLayoutParams());', page)

    def test_view_marshals_six_floats_as_before(self):
        t = VIEW.read_text(encoding='utf-8')
        self.assertIn('f[6 * i] = kind[i]; f[6 * i + 1] = buttons[i]; f[6 * i + 2] = stick[i];', t)
        # a stick that floats (Floating, Hidden, Swipe) is parked off the view for the host; every other control where it is drawn
        self.assertIn('f[6 * i + 3] = cx[i] / w - (kind[i] == STICK && smode[stick[i]] != StickFloat.FIXED ? PARK : 0); f[6 * i + 4] = cy[i] / h; f[6 * i + 5] = r[i] / h;', t)

    def test_preview_opens_the_editor_full_screen_with_try(self):
        t = VIEW.read_text(encoding='utf-8')
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        # a tap on the preview opens Settings' editor full screen (after the move-over of an earlier layout, as Edit layout)
        self.assertIn('preview.onTap = () -> { if (!oldLayoutWaits()) TouchEditor.open(this, titleId); };', page)
        self.assertIn('if (e.getActionMasked() == MotionEvent.ACTION_UP && onTap != null) onTap.run();', t)
        # there, Try (the first button without a game) lights the controls instead of moving them; a game keeps This game / All games there
        self.assertIn('String label = k != T_SCOPE ? TOOL[k] : !host ? "Try" : forGame ? "This game" : "All games";', t)
        self.assertIn('if (trying) {   // Try:', t)
        # Try and the preview take the game's own path (play) to the host's touch code (rt-horizon touch_controls.rs in libpeanuts_pack.so), not a hit test of their own
        self.assertIn('return play(e);', t.split('if (trying) {   // Try:')[1][:400])
        self.assertIn('else if (tried != null) tried.touch(action, id, x, y, size);', t)
        self.assertNotIn('void light(', t)
        self.assertIn('else if (tried != null) tried.dpadShape(i, padWide[i], padTall[i], padCentre[i]);', t)   # Try presses a D-pad's own shape too
        try_java = (VIEW.parent / 'TouchTry.java').read_text(encoding='utf-8')
        self.assertIn('System.loadLibrary("peanuts_pack")', try_java)
        rust = (ROOT / 'crates/android-pack-jni/src/touch_try.rs').read_text(encoding='utf-8')
        self.assertIn('#[path = "../../rt-horizon/src/touch_controls.rs"]', rust)
        natives = re.findall(r'\bnative \w+ (\w+)\(', try_java)
        self.assertEqual(len(natives), 7)
        for name in natives:
            self.assertIn(f'fn Java_dev_peanuts_app_TouchTry_{name}(', rust)

    def test_the_default_grows_on_a_large_screen_only_untouched(self):
        t = VIEW.read_text(encoding='utf-8')
        # only the default takes the screen's size; a placed layout is drawn at the sizes in it, and a player who set Size before keeps it
        self.assertEqual(t.count('Defaults.controls('), 1)
        self.assertIn('if (!p.contains("large_size")) p.edit().putBoolean("large_size", !ControllerSettings.sized(p.getAll().keySet())).commit();', t)
        self.assertIn('return roomy ? Defaults.size(w / unit(), h / unit()) : 1f;', t)
        self.assertIn('.putBoolean("large_size", true);', (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8'))   # Reset the controls

    def test_pnc_keeps_and_nearest_screen(self):
        t = VIEW.read_text(encoding='utf-8')
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        # a screen shape with no layout of its own draws the nearest one (another device's file) before the default, after the exact and the moved-in-groups ones
        self.assertIn('cs = GameLayouts.near(game, doc, prof, gameKey != null && !(editing && !forGame));', t)
        self.assertLess(t.index('if (legacy != null) {'), t.index('cs = GameLayouts.near('))
        self.assertLess(t.index('cs = GameLayouts.near('), t.index('placed = false; source = "the default";'))
        # a new look keeps a newer Peanuts' parts of the look, in the editor and on the Colors page
        self.assertIn('d.look = Colors.replace(d.look, look);', t)
        self.assertIn('d.look = Colors.replace(d.look, look);', (VIEW.parent / 'TouchColors.java').read_text(encoding='utf-8'))
        # a file of a later revision says what happens to what this version does not use
        self.assertIn('if (b.revision > Pnc.REVISION) m.append(" Made by a newer Peanuts: what this version does not use is kept and goes out again with Export.");', page)
        # a .pnc's designs replacing one of the player's own are named before anything changes
        self.assertIn('List<String> designs = Pnc.replacedDesigns(b, prefs().getAll());', page)

    def test_game_layouts_by_name(self):
        t = VIEW.read_text(encoding='utf-8')
        # in a game, This game / All games opens the layouts: for all games, or one of the game's own by name (Presets), Save as..., Remove
        self.assertIn('} else if (k == T_SCOPE) layoutsDialog();', t)
        self.assertIn('usePresets(Presets.use(s, names.get(k - 1)));', t)
        self.assertIn('.setNeutralButton("Save as…", (d, w) -> saveAsDialog())', t)
        # the one in use stays the game's own layout (every reader unchanged), the others in presets@<title ID>
        self.assertIn('(s.active == null ? e.remove(gameKey) : e.putString(gameKey, s.active.write())).putString(KitLayouts.choiceKey(titleId), KitLayouts.OWN).commit();', t)
        self.assertIn('(others == null ? e.remove(Presets.key(titleId)) : e.putString(Presets.key(titleId), others)).commit();', t)

    def test_auto_touch_after_a_controller(self):
        t = VIEW.read_text(encoding='utf-8')
        # Auto, hidden by a controller: a finger down brings them back first (the host takes the controls again, apply), and the same event goes on to the host
        # below, so it presses what it lands on (one tap, not two); a controller's next press hides them again (setGamepad)
        down = t.index('if (available && rule.touchAfterPad(mode)) {')
        self.assertLess(down, t.index('if (rule.down(now) && wouldShow()) {'))
        self.assertLess(t.index('apply();   // the host takes the controls again before this touch goes on to it below', down), t.index('send(act, id, e.getX(i), e.getY(i), e.getEventTime(), e.getTouchMajor(i));', down))

    def test_companion_pad_never_writes_over_the_touch_controls(self):
        # the companion's virtual pad has its own HID source; dm_input_set is the on-screen controls' whole state, and the companion writing it let go of a button
        # held on them (0.2.1: MK8D, A held, the game let go after a few seconds while the controls drew it held). tests/test_services_old_c.py test_hid checks the merge
        import re
        rt = (ROOT / 'crates/rt-companion/src/host/runtime.rs').read_text(encoding='utf-8')
        code = re.sub(r'//[^\n]*', '', rt)
        self.assertNotIn('dm_input_set(', code)
        self.assertEqual(code.count('dm_companion_pad_set(*buttons'), 1)
        pad = (ROOT / 'crates/rt-horizon/src/host_os/hid/pad.rs').read_text(encoding='utf-8')
        self.assertIn('let taps = FRONT_END.pressed.swap(0, SeqCst) | COMPANION.pressed.swap(0, SeqCst);', pad)
        self.assertIn('buttons = FRONT_END.buttons.load(SeqCst) | COMPANION.buttons.load(SeqCst);', pad)

    def test_editor_backdrop(self):
        t = VIEW.read_text(encoding='utf-8')
        game = (VIEW.parent / 'GameActivity.java').read_text(encoding='utf-8')
        cap = (VIEW.parent / 'GameCapture.java').read_text(encoding='utf-8')
        bd = (VIEW.parent / 'EditorBackdrop.java').read_text(encoding='utf-8')
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        editor = (VIEW.parent / 'TouchEditor.java').read_text(encoding='utf-8')
        # a game's last frame is kept when it pauses (not for a turn of the screen), scaled down by PixelCopy, under its title ID only
        self.assertIn('if (started && !isChangingConfigurations() && controls != null) GameCapture.keepFrame(this, gameSurface, controls.pictureRect(), titleId());', game)
        self.assertIn('Rect src = EditorBackdrop.titleId(titleId) ? source(surface, picture) : null;', cap)
        self.assertIn('static boolean titleId(String id) { return id != null && id.matches("[0-9A-Fa-f]{16}"); }', bd)
        # written to a .tmp and renamed; a picture of your own decoded at most MAX_SIDE, never whole
        self.assertIn('return tmp.renameTo(to);', bd)
        self.assertIn('if (m > MAX_SIDE) d.setTargetSize(', bd)
        # drawn where the game's picture goes, in the editor (the grid over it) and the page's preview
        self.assertIn('if (backdrop != null) drawBackdrop(c);   // the grid over it', t)
        self.assertIn('controls.setBackdrop(EditorBackdrop.load(this, titleId));', editor)
        self.assertIn('preview.setBackdrop(EditorBackdrop.load(this, titleId));', page)
        self.assertIn('row("picture", "Editor background", backdropLabel(), v -> backdrop())', page)
        # a .pnc carries the player's own background picture; one that does not decode on import leaves the last game played
        self.assertIn('Pnc.collect(all, p, Skins.root(this), new File(EditorBackdrop.dir(this), "own.jpg"))', page)
        self.assertIn('if (b.backdrop != null && !EditorBackdrop.own(c, b.backdrop) && EditorBackdrop.OWN.equals(edits.get(EditorBackdrop.PREF)))', page)

    def test_look_and_colours(self):
        t = VIEW.read_text(encoding='utf-8')
        # every control drawn by the painter in its own colour and opacity when it has them (its bar's Look), else its colour from the layout's look and the
        # overall opacity; the editor's Colors button picks a preset or a saved design
        self.assertIn('int rgb = ct.color != null ? Colors.rgb(ct.color) : Colors.fill(doc.look, ct.id, accent);', t)
        self.assertIn('painter.opacity = Float.isNaN(ct.opacity) ? opacity : ct.opacity;', t)
        self.assertIn('case 7: lookDialog(s); break;', t)
        # the Look sheet leaves the game clear (no blur or dim behind it), so the slider's opacity is seen on the control while it moves
        self.assertIn('lp.setBlurBehindRadius(0);', t)
        self.assertIn('"Buttons", "Colors", "Reset", "Done"', t)
        # a control under the editor's top bar can be dragged out from under it; a tap there stays the bar's button (#3320)
        self.assertIn('else if (toolHeld >= 0 && !moved) { if (up) toolTap(toolHeld); }', t)
        # the picture's place is no part of this view: Arrange screens moves it, from the in-game Picture rows and Settings › Screens, and a layout's Reset leaves it
        self.assertNotIn('"Left", "Centre", "Right"', t)
        self.assertEqual(t.count('savePicture();'), 2)   # Arrange screens' Done, the Picture rows' Top / Centre / Bottom
        self.assertIn('dev.peanuts.companion.ArrangeScreens.open(act)', (VIEW.parent / 'SidePanel.java').read_text(encoding='utf-8'))
        self.assertNotIn('savePicture()', t.split('private void resetLayout()')[1].split('\n    }')[0])
        self.assertIn('TouchEditor.arrange(this)', (VIEW.parent / 'MainActivity.java').read_text(encoding='utf-8'))
        self.assertIn('else if (k == T_COLORS) colorsDialog();', t)
        self.assertNotIn('Color.argb(alpha(0.35f), 0, 0, 0)', t)   # the fill before is gone
        colors = (VIEW.parent / 'TouchColors.java').read_text(encoding='utf-8')
        # the look stays in the layout for all games, its size and opacity in their own prefs
        self.assertIn('prefs().edit().putString(GameLayouts.ALL, d.write()).commit();', colors)
        # the file is on the page itself, for all games (not on a game's page), and no longer under Colors
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        self.assertNotIn('EXPORT', colors)
        self.assertNotIn('"Share"', colors)
        self.assertLess(page.index("if (titleId == null) {   // the editor's grid"), page.index('card(content, "Share")'))
        self.assertLess(page.index('card(content, "Share")'), page.index('card(content, "Show")'))
        self.assertIn('"On-screen controller", "For all games", null)', page)
        self.assertIn('"Colors", "For all games", null)', colors)
        # an import (Pnc: a .pnc, an ARMSX2 profile or skin, a RetroArch overlay, a skin) is read and its skins checked before the question, the prefs are
        # written only after yes, and the rows read their values again after it
        read, ask, keep = page.index('b = Pnc.read(in, screen, wh[0], wh[1]);'), page.index('Ui.confirmDanger(this, title, m.toString(), yes, () -> keep(b));'), page.index('Pnc.edits(b, now, all, folders)')
        self.assertLess(read, page.index('SkinZip.Skin k = skin(root, s.getKey(), s.getValue());   // checked as the skin page checks one'))
        self.assertLess(read, ask)
        self.assertLess(ask, keep)
        self.assertIn('for (Runnable s : sliders) s.run();', page)
        # Export always writes our format as .pnc, everything of the controller; Import takes several files at once (a profile and its skin)
        self.assertIn('.putExtra(Intent.EXTRA_TITLE, TouchColors.layout(this).name + ".pnc"), EXPORT)', page)
        self.assertIn('Pnc.write(Pnc.collect(all, p, Skins.root(this), new File(EditorBackdrop.dir(this), "own.jpg")), out);', page)
        self.assertIn('.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true), IMPORT)', page)
        self.assertNotIn('".json"', page)
        self.assertNotIn('OverlayImport', page)   # read into our format by Pnc, never kept as it came
        # the editor says which layout a change goes to, in Settings and in a game
        self.assertIn("forGame ? \"Editing this game's own layout\" : \"Editing the layout for all games\"", t)
        self.assertIn('setTitle("Colors for all games")', t)
        self.assertIn('android:name=".TouchColors"', (ROOT / 'app/src/main/AndroidManifest.xml').read_text(encoding='utf-8'))

    def test_skins(self):
        t = VIEW.read_text(encoding='utf-8')
        android = VIEW.parent
        painter = (android / 'ControlsPainter.java').read_text(encoding='utf-8')
        skins = (android / 'Skins.java').read_text(encoding='utf-8')
        page = (android / 'TouchSkins.java').read_text(encoding='utf-8')
        zipsrc = (TOUCH / 'SkinZip.java').read_text(encoding='utf-8')
        # a skin is a setting for all games or a game's own, read as the others are; one that cannot be read draws as none
        self.assertIn('painter.skin = Skins.load(getContext(), p.getString(own(p, "skin"), ""));', t)
        self.assertIn('"swipe", "skin"};', (TOUCH / 'ControllerSettings.java').read_text(encoding='utf-8'))
        self.assertIn('painter.button(c, list.get(src[i]).id,', t)
        self.assertIn('painter.stick(c, list.get(src[i]).id,', t)
        # the painter draws a control's own picture, else the shared one with the label on it, else as without a skin
        self.assertIn('Bitmap own = pic(id), shared = own == null ? pic(shoulder ? "shoulder" : "button") : null;', painter)
        self.assertIn('if (own != null) { if (!own) label(c, x, y,', painter)
        self.assertIn('if (wide > room) ink.setTextSize(th * room / wide);', painter)   # a long label stays inside its button
        # the zip: flat (no entry leaves the skin), names in skin.json plain, limits while it is read
        self.assertIn("String n = new File(e.getName().replace('\\\\', '/')).getName()", zipsrc)
        self.assertIn('if (!plain(file)) throw new Refused(', zipsrc)
        self.assertIn('public static final long MAX_ZIP = 32L << 20, MAX_PICTURE = 8L << 20, MAX_BYTES = 64L << 20;', zipsrc)
        # a picture's size is read from its header before it is decoded, and decoded small
        self.assertLess(skins.index('o.inJustDecodeBounds = true;'), skins.index('o.inSampleSize *= 2;'))
        self.assertIn('if (wh[0] <= 0 || wh[1] <= 0 || wh[0] > MAX_SIDE || wh[1] > MAX_SIDE) return null;', skins)
        # only from the device's storage: no addresses, no downloads
        self.assertIn('new Intent(Intent.ACTION_OPEN_DOCUMENT)', page)
        for src in (page, skins, zipsrc):
            self.assertNotIn('http', src)
            self.assertNotIn('URL', src)
        # checked before anything is kept, and a skin of the same name replaced only after a question
        self.assertLess(page.index('s = SkinZip.unpack(in, root, file);'), page.index('Skins.check(new File(root, SkinZip.INSTALLING), s);'))
        self.assertIn('SkinZip.Skin old = SkinZip.installed(root, s.folder) ? SkinZip.load(root, s.folder) : null;', page)
        self.assertIn('.setPositiveButton("Replace", (d, b) -> keep(s))', page)
        # the row on the page for all games and on a game's page, and the page itself
        self.assertIn('skinRow = row("picture", "Skin", null, v -> TouchSkins.open(this, titleId, name))', (android / 'TouchPage.java').read_text(encoding='utf-8'))
        self.assertIn('android:name=".TouchSkins"', (ROOT / 'app/src/main/AndroidManifest.xml').read_text(encoding='utf-8'))

    def test_hide_like_the_settings_say(self):
        t = VIEW.read_text(encoding='utf-8')
        game = (VIEW.parent / 'GameActivity.java').read_text(encoding='utf-8')
        # Auto: hidden from a controller's first input (a key the host takes, a stick past half), back when the last one disconnects; not at a connect
        self.assertIn('if (down) controls.setGamepad(true);', game)
        self.assertIn('if (PadOrder.wakes(axisValues, have.length)) controls.setGamepad(true);', game)
        self.assertIn('if (pads.isEmpty()) controls.setGamepad(false);', game)
        self.assertNotIn('controls.setGamepad(!pads.isEmpty())', game)
        self.assertIn('private boolean visible() { return available && rule.shown(mode); }', t)
        # Hide after no touch: the touch that brings them back goes nowhere; Touch beside the buttons off drops a touch on no control
        self.assertIn('if (rule.down(now) && wouldShow()) {', t)   # only when the controls would show: a hidden or Off controller never eats a touch
        self.assertIn('if (!beside && active() && !onControls(e.getX(i), e.getY(i))) { dropped.add(id); break; }', t)

    def test_home_capture_and_buttons_of_your_own(self):
        t = VIEW.read_text(encoding='utf-8')
        game = (VIEW.parent / 'GameActivity.java').read_text(encoding='utf-8')
        # the host gets its own controls (and the timed buttons' parked ones): Home and Capture are drawn after them and handled in the launcher
        self.assertIn('float[] f = new float[(nHost + Long.bitCount(timedBits)) * 6];', t)
        self.assertIn('available = kept == f.length / 6;', t)
        self.assertIn('controls.onHome = () -> InGamePanel.toggle(this, false);', game)
        self.assertIn('GameCapture.take(this, gameSurface, controls.pictureRect(),', game)
        cap = (VIEW.parent / 'GameCapture.java').read_text(encoding='utf-8')
        self.assertIn('Environment.DIRECTORY_PICTURES + "/Peanuts"', cap)
        self.assertIn('PixelCopy.request(surface, src, bmp,', cap)   # src: the picture in the surface buffer's pixels
        self.assertIn('float sx = frame.width() / (float) surface.getWidth()', cap)
        # Presses and Add a button go through the editor model (its limit of 24 for the host)
        self.assertIn('editor.setPresses(s, got)', t)
        self.assertIn('if (editor.add(got, 0.5f, 0.5f) < 0)', t)

    def test_press_vibration(self):
        t = VIEW.read_text(encoding='utf-8')
        page = (VIEW.parent / 'TouchPage.java').read_text(encoding='utf-8')
        hap = (VIEW.parent / 'PressHaptics.java').read_text(encoding='utf-8')
        feel = (TOUCH / 'PressFeel.java').read_text(encoding='utf-8')
        # a press of a control plays the chosen vibration; the editor's own taps keep the key tap
        self.assertEqual(t.count('pressFeel.play()'), 2)   # a control's press, Home and Capture
        self.assertIn('if (tick && haptics) pressFeel.play();', t)
        self.assertIn('pressFeel.set(PressFeel.steps(p.getString(own(p, PressFeel.FEEL), PressFeel.SYSTEM)', t)
        # Android's primitives, a fallback where the motor has not got them, and the system's touch setting obeyed
        for name in ('CLICK = 1', 'THUD = 2', 'SPIN = 3', 'QUICK_RISE = 4', 'SLOW_RISE = 5', 'QUICK_FALL = 6', 'TICK = 7', 'LOW_TICK = 8'):
            self.assertIn(name, feel)
        # primitives where the motor has them, else the phone's predefined effects one after the other, else pulses
        self.assertIn('if (v.areAllPrimitivesSupported(prims)) return PRIMITIVES;', hap)
        self.assertIn('if (v.areAllEffectsSupported(effects) != Vibrator.VIBRATION_EFFECT_SUPPORT_NO) return PREDEFINED;', hap)
        self.assertIn('parts[k] = predefined(effect(vibrator, steps.get(k).kind));', hap)
        self.assertIn('== Vibrator.VIBRATION_EFFECT_SUPPORT_NO ? PressFeel.publicEffect(e) : e;', hap)   # a motor without thud: the heavy click
        self.assertIn('catch (IllegalArgumentException e) { return VibrationEffect.createPredefined(PressFeel.publicEffect(effect)); }', hap)
        self.assertIn('VibrationEffect.createWaveform(PressFeel.timings(steps), PressFeel.amplitudes(steps, strength), -1)', hap)
        self.assertIn('if (Build.VERSION.SDK_INT >= 33) vibrator.vibrate(e, VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH));', hap)
        self.assertIn('view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)', hap)
        # the page: the choice, its strength, your own; a game may have its own, a .pnc carries them
        self.assertIn('feelRow = row("haptics", "Vibration", feelLabel(), v -> pressFeel()).chevron(this);', page)
        self.assertIn('slider("haptics", "Vibration strength", PressFeel.STRENGTH, PressFeel.STRENGTH_DEFAULT, 10, 100)', page)
        self.assertIn('new dev.peanuts.ui.Sheet(this).setTitle("Your own vibration")', page)
        cs = (TOUCH / 'ControllerSettings.java').read_text(encoding='utf-8')
        pnc = (TOUCH / 'Pnc.java').read_text(encoding='utf-8')
        self.assertIn('PressFeel.FEEL, PressFeel.OWN, PressFeel.STRENGTH', cs)
        self.assertIn('PressFeel.FEEL, "s", PressFeel.OWN, "s", PressFeel.STRENGTH, "f"', pnc)

    def test_timed_buttons_never_stay_held(self):
        t = VIEW.read_text(encoding='utf-8')
        # whatever makes the host let go of the fingers stops them too: a new layout, hiding or the editor (apply), a cancelled gesture, the view gone
        for before in ('private void apply() {\n        stopTimed();', 'stopTimed();\n        n = 0; timedBits = 0;', 'Arrays.fill(held, false); stopTimed();',
                       'protected void onDetachedFromWindow() { stopTimed();'):
            self.assertIn(before, t)
        # a toggle runs without a finger: the menus, a dialog and the game leaving the screen stop it, and Hide after no touch waits for it
        g = (VIEW.parent / 'GameActivity.java').read_text(encoding='utf-8')
        self.assertEqual(g.count('controls.releaseTimed();'), 3)
        self.assertIn('if (editing || !wouldShow() || timed.toggled()) return;', t)
        # parked off the view, with pointer ids Android (to 31) and the stick taps (32, 33) do not use, and never drawn or ticked
        # Try in the layout editor: a toggle stays lit between its two taps, as in a game, and stops when the editor leaves the screen
        self.assertIn('(ct.toggle ? timed.on(i) : held[i])', t)
        self.assertIn('onPause() { controls.releaseTimed();', (VIEW.parent / 'TouchEditor.java').read_text(encoding='utf-8'))
        self.assertIn('TIMED_X = -8;', t)
        self.assertIn('TIMED_ID = 40;', t)
        self.assertIn('Arrays.fill(pressed, nHost, ALL, 0);', t)

    def test_snapshots_from_the_code_before(self):
        head = SNAPSHOTS.read_text(encoding='utf-8').splitlines()[0]
        self.assertIn('8f11b3190', head)
        names = [l.split()[1] for l in SNAPSHOTS.read_text(encoding='utf-8').splitlines() if l.startswith('case ')]
        for shape in ('phone-landscape', 'phone-portrait', 'tablet-4x3', 'fold-outer', 'fold-inner', 'short'):
            for groups in ('none', 'moved'):
                self.assertIn(f'{shape}/{groups}', names)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class TouchJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            src = [str(p) for p in sorted(TOUCH.glob('*.java'))] + [str(JSON)] + [str(p) for p in sorted(TESTS.glob('*.java'))]
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *src], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            for name, args in (('ControlsDocJvmTest', []), ('LegacyLayoutJvmTest', [str(SNAPSHOTS)]), ('EditorModelJvmTest', []), ('ControllerSettingsJvmTest', []), ('GameLayoutsJvmTest', []), ('ColorsJvmTest', []), ('AutoHideJvmTest', []), ('OverlayImportJvmTest', []), ('Armsx2ImportJvmTest', []), ('PncJvmTest', []), ('PncRoundTripJvmTest', []), ('PresetsJvmTest', []), ('KitLayoutsJvmTest', []), ('SkinZipJvmTest', []), ('PressFeelJvmTest', []), ('TimedButtonsJvmTest', [])):
                with self.subTest(name):
                    r = subprocess.run(['java', '-cp', d, 'dev.peanuts.touch.' + name, *args], capture_output=True, text=True)
                    self.assertEqual(r.returncode, 0, r.stderr)
                    self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
