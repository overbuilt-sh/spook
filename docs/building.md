# Building quickly

Nothing here compiles all of Spook for one change. Three things made that happen before: tools that wrote source files
(even to put them back), another choice of crates with `-p` for each command, and deleted build files.

## The installed Spook on your Mac

```sh
tools/update-spook                  # main, or the commit or branch you name
tools/update-spook --prepare        # only compile it, once a version is tested: the update then takes about 10 seconds
tools/update-spook --github         # compile nothing, take a finished build of GitHub
tools/update-spook --undo
```

It has a checkout and build files of its own in `~/Library/Caches/spook-update`, and compiles only the crates that
changed and those that use them. It leaves room for others: a low priority, 4 jobs, not on a battery below half, and
it does not start from nothing without `--from-nothing`. Only `--prepare` keeps to the efficiency cores, unless there is
`--now` too. What it installs is marked
`SpookTrial` in `Info.plist`, and the scheduled updater replaces it by the first release that contains it.

These times were measured with the `quick` profile, before `release` was what it builds:

| On an M4 Pro, command to installed app | |
|---|---:|
| already compiled with `--prepare` | 10 s |
| a change in the browser's own interface | 22 s |
| 54 commits that touched 15 crates, on all cores | 96 s |
| from nothing, on all cores | 232 s |
| `--github`, at 1 MB/s | 62 s |

## While developing

On the test machine, in a clone that stays:

```sh
tools/check --at BRANCH             # formatting, clippy, and the tests of what changed since main and of what uses it
tools/check --at BRANCH all         # every test: once, before a merge
tools/build --at BRANCH             # target/quick/spook-browser
tools/build --at BRANCH release NAME
tools/pairs.py ~/speed 4 OLD NEW    # Speedometer, two builds in turns
tools/pictures.sh target/quick/spook-browser FOLDER
```

On a Mac `tools/check` looks at the formatting only, and the others refuse, as somebody works there. `SPOOK_ON_MAC=1`
lets them compile in the background.

- **Never share a target directory between two checkouts**, with `CARGO_TARGET_DIR` for example. Cargo tells crates of a
  workspace apart by their place in it, and changes by the time of files: it takes what was built from the other checkout
  for its own and says nothing.
- `cargo fmt --check`, not `cargo fmt` and then `git checkout`: a file that was written counts as changed.
- For one crate, `cargo check -p spook-css` is fine. For more, `--workspace` compiles less than several `-p`, since cargo
  picks the features of dependencies anew for each choice of crates.

## Colors, spacing and layout of the interface

The style sheets are files in `apps/browser/src/ui/styles`. In a program that was built with

```sh
tools/build --live                  # or cargo build --profile quick -p spook-browser --features live-styles
```

saving one of them changes the open windows at once, with nothing to compile. That program only works beside its source.
All others contain the sheets, and `bundle.sh` refuses to make an app of one that does not. The colors that are drawn
around the pages are in `theme.rs` too, and a test compares them.

## Profiles

| | for | |
|---|---|---|
| `quick` | trying a change | as a release, but incremental and without optimization across crates |
| `timing` | comparing two commits, profiling | the same, not incremental, with line numbers |
| `release` | what users get, `update-spook`, WPT, published numbers | thin LTO, one codegen unit |

What `quick` saves in building it costs in speed: Speedometer takes about 1.3 times as long as with `release` (4 pairs on
Linux, 1.14 to 1.54 by test). So it is for trying changes, and says nothing about how fast Spook is.

Optimizing the whole program at once dominates a release after a small change. These other settings were tried, on Linux
with 4 cores and 4 jobs. Speedometer has 4 pairs each, and more is slower:

| | from nothing | interface | engine | `spook-css` | Speedometer |
|---|---:|---:|---:|---:|---:|
| thin LTO, 1 unit: `release` | 564 s | 209 s | 214 s | 317 s | 1 |
| thin LTO, 16 units | 504 s | 184 s | 210 s | 266 s | 1.06 |
| the same, incremental | 544 s | 199 s | 202 s | 243 s | |
| no LTO, 1 unit | 517 s | 68 s | 128 s | 286 s | 1.03 |

None of them loses nothing, so `release` stays as it is.

## A Mac app from GitHub

`gh workflow run mac-app.yml --ref BRANCH -f trial=true [-f commit=COMMIT]` builds only the app, on Apple silicon. Its
artifact is called `spook-trial-COMMIT`, not `spook-mac-COMMIT`, so that nobody takes it for a release.

## Room

`tools/clean` shows what Spook's tools take on a Mac, and `tools/clean --remove` removes what is left over.
