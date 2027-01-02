# OpenEvolve in playproof

[OpenEvolve](https://github.com/algorithmicsuperintelligence/openevolve) is an open-source version of AlphaEvolve. playproof uses it in two ways, and never changes or copies it.

## 1. As the judge of `playproof improve`

```
playproof improve start
# change something
playproof improve check -m "pool the bullets"
```

`check` builds, tests, scans and measures the game. The result goes into OpenEvolve's `ProgramDatabase` (package `openevolve==0.4.3`, started by `judge.py` through [uv](https://docs.astral.sh/uv/)). **The change is kept only when OpenEvolve then names it the best version so far.** Otherwise it is undone.

No LLM and no key are used. Only `improve start` may use the network, to download the package once. `check` runs uv with `--offline`. Your build, test and game commands can still use the network themselves, and so does Semgrep if you installed it: it fetches its rules for every scan, and they can change in between.

OpenEvolve keeps the best attempt of each kind, not only the winner. The kinds are `problems` (points for findings), `speed` and `changed_lines`. So `improve status` can name undone attempts that were better at something, and `improve show <n> --restore` brings one back on top of the best version.

### The score

The start scores 100. Every later version is compared with the best one before it:

- Findings become points: low 1, medium 3, high 10. Each of bugs, races and performance gives the ratio `(10 + points before) / (10 + points after)`.
- Speed is a ratio of the measurements, mostly FPS and the slowest 1% of frames. A difference inside the noise counts as zero. When speed alone decides, the best version is measured again right then, so a busy computer does not decide.
- The ratios are combined as a geometric mean, with the weights from `[score]` in `playproof.toml`.

These fail at once, whatever the score: it does not build, a test fails, fewer tests pass than before, the game crashes, freezes or closes early more often than before, it plays for a shorter time, or a protected file changed.

What could not be judged, such as speed without a `[bench]` command, is listed with every result.

### What it does against shortcuts

- Tests, `playproof.toml`, scanner settings, `.gitignore`, and the files that say what the build and test commands do (scripts, `package.json`, `Cargo.toml`, `Makefile` and the like) may not change. Add your own with `[improve] protect`. Changed extensions stop the loop.
- Comments that silence a scanner (`ast-grep-ignore`, `NOLINT`, `noqa`, `#pragma warning disable`, `allow(..)` and more) do not remove a finding from the score.
- Functions, types, scenes, scene objects and assets that vanish or end up empty without a replacement, and functions that nothing calls any more, are named and lower the score, whatever else got better. Their findings still count.
- Findings also still count when their file only got out of the scanner's sight: too big, moved to a library folder, or named like a test.
- Frame times measured from outside win over the ones a game writes itself. Two versions measured in different ways are not compared.
- The same rejected change is not measured twice.

**This stops shortcuts, not a determined attacker.** The game's code runs during the judging, with your rights. Code that detects the benchmark, game logic made simpler without deleting a function, a weaker helper inside a test module, or an edit of `.git/playproof` itself can still fool it. Names and replacements are matched by rules of thumb, so a real refactor is sometimes called a loss. Look at the kept changes before you merge them.

### Your files

- `start` wants everything committed, and works on a new branch `playproof/improve-<n>`.
- Every attempt is saved as a commit under `refs/playproof/attempts/` before it is judged, with new files too.
- When files change or appear while a check runs, nothing is judged and your files stay as they are. If your build makes files that git sees, build once before the check.
- What was staged when files are put back is saved under `refs/playproof/staged/`.
- Files that git ignores are never touched, and so never undone.
- The loop's own notes are in `.git/playproof`.
- `stop` changes no files. It tells you how to merge the branch.

## 2. OpenEvolve itself, on one file of a game

`evaluator.py` is a normal OpenEvolve evaluator. Here OpenEvolve writes the changes with an LLM of your choice, so this does need a model. Put that in `config.yaml` first.

```
export PLAYPROOF_GAME=/path/to/game          # with playproof.toml
export PLAYPROOF_FILE=src/Player.cs
uv run --with openevolve==0.4.3 openevolve-run "$PLAYPROOF_GAME/$PLAYPROOF_FILE" openevolve/evaluator.py --config openevolve/config.yaml
```

Your game is not changed: versions are tried in a temporary copy, and the best one is in OpenEvolve's output folder. `playproof` must be on `PATH`, or `PLAYPROOF` must hold its full path.
