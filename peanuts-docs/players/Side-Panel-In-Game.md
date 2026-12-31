# The in-game menus
<!-- the in-game menus (#678-#680), in place of upstream's one in-game panel -->

Two menus open over a running game, as on a console, and the game goes on behind both:

- **The game menu**, at the left: this session. The game's cover, name, version and how long you have played, then Back to the game, Pause the game, Quick menu, Back up the save, Button mapping, Share log, and Stop the game at the bottom.
- **The quick menu**, at the right: the settings that can change while you play, on tabs down a rail at its left. Almost every change applies at once and is kept for the next start. The only exceptions are marked "next start".

You can have one menu instead (see [Layout](#layout)).

<!-- TODO screenshot: the game menu open over a game; the quick menu, Performance tab -->

## Open and close them

| Action | Opens | Closes |
|---|---|---|
| A controller's Home pressed, or - and + held for half a second | the game menu | either menu |
| A controller's Home held (half a second) | the quick menu | |
| On the AYN Thor, the controller's Back (its Home goes to Android): pressed, held | the game menu, the quick menu | either menu |
| The Back of a controller without a Select button (a Logitech F310) | nothing: it is the game's - | either menu |
| The phone's Back (button or edge swipe) | the game menu | one step back |
| Swipe in from the left edge | the game menu | |
| Swipe in from the right edge | the quick menu | |
| A long press on the on-screen controls' show / hide button (top centre) | the quick menu | |
| The game menu's **Quick menu** row | the quick menu | |
| Settings > Controls > **Quick menu button**: a button of your own | the quick menu | either menu |
| A tap beside a menu | | yes |

Settings > Controls > **Controller: in-game panel** decides whether Home and - + open anything. With a controller: the D-pad or left stick moves the focus, A presses, B goes back (from the quick menu to the game menu when that opened it, else to the game). In the quick menu, up and down on the rail switch the tab, right goes into the tab's rows and left comes back to the rail. A yellow frame marks the focused row.

A row with an arrow opens a dialog in the middle of the screen. Its focus starts on what is chosen now.

While Preparing shaders shows, during a shader preparation and while the game's controller screen asks for controllers, Back does what it did before: the controller screen and a preparation are cancelled, and Preparing shaders keeps its own Close.

## The game menu

- **Back to the game** closes the menu.
- **Pause the game**: freezes the game until you tap the screen (or press A or Start on a gamepad). While paused, the game's clock, graphics, threads and audio are suspended.
- **Quick menu** opens the quick menu; B there comes back to this row.
- **Back up the save**: copies the save the game runs on while it runs, to where **Back up saves** puts its copies ([Saves](faq/saves-and-users.md#where-are-my-saves-and-can-i-import-one)). The row shows when the newest copy was made. If the game saves during the copy, the copy is tried again; the save itself is only read.
- **Button mapping**: the game's mapping; it applies at the next start.
- **Share log**: this run's log so far.
- **Stop the game**: asks once in the menu, **Keep playing** first. Unsaved progress is lost, and the log stays for **Share log**. A game that has not saved keeps its progress only in memory, also while paused or in the background, so stopping it then loses it.

## The quick menu's tabs

### Peanuts
The peanut at the top of the rail: what only Peanuts does, for the running game.
- **Where you left off**: when you come back to a game after an hour or more, its last picture, when and how long you played, and your own note. Press the note to change it. Without one, **Write a note for next time** is under **Right now**.
- **This session**: how long you have played, the frame rate and its 1% low, the power in watts, the battery and the time left, and the SoC's temperature. After two minutes it also says how the frame rate compares with your last session of this game.
- **Right now**: one line that says what holds the game back at the moment (heat, the GPU, the processor or short stutters) and what helps. **Fix** leads to Performance.
- **Take a picture**: the game alone, without the menu, into Pictures > Peanuts.
- **Battery target**: **Battery**, **Balanced** or **Max** sets the frame rate cap (as Performance does, and kept for the next start); **Play for** (30 minutes to 5 hours) moves the cap a step down or up every 30 seconds so the battery lasts that long. A game that changes its frame rate only at its next start says so.
- **Bottom screen** (while the bottom screen shows Peanuts' own page): **Stats**, **Cover** or **Off** (black), for this game, at once.
- **Save timeline** (off): keeps a copy each time the game saves, with the game's picture of that moment. **Go back to a save** shows them. Pick one and press **Go back to this save** twice: the game closes and starts again from it. These are the saves the game wrote, so you start at that save point, not at the exact moment of the picture. Your save of now is kept first and is in the timeline too. The newest 10 copies stay; **Keep for good** keeps one longer. **Restore saves** on the game's page has the same copies.
- **Smoother next start**: **Learn shaders while playing** for this game, on unless you turn it off here or for all games in Settings > Graphics; under it how many shaders were ready before the start and how many were new ([Settings: Performance](Settings-Performance.md#learn-shaders-while-playing)).
- **Session report**: the frame rate over the whole session as a line, with a mark at a clear dip, then the average, the 1% low, the stutters, the power, the energy used and the highest temperature, and under them your last session, the driver, the settings and what [Learn shaders while playing](Settings-Performance.md#learn-shaders-while-playing) has learned. **Session card** makes one picture of it to share or save; **Hide my device** leaves your device's name out. **Export** (a ZIP with this run's log and the report) and **Share text** are for a report. Testers also get it with adb ([the session report](../development/SESSION-REPORT.md)).

The live lines refresh once a second while the tab shows.

### Performance
At the top: the frame rate now, the last frames' times as a line, the power and the temperature.
- **Limit**: the same choices as on the game page ([Settings: Performance](Settings-Performance.md#frame-rate-cap)) as one slider, applied now. A rate this game or this screen does not take is grey.
- **Automatic** (only for some games) lets the app pick the highest rate your phone keeps steady. The point shows the rate it holds now, and a line says so when heat or the graphics chip is the reason. Turn it off to keep that rate, or move the point to set your own limit.
- **Let the game decide** puts the point on the rate the game picks itself. Move the point to set your own limit again. For some games this counts from the next start; until then the game is held at the rate it picks itself, and a line says so.
- **Full speed below 60 fps** (games whose speed follows their frame rate) and **Hold 60 fps**.
- **Console mode**, **Resolution**: the same choices as on the game page. For some games the window changes at once and the 3D picture at the next start; a line says which.
- **Upscaler** and, for FSR 1, **Sharpness**: for a game whose upscaler the app replaces; applies from the next frame. Hidden for a game with Resolution presets unless Settings > Developer > Tester settings is on.
- **Dynamic resolution**: a slider from 30% to Off.
- **Frame generation**: the method (**Off**, **ZeroFG**, **LSFG 4**, **LSFG 3.1**), the target, the frames shown and, for both LSFGs, the motion detail ([Settings: Performance](Settings-Performance.md#frame-generation)). A new method takes over from the next frame. It is kept for this game (the same as the game page's Frame generation); the other choices count for every game.
- **This game**: the game's own switches, if its profile has any. Those that need a restart say **From the next start**.

### Display
- **Performance overlay**: a slider from Off over Minimal, Normal and Full to Custom, where **Lines** has a switch for every line the chosen style can show: in the table also the 1% low, the frame time, the frame generation and the two memory lines each by itself. **Style and position** has the look, the place on the screen and the size.
- **Shape** (**Fit**, **Stretch** and, for some games, **Fill**), **Size** 50 to 100% in 5% steps (the picture shrinks with its shape kept and black around it), and **Position**: Top, Centre, Bottom, or **Arrange screens** to drag it anywhere in the black bars.
- **Screen filter**: scanlines, CRT, dot matrix and more, each shown on the game's own picture of that moment. The filter you pick shows on the game at once.

### Cheats
Only for a game with cheats and with Game settings > Cheats on: one switch per cheat, grouped by section, live. **X All off** in the tab's header turns them all off. See [Cheats](faq/mods-and-cheats.md#how-do-i-use-cheats).

### Mods
Only for a game with mods: the game's mods, as on its Mods & Cheats page.

Settings > App > **Mods tab** (and a game's own Mods & Cheats page) can hide the Cheats and Mods tabs.

### Players
Only while the game runs in a [Peanuts Local](../multiplayer/local/README.md) room: everyone in the room, the host first and marked **Host**, your own row marked **This device**. The host also sees the room code and **Remove** on every other row (it asks first; the player sees **Removed by the host.** and can join again).

### Controls
- **Player 1** (while a gamepad is connected).
- **Joy-Cons** (while one is connected): **Together**, a left and a right one are one player's pair, or **One each**, each is a player's own, held sideways with SL and SR on top. Applied at once and kept for every game.
- **Button mapping**: your controller drawn beside the Switch buttons. Pick a Switch button, then press the button that should do it; the two swap places. A wait ends by itself after 8 seconds. It counts from the next start.
- **Rumble** and **Motion sensitivity**.
- **On-screen controls**: Auto / On / Off, opacity, size, **Edit layout**, and **Log over the game**. Auto / On / Off, opacity and size are kept for this game only; the game's page, **Game > Controls > On-screen controller**, has its other settings. The settings for every game (vibration, the show / hide button, Fit to screen, spacing and offset, the grid) are on **Settings > Controls > On-screen controller**.

See [Settings: Controls](Settings-Controls.md).

### Menu settings
The gear at the bottom of the rail.
- **This menu**: **Size** and **Text**, each Small / Normal / Large, for every game, applied at once, and **Opens as** (see [Layout](#layout)).
- **Feel**: **Vibrate on each step** (on), **Menu sounds** (off) and **Reduced motion**, the same setting as Settings > App > **Motion**.
- **This game**: **Start paused** (on by default): coming back from another app shows the game paused until a tap.

## Layout

The app asks once which layout you want (twice if you pick **Later** the first time); **Menu settings > Opens as** changes it later.

- **Two menus** (the default): the game menu at the left and the quick menu at the right, as above.
- **One menu at the right**: one menu over the game whose rail starts with **Game** (the game menu's rows) above the quick menu's tabs. Home, Back and - + open it on Game, held on the tab shown last; L and R step over Game and the tabs; B closes it. The left edge is left to the game.
- **Bottom screen** (a device with a second screen, such as the AYN Thor): the same one menu on the bottom screen, sliding up over what that screen shows, while the game stays in full view on top, dimmed a little. A swipe up from the bottom screen's bottom edge also opens it on Game. Touching the top screen closes it. Without a second screen at the time, the menu opens at the right instead.

## Notes

- The quick menu's changes are the same settings as the game page's: a change in one shows in the other.
- If a game was started without live control (a test setting), the rows say the change applies at the next start. A normal start has it.

## Sources

`InGamePanel.java`, `InGamePeanuts.java`, `SaveGuard.java`, `SaveBack.java`, `dev/peanuts/ingame/` (`GameMenu`, `Rail`, `GameRows`, `BottomScreen`, `BottomMenu`, `PeanutsTab`, `SaveTimeline`, `SessionCard`, `FpsLine`, `Session`, `Power`, `Cards`, `Row`, `Bars`, `Pop`, `FilterPick`, `OverlayLook`), `SidePanel.java`, `PadPanel.java`, `TouchControls.java`, `PanelLook.java`, `PadMapUi.java`, `HudSettings.java`, `Lsfg.java`, `GameUpscaler.java`.
