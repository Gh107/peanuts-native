# 03 — Host bring-up

## The loop

### Mistel CLI and MCP loop (Android test target)

For fast bring-up on a connected test device or local desktop sandbox ([NEW-GAME.md](../development/NEW-GAME.md#recommended-toolset-mistel-studio-cli-and-mcp), [pnk-kits.md](../development/pnk-kits.md)):

```sh
mistel-cli recomp pack <input>... --code-only --json
mistel-cli lab targets --json
mistel-cli lab smoke --target <id> --title <title_id> --seconds 20 --json
mistel-cli recomp diagnose <log> [--logcat <file>] [--exit <file>] --json
```

- `recomp pack ... --code-only` (`recomp.pack`) invokes `peanuts_build.py` and `scripts/pack_android.py --code-only` so you can iterate on host and rewriter boot issues before running a full shader translation.
- `lab targets` (`lab.targets`) discovers allowlisted ADB test targets (`android-adb:<serial>:dev.nxnative.android.test.peanuts`) and desktop sandboxes. All lab commands enforce `dev.nxnative.android.test.peanuts` and unconditionally refuse the release app `dev.nxnative.android.peanuts`.
- `lab smoke` (`lab.run_smoke`) launches a save-isolated smoke session using a copied `DM_SAVE` workspace (never real player saves) across one or more aspect ratios (default `16:9`, 20 seconds).
- `recomp diagnose` (`recomp.diagnose`) runs `log_digest.py --json` over the run log (plus optional logcat and exit info) and maps crashes and `[RED]` lines to [symptoms.md](symptoms.md).

### Manual host loop (Mac and Android)

```bash
python3 packer/patch_nso.py $W/data/v0/ExeFS/main $W/build/patched_v0 main   # and sdk
$W/run/boot.sh <log name> [seconds] [VAR=value ...]
```

`boot.sh` runs `dmhost <patched dir>` with `DM_ROMFS`, `DM_SAVE`, `DM_TEMP`, `DM_MSL_DIR` set, under a perl `alarm` (a run that hits the time limit ends with `CRASH sig=14` — that is the alarm, not a crash). Logs go to `run/<name>.log`. Logs may contain non-UTF-8 bytes: use `grep -a` / `LC_ALL=C` when filtering.

This is the Mac loop, the fastest for a new title. On Android the same host runs in the test app (`dev.nxnative.android.test.peanuts`, never the release app `dev.nxnative.android.peanuts`, always with a copied `DM_SAVE`): pack with `scripts/pack_android.py`, start the game with adb and read the log by stage ([peanuts-docs/development/android/TESTING.md, What the log says at each stage](../development/android/TESTING.md#what-the-log-says-at-each-stage)); the markers below are the same. Run each check on both the system driver and Turnip.

## Reading the log

| Marker | Meaning |
|---|---|
| `>>> nnosInitialize`, `>>> nnMain` | Boot stages reached |
| `[RED] …` | Something unimplemented or wrong, printed once per kind. Collect them with `grep -aF "[RED]" log \| sort \| uniq -c` after every run |
| `UNIMPL <name>` | A forced NVN / SDK stub was called |
| `[nvn] frame N: … \| name=count …` | Per-frame NVN call counts (calls made on the frame thread; command buffers recorded elsewhere replay later) |
| `[longframe]` | A long frame, with submit / GPU / pipeline / upload breakdown |
| `memory up to frame N: resident … GPU allocated …` | Memory report (RSS, Metal allocated size). Printed when memory moves; steady growth here is a leak. A watchdog exits at 24 GB. Also: memory pools and how many are resident (pools join the residency set on first GPU use), finalized pool buffers still alive, the storage-sharing texture table, and on iOS `headroom to the system memory limit` (`os_proc_available_memory`, how far the app is from being killed for memory) |
| `CRASH sig=… pc=… lr=…` + registers + `bt:` + `stack scan` + thread dump | Crash report: see [05](05-debugging.md) |
| `thread 0x10xx 'name' … waits:<state> addr=…` | Thread dump: what each guest thread waits on (`address` = address arbiter, `mutex` = mutex with holder, `condvar`, `sync object`, `running/not waiting` = running); a thread waiting in an SVC also gets a `guest stack:` line, the words on its guest stack that point into a module (its callers when the code keeps no frame pointers) and x19–x28 |

Useful switches: `DM_FS=1` (file opens, and not-found probes), `DM_SVC=1` (memory SVCs and other syscalls), `DM_THR=1` (thread SVCs), `DM_WATCH=<s>` (dump all threads after s seconds), `DM_WATCH_STALL=<s>` (dump when the frame loop stops progressing).

## Failure catalogue

The failures met so far are filed by subsystem, one entry per mechanism (symptom, cause, fix, the games it was found on): [rewriter](../reference/rewriter.md), [memory and address space](../reference/memory.md), [threads](../reference/threads.md), [services and SDK calls](../reference/services.md), [movies](../reference/movies.md), [audio](../reference/audio.md), [frame rate](../reference/frame-rate.md), [NVN objects](../reference/nvn-objects.md) and [game state](../reference/game-state.md); graphics in [rendering](../reference/rendering.md) and [shaders](../reference/shaders.md). Most new-title failures are one of them in a new form, so search the [symptom index](symptoms.md) for the assertion, `[RED]` text, abort site or visible result first, then read the entry and the game notes it names.

A new finding goes to one place: a general mechanism as an entry in its reference (with a line in the symptom index), a fact about one game in that game's note (`games/<id>/README.md`).
