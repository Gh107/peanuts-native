# The game lane

> [!NOTE]
> Game profiles and build kits are now managed in [peanuts-kits](https://github.com/davdxpx/peanuts-kits). Open new game kit pull requests and **Kit in progress** claims there. The in-repository game lane below remains for existing profiles tracked here.

A pull request that changes one game's files and nothing else (its folder, its kit notes, and the patches index
`docs_patches.py` writes) is in the game lane, `scripts/game_lane.py`:

- It gets the label `game-lane`, and a comment asks the GitHub accounts named in the game's kit notes to review it. Open it with the game form:
  add `?template=game.md` to the compare page's address. It asks for what no script checks, as what was run: device, OS, drivers, the build
  ID from the log, what was played, frame times and memory.
- The Game rules check runs [the profile rules](profile-rules.md), then for the game `check-profiles.sh`, `kits.py equivalence` and the docs test, after `scripts/tables.py get` has put the large tables the manifests name in the store ([tables.md](tables.md)). A game's own tables in its folder are the ones read.
- Once a day the maintainer runs `python3 scripts/game_lane.py batch`. It lists the open game-lane pull requests, which are green
  (checks passed, no conflict, not a draft, no change requested) and what the others wait for, and prints the commands that land the
  green ones one after another and publish their kits as kit fixes (`release-kits.sh --only`, [Build kits](release-and-kits.md#build-kits)). It merges nothing.
  A change to a `patches.py` lands the same way and reaches players with the next app release, since no kit carries code.
