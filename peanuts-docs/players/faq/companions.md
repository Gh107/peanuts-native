# Second screen companions

A companion is a page made for one game that shows while you play it, most often on a dual-screen handheld's second
screen. This page covers what companions are and need, how to install, update, roll back and remove them, where they
show on each kind of device, and what the second screen shows when there is no companion.

## What a companion is

### What is a companion, and what does it need?

A companion is a set of pages for one game: a map, your party, items or quests, read live from the running game, and
touchable. It is a separate download for each game, from a catalog in the app. Companions use the package format of
Eden Duo.

It needs:

- a built game: the companion is installed next to the game's build. Before the first build the app says "Build the
  game first. Its companion is installed next to the build."
- a game update the companion supports: a companion module lists the game builds it was made for. With another
  update the app warns that it "may fail to load".
- a place to show it: on a device with a second screen of its own, such as the AYN Thor, that screen. On a device
  with one screen, beside the game while a controller is connected, or over the game from the in-game menu
  ([how](#can-i-use-a-companion-on-a-phone-with-one-screen)). A TV or monitor can show it too
  ([how](#can-a-tv-or-another-screen-show-the-companion)).
- an app new enough for it: a companion that needs a newer app is refused with "Update the app first."

A game without a companion leaves the companion's place to the app's own pages or to Android
([what shows](#what-does-the-second-screen-show-during-a-game-without-a-companion)).

### Which games have a companion?

Open Settings › App › **Companions**. **My games** lists your games, each with its companion or "No companion for this
game yet"; **All** adds the companions of games you do not have. The Companion column of the
[supported games](../../../README.md#supported-games) table says which games are in the catalog.

The catalog is read from the internet, and **Check now** reads it again, so it can change without an app update.

### What can I do on a companion's pages?

It depends on the companion. Its pages show the game's state while you play, and take taps and gestures, with haptic
feedback. A companion can also press the game's buttons and move its sticks for player 1, beside your own controller.

The companions are published, with screenshots and what each one shows, in
[eden-duo-companions](https://github.com/igawa6/eden-duo-companions).

## Getting a companion

### How do I install a companion for the first time?

With the build (the usual way):

1. Tap the game's cover to open its sheet.
2. Look at the row **Install the companion too** under **Kit and companion**. It shows the companion's version and size. While its switch is on, the
   line ends in "after the build". The switch starts on for a device with a second screen, and off for one without.
3. Tap **Build**. The companion is installed as the build's last step, **Installing the companion**.

If only that step fails (for example without a connection), the game is built and plays without its companion: "…
is ready to play without it. Tap Retry to try the companion again." Builds lists it as "Ready, without its companion",
and the game's sheet says **The companion did not install**. You can also install it later as below. A build skips the
step when the installed companion is as new as the catalog's.

Later, for a game that is already built:

1. Open Settings › App › **Companions**, or the game's page and there **Companion**.
2. Tap **Install** in the game's row. A bar in the row shows how far it is; you can leave the page meanwhile.

What you should see: "Shows the next time the game starts", or "Up to date". On Home, the cover can show a small green
badge with two bars at its bottom right. Start the game: the companion shows.

**Download** on the page says whether the app keeps the companions of your games up to date by itself (**For my games**)
or only shows what is new (**Only when I ask**).

Close the game before you install. While it runs, an install is refused with "close the game first. Its companion
cannot be changed while the game runs."

### How do I install a companion without the internet?

Install it from its `.dsmod.zip` file, the same file the catalog downloads. The catalog's files are named
`<title ID>-<name>-<version>.dsmod.zip` and are on the companions' releases page; copy the file to the device.

1. Open Settings › App › **Companions** and tap **Import a file**.
2. Pick the `.dsmod.zip` file. The app reads it, checks every part of it and looks for it in the catalog.
3. A file the catalog has is installed as checked. Any other asks for your word first: turn on **I trust this file**,
   then tap **Install**. A companion runs as a part of the app, so take one only from someone you trust.

The file goes through the same checks as a catalog download: it must be a companion for one game, its zip must be
whole, its module must match the checksums in its manifest, and it must not need a newer app. One the catalog does not
have shows as "From a file, not checked".

- A file for a game that is not in your library, or not built yet, is installed too and waits for its game.
- A file older than the installed version asks first, and the installed version stays on the device under its versions.
- When the catalog gets a companion for that game later, the row says "From a file. The catalog has it now". **Switch**
  takes the catalog's, **Keep my file** keeps yours until there is a newer one. The app never replaces your file by itself.

What the refusals mean:

- "This is not a kit or a companion": pick the companion's own file.
- "This file is damaged": download it again.
- "This companion needs a newer version of the app": update the app first ([how](updates.md)).
- "close the game first": stop the game, then install.

### How do I see which version is installed, update it, or go back to an earlier one?

See the version: Settings › App › **Companions**, or the game's page under **Companion**. The row says the installed
version and "Up to date", or that a newer one is ready.

Update: tap **Update** in the row, or **Update all** at the top of the page. **Rebuild** updates it too: it "makes again
what no longer fits this app version, and updates the dual-screen companion" ([building](building.md)).

Go back to an earlier version, or take another:

1. Tap the row. It lists every version, newest first, with its date and what it changed. The installed one says "In use".
2. Tap a version: **Update to**, **Go back to** or **Install** does what it says. With a controller, each version is one
   stop, and A does what its button says.

A version you used before stays on the device and comes back without a download. Each download is checked against its
published checksum before it is used. A release without one says "No checksum, not installable".

### How do I remove a companion, or turn the second screen off for one game?

Remove it: open Settings › App › **Companions**, tap the bin at the top, then **Remove** in the game's row. Every version
of it on the device is deleted. The game and its saves stay, and the catalog can install the companion again. Close the
game first.

Turn it off without removing it: turn off **Show the companion** on the game's page, under **Kit and companion** or
**Companion**.

It applies from the game's next start. The
second screen then shows what Settings › Screens › **Games without a companion** says, and on a device with one screen
the in-game menu has no **Companion** row.

### What happens with companions when I am offline?

- Settings › App › **Companions** shows what is on this device and says "No internet". **Import a file** still works.
- A version you used before is on the device, so you can go back to it.
- The game's sheet may say "None for this game yet" although the game has one: the app reads the catalog when it scans
  your games. Go online, then Settings › Library › **Rescan**.
- A build still finishes. Only the companion step fails, and the game plays without it until you install it.
- A companion that is installed keeps working: it is on the device.

## Where it shows

### Can I use a companion on a phone with one screen?

Yes. Install it as above (on a device without a second screen, the build's **Install the companion too** switch starts off:
turn it on, or install the companion later). Then, while the game runs:

- Without a controller: open the in-game menu ([how](../Side-Panel-In-Game.md#open-and-close-them)) and tap
  **Companion**. The page opens over the game until Back or B.
- With a controller connected: the game and its companion share the screen, the game at the left or on top and
  the companion beside it. This is Settings › Screens › **Companion beside the game**: on by default on a
  handheld with controls of its own, off elsewhere. Without a controller the touch controls need the whole screen, so the game keeps it.

In the in-game menu, **Arrange screens** places the two while they share the screen: drag a box to move it, drag its
lower right corner to resize it (the game keeps its 16:9 shape). **Swap** trades their places, **Reset** goes back to
the automatic layout, and **Done** keeps it for this game and this screen shape. Back or B leaves it as it was.
While the companion is not beside the game, there is only the game's box: drag its picture into the black bars. That
place is for all games on this screen shape, and Settings › Screens › **Arrange screens** sets it without a game.

The two rows are in the in-game menu when the device has no second screen of its own, a companion is installed and the
game's **Second screen** is **On**. When **Companion** cannot open, its row says why: **Still loading**, **Did not
load**, **Not now**, **On the TV**, **Beside the game** or **On the device's screen**.

### Can a TV or another screen show the companion?

- **Companion on a TV** (Settings › Screens, off by default): while you play on this device, a TV or monitor connected
  by cable or wireless shows the game's companion. With Settings › Screens › **TV and monitors** set to play on the TV,
  the game goes to the TV and its companion stays on this device.
- **Swap screens** (Settings › Screens, on a device with a second screen): games start on the other screen and the
  companion on this one, for a clip-on top screen. It applies from the next game start.

The app takes the device's own second screen for the companion: the first one Android reports besides the main one. A
TV or monitor never counts as the device's second screen. Only the AYN Thor is tested as a dual-screen device.

### What does the second screen show while I am in the app, not in a game?

On a device with a second screen, while Settings › Screens › **Bottom screen** is on (the default), the second screen
shows the game you are on and what you can do with it:

- a built game: its name, **Ready**, its companion and its play time, with **Play** and **Game page**;
- a game to build: what the app found for it, with **Build…** (it opens the game's sheet);
- a game that is building: the build's step and progress, with **Stop build**, **Screens off** and **Open Builds**;
- after **Play**: the game's cover and "Starting the game", then "Starting the companion" for a game with one;
- in Settings: the section or row the focus is on, explained, with its value now and the app's default. A switch can be
  flipped there by touch;
- anything else: the Peanuts Native logo.

With a controller connected, each button shows the controller button that does the same: A for the main action, Y for
the second one, and X for **Settings** at the bottom. Without one, they show the app's own icons. You can always tap
them. While a question or a sheet is open on the main screen, the second screen dims until it closes.

To give the second screen back to Android while you are in the app, turn off Settings › Screens › **Bottom screen**
("Off: a second screen shows Android's own launcher while you are here."). A companion still shows there while its game
runs.

### What does the second screen show during a game without a companion?

What Settings › Screens › **Games without a companion** says. Each tap on the row goes to the next choice:

- **Stats** (the default): the game's live stats.
- The game's cover: "The game's cover stays on the second screen while you play."
- Android's own screen.

The row needs **Bottom screen** on.

The stats page shows the game's cover and name, the console mode, the GPU driver and the device's state; the frame rate
against the game's target, with **On pace**, the share of the latest frames that came on time; a frame-time graph with
the 1% low; and tiles for the frame time, the 1% low, the GPU, the CPU, the temperature, the battery and its power, the
game's RAM and this run. A tile whose values the device does not report is left out.

- Tap the console mode (**Docked** or **Handheld**) or the frame rate to change it for the running game, as in the
  in-game menu.
- Tap the graph to switch between the last 30 seconds and the live last 2 seconds.
- The gear opens **Bottom Screen Stats**: **Preset** (**Simple**: a large frame rate with the temperature, battery, game
  RAM and run tiles; **Full**: everything), **Graph** (**Last 30 s** or **Live**), and **Screen**: **Brightness**, and
  the guards for an OLED panel, **Black background**, **Pixel shifter** (the page moves a pixel every 30 seconds) and
  **Dim after 10 min** (without a touch). A touch brings a dimmed page back. **Guide** explains each value. The choices
  are kept for every game.

While the stats page shows, the overlay over the game hides, since the same values are below. Settings › Graphics ›
**Overlay** › **With bottom stats** › **Show** keeps it.

A four-finger tap on the game hides the companion or the app's page and leaves the second screen to Android, until the
next four-finger tap shows it again. When nothing of the app's is there, the tap brings the game's page for this run.

## When it does not work

### Why is the companion empty or waiting?

- It is still starting: the second screen says "Starting the companion" until it has loaded; the in-game menu's row
  says **Still loading**.
- It did not load: the in-game menu's row says **Did not load**. Check the game update against the companion's
  (the warning "may fail to load" when you installed or switched it), and that the app is up to date.
- The game's build lacks a file the companion needs: the game's page, under **Companion**, has a line
  **Built before companions could read the game** ("Parts of this companion may stay empty") or **Direct actions are
  off** (the companion presses buttons instead). Rebuild the game to fix it ([building](building.md)).
- Its second screen is Off for that game: see [turn it off for one
  game](#how-do-i-remove-a-companion-or-turn-the-second-screen-off-for-one-game).
- A four-finger tap hid it: tap the game with four fingers again.
- On a device with one screen it does not show on its own without a controller: open it from the in-game menu
  ([how](#can-i-use-a-companion-on-a-phone-with-one-screen)).
- The install was refused while the game ran: close the game, install, and start it again.

### What are the current limits?

- A companion works with the game updates its module lists. With another update it may fail to load.
- A companion cannot be installed, switched or removed while its game runs.
- On a device with one screen, the companion shares the screen with the game only while a controller is connected.
- Only the AYN Thor is tested as a dual-screen device.
- On the AYN Thor, a keyboard set to "Pin to bottom screen" in the Thor's own settings is covered by the companion, so
  a name a game asks for cannot be typed. Set the keyboard to "Auto Display" and it takes input on the top screen
  (reported on an AYN Thor MAX, Android 12, app 0.1.9, in
  [issue 958](https://github.com/igawa6/peanuts-native/issues/958)).

A companion's page that shows something wrong is a matter for the companion itself: its issues are in
[eden-duo-companions](https://github.com/igawa6/eden-duo-companions/issues).
