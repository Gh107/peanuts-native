# 05 — Debugging recipes

## Reading a crash report

```
[dm] CRASH sig=11 addr=0 pc=main+0x373e04 lr=main+0x373dd8 sp=0x7066dd6370
x0=… x28=…
[dm] bt: main+0x373dd8 main+0x2ea2ac …          frame-pointer backtrace
[dm] fp=…  0x100 bytes below sp: …                 the 32 words below sp (the frame that was just popped)
[dm] stack scan sp=…: [-72]main+0x57a14 [+24]main+0x57618 …   every word near sp that resolves to a module or host symbol
[dm] thread 0x1001 'main thread' …                  all guest threads, what they wait on, their backtraces
```

- `pc` and `lr` are module-relative (`main+…`, `sdk+…`) or host symbols. Module offsets are the same as in the decompressed NSO and the ELF (Ghidra adds 0x100000).
- Look at the registers before the code: a pointer that is a valid pointer plus garbage high bits, an index of `0xfffffffe`, or `pc == lr == 0x100000000` each tell a different story. a fault at `0x74a740e114 = 0x70a740c570 + 0xfffffffe·4 + 0x1bac` was an index of −2 widened as unsigned; `pc == lr` on a nonsense value is a `ret` through an overwritten saved LR (look at the zeroed frame below `sp`).
- The handler takes SIGSEGV, SIGBUS, SIGILL, SIGTRAP, SIGALRM (the run's time limit) and SIGABRT (`abort()`: an assertion or an uncaught exception in the host or a framework). A run that ends with exit 137 and no `CRASH` line was killed with SIGKILL: macOS does that after a trap in a system library (`_os_unfair_lock_corruption_abort` destroying a corrupted mutex, the movie decoder entry [Input indices returned by a flush while a client holds them](../reference/movies.md#input-indices-returned-by-a-flush-while-a-client-holds-them)), and its report is in `~/Library/Logs/DiagnosticReports/dmhost-*.ips`, a JSON document whose `faultingThread` names the thread whose `frames` to read.
- When the frame-pointer backtrace is empty, the stack scan's negative offsets (below `sp`) show the return addresses of the calls the crashing function made last.
- `[dm] *xN:` lines show the first six words each register points at (read safely, so a bad pointer is skipped). A word inside a module prints as `main+…`: the first word of an object is its vtable, which names its class, and comparing it with the class's own vtable shows whether the object was destroyed (a base-class vtable) or rebuilt.

## Pipeline compile waits

Render-pipeline lookahead runs after the demanded pipeline is available and cached. It admits at most two predictions per scan and at most two scheduled or running predictions overall, so speculative attachment variants cannot create an unbounded compiler backlog ahead of real draws. Exact-key results are still recorded only when used; a full pending table may discard completed unused results, never running jobs. The independent startup warmer is not subject to this limit. A new pipeline can still stall on its intrinsic first-use compilation cost; compare pipeline-miss timings and live stacks with asset reads before attributing a hitch to loading. `engine/gfx/tests/t_pso_pending.m` exercises the queue and demand-before-prediction ordering with a gated fake compiler.

## Ghidra / objdump

```bash
# decompile the functions containing these module offsets
JAVA_HOME=/opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home \
  /opt/homebrew/opt/ghidra/libexec/support/analyzeHeadless $W/ghidra/proj <proj> -process <module>.elf \
  -noanalysis -readOnly -scriptPath <repo>/tools/ghidra -postScript Decompile.java 0x373e04,0x2ea2ac

# raw disassembly (works where Ghidra defined no function)
objdump -d --start-address=0x2ea1c0 --stop-address=0x2ea2b0 $W/elf/<module>.elf
```

Prefix an offset with `@` (`... Decompile.java @0x49740`) to (re)create the function at exactly that address. Code reached only through vtables has no function, and Ghidra's analysis marked some `nn::os` imports (`LockMutex`) as non-returning, which cut many functions short right after the first lock. The script clears that flag and the call-return overrides on such calls before decompiling.

For IL2CPP, use [managed method lookup](../development/development.md#il2cpp-method-lookup) with the original module and matching dumper table; offsets stay module-relative.

Map GOT slots to NVN names with the survey table (`census/*_nvn_slots.tsv`): a call through `[x8, #0x3e8]` after `adrp x8, 0x35ad000` is GOT entry 0x35ad3e8.

## Probes without a debugger (`DM_PROBE`)

`DM_PROBE=main:4290c0,main:9712c` (module:offset, comma-separated; `host/probe.c`, Mac only) replaces the instruction with `brk`, and on every hit prints the guest thread (`T=`), x0–x7 (and strings they point to), x19–x23, lr, x8 and a backtrace, then runs the original instruction from a trampoline. Put probes at function entries or where x16 is dead; the probed instruction must not be PC-relative (no `adrp`, `adr`, `b`, `bl`, literal `ldr`: probe the next instruction instead). Each hit prints as one block even when several threads hit at once. Probes slow the game, which can shift heap addresses between runs.

Per-probe suffixes, in this order:

| Suffix | Effect |
|---|---|
| `@off`, `@*off`, `@xN+off`, `@*xN+off`, `@*xN+off+add` | Print 16 bytes at x0+off (or xN+off); `*` dereferences that address first, and `+add` moves on that many bytes from the pointer read (`@*x0+48+8` on an `al::LiveActor` is its position, `al::getTrans`) |
| `?xN=val`, `?[xN+off]=val` | Only report hits where the register (or the 64-bit word at xN+off) equals `val` (hex); others pass silently. E.g. `main:4743c0?[x0+30]=781548` = only allocations into the heap whose size field is 0x781548 |
| `!xN` | Treat xN as a `sead::ExpHeap` and print its free and used blocks (offset+size, `p` + alignment pad) |

The `!xN` heap walk takes the layout of the game's sead version from `DM_PROBE_HEAP=<name>,<start>,<size>,<free list>,<used list>` (hex offsets in the heap object; default Mario's `0,28,30,b0,c8`, Breath of the Wild's `28,38,40,e0,f8`; find them in the heap's constructor and `tryAlloc`). `DM_PROBE_HEAPNAME=<text>` reports only hits whose heap name contains the text (resource heaps are named after their file), the `heapwords` option adds the first two words of each used block (a vtable names the object), `DM_PROBE_HEAPFRAME=<vtable offset in main>` prints heaps of that class as frame heaps (head, tail, free), and the `heapraw` option dumps the heap object's first 0x130 bytes, to find another class's fields.

List options (no colon): `all` adds x9–x18; `x2=<hex bytes>` dumps the memory x2 points to; `heapwords`, `heapraw`;
`frames=3000-3001` restricts observations to those presented frames.
`DM_PROBE_LIMIT=20` caps printed hits per
probe. These controls bound a late-game observation without logging startup.

**Who writes a word: `DM_PROBE_WATCH=<address>[+<length>]`** (hex guest address, 8 bytes by default; the bytes must lie in one 16 KB host page). The host write-protects that page as soon as it is writable and keeps it protected: the fault handler carries out every store that lands on the page through a second, writable mapping of it (STR / STUR / STP of general and SIMD registers in their immediate, pre- and post-index forms, register-offset STR, DC ZVA), so the stores of a busy page all pass through it. A store that reaches the watched bytes prints `WATCH … store of N bytes at …: old → new`, the thread, pc, lr and a backtrace. Other instructions (atomics, exclusives) get a `not emulated` line once per pc and run on an unprotected page, protected again a millisecond later. A guest object sits at the same address every run (same heap layout), so take the address from a probe's register dump first. STEINS;GATE RE:BOOT's render size setting (engine object + 0x6000): a static search for stores with that offset, probes on 25 candidate stores and a host `memcpy` / `memset` wrapper (the guest's go to the host's libc, `host_os/libc_table.rs`, unseen by guest probes) found nothing; a watch that unprotected the page for every fault missed the write among the bursts of stores to the engine object's page; this one found it at once (`main+0x389e90`, a setter its start-up code calls with 0).

An exclusive or atomic store (`STXR`, `STLR`, `CAS`, `SWP`, `LD<op>`) that reaches the watched bytes prints `WATCH … exclusive store` (or `atomic store`) with its pc and backtrace, every time, though it is not emulated. A page that takes many atomics stays unprotected most of the time, so even that can miss: Tears of the Kingdom's memory-shortage flag (a word its frame check compares with 1 and clears) shares its page with atomic counters, and the watch saw neither the write nor the check's own clear.

Android (no alias page, `CAS` emulated): `DM_DEVTOOLS=1` adds live probes and a movable watch (`DM_PROBE_LIVE`, [env switches](../reference/env_switches.tsv)).

**When the watch misses: `DM_PROBE_POLL=<address>[+<length>]`** (hex guest address, 4 bytes by default, up to 8). A host thread spins on the bytes; on each change it stops every thread at once, reads each one's pc, lr and 8 frame-pointer frames, lets them run again, then prints `POLL thread …` for the threads with guest code in those frames, the change (`POLL … old → new`) and, for the first two changes, the full guest thread dump. The snapshot comes a few microseconds after the store; a writer that went on into a wait shows only its wait (for that flag the one thread in guest code was `PlacementMgr` in `main+0x5aaac0`, both times). It costs one core while it runs. A word that changes thousands of times before the bad store takes a value filter, `DM_PROBE_POLL=<address>+<length>=<value>`: every change is still logged, but the threads are snapshotted and dumped only at changes to that value (Mario vs. Donkey Kong: a heap block's list link, rewritten by every allocation beside it, until an output index landed in it, [AAC decoders offer at most 32 outputs](../reference/movies.md#aac-decoders-offer-at-most-32-outputs)).

**A heap block overwritten by something else (Unreal):** the crashes move around between runs, in allocator code or on pointers that look fine one run and bogus the next. Unreal's own `-purgatorymallocproxy` (on the game's command line: `DM_ROMFS_OVERLAY` on a folder with `UE4CommandLine.txt`, the game's line with the switch added) fills freed blocks with 0xDC, keeps them back for a few frames and checks them before the real free; a probe on the branch that reports a modified byte gives the block, the offset and the value. Making the parked blocks read-only (a temporary probe handler in `probe.c` on the proxy's park and release points, `mprotect` of the block's whole 16 KB pages) then faults the stray store itself, with its backtrace. Yoshi's Crafted World: a texture mip copy that wrote past its upload buffer ([Sparse textures of 8- and 16-byte blocks](../reference/rendering.md#sparse-textures-of-8--and-16-byte-blocks-blocks-at-most-8-gobs-high)), 3 of 3 runs.

A probe's backtrace reads each frame with `vm_read_overwrite`: code built without frame pointers keeps data in x29, and the walk used to fault in the host on such a value (x29 = 0x430 at `main+0x38921c` in the same game).

Use it when lldb is unavailable: after macOS revokes the debugger authorization (`DevToolsSecurity -status` says developer mode is disabled), `lldb` launches hang waiting for a GUI approval prompt. `sudo DevToolsSecurity -enable` (run by the user) restores it.

## lldb

The host uses SIGSEGV for dirty-page tracking, so lldb must pass it through without stopping. Address randomization is off under lldb, so guest addresses repeat across runs. Template (`$W/dbg/*.py`, run with `perl -e 'alarm 240; exec @ARGV' lldb -b -o "command script import x.py"`):

```python
import lldb
HOST = '/path/to/dm/host/dmhost'
def __lldb_init_module(dbg, _):
    dbg.SetAsync(False); ci = dbg.GetCommandInterpreter(); res = lldb.SBCommandReturnObject()
    ci.HandleCommand('settings set platform.plugin.darwin.ignored-exceptions EXC_BAD_ACCESS|EXC_BAD_INSTRUCTION', res)
    t = dbg.CreateTarget(HOST); t.BreakpointCreateByName('run_module_inits')
    li = lldb.SBLaunchInfo(['<patched dir>']); li.SetEnvironmentEntries(['DM_ROMFS=…', 'DM_SAVE=…', 'DM_TEMP=…'], True)
    p = t.Launch(li, lldb.SBError())
    for sig in ('SIGSEGV', 'SIGBUS', 'SIGUSR1', 'SIGUSR2', 'SIGPIPE'): ci.HandleCommand('process handle %s -n false -p true -s false' % sig, res)
    base = None
    while p.GetState() == lldb.eStateStopped:
        fr = p.GetSelectedThread().GetFrameAtIndex(0)
        if base is None and fr.GetFunctionName() == 'run_module_inits':
            base = t.EvaluateExpression('(unsigned long)g_mod[0].base').GetValueAsUnsigned()   # g_mod[0] = main
            t.BreakpointCreateByAddress(base + 0x2ea228)                                       # module offset
        elif base is not None and fr.GetPC() == base + 0x2ea228:
            print('x0=%#x' % fr.FindRegister('x0').GetValueAsUnsigned(), flush=True)          # flush: a timeout kill loses buffered output
        p.Continue()
    p.Kill()
```

Patterns that worked: print every call of one function with its arguments; stop when a return value is null and print the backtrace; trace the branch path through one function (one-shot breakpoints on every branch site). Hardware watchpoints on words touched by `ldxr`/`stxr` may stay silent.

## Scripted input and thread scheduling

- `DM_KEYS="<seconds>:<button>[+button][~hold],…"` presses buttons from host start (`host_os/hid/pad.rs`). `<seconds>:<button>*<count>/<interval>` repeats a press, e.g. `42:A*170/2` presses A every 2 s from 42 s on, 170 times; at most 1,048,576 steps after expansion. Commas, spaces and newlines all separate steps. Steps run in time order, so repeated groups interleave (`f17400:Left~0.3*120/500,f17480:A*120/500,f17560:Left~0.3*120/500,f17640:A*120/500` = Left, A, Left, A every 500 frames: Fire Emblem: Three Houses' confirm dialogs default to No, and this cycle confirms Yes whether a dialog is open or not when it starts; A, Left, A loops forever once it starts on an open dialog); a list that mixes seconds and frame numbers keeps its listed order. A long run through a game's story is then a single switch, such as Metroid Dread's title, new game and story recap. `LLeft` / `LUp` / `LRight` / `LDown` push the left stick fully (Super Mario 3D World moves on its map by stick only); `Shake` shakes the controller for the hold time, at least one whole shake (its six-axis sensor); combos such as `L+R~0.5` press buttons together. Scripted presses are player 1's, as is the keyboard, on a path of their own that is ORed with the keyboard and player 1's controller (`script_set`): a connected controller (a DualShock 4 publishes its sticks all the time) no longer overwrites them. An `f` before the time counts presented frames instead of seconds (`f2500:A`, repeat intervals in frames too): with another heavy job running, seconds drift away from the game's progress and a route stops lining up; frame numbers do not. Breath of the Wild from its title menu into the autosave: `DM_KEYS=f2500:A,f2800:A,f3100:A,f3400:A` (control at frame ~3900). `~f<frames>` holds for that many presented frames from the step's frame instead of seconds, and a step that begins where such a hold ends follows it without a release (a held touch moves instead of lifting); a gap is a release. A list of only such steps, as `DM_REC` writes, is applied at the game's own input reads, frame for frame ([Recording input](../development/development.md#recording-input-dm_rec)). `DM_KEYS=@<file>` reads the steps from a file. `L<x>/<y>` / `R<x>/<y>` tilt a stick part way and `T<x>x<y>` touches the screen (normalized, origin top left) for the hold.
- `DM_REC=<file>` records player 1's physical input (keyboard, mouse touches, controllers; never `DM_KEYS` or `DM_CTL`) as `DM_KEYS` steps in presented frames, one per line: with the same build, a copy of the same save and the same `DM_DETCLOCK`, `DM_KEYS=@<file>` plays the run again, and joined to one line it is a smoke or bench route. Format, limits and the replay recipe: [Recording input](../development/development.md#recording-input-dm_rec).
- `DM_CTL=<file>` (Mac) drives a running game step by step instead: the host polls the file every 100 ms and acts on each line appended to it (`host_os/hid/control.rs` `run`). A line is a press as in `DM_KEYS` (`A`, `LDown~0.2`, `L+R~0.5`), or `shot <path>` (the next presented frame as PNG), `passdump <n>` (the next n frames as `DM_NVN_PASSDUMP`), `texdump <path with %d>` (the next frame's colour targets as `DM_NVN_TEXDUMP`), `texraw <serial> <path>` (level 0 of every slice of the host texture behind a serial, raw, with a `width height format row [slices]` header), `texlist <NVN target>` (registered textures of that target, `2` = 3D, with storage address, size and block-linear layout), `memdump <address> <bytes> <path>` (guest memory to a file: a buffer texture's storage from its `B` line holds what the GPU wrote), `peek <address> <count>` (floats to the log), `cvarf` / `cvari <main offset> <value>` (an Unreal console variable's game- and render-thread copies, for a `TAutoConsoleVariable` found as for `host_os/fps_lock/console.rs`), or `env KEY=VALUE` (for switches read at use). Look, press, look again: menus and loads whose timing moves between runs need no blind timed script. A shell helper that appends a line and waits for a shot to be written keeps the loop short (DRAGON QUEST VII Reimagined's work folder: `run/ctl.sh` with `wait S` / `snap NAME`, and route scripts on top of it into the opening cutscene).
- Frame numbers are a stable way to aim dumps (`DM_NVN_PASSDUMP=<frame>`, `DM_NVN_CAPTURE=<frame>:1:<path>`) at the same scene in another run: the per-frame NVN call counts (`[nvn] frame N: … calls`) matched between runs of the same script. Times in seconds drift with load.
- **A route through a 3D level** (Captain Toad: Treasure Tracker's opening course, where Toad has to find his way up a diorama to the star): screenshots alone took a dozen runs and still lost Toad behind the scenery, and turning the camera mid-route made the same input land differently each run. What worked: read the player's position every frame with a probe and plan from the stage's own data. The guest heap is laid out the same in every run, so the player actor is at the same address. `DM_PROBE=main:1fb2e0@*x0+48+8` (`PlayerActor::control`, the actor's pose at +0x48, the position 8 bytes into it, as `al::getTrans` reads it) prints x, y (height), z as three floats per frame. The stage map (`StageData/<stage>.szs`, a BYML) lists every actor with its `Translate`, including the goal and the rail the guide character walks. Stick directions are camera-relative: on the default camera two directions together (`LUp+LRight`) move along one world axis. Hold against walls where possible, since a wall stops the player at the same place in every run; the route then reproduced in 5 of 5 runs.
- **Spin waits** (`patch_nso.py` "Spin waits", `dm_spin_wait` in `hle_thread.c`).
  - **Switches:** `DM_SPIN=0` makes the gate return at once, so the loops poll with no sleep; the gate itself stays. `DM_SPIN=poll=<µs>` sets how long a wait polls before it yields: 2000 by default, which is where the yield back-off starts sleeping. `DM_SPIN_LIST=1` makes the rewriter print every loop it found.
  - **Logs:** `sites.tsv` lists each loop as `<head> S <back-edges>`. In the power line's top yielders, a thread's spin passes show as `spin passes N, last at main+0x…`; the site is the loop head.
  - **Checking a loop:** to tell whether one is a real wait, disassemble from its head to its last back-edge. It must reload what it compares on every pass.
- **Who runs during a hitch.** Guest threads carry their guest names as host thread names (`0x1001 main thread`, `0x1008 Worker`), so `sample <pid>` and `xcrun xctrace record --template 'Time Profiler' --attach <pid>` (no root needed) name them; the export (`xctrace export --xpath '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]'`) gives each sample's time, thread and backtrace, and guest frames map to `main+…` with the module bases at the top of the log. The trace starts at the TOC's `start-date`; the TSV's `@call_ms` counts from the process start (`kinfo_proc` `p_starttime`), which lines the two up. `DM_HITCH_DUMP=<ms>[:<s>]` logs every guest thread once whenever no frame has been presented for `<ms>` (from `<s>` seconds after the start on, at most 24 times): what it waits on, its last SVC, and where it is, with x0–x2 and x19–x25 when it runs guest code. Breath of the Wild's CPU hitches showed up there as the main thread and two workers in one guest loop with no SVC, and the registers told which thread the loop waited for (its item index in x0; [peanuts-docs/development/development.md](../development/development.md), Spin loops).
- `DM_CORE_PREEMPT=0` / `1` disables / enables the additional check of already-runnable same-core peers after every thread SVC, overriding the profile's `core_preempt` (`hle_thread.c`). Wake-triggered handoffs apply with either setting; they wait only for the threads the wake made runnable (and those these wake in turn) until each blocks. The thread dump reports `same-core handoffs N, total T ms`; these waits have no timeout that releases unfinished guest work, and a total near or above the run's length means a handoff waits for threads it should not. See [Same-core wake handoffs](../reference/threads.md#same-core-wake-handoffs) for the runnable-state rule and regression test.

## Racy crashes: load, trace gates

A crash that needs an unlucky thread interleaving (one run in three, or once in a long session on the phone) gets much more frequent when the CPU is busy, because threads are descheduled at more places. 12 busy shell loops (`for i in $(seq 12); do (while :; do :; done) & done`) beside a scripted Mac run made Link's Awakening's physics crash happen in every run instead of 2 of 5, and the frame rate kept switching between 60 and 30 as on the phone. That is enough to test a fix: same load, same route, a few runs.

To see the order of events, put temporary observation gates (`OBS` in the profile's `patches.py`, only at function entries or right after a `bl`, on position-independent instructions) on the functions involved. Their host callbacks append `(time, thread, event, pointers)` to an in-memory ring, and the crash handler prints the last ~150 entries. Printing each event as it happens is too slow and changes the timing. A function whose first instruction is PC-relative (an `adrp`, typical of short destructors) cannot take a gate: a temporary cut can put `svc #0x8f` at its entry and move its body into the `udf` padding after it (inside the same 4 KB page, an `adrp` keeps its encoding), with `svc_host_call` handling the number. Inside the host callback, the caller's return address is on the guest stack, in the frame the gate pushed (`regs + 800 + 8`), because the gate's own call has replaced `x30`. Remove all of it afterwards.

## Threading cut regressions

`packer/check_thread_cuts.py` replays the registered FFT 1.4.0 and Link's Awakening 1.1.0 cuts against original NSOs without storing game bytes in the repository. Use a Python with `lz4` and `unicorn` (on Apple silicon Unicorn's JIT needs execution outside the agent sandbox):

```bash
python3 packer/check_thread_cuts.py "<FFT ExeFS>/main" "<Link's Awakening ExeFS>/main"
```

It verifies build IDs and original instructions, relocates vtables, then checks that the original wrong-worker wake and late destructor fail while the registered cuts pass. `--original` instead asserts the originals are safe and exits nonzero on these failures. This is a controlled instruction replay: FFT's SDK event is a FIFO model, and the physics scene getter supplies a test manager. It does not reproduce the full kernel or gameplay. `make -C engine/host/tests GAME=010038B015560000 preempt` independently checks actual host condition priority/FIFO, mutex reacquisition, start and wake handoffs. Keep the game-specific observations in their notes.

## Memory growth

1. The host's memory report line (`memory up to frame …`) every few hundred frames; `footprint -p <pid>` from outside. On a phone, a crash with no log usually means `headroom to the system memory limit` reached 0.
2. `vmmap -summary <pid>` twice a few seconds apart: which region grows. "owned unmapped (graphics)" = private Metal resources.
3. `DM_NVN_ALLOCPROF=1`: growth per replayed op type and per function (`tex_mtl` / pass begin / pipelines / argument buffers), command allocator sizes, and a log of new textures with serial, size, format and storage. A stream of new serials with the same sizes = objects re-created every frame.
4. GPU allocated climbing while the residency set, `shared textures` and the upload counts stay flat: retired objects kept alive by an autorelease pool that never drains. Any objc call on the guest submit thread outside `g_sub_pool` leaks what it autoreleases (Metroid Dread; Breath of the Wild, GitHub issue #9). Build the host with the suspect wrapped in `@autoreleasepool` and compare.
5. `serial objects` climbing by the same amount every frame with GPU memory flat: entries the serial table never deletes. A census of `g_by_serial` by class and size in `mtl_mem_stat` shows which (BotW: finalized textures replay resolved again; they now go to the small table counted as `finalized textures still referenced`).

6. Address space rather than memory (an iPhone has about 5 GB of it without the extended virtual addressing entitlement): `DM_ALIAS_WINDOWS=<MB>` logs every 30 s how much of each window of that size in the alias region is mapped (windows aligned to their size in absolute addresses). For an allocator that reserves fixed windows and commits each from its start, the windows are its pools: Unreal's FMallocBinned3 in Octopath Traveler 0 showed 74 pools of 512 MB holding 732 MB together, the largest 68 MB, so no smaller uniform window fitted ([memory.md](../reference/memory.md#unreals-fmallocbinned3-replaced-by-the-host-allocator)). Unreal's own heap on the host malloc zone (`crates/rt-horizon/src/ue_malloc/heap.rs`) logs its peak as `[mem] Unreal heap … in use`.

Instruments' Metal Resource Events didn't record this process from the command line (`xctrace record --launch`, with `--env` for the variables); the in-host probes were faster.

## Save failures

`DM_TEST_FS_FAILAT=<point>[:<count>][,…]` makes steps of the save transaction fail with ENOSPC (`mountclone`, `reclone`, `guestname`, `renameback`; `crates/rt-horizon/tests/old_c/compare_fs_service.c`). The game must keep running: a mount that cannot clone its work directory falls back to the committed saves read-only, and the iOS front end shows a notice.

## Render-pass investigation

See [04](04-graphics.md) section 7. Notes: pass dumps are large and may contain non-UTF-8 bytes; filter with `LC_ALL=C grep -a "\[pass\] F600 " | grep -av " o cmd"`. A Python one-liner with PIL (the dm venv has it) gives mean colour and non-black share of each dumped PNG, which is quicker than opening 20 images.

## Replaying one frame

To check a change to the replay layer on a frame without playing to it, or to tell a replay bug from a recording one: capture the frame with `DM_NVN_CAPTURE` and replay it with `engine/gfx/tests/nvn_replay` ([development.md](../development/development.md#frame-capture-and-replay)). Replays of an unchanged tree can differ from each other and from the live frame in a few pixels, so measure that noise with `--repeat` first and judge a change with `--max-pixels` set just above it.

## On-device diagnostics (Android)

The test app (`dev.nxnative.android.test.peanuts`) takes switches from `env.txt` in its files folder and logs each run to `files/logs/`; a crash leaves its report in logcat ([peanuts-docs/development/android/TESTING.md](../development/android/TESTING.md#diagnostic-switches)). Logs: [digest first](#players-issues-and-logs) or run `mistel-cli recomp diagnose <log> [--logcat <file>] [--exit <file>] --json` (`recomp.diagnose`). Never touch the release app `dev.nxnative.android.peanuts` or a real save (always use a copied `DM_SAVE`), and run both the system driver and Turnip (`DM_VK_DRIVER`).

## Players' issues and logs

Run `mistel-cli recomp diagnose <log> [--logcat <file>] [--exit <file>] [--tail <N>] --json` (`recomp.diagnose`) or `packer/log_digest.py <log>`, then read the raw log only around the named lines and match against [symptoms.md](symptoms.md).

When debugging typed profile patches or porting offsets across a game update:

```sh
mistel-cli check-patches <project-dir> [--dump <dir>] --json
mistel-cli recomp port-update --old <exefs-dir> --new <exefs-dir> --project <dir> [--version <ver>] [--dry-run] --json
```

- `check-patches` (`profile.check_patches`) validates `profile/patches.toml` (`patch-ops/1`) rules and verifies every `expect` byte sequence against an untouched local dump.
- `recomp port-update` (`recomp.port_update`) ports offset sites across two ExeFS builds using `packer/nso.py` and `tools/nso_fnmap.py`, verifies rules against the new build, and emits a `[builds]` TOML snippet.

## On-device diagnostics (iOS)

On unsigned IPAs without a debugger, build with switches and read `Documents/log.txt` (previous run: `log.prev.txt`).

- **Switches & build identity**: `DM_ENV_FILE=<file> dm/ios/tools/build_ipa.sh` bakes `KEY=VALUE` lines into `dm/env.txt`; `Documents/env.txt` overrides them (`boot: env KEY=VALUE (source file)`). Check the opening `main: … patch_off …`, `shader map N entries`, `fs mount save:`, and build-ID gate lines to confirm which build ran.
- **Periodic lines**: `[longframe]` splits submit / GPU / pipeline-compile / upload (`new pipelines` after install is first-use compilation; see "Prewarm lists" in [peanuts-docs/development/development.md](../development/development.md)). `display link up to tick N:` reports total `empty ticks` and `old frames dropped by merging`. Per-frame `DM_NVN_TSV` emits `@link_target_ms`, `@link_lead_ms`, `@link_ticks`, and `@link_gap_ms`. `on-screen up to frame N` tracks dropped frames (frames held > 1.5× their own target), p99 frame time, and physical footprint; `memory up to frame N` separates resident vs Metal memory (level-load steps that stay flat are normal).
- **Power & GPU budgets**: `power up to frame N` logs CPU energy/watts (`task_energy` from `TASK_POWER_INFO_V2`), CPU/P-core time, wakeups/s, thermal state (`0..3`, also `front end: thermal state → n`), and top yielding threads with `DM_SPIN=backoff=` back-off sleep counts (see [peanuts-docs/development/development.md](../development/development.md)); compare energy across interleaved runs over the same scene. `residency set up to frame N` logs commits, per-line additions in `nvn_mtl.m`, removals, `DM_NVN_BARRIER=game` barrier counts, segment commits, attachment load/store bytes, and `DM_NVN_UNWRITTEN_DC` savings (`@rt_load_mb` / `@rt_store_mb`). `threads up to frame N` breaks guest CPU time by priority (`≤ 44`, `45–59`, `≥ 60`) to guide `DM_QOS_MAP`.
- **Screen recordings** help match timing/visual glitches; extract frames via `ffmpeg -ss <t> -i rec.mov -frames:v 1 out.png`.

## GPU time on the device

Measure per-pass GPU time on iOS or macOS via `Documents/env.txt` switches returned in `Documents/log.txt`:

- **Frame profiling**: `DM_NVN_GPUPROF=every:600` (or `f` / `f1-f2` on macOS) logs `[gpuprof] F<frame>` per encoder with GPU time, start µs, pass size, attachments, draws, load/store KB, `fmt <c0>/<d>` `MTLPixelFormat` IDs, and `[gpuprof] frame N: ... first start to last end … ms` (encoders overlap, so compare span). `DM_NVN_PASSDUMP=every:600` dumps mid-interval pass shader keys.
- **Reading**: `python3 tools/gpuprof.py log.txt` summarizes per-frame totals and pass shapes (`--by class`, `--timeline <frame>`, `--frames`).
- **In-run A/B**: `DM_AB=<frames>` (or `ab:<k,…>/<n>`) toggles `ab`-mode switches per phase (first switch: `DM_NVN_BARRIER=ab`; add others via `sw_mode` / `sw_on` in `nvn_mtl.m`) and prints `[ab] phase N` p50/p90/mean stats (`gpuprof.py log.txt --ab`).
- **Metal captures**: `DM_GPU_CAPTURE=<frame>[:<frames>]` (or `gpu:<ms>[:<after frame>]`) writes `dm_<date>-<time>_f<frame>.gputrace` under `gpu_captures/` (`DM_GPU_CAPTURE_DIR`, retaining `DM_GPU_CAPTURE_KEEP=2`) when built with `DM_METAL_CAPTURE=1` (`MTL_CAPTURE_ENABLED=1` on macOS, toggled live via `DM_CTL` `env DM_GPU_CAPTURE=<frame>`). Pipelines must be built via `MTLDevice` ([GPU frame captures need pipelines built through the device](../reference/shaders.md#gpu-frame-captures-need-pipelines-built-through-the-device)).

## Offline pipeline link check

Pipeline link errors depend only on the two libraries, so all vertex / pixel pairs can be checked on the Mac after a shader build, without the game: for each line of `shader_pairs.tsv`, load `<vs>_b.metallib` and `<ps>_b.metallib` from `b-<V>/`, build a vertex descriptor from the vertex function's `vertexAttributes` (format from each attribute's type), set colour attachment formats from the `[[color(n)]]` outputs in the pixel shader's `_b.metal` (uint / int / float formats to match), add a depth format when it writes `[[depth(...)]]`, and call `newRenderPipelineStateWithDescriptor:`. Count failures by message. Mario: 8,712 linked / 331 failed before the vertex output padding, 9,043 / 0 after, and 14,603 / 0 for the v0 + 1.2.1 tables. Pipelines built this way have the default blend state and sample count, so this checks linking only.

## Intermittent rendering glitches

A glitch that comes and goes between frames or runs needs a detector before bisection, or "no glitch in these 16 frames" proves nothing. What worked for Mario's fountain panels:

1. Screenshot a dense frame range (`DM_CTL` `screenshot` lines) and score each frame automatically. The first metric (texture busyness) missed the flat translucent variant of the glitch; a metric tuned to its shape (long vertical straight edges in a sky region) separated glitch frames (≈1.0) from clean ones (≈0.3) reliably. Look at a few frames by eye before trusting a metric.
2. Run a control with nothing changed to measure how often the glitch appears per run.
3. Bisect with `DM_NVN_SKIP_FS` (up to 16 fragment shader keys per run) until one draw remains, then `DM_NVN_HILITE` it to see its geometry.
4. Dump that draw's inputs across frames (`DM_NVN_CBDUMP` + `DM_NVN_CBDUMP_KEY`). If every input is byte-identical between good and bad frames, the difference is on the GPU side: follow the textures it samples (`DM_NVN_TEXINFO`, `DM_NVN_TEXRAW`) to whatever writes them.
5. For a GPU-side simulation, trace its state on the GPU timeline (`DM_NVN_T2T_TRACE`), re-implement the shader step in numpy with the logged uniform updates (the `Y update_ub` lines print the first four floats), and compare frame by frame. Frames that disagree show which input the GPU really used; for the fountain, a coefficient of −1 instead of 1.81 explained every bad texel and led to the missing intra-encoder barrier.
6. A dump read at encode, or after the submission completed, may not be what the draw read: later work of the submission can rewrite the buffer. When a draw's indices or vertices look wrong, list in command order every copy and inline update of the frame from the pass dump (`DM_NVN_PASSDUMP_ALL=1`, the `Y copy_b2b` / `Y update_ub` lines): a copy whose source an earlier GPU write of the same frame covers reads that write, not the bytes the CPU staged. Cuphead's broken runs had dozens of those a frame, and the clean runs none. The game's allocations overlapped, so the cause was in the game's allocator, which a host answer had broken ([Sizes the hardware never reports as 0](../reference/nvn-objects.md#sizes-the-hardware-never-reports-as-0-zcull-save-area)).
