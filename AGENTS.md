# playproof, for AI agents

playproof finds bugs, race conditions and slow spots in games, measures how a game really runs, and keeps only the changes that make it better. It works on games you own or may test.

Run `bin/playproof` (`bin\playproof.exe` on Windows). Add `--json` to any command for machine-readable output. Exit codes: 0 good, 1 the answer is no (such as a rejected change), 2 error.

## Use it

| You want to | Run |
| --- | --- |
| See which helper tools are missing | `playproof doctor`, then `playproof doctor --install <tool>` |
| Find problems in source code | `playproof scan <game>` |
| Measure FPS, stutters, memory, crashes | `playproof bench` in the game's folder, or `playproof bench -- <program> [args]` |
| Compare two versions | `playproof bench --save before.json`, change, `playproof bench --compare before.json` |
| Simulate a weaker PC or a bad network | `playproof throttle --profile low-end-pc -- <program>` |
| Find the breaking point | `playproof throttle --squeeze cpu -- <program>` |
| Bring out hidden race conditions | `playproof throttle --shake -- <program>` |
| Look inside a compiled game | `playproof inspect <folder>` |

`scan` and `inspect` never run the game's code. The others do. Every result lists what was not checked or measured: tell your user, and do not call that part fine.

Ask your user before `--allow-system-changes` (it slows the whole computer's network or GPU until the run ends) and before `bench record` (it records their keyboard and mouse in the game). `playproof throttle --reset` undoes limits that a crash left behind.

## Improve a game

1. Put a `playproof.toml` in the game's folder:

   ```toml
   [commands]
   build = "cargo build --release"
   test = "cargo test"

   [bench]
   command = ["target/release/game", "--benchmark"]
   ```

2. `playproof improve start` scores the game as it is now. It needs a clean git tree and works on its own branch.
3. Make one change. Then run `playproof improve check -m "what you changed"`.
4. `check` can take minutes: it builds, tests, scans and plays the game several times. Exit code 0: it was better and is kept. Exit code 1: it was undone, and the output says why. Read that before the next try.
5. Repeat. `playproof improve status` shows the best score and ideas worth another look. `playproof improve stop` ends it.

OpenEvolve keeps the history and ranks the attempts; this needs [uv](https://docs.astral.sh/uv/). Fix causes: hiding a warning, changing a test, or removing a feature or the only call to it does not raise the score.

**Frame times.** PresentMon (Windows), MangoHud (Linux) and Metal's HUD (macOS) measure most games from outside. On Windows this needs an administrator terminal, or a user in the group "Performance Log Users". If none works, let the game write its own: when the environment variable `PLAYPROOF_FRAMES` is set, append one line per frame to that file, the milliseconds since the previous frame.

## Add a feature

Never edit playproof's own files: an update replaces them. Your additions live in `extensions/`, which updates leave alone.

1. `playproof ext new <name>` makes `extensions/<name>/` with a working starter in Rust (`--language python` or `node` for a script).
2. Write your feature there. playproof starts your program, writes one JSON request to its stdin, and reads one JSON answer from its stdout:

   ```json
   {"api": 1, "action": "scan", "project": {"root": "/path/to/game", "engine": "unity"}, "args": []}
   {"findings": [], "metrics": {}, "output": "anything you want to show"}
   ```

   `provides` in `extension.toml` lists the actions it answers: `scan` (its findings join every `playproof scan`), `metrics`, or `command` (only when called by name).
3. `./build-extension.sh <name>` (Windows: `.\build-extension.ps1 <name>`) compiles it to a binary that playproof calls. This needs Rust from https://rustup.rs; scripts need no build.
4. `playproof ext check <name>` tests it, and `playproof ext run <name> [args]` uses it.

`src/` holds playproof's source, for reading. `src/report.rs` shows every field of a finding.
