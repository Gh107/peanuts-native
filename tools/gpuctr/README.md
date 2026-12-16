# gpuctr: Mali hardware counters for test runs

`gpuctr` reads the Mali GPU's hardware counters through the kernel driver (`/dev/mali0`, kbase) and prints one line per time window. It is test tooling: nothing in the app links it, and the APK does not carry it.

It is built on Arm's [libGPUCounters](https://github.com/ARM-software/libGPUCounters) (MIT, Copyright Arm Limited). That library is not in this repository; `build.sh` builds against a checkout of it, and the binary carries its code (linked statically) (keep the MIT notice with any copy of the binary you hand on).

## Build

```sh
LIBGPUCOUNTERS_DIR=<libGPUCounters checkout> ANDROID_SDK=<Android SDK> tools/gpuctr/build.sh
```

The result is `tools/gpuctr/build/gpuctr.bin` (arm64, stripped, about 1 MB). `build.sh` takes the newest NDK and CMake under the SDK.

## Run

On the checked device (below), without root, both the `adb shell` user and the debuggable test app may open `/dev/mali0` and set up a counter reader. From `adb shell`:

```sh
adb exec-in "cat > /data/local/tmp/gpuctr" < tools/gpuctr/build/gpuctr.bin    # then compare md5sum on both sides
adb shell "chmod 755 /data/local/tmp/gpuctr && /data/local/tmp/gpuctr 1000 40"
```

Arguments: the window length in milliseconds (default 1000) and the number of windows (default 10). Run a copy (`cp` it first) if the shell answers "Text file busy" right after the upload. Remove `/data/local/tmp/gpuctr` afterwards.

## Output

```
gpuctr gpu hwcpipe_id=14 cores=4 bus_width=128
gpuctr t_ms=1000 dt_ms=1000 ext_rd_by=828371360 ext_wr_by=554020576 gpu_cy=295661744 frag_cy=1065811067 tiler_cy=6311310
```

Each `t_ms` line is one window: `t_ms` since the first sample, `dt_ms` the window's length, then the counter deltas over that window:

| Key | Counter | Meaning |
|---|---|---|
| `ext_rd_by` | `MaliExtBusRdBy` | bytes the GPU read from external memory |
| `ext_wr_by` | `MaliExtBusWrBy` | bytes the GPU wrote to external memory |
| `gpu_cy` | `MaliGPUActiveCy` | cycles the GPU was active |
| `frag_cy` | `MaliFragActiveCy` | fragment-queue active cycles, summed over all shader cores |
| `tiler_cy` | `MaliTilerActiveCy` | tiler active cycles |

A counter the GPU does not have is named once in a `gpuctr skip name=<key>` line and prints `na` in every window (5th Gen Mali such as the G720 has no `MaliFragActiveCy`). A failure prints `gpuctr error=<step> ...` with the errno or the library's message and exits 1, except `error=sample_now`: that window is skipped and sampling goes on. `hwcpipe_id` is libGPUCounters' own product number (14 is the G57), not the hardware GPU ID. `error=open_dev_mali0 errno=13` is a permission (SELinux) denial.

To get bytes per frame, divide a window's bytes by the frames the game presented in it: the replay's `pace up to frame N` lines and the `stats` control answer (`ctl: stats at frame N`) give the frame numbers.

The counters count everything the GPU does in the window, including other apps' work and the system compositor.

## In device_smoke.py

`scripts/device_smoke.py run ... --gpu-counters tools/gpuctr/build/gpuctr.bin` uploads the binary, takes one short sample (a device that refuses the counters stops the run there, with gpuctr's error), and samples one line a second over each run's route window. Each run then has, in `report.json`:

| Key | Unit |
|---|---|
| `ext_rd_mb_per_frame`, `ext_wr_mb_per_frame` | MB read from / written to external memory per frame |
| `gpu_mcy_per_frame`, `frag_mcy_per_frame`, `tiler_mcy_per_frame` | million active cycles per frame |

A value is the counter's rate over its windows divided by the game's frame rate in the route window; a counter the GPU lacks is `na`. Each run's raw lines are in `gpuctr.txt` beside its log. Baseline and candidate are compared like the other numbers: more external memory traffic than 10 % and twice the baseline's own spread is a REGRESSION, other changes beyond the spread are CHANGED.

`device_smoke.py` gives no verdict on runs whose GPU drivers differ (the launcher's pick, the driver's name or its version, from the game log's readiness line): the game is ERROR with the drivers listed. Two drivers compared on purpose, with different `DM_VK_DRIVER` lines in `--baseline-env` and `--candidate-env`, still get a verdict.

## Checked on

- Anbernic RG406V (Unisoc T820, Mali-G57 MC4, Android 13, kernel 5.4, SELinux enforcing, not rooted), 2026-12-16: works from `adb shell` (`u:r:shell:s0`) and as `dev.peanuts.android.test` through `run-as` (`runas_app`). Super Mario Bros. Wonder's title screen at 30 fps: 40 windows of 1 s, on average 830 MB/s read, 554 MB/s written, 296 M GPU active cycles/s, 1066 M fragment cycles/s (4 cores), 6.4 M tiler cycles/s.
