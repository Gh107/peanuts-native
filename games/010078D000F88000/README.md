# DRAGON BALL XENOVERSE 2 (`010078D000F88000`)
<!-- games table row: sdk=10.4.1 | engine=Dimps (Havok, CRI middleware) -->

Version 1.27.00, SDK 10.4.1, NVN, with Havok and CRI middleware (CRIWARE). Modules `main`, `subsdk0` (GLSLC, Nintendo's shader compiler),
`subsdk1` (the movie library, NintendoSDK_movie) and `sdk`.

## Status

Not played yet: no device has run this profile. It needs an app that reads EMZ files. Peanuts Native `dev` a046ee3ef does not, and with these
tables its build stops, because 4,051 of the 8,014 shaders are not found (Shaders).

## Tested on

- No phone.
- On a Windows PC, with Peanuts Native `dev` a046ee3ef: the rewriter finished the four modules with no `[RED]` line.
- On the same PC, with a046ee3ef and a local EMZ reader added to its `packer/shader_split.py`: the full pack
  (`scripts/pack_android.py`) finished. All 8,014 shaders translated: 11,495 SPIR-V modules, every one valid for
  `spirv-val --target-env vulkan1.3`, in a library of 67.6 MB.

## Builds

1.27.00, `main` build `0aacee913887baa0ae9996e5e504f9c5`. No other version is registered or was looked at. The dump was already merged with its
update and does not name the update's number: `v2686976` in `game.tsv` is the next one after 1.26.01 (`v2621440`), not read from the game.

## Files

- RomFS: 14 CRI CPK archives, 16.0 GB. `data.cpk` (75,532 files) and `data2.cpk` (73,667 files, the `romfs_marker`) hold the game's data, the
  others movies, music and small patches.

## Shaders

- 8,014 shaders: 6,204 pixel, 1,802 vertex and 8 compute. 3,963 are in `main`, and 4,051 are first found in EMZ files under `data/adam_shader`
  in `data.cpk` and `data2.cpk`.
- **EMZ** is Dimps' compressed file: `#EMZ`, the CRC32 and the length of the data, the offset of the stream (0x10), then one raw deflate stream.
  The data of the ten shader files is an `#EMB` archive of BNSH files. All 13 EMZ files of the dump decompress to the length and CRC32 their
  headers name.
- Without an EMZ reader the full split finds the 3,963 shaders of `main` only, 284 vertex shaders among them. A kit with those tables would build,
  with half of the game's shaders missing, so this kit has the whole tables and the build stops instead.
- The full split took 913 s and the targeted split (`DM_SPLIT_TARGETED=1`, 10 entries of the two archives) 7 s. Their `shader_map.tsv`,
  `shader_facts.tsv`, `shader_pairs.tsv` and `pso_pairs.tsv` match byte for byte.
- The add-ons were not part of the split. No file in their CPK archives is an EMZ file or has "shader" in its name; their CRILAYLA files were not
  decoded.

## Memory

`mem_reserve` and `mem_alias` are the survey's guess, a heap region of 3,328 MB; `mem_stack` and `app_pool` are the defaults. `sys_resource` and
`address_space` are what the NPDM declares.

## Graphics

`depth_mode zero`: `main` calls `nvnDeviceSetDepthMode` with near = 0 (`main+0x10d90a4`).

## Open

- Everything on a device: boot, play, frame rate, memory peak, saves, sound, movies, online functions, on Turnip and on Qualcomm's own driver.
- The EMZ reader in the app, and the lowest app version this kit works with (`min_app` is the catalog's 0.2.3).
- The frame rate: no key is set, so the game paces itself.
- The 79 add-ons of the dump in play.
- The update's number (Builds).
- The `.pnk` itself, imported and built on a phone.
- No smoke route (`smoke.tsv`): it needs a device run.
