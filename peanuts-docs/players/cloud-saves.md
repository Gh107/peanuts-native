# Cloud saves

Peanuts Native keeps cloud saves architecturally independent of online play. Non-online storage services live in Library
settings and work without any online account. Online providers that declare the `CLOUD_SAVES` capability (such as Rustendo)
add only a shortcut from the provider's account page into the same cloud saves system.

Labels in bold are the words the app shows.

## Where to find it

- **Settings › Library › Cloud saves**: Central hub for **Services**, **Sync** settings (**Upload saves after playing**,
  **Wi-Fi only**), batch actions (**Check all**, **Upload newer**), and **Games and saves**.
- **Game page › Saves › Cloud saves**: Per-game comparison between **On this device** and **In cloud** (date, size, file
  count, device) with **Upload save**, **Download save**, conflict resolution, and **Delete from cloud**.
- **Settings › Users › Online › Account › Cloud saves**: Shortcut when an online provider offers cloud saves, with
  **Open all cloud save settings** leading back to the central hub.

## Supported services

| Service | Needs an online account | Notes |
|---|---|---|
| Rustendo (`/api/saves`) | Yes (Rustendo sign-in with `saves` scope) | Up to 40 MB per game archive |
| **WebDAV / Nextcloud** | No | HTTPS required (a local loopback address with a port is allowed for local testing); credentials encrypted via Android Keystore; folder prefix defaults to `peanuts-saves`; **Test connection** checks reachability |
| **Synced folder** | No | Atomic writes into one subfolder per user; works with Syncthing, FolderSync, DriveSync, SD cards, or NAS mounts |

More storage services such as Dropbox or Google Drive can plug into the same `CloudSaveBackend` interface later without
changing online play.

## Sync states and conflict handling

Every check compares the local save hash, the remote copy, and the last synced baseline recorded in `CloudSaveLedger`:

| State | Meaning |
|---|---|
| **No save** | Neither this device nor the cloud has a save for the game yet |
| **Not backed up** | A local save exists, with no cloud copy yet |
| **Cloud only** | A cloud copy exists, with no local save on this device yet |
| **Synced** | Local save and cloud copy match the last synced baseline |
| **Local is newer** | Only the local save changed since the last sync |
| **Cloud is newer** | Only the cloud copy changed since the last sync |
| **Conflict** | Both saves changed or Peanuts cannot verify the cloud copy |

If your WebDAV server returns a weak ETag or none at all, **Conflict** can persist after a successful upload.
Manual and automatic uploads warn you when this happens. **Upload newer** counts unverified copies in the upload total and shows how many it could not verify. These uploads leave the last sync time unchanged.
For [unquoted WebDAV listing tags](../reference/services.md#unquoted-webdav-listing-tags), Peanuts also needs the server to support HEAD requests on the save ZIP.

Automatic uploads skip saves in conflict. On the game's **Cloud saves** screen, you can choose
**Keep local (upload)** or **Use cloud (download)**.

When **Cloud is newer**, **Download save** is the main action. Uploading over a newer or conflicting cloud
save asks you to confirm **Replace cloud save?** first.

## Automatic sync and batch actions

- **Upload saves after playing** is off by default. When enabled, it uploads only when the local save is newer and has no
  conflict.
- **Wi-Fi only** skips automatic uploads while on mobile data.
- **Check all** refreshes cloud status for your games in the central hub.
- **Upload newer** uploads games whose local save is newer than the cloud copy without conflicts.
- **Delete from cloud** asks once (**Delete cloud save?**) and removes only the cloud copy; the local save on this device
  stays untouched.

## Safety guarantees

- While **Downloading save** is on screen, tap **Cancel** or go back to leave the local save unchanged.
  Once **Restoring save** appears, let the restore finish.
- Before replacing a cloud save, Peanuts downloads and verifies the previous copy. If this fails, the upload stops.
  Find the last three copies per game, player and service under **Restore saves** on the uploading device.
  Select a **previous cloud save** and choose **Pin** to keep it beyond those three copies. Choose **Unpin**
  to let it expire again. These copies use app storage. Uninstalling the app removes them.
  If the cloud ZIP is damaged or lacks a Peanuts manifest, keep a safe copy before using **Delete from cloud**.
  You can then upload your local save again.
- **Automatic local backup before download**: Restoring a cloud save runs through `SaveStore.restore`, which backs up your
  current local save first (`-before-restore`) and rejects zip-slip archives.
- **Game lock check**: Uploads and downloads are refused while a game runs and holds its save lock (**Stop the game before
  uploading or downloading its save.**).
- **Per-user isolation**: Cloud copies and ledger baselines stay scoped per user, so shared devices keep each player's saves
  separate.
- **Zero idle cost**: While **Upload saves after playing** is off, no background sync threads run.
- **Credential privacy**: Passwords, app passwords, and tokens are stored via Android Keystore and never written to logs.

## How it is built

| Part | Where (`app/src/main/java/dev/peanuts/cloud/`) |
|---|---|
| Backend interface and registry | `CloudSaveBackend.java`, `CloudSaveBackends.java`, `CloudSaveCapability.java` |
| Encrypted store, ledger and sync state | `CloudSaveStore.java`, `CloudSaveLedger.java`, `CloudSaveState.java`, `CloudSaveEntry.java`, `CloudJson.java` |
| Optional post-play upload trigger | `CloudSaveAutoSync.java` |
| Rustendo `/api/saves` backend | `RustendoCloudBackend.java` |
| WebDAV / Nextcloud backend | `WebDavCloudBackend.java`, `WebDavCloudClient.java` |
| Synced folder backend | `FolderCloudBackend.java`, `FolderCloudClient.java` |
| Hub and per-game sheets | `CloudSavesHubPage.java`, `GameCloudSaveSheet.java`, `CloudSaveText.java` |

---

Cloud saves was designed and built by [davdxpx](https://github.com/davdxpx).
