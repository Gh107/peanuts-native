# The importer

`crates/archives/src/import` makes a `.nup` of a player's dumps with the player's own keys, and answers the library's questions about a file (its titles, an
icon, the shared fonts of a firmware). It reads the dumps with `crates/archives/src/nx`: containers, keys, NCA sections, the RomFS. Three things call it:

- the app: `dev.peanuts.importer.Native`, through `crates/android-pack-jni/src/importer.rs` in `libpeanuts_pack.so`;
- a computer: `nximport_cli` (`crates/nx-romfs/src/bin`), which `scripts/peanuts_build.py` builds and runs;
- the tests: `crates/nx-romfs` with its feature `c-tests` gives them the C functions the importer had.

| File | What it does |
|---|---|
| `mod.rs` | keys, Stop, the probe, the icon, reading a `.nup` back |
| `package.rs` | which titles of which files go in (`chosen`), each package's sections and meta block |
| `nup.rs` | the `.nup` writer: reader threads, the hash, equal files, the table |
| `verify.rs` | a plain NCA's hash layers |
| `ncz.rs` | compressed NCAs |
| `resume.rs` | the log a killed import goes on from |
| `exefs.rs` | the direct mode: the game's code beside `nsp-direct.tsv` ([NSP-DIRECT.md](NSP-DIRECT.md)) |
| `fonts.rs`, `zip.rs` | the shared fonts and pictures out of a firmware folder or zip |
| `disk.rs` | every step on the disk that a test can make fail |

The host reads a RomFS from the dumps at run time with the same reader files: `crates/rt-horizon/src/nsp/nx.rs` compiles them, as the layers let no runtime crate
depend on `archives`. Files it takes use only `std` and each other.

Tests: `tests/test_importer_old_c.py` runs the C tests of `tests/native/import` over the Rust importer, and compares it with the C it was (`archive/c-reference`)
over whole and damaged dumps: the same words, exit codes, progress and files. `tests/test_import_resume.py` and `tests/test_extract_exefs.py` let each step on the disk
fail or be the last one before a kill. `tests/test_nsp_mount.py` mounts the dumps in the host's file system. They run on Linux and macOS and need a C compiler.

## Compressed NCA sections (nx/nca.rs)

Newer titles (Echoes of Wisdom) compress their RomFS: the fs header's CompressionInfo @0x178 (table offset, size, a BucketTree header) names a table
of entries {virtual offset, physical offset, type 0 none / 1 zeros / 3 LZ4, physical size} over the IVFC data level, the layout of Atmosphère's
CompressedStorage as vendored by Eden (`src/core/file_sys/fssystem/fssystem_compressed_storage.h`, `fssystem_nca_file_system_driver.cpp`:
the compression layer sits above the hash layer; a patch's base is read raw, below the patch's own table). `Nca::read` decompresses
transparently (the hash layers before `data_off` stay raw, `Nca::read_raw` reads everything raw); the trees and the .nup writer need nothing.
`nximport_cli check` checks a data level against its IVFC hashes (raw, so it holds for compressed sections too).

## Compressed dumps: .nsz and .xcz (import/ncz.rs, issue #149)

An NSZ is a PFS0 and an XCZ an XCI whose program and public-data NCAs are NCZs (`<id>.ncz`): the NCA's first 0x4000 bytes as they are, a table of
its encrypted ranges with their keys and counters, then its decrypted body as zstd, solid (one stream) or in blocks. The layout is nsz's
(github.com/nicoboss/nsz, MIT), written in `ncz.rs` from its description. An NCZ is a store below the NCA reader (a `ReadAt`,
`Nca::open_in`): every byte the reader asks for comes from it as the original NCA has it, so tickets, BKTR, LZ4 sections, the trees and the writer
are the same for both and the `.nup` is the uncompressed dumps' byte for byte. A CTR range whose key and counter are the reader's own is handed over as
it was decompressed; anything else is encrypted again first.

- A block NCZ is read where it is: each reader thread keeps its last block (`thread_done` frees the calling thread's), and the writer's chunks
  end at the last whole hash block before a block's end, so a chunk decompresses at most one block that another one did too. Block sizes 512 B to 16 MiB.
- A solid NCZ cannot seek, and the trees and a BKTR update read the base anywhere, so it is decompressed once into a temporary file: `NXIMPORT_TMPDIR`
  when set, else the hidden folder `.<out file name>.unpack` beside the `.nup`. The file is unlinked as soon as it is open (its space comes back even if
  the process is killed; on Windows it is deleted when the import ends). The zstd window may be at most 128 MiB (nsz's default level asks for 8 MiB).
- Before the writer starts, an NCZ's keys must be the ones the ticket or prod.keys give (an NCZ's own keys are never a key source) and its size the
  header's; the title's meta NCA is checked against its name and its control NCA against its record. A solid NCZ is hashed while it is unpacked: the
  rebuilt NCA's SHA-256 must start with its name and equal its CNMT record. A block NCZ is checked as the writer reads it, against the NCA's own hash
  layers as a plain NCA is (below), so its blocks are read and decompressed once. Until core-0.1.7 a pass of its own hashed it whole first; that pass
  is left only for a section whose layers `verify.rs` does not know.
- Progress: steps `unpack/<file name>` and, for that pass, `check/<file name>` come before the writer's, `done`/`total` counting only those bytes.
- Stop: `cancel(true)` from any thread ends the unpack, the check and the writer within a second ("the import was stopped"); the flag is cleared
  when the import returns, and a caller clears it with `cancel(false)` before starting one.
- An import the system killed goes on where it was (`resume.rs`): beside the file it writes lies its log, `<out>.done`, with the place and SHA-256 of
  each finished file, and how far the next one is with its hash so far (many games are one large file). The bytes reach the storage before the log names them, about every 128 MiB. The log counts only for the same NCAs (their headers,
  which hash every byte), names and choice of files; anything else, or a record that does not hold, starts over from there. It is deleted at the end, and
  after an error or a Stop together with the `.nup`. A solid NCZ is unpacked again.
- The run-time reader never sets a store: the host still refuses compressed dumps (`crates/rt-horizon/src/nsp`, `NSP-DIRECT.md`).
- zstd is `third_party/zstd/zstddeclib.c` (BSD), compiled into the crate (`crates/archives/build.rs`).

Tests: `ncz_test` (`tests/native/import`) writes the fixture's dumps again as NSZ and XCZ (`ncz_fixture.h`: solid; blocks of 512 B, 4 KiB, 16 KiB,
64 KiB and 1 MiB; a first range past 0x4000; frames of raw and RLE blocks, and really compressed ones through the system's `libzstd.so.1` when
there) and compares each `.nup` with the uncompressed dumps' byte for byte: compressed and plain files mixed, a BKTR update over either, an LZ4 base,
an XCZ, 1 and 8 reader threads. Then damaged, cut-off and unreadable files and Stop: each refused with its reason, no `.nup` and nothing left beside
it. Run under AddressSanitizer, UBSan and ThreadSanitizer as well (2026-11-19: clean).

## Plain NCAs checked against their hash layers (import/verify.rs, issue #561)

Before 2026-11-24 a plain NCA's bytes were compared with nothing, so a damaged update (Pokémon Legends: Z-A 2.0.2: `data.trpfs` of the right size with a
garbled index) became a `.nup` with a garbled file, and the build stopped later at the shader split with a raw `struct.error`. Now `Job::open` compares each
content NCA's size with its CNMT record and its header, the writer refuses a container that ends before its last file, and `verify.rs`
sets a check on the sections the writer reads: the ExeFS (HierarchicalSha256: one hash table, the master hash in the fs header, a short last block hashed as
it is) and the RomFS (IVFC: five hash levels from the master hash down, each block zero-padded to its block size). The fs header itself is checked against
its SHA-256 in the NCA header first: it holds the master hash and every level's place. A patch's RomFS is set up after `Nca::set_base`, its levels read
through the patched image. The levels are read and checked at once (level 5 is 1/512 of the data with 16 KiB blocks); the data is checked in `Nca::read_raw` as the
writer reads it, below the decompression (the hashes cover a compressed section's stored bytes), each block once (an atomic bit per block, any thread). A read
that covers a block only in part reads the rest of it with `Nca::read_unchecked`. A patch reads its base's bytes through the base's own `Nca::read_raw`,
so the base's damage is named as the base's. A section with a hash type or a layout this reader does not know, and a sparse base (its update's check covers
what is read of it), is not checked: the import goes on as before. A solid NCZ is not checked again (`Ncz::prepare` hashes it whole).
A base with no RomFS section (a stub base: Batman: Arkham Knight's has only an ExeFS and a logo) gives its update's patch no base: a patch that carries its
whole RomFS is checked against its own levels as any patch is, and one with a relocation into the base is refused before the check would read that range
and call the update damaged (`the update v<n> reads parts of the base game's RomFS, and the base <id> has no RomFS`).

Messages: `<file>: the base game|the update v<n>|the DLC <id> is damaged: <why>` (`title_what`). A container cut short is `nx/nca.rs`'s own
`<file>: <nca> lies outside its file (…): the file is cut off` (#697), unless the NCA is whole though its entry runs past the file's end: its header's own size fits
in the file and those bytes hash to its name, and it is taken at that size (#1408). `dev.peanuts.build.Compressed.failure` makes the card's words of both, one
sentence shape (`BuildListener.FILE_DAMAGED`: the game's sheet, no Retry).
`NX_DEBUG=1` prints each check as it is set up and, after a `.nup` is written, how many blocks of each checked section were read.

Tests: `verify_test` (`tests/native/import`). The fixture's NCAs carry real hash layers and fs header hashes (`nsp_fixture.h` `fx_layers`): a plain and an
LZ4 base with their updates and an add-on import, with and without the base's own package, and reading every file of the patched RomFS and the ExeFS checks
every block. Then a file cut short (`nx/nca.rs`'s message, #697), a container entry shorter than its NCA, and a byte flipped in a base file the update reads, in a base file the update
replaced (never read: the import goes through), in the update's RomFS header, in the last byte of a file the update carries, in its main, in the base's first
hash level, in its fs header, in an LZ4 base's stored bytes and in an add-on: each refused with the file and its role, no `.nup`. Over a base with no RomFS, every block of
the update's RomFS is checked and a byte flipped in a file it carries is refused as the update's. `nsp_test`, `ncz_test`,
`xci_test` and `nup_meta_test` (whose NCA has no hash layers this reader knows) pass as before.

Cost, on an AYN Thor (2026-11-25, `nximport_cli nup` from internal storage, each run after `sync` and a pause): Pokémon Legends: Z-A, the base (4.3 GB),
update 2.0.2 (2.1 GB) and a DLC into a 6.03 GB `.nup` took 11.6 and 12.7 s with the check, 10.9 and 11.7 s without it (upstream main), about a second more.
Both `.nup`s were the same byte for byte. Peak memory went from 261 to 281 MiB: the last hash level stays in memory (32 bytes per 16 KiB block). Without the
`sync`, the write-back of the previous run's `.nup` made both swing between 13 and 24 s. `nximport_cli check` read the three files whole in 15 s, all good.
The update with one byte changed in its middle: upstream main wrote a `.nup` from it in 15.3 s; this importer stopped with
`…v2.0.2 (damaged copy).nsp: the update v393216 is damaged or incomplete: the bytes at 0x1627d8000 of its RomFS do not match their checksum`, no `.nup`
(its words then; "is damaged: " now).

## Java side

`dev.peanuts.importer.Native` declares the calls. Each gives 0, or -1 with `lastError()` set, which every thread has of its own.

`writeNup` blocks for the whole write (minutes for a 6 GB game): call it from a worker thread (the foreground service of the build pipeline);
`Progress.on` is called on that same thread once per MiB with `step` one of `probe`, `base/exefs`, `base/romfs`, `update/<version>/exefs|romfs`,
`addon/<title id>/romfs`, `toc`, and `done`/`total` in bytes of the whole job (`total` is 0 during `probe`). A failed write removes the partial file.
With compressed inputs the steps `unpack/<file name>` and `check/<file name>` come first, their `done`/`total` counting only those bytes. `cancel(true)`
from any thread (the service's Stop) makes `writeNup` return -1 within a second with `lastError()` "the import was stopped"; the caller clears it with
`cancel(false)` before the next import. The probe's `size` is a title's program and data NCAs as its CNMT records them (the `.nup`'s size, also for a
compressed file), `unpack` the bytes of its solid NCZs, `check` 0.

## Speed (2026-11-12)

`writeNup` is a pipeline: `n` reader threads decrypt + decompress consecutive chunks (4 MiB, cut at LZ4 entry ends) in parallel, one thread hashes in
order, the calling thread writes in order and keeps every decision (extent places, equal-file sharing, the BKTR shortcut) in file order — the .nup is
byte-identical whatever `n`, and at most ~64 MiB of chunks is in flight. SHA-256 uses the CPU's SHA instructions (ARMv8 SHA2 / x86 SHA-NI; the hash
self-tests against FIPS vectors at start and falls back to the portable one). `n` defaults to the online CPUs capped at 6, or `NXIMPORT_THREADS` from
the environment; `Native.setThreads(int)` overrides both; `n <= 0` = automatic. `Progress.on` is still called on the calling thread, once per MiB.

## Keys

`keys()` reads the user's `prod.keys` (header_key, key_area_key_application/ocean/system_NN, titlekek_NN) and, when a `title.keys` sits beside
it, its title keys; tickets inside an NSP are used first. Nothing is shipped in the APK.

## Firmware font diagnostics (issue #22)

The font scan distinguishes an absent archive from a matching archive that it cannot decrypt. A font title also has a metadata NCA, so only
its RomFS-bearing NCA can establish the font's decryption failure. The scan preserves `key_why` for either required font and reports the missing
key name instead of discarding it behind "the shared font archives were not found". It never substitutes a different generation's key.

Checked with the same local keys: firmware 19.0.1, 20.5.0, 21.2.0 and 22.5.0 import all six fonts. Firmware 23.5.0's font data NCAs require
`key_area_key_application_16`; keys ending at generation `15` reproduce the original 238-NCA failure, now reported with that specific reason.
Retesting with matching generation `16` keys imports all six fonts from 23.5.0 on Linux and Android arm64. The same key set also imports
19.0.1, 20.5.0, 21.2.0 and 22.5.0; the extracted files match the earlier successful imports byte for byte. This does not establish that every
newer-firmware report has the same cause.

The scan now decodes the fonts before writing any installed file. Previously, a readable font could overwrite its installed version before
the other required archive failed to decrypt, leaving a mixture after a rejected import. A required archive that cannot be decoded now leaves
all installed font files untouched.

`font_test` uses invented fonts, NCAs and keys: successful extraction, either required font needing an unavailable generation, success after
adding that made-up generation, keeping both installed fonts unchanged after either missing-generation failure, and truly absent archives. It passes on Linux and Android arm64 (AYN Thor); no real keys or firmware are fixtures.
