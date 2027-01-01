"""The quick menu's Online card (dev.peanuts.ingame.OnlineCard, SPEC 3.1: in the Players tab, no second tab).

- The Players tab shows for a game whose profile has online play even without Local, with the card first; Local's part follows only with Local.
- In an online start: the account, the flag, and the connection from the online host's counters (Bridge.onlineState, "tls_ok N tls_failed N
  connect_failed N"; without the host's entry point the card says Not connected yet); NextendoTextJvmTest checks how the line reads.
- Otherwise the reason in the game page's words, and Restart online only after a fresh check off the UI thread says the start would go online now; it
  restarts the game as the Mods tab does (CheatsBridge.restart), so PlayMode decides anew. No sign-in from the game's process, no friends list."""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
JAVA = ROOT / 'app/src/main/java'


def src(p):
    return (JAVA / p).read_text(encoding='utf-8')


class Wiring(unittest.TestCase):
    def test_tab_and_card(self):
        m = src('dev/peanuts/app/ModsPanel.java')
        self.assertIn('|| dev.peanuts.play.PlayMode.online().offered()) names.add(PLAYERS);', m)
        self.assertIn('dev.peanuts.ingame.PlayersTab.fill(a, box, v -> style(a, v), device -> InGamePanel.keys(a, device), dev.peanuts.ingame.OnlineCard.CARD, JoyConWindow::watch);', m)
        t = src('dev/peanuts/ingame/PlayersTab.java')
        self.assertNotRegex(t, r'OnlineCard\.\w+\(',"the card comes in from ModsPanel: the tab compiles without Nextendo's classes (test_local_players.Compiles)")
        self.assertIn('String top = card == null ? null : card.key();', t)
        self.assertIn('boolean playing = top != null && card.playing();', t, 'the game plays online now: the Online part alone')
        self.assertIn('boolean together = !playing && r.inRoom() && rows.size() > 1;', t, 'a Local room with someone else in it: Local alone')
        self.assertIn('boolean online = top != null && !together, local = (LocalStart.on() || r.present) && !playing;', t)
        self.assertIn('String code = local && r.host && r.inRoom() ? roomCode(c, r) : null;', t, "no room code while the game plays online")
        self.assertIn('add(heading(c, PLAYING_WITH, String.valueOf(met.size()), "players"));', t, 'whom the game met online, as In your room lists a room')
        self.assertIn('String key = (online ? top + "\\n" + met + "\\n" : "")', t)
        show = t[t.index('    private void show(RoomState r) {'):]
        self.assertLess(show.index('card.view(c)'), show.index('roomCode(c, r)'), 'the card comes first')
        self.assertLess(show.index('if (!local) {'), show.index('} else if (before) {'))

    def test_card(self):
        c = src('dev/peanuts/ingame/OnlineCard.java')
        self.assertIn('@Override public String key() { return wanted() ? OnlineCard.key() : null; }', c)
        self.assertIn('dev.peanuts.Bridge.onlineStateSafe()', c)
        self.assertIn('restart.setOnClickListener(v -> dev.peanuts.app.CheatsBridge.restart((Activity) c));', c)
        self.assertIn('if (Boolean.TRUE.equals(couldNow) && c instanceof Activity) {', c)
        re_ = c[c.index('    private static void recheck('):]
        self.assertLess(re_.index('new Thread('), re_.index('RoomBrowser.local('), 'the fresh check reads files off the UI thread')
        self.assertLess(re_.index('Nextendo.installed('), re_.index('p.status('), 'with the version as it is now')
        self.assertNotIn('Nextendo.signIn(', c, "the game's process does not sign in")
        self.assertNotIn('friends', c.split('*/', 1)[1].lower(), 'no friends list')

    def test_bridge(self):
        b = src('dev/peanuts/Bridge.java')
        self.assertIn('public static native String onlineState();', b)
        self.assertIn('public static String onlineStateSafe() { try { return onlineState(); } catch (UnsatisfiedLinkError e) { return ""; } }', b)
        self.assertIn('public static String onlinePlayersSafe() { try { return onlinePlayers(); } catch (UnsatisfiedLinkError e) { return ""; } }', b)
        c = src('dev/peanuts/ingame/OnlineCard.java')
        self.assertIn('NextendoText.players(dev.peanuts.Bridge.onlinePlayersSafe())', c, "the host's names cleaned before they are shown")
        self.assertIn('NextendoText.onlineNow(dev.peanuts.Bridge.onlineStateSafe())', c, "the Online part alone already in the game's online menus (a connection open)")

    def test_online_players_do_not_filter_by_name(self):
        fr = (ROOT / 'crates/rt-multiplayer/src/online/friends.rs').read_text(encoding='utf-8')
        self.assertNotIn("the same name as the player's own", fr)
        self.assertNotIn('strcmp(n, m)', fr)
        self.assertIn('fn record_play_history(other: *const c_void, _mine: *const c_void)', fr)

    def test_current_lobby_polling_and_rendering(self):
        t = src('dev/peanuts/ingame/PlayersTab.java')
        self.assertIn('final class LobbyInfo {', t)
        self.assertIn('default LobbyInfo lobby() { return null; }', t)
        self.assertIn('default void poll(Context c, Runnable again) {}', t)
        c = src('dev/peanuts/ingame/OnlineCard.java')
        self.assertIn('OnlineCapability.CURRENT_LOBBY', c)
        self.assertIn('NextendoProvider.fetchLobby(', c)

    def test_peanuts_online_branding_and_footer_attribution(self):
        c = src('dev/peanuts/ingame/OnlineCard.java')
        self.assertIn('String title = OnlineText.PEANUTS_ONLINE;', c)
        self.assertIn('String attr = p.attributionLine();', c)
        self.assertIn('if (attr != null && !attr.isEmpty()) line(card, c, attr, Look.TAN, 6);', c)


if __name__ == '__main__':
    unittest.main()
