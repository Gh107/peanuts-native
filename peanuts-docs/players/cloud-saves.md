# Cloud saves

Peanuts Native keeps cloud saves independent of online play. You can sync your saves with an online provider that
supports cloud saves (such as Rustendo), or with non-online storage you control (WebDAV / Nextcloud, or a synced folder
managed by Syncthing, FolderSync, DriveSync, an SD card, or a NAS).

## Where to find it

- **Settings › Library › Cloud saves**: Central hub for services, sync settings (**Upload saves after playing**,
  **Wi-Fi only**), and the list of all local and cloud saves.
- **Game page › Saves › Cloud saves**: Per-game comparison (local vs cloud date, size, file count, device) with
  **Upload save**, **Download save**, conflict resolution, and **Delete from cloud**.
- **Settings › Users › Online › Account › Cloud saves**: Shortcut when an online provider offers cloud saves.

## Supported services

| Service | Works offline (no online account) | Notes |
|---|---|---|
| Rustendo (`/api/saves`) | No (needs Rustendo sign-in with `saves` scope) | Up to 40 MB per game archive |
| WebDAV / Nextcloud | Yes | HTTPS required (loopback allowed for local testing); credentials encrypted via Android Keystore |
| Synced folder | Yes | Atomic writes into one subfolder per user; works with Syncthing, FolderSync, DriveSync, SD cards, or NAS |

More storage services such as Dropbox or Google Drive can plug into the same `CloudSaveBackend` interface later without
changing online play.

## Safety guarantees

- **No silent overwrites**: Every sync compares the local save hash, the remote copy, and the last synced baseline. If
  both sides changed, Peanuts asks you to choose **Keep local (upload)** or **Use cloud (download)**.
- **Automatic local backup before download**: Restoring a cloud save runs through `SaveStore.restore`, which backs up
  your current local save first (`-before-restore`) and rejects zip-slip archives.
- **Game lock check**: Uploads and downloads are refused while a game is running and holds its save lock.
- **Zero idle cost**: **Upload saves after playing** is off by default. While off, no background sync threads run.
