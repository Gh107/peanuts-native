# engine/host

The host core. It loads the game's own code into memory, runs its threads, and answers every SVC and SDK call the game makes
to Horizon, as the console would. The Android build takes every `*.c` of this folder and of `android/` but the Apple-only
`hle_movie_avc.c` ([app/host/CMakeLists.txt](../../app/host/CMakeLists.txt)), so a new file needs no list.

| Files | What they are |
|---|---|
| `loader.c`, `main.c`, `entry.S` | loading the game's modules, resolving their imports, the entry and the stubs of unimplemented imports |
| `thread.c`, `crash.c`, `probe.c` | guest threads, the crash handler and its log, a debug probe at a guest address |
| `hle.c`, `hle.h` | import resolution (the libc calls passed straight to the phone's C library: `rt-horizon/src/host_os/libc_table.rs`) |
| `hle_*.c` | one file per service or SDK area: files (`hle_fs.c`), audio (`hle_audren*.c`), input (`hle_hid.c`), threads, network, videos (`hle_movie*.c`), the frame rate (`hle_fpslock.c`), mod libraries (`hle_mod.c`) |
| `rt-horizon/src/host_os/*.rs` | the services that are Rust: accounts, time, modules loaded at run time, host service sessions, the offline network services, the keyboard and others |
| `*.h` | shared headers: `dm.h` (the common one), `dm_mod.h` (what a mod library sees), the plans and rows the profile fills in (`fpslocker_rows.h`; the code plans are in `crates/rt-memory`) |
| `rt-horizon/src/save_sync.rs` | saves packed for a cloud folder |
| `android/`, `plat/` | the phone's side (AAudio, AAC and H.264, input, motion, JNI) and the platform layer (threads, guest memory mapping) |
| `tests/` | the host's C unit tests (`t_*.c`) and their `Makefile` |
| `Makefile` | only the game profile header `gen/<title ID>/game_profile.h` that the host and graphics tests build with; the host itself is built by `app/host/CMakeLists.txt` |

## When you touch it

A crash, a hang, a wrong result from a service, sound, input, saves, threads or memory. Find the cause first: the faulting
instruction, the value that went wrong and who wrote it ([CONTRIBUTING.md, Fixing a bug](../../CONTRIBUTING.md#fixing-a-bug)), then
look for the general rule in [the symptom index](../../peanuts-docs/agents/symptoms.md) and
[services.md](../../peanuts-docs/reference/services.md).

## Rules

- **A change here reaches every game.** No title ID or build ID in this code; host code that uses a fixed address checks
  `module_t.build_id` ([AGENTS.md, Rules](../../AGENTS.md#rules)). `pr_ready.py` asks for the
  games you ran it on.
- **Never in the same pull request as a profile change** (a maintainer's migration is the one exception,
  [CONTRIBUTING.md, Migrations](../../CONTRIBUTING.md#migrations)); a new default that can change a game's look or timing is a default gate
  ([development.md, Default gates](../../peanuts-docs/development/development.md#default-gates)).
- **Gate numbers are only appended** (`release/obs-gates.tsv`, checked by `tests/test_obs_gates.py`).
- Keep the `hle_*.c` files flat in this folder: `packer/nso_syms.py` reads `engine/host/*.c` for the `HLE("...")` names a new
  game's survey counts as hooked.
- A fix for a symptom adds its entry to `peanuts-docs/reference/<subsystem>.md`, then `python3 packer/docs_symptoms.py`.

## Tests

```sh
make -C engine/host/tests GAME=<title ID> build/t_android_<name>   # one test, by name
engine/host/tests/build/t_android_<name>
```

`make -C engine/host/tests GAME=<title ID> run` builds and runs every test. On Linux it skips the ones that build on no machine today
(`NO_HOST_BUILD` in the Makefile: written for the Mac host that #2355 removed) and prints one line naming them. It needs
a C compiler; `make asan`, `make tsan-threads` and `make coverage` in the same folder build the tests
with the settings of `engine/sanitizers/`. No CI workflow runs them: say in the pull request that you did. A Python test of the
host's source text belongs in `tests/`, not here ([tests/README.md](../../tests/README.md)).
