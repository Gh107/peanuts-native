# packer

The tools that prepare a game before it runs, mostly Python. They rewrite the game's code so its system calls reach the host
(`patch_nso.py`), find every shader in the game's files (the split, `shader_split.py`) and translate them for Vulkan (the shader
chain). The same files run on a computer and, packed into the app's `tools.zip` by `app/build.gradle`, on the phone.

| Files or folder | What it is |
|---|---|
| `patch_nso.py`, `nso*.py`, `sdk_patches.py`, `sdk_patches.tsv`, `rewrite_*.py` | the code rewriter and the SDK's cuts as data |
| `shader_split.py`, `shader_readers.py`, `split_pool.py`, `romfs*.py`, `uepak.py`, `cpk.py` and the other archive readers | the split: every shader in the game's files |
| `dmsh_*.py`, `vk_android_*.py`, `tool_lock.py`, `dmsh_chain.lock`, `*_same.tsv` | the shader chain: the translator's jobs, the Vulkan library, the chain versions |
| `nsp.py`, `nup*.py`, `cnmt.py`, `nacp.py`, `nso.py` | game file formats |
| `docs_*.py`, `env_switches.py`, `advanced_*.py`, `log_digest.py`, `log_*.tsv`, `errors.tsv` | the generated docs and switch tables, and the log digest |
| [formats/](formats/README.md) | the split's archive readers, one `ssr_<name>.py` per format |
| `dmsh_xlate/`, `dmsh_xlate_bin/`, `dmsh_xlate_android/` | the translator's C# source, its build for computers, and its build for the phone |
| `android/` | the packer's C core on the phone (`dm_pack.c`) and its `build.sh` |
| `spirv_cross_bin/`, `vk_android_spv_native/`, `rwspin_native/` | a pinned SPIR-V tool and two small native helpers |
| `rewriter_equiv/` | earlier rewriter files of identical output, so packs made with them keep their key |
| `fuzz/` | fuzz harnesses and seeds for the file readers |
| `tests/` | the tool tests, the launcher's tests (`test_android_*.py`, most of them compile and run its Java) and the docs check (`test_docs.py`) |

## When you touch it

A wrong picture whose cause is the translation, a game whose shaders are not found, a new archive format
([formats/](formats/README.md)), the rewriter, the packs' formats. A tool a person runs goes in `scripts/`, a hand-run
diagnostic in `tools/` ([AGENTS.md, Rules](../AGENTS.md#rules)).

## Rules

- **The shader chain is one chain.** A change to a file of `FILES` in `dmsh_chain.py` or `VK_FILES` in `vk_android_build.py`
  makes every phone translate every game again, unless a `*_same.tsv` row proves the output identical. Follow
  [shader-chain.md](../peanuts-docs/development/shader-chain.md) and check `python3 packer/vk_android_build.py --digest` before
  and after. A pull request never changes `dmsh_chain.lock` or the chain headers.
- **The rewriter key is a byte hash** of the rewriter and the patch files. An edit that leaves the output the same adds its
  `rewriter_equiv/` copy; one that changes it says "Rewrite output: changes" in the pull request
  ([ARCHITECTURE.md, Rules](../peanuts-docs/project/ARCHITECTURE.md#rules), P4).
  The key does not know the Rust rewriter (`crates/rewriter`), which most phones rewrite with: a rule is changed in both, and a fix of the Rust one's
  output alone needs its question in `crates/rewriter/src/stale.rs`, or finished packs keep the old code.
- **The split's scan digest** covers `shader_split.py` and every module it imports from this folder, `formats/`, `games/` and
  `engine/peanuts/`: after a change to one, a phone's next build of a game keeps no scan results from earlier builds
  (`engine/peanuts/reuse/split_reuse.py`) and scans every file again.
- **Most files here reach every game and every phone** through `tools.zip`, and `pr_ready.py` reports a change to them as
  every-game scope and asks for the games you ran it on (not the docs, log, switch-table, `check_*` and `scene_res.py` tools,
  `tests/`, `fuzz/`, `rewriter_equiv/`, or the split readers, which it checks on their own). Per-build cuts go in `sdk_patches.tsv` or the game's profile, never as a title ID in a tool.
- **Never in the same pull request as a profile change** ([CONTRIBUTING.md, The profile rules](../CONTRIBUTING.md#the-profile-rules));
  a maintainer's migration is the one exception ([CONTRIBUTING.md, Migrations](../CONTRIBUTING.md#migrations)).
- Do not rename or move files here without checking every caller: Peanuts Native Builder copies `packer/` and `scripts/` whole
  and calls some files by path.

## Tests

```sh
DM_GAME=<title ID> python3 -m unittest discover -s packer/tests
python3 -m unittest packer/tests/test_docs.py        # docs only
```

CI runs these through `scripts/pr_checks.sh`, which holds against a pull request only the failures its merge-base does not have.
A parser change can run its fuzz harness locally: `packer/fuzz/fuzz_<parser>.py --time 300`. Which tests go where:
[tests/README.md](../tests/README.md).
