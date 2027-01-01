# Extensions

Each folder here adds a feature to playproof without changing playproof. An extension is an ordinary program in any language: playproof starts it, sends one JSON request and reads one JSON reply. Updating playproof never touches these folders.

## Make one

Run these from the folder that holds `build-extension.sh`:

```sh
bin/playproof ext new find-notes                # or --language python, or --language node
# change extensions/find-notes/src/main.rs
./build-extension.sh find-notes                 # Windows: .\build-extension.ps1 find-notes
bin/playproof ext check find-notes              # does it start and answer correctly?
bin/playproof ext run --project /path/to/game find-notes
```

The starter already works: it reports every `FIXME` in a game's source. Rust needs `cargo` and becomes a real program in `bin/`. Build it again after every change. Python and Node extensions are only checked for syntax errors, and need Python or Node to run.

After that, scans that include extensions show its findings with the source `ext:find-notes`. `playproof ext list` shows what is installed and what is not ready.

## extension.toml

```toml
name = "find-notes"                 # the same as the folder
version = "0.1.0"
api = 1                             # the version of the request and reply below
description = "Reports FIXME notes"
command = ["bin/find-notes"]        # program and arguments, from this folder; .exe is added on Windows
provides = ["scan", "command"]      # any of "scan", "metrics" and "command"
timeout = 120                       # seconds one answer may take
```

## The request, on stdin

```json
{"api": 1, "action": "scan", "project": {"root": "/path/to/game", "engine": "unity", "engine_version": "2022.3.5f1"}, "args": []}
```

`action` is one that `provides` lists. `args` is what follows the name in `playproof ext run`. Your program runs in its own folder, so build paths from `project.root`.

## The reply, on stdout

Every field may be left out.

```json
{
  "findings": [{
    "rule": "find-notes-fixme", "category": "bug", "severity": "low",
    "message": "A FIXME note was left in the code.", "help": "Fix it, then delete the note.",
    "file": "Assets/Player.cs", "line": 12, "column": 5, "snippet": "// FIXME: jumps twice"
  }],
  "metrics": {"notes": 1},
  "output": "anything: text or JSON"
}
```

- `category` is `race`, `bug` or `performance`. `severity` is `low`, `medium` or `high`. `file` is inside the project. `rule`, `category`, `severity`, `message` and `file` are required.
- stdout holds only the reply. Print progress and errors to stderr.
- End with exit code 0. On another code, playproof shows the user what you printed to stderr.
- `scan` only reads the game: never run its code, and never change it.

A slow, crashing or chatty extension cannot break a scan: playproof stops it and lists the reason under `skipped`.
