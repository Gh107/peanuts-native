package dev.peanuts.app;

import android.app.Application;

/** Runs first in every process of the app (the launcher, :game, :pack, :readiness, :selftest): a .nup picked in place opens there as any .nup (PickedNup) */
public final class NxApp extends Application {
    @Override public void onCreate() {
        super.onCreate();
        PathUtil.app = this;   // a picked folder on an SD card or USB drive: its mount from StorageManager (PathUtil.listedMount)
        PickedNup.install(this);
        dev.peanuts.ui.AppScreens.install(this);   // PEANUTS: the app's pages in other processes keep the second display's page (dev.peanuts.ui.AppScreens)
        dev.peanuts.build.Kits.attach(this);   // PEANUTS: build kits: every process reads a fix release's game index (Kits.index), the packer's version check too
        dev.peanuts.build.PnkTrust.ensure(this);   // load bundled root_keys.toml and cached trust lists in every process (:pack included)
        dev.peanuts.build.PnkStore.setRemoveListener(TouchPage::dropKitControls);   // drop kit controller layouts when a kit is removed
        Profile.setKitBridge(new Profile.KitBridge() {
            @Override public String index(String table, boolean unsignedToo) { return dev.peanuts.build.Kits.index(table, unsignedToo); }
            @Override public String notAdded(String titleId) { return dev.peanuts.build.Kits.notAdded(titleId); }
        });
        dev.peanuts.build.Kits.setRowParser(row -> Profile.parse(row).size() == 1);
        DumpLayout.setDirectRomfsReader(dev.peanuts.build.NspDirect::readRomfsFile);
        dev.peanuts.build.NspDirect.setNativeReader((spec, clean, maxBytes) ->
                dev.peanuts.build.Importer.readRomfsFileWithKeys(spec, clean, maxBytes, dev.peanuts.build.NspDirect.getKeysPath()));
        dev.peanuts.local.LdnGames.setAppProfileLookup(id -> {
            Profile p = Profile.of(id);
            return p == null ? "" : p.localPlay;
        });
        dev.peanuts.local.RoomBrowser.setAppLookup(new dev.peanuts.local.RoomBrowser.AppLookup() {
            @Override public java.util.List<dev.peanuts.local.RoomBrowser.Game> games(android.content.Context c) {
                java.util.List<dev.peanuts.local.RoomBrowser.Game> out = new java.util.ArrayList<>();
                for (Game g : Game.load(c)) out.add(new dev.peanuts.local.RoomBrowser.Game(g.titleId, g.name, g.gameDir, g.packDir, g.used));
                return out;
            }
            @Override public String profileName(String titleId) {
                Profile p = Profile.of(titleId);
                return p == null || p.name == null || p.name.isEmpty() ? null : p.name;
            }
        });
        dev.peanuts.mods.ModRuntime.setPickedNupCheck(PickedNup::is);
        dev.peanuts.ui.SystemBars.install(this);   // landscape: the launcher's pages without Android's status and navigation bars, as a game
    }
}
