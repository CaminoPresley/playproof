# playproof

Finds bugs, race conditions and slow spots in games, measures how a game really runs, and keeps only the changes that make it better. Made for AI agents, and just as usable by hand.

playproof is one Rust program that joins proven open-source tools: [ast-grep](https://ast-grep.github.io) reads the code, [PresentMon](https://github.com/GameTechDev/PresentMon), [MangoHud](https://github.com/flightlessmango/MangoHud) and Metal's HUD time the frames, and [OpenEvolve](https://github.com/algorithmicsuperintelligence/openevolve) judges whether a change was an improvement.

## Install

Windows (PowerShell):

```powershell
irm https://github.com/CaminoPresley/playproof/releases/latest/download/install.ps1 | iex
```

macOS and Linux:

```sh
curl -fsSL https://github.com/CaminoPresley/playproof/releases/latest/download/install.sh | sh
```

This makes the folder `~/playproof` with the program in `bin/`. Run it again to update: your extensions stay. Then tell your agent: **read ~/playproof/AGENTS.md**. To offer playproof as an MCP server instead, let your agent start `~/playproof/bin/playproof mcp`.

## What it does

```sh
playproof scan path/to/game                             # bugs, race risks and slow code
playproof bench path/to/game.exe                        # FPS, stutters, load time, CPU, memory, crashes
playproof throttle --profile low-end-pc -- ./game       # how it runs on a weaker computer or a bad network
playproof throttle --shake -- ./game                    # bring out hidden race conditions
playproof inspect path/to/compiled-game                 # the engine, and what code can be recovered
playproof improve start                                 # then change something, and:
playproof improve check -m "pool the bullets"           # keep it if the game got better, undo it if not
```

| | |
| --- | --- |
| **Engines** | Unity, Unreal, Godot, GameMaker, Roblox, Bevy, MonoGame, LÖVE, web games, and your own in C, C++, C#, Rust, JavaScript, TypeScript or Lua |
| **Compiled games** | Names the engine of most games. Recovers code of Unity (Mono; only names from IL2CPP), MonoGame, Godot, LÖVE, Electron and NW.js games. Never works around encryption, DRM or anti-cheat |
| **Limits** | CPU, cores, memory, network, NVIDIA clock speed and disk speed, as far as each system can: macOS cannot limit cores, and disk limits are for Linux |
| **Your own features** | Any program in any language, added next to playproof without changing it: see [extensions](extensions/README.md) |

## Good to know

- **It says what it did not do.** Helper tools are optional. What was not checked is listed with the result. `playproof doctor` shows the helpers and installs some of them.
- **No finding is no proof.** The built-in rules look for known mistakes in game code. On small test games with planted bugs they found about nine in ten; a real game has bugs nobody has a rule for.
- **Frame times** need administrator rights on Windows, or membership of the group "Performance Log Users". Recording and replaying a player's inputs works on Windows only. GPU use is read from NVIDIA cards only.
- **`scan` and `inspect` never run the game's code.** `scan --deep`, `bench`, `throttle`, `score` and `improve` do, with your rights.
- **Limits that change the whole computer** (GPU clocks, and the network on Windows and macOS) need `--allow-system-changes`. They are undone afterwards, and `playproof throttle --reset` undoes what a crash left behind.
- Use it on games you own or may test.

[How the judging works](openevolve/README.md) · [Developing playproof](DEVELOPING.md) · [Apache License 2.0](LICENSE)
