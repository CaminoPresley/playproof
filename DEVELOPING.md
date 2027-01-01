# Developing playproof

How playproof itself is built. To use it or add a feature to it, read `AGENTS.md` instead.

playproof gives AI agents one command line that finds problems in a game, measures how it runs, and keeps only the changes that help. We write as little as we can: proven libraries and tools do the work, and we join them together.

## Rules

- Lean on proven, maintained, permissively licensed libraries. Tools with other licences (GPL, commercial) are only ever run as separate programs, never bundled.
- Simple code, plain words, short files. Comments say why, not what.
- stdout holds one result (text, or one JSON value with `--json`). Progress goes to stderr through `ctx.note`.
- Exit codes: 0 good, 1 the answer is no (a rejected change, a failed check), 2 error.
- Never claim what was not measured. A missing tool, a skipped check or a failed parse is listed in the result, never hidden.
- `scan` and `inspect` never run code or commands from the game's folder, so they are safe on a stranger's project. Anything that builds or runs the game happens only in `scan --deep`, `bench`, `throttle`, `score` and `improve`.
- Anything that changes the whole computer (network, GPU clocks) needs `--allow-system-changes`, is written to a journal before it is applied, is undone on exit, and can be undone later with `playproof throttle --reset`.
- Every feature has tests that run without a GPU, admin rights or the internet. Tests that need more skip themselves and say so.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass on Windows, macOS and Linux.

## Parts

| File | Job |
| --- | --- |
| `src/report.rs`, `src/config.rs`, `src/tools.rs` | Shared shapes: findings, `playproof.toml`, running other programs |
| `src/project.rs` | Which engine, which files |
| `src/scan/`, `rules/` | Built-in ast-grep rules, and adapters for other scanners |
| `src/bench/` | Start the game, collect frame times and resource use, replay inputs, compare runs |
| `src/throttle/` | CPU, memory, network, GPU and disk limits, one file per system |
| `src/score.rs` | One score from build, tests, findings and speed |
| `src/improve.rs`, `openevolve/` | The keep-or-undo loop, judged by OpenEvolve's program database |
| `src/inspect.rs` | Compiled games |
| `src/extensions.rs`, `build-extension.*` | Add-ons |
| `src/mcp.rs` | The same commands over MCP; each call runs playproof itself with `--json` |
| `samples/` | Small games with planted bugs, listed in each `expected.json` |

## Shapes other parts depend on

**Scan** (`scan::scan(&Project, &Config, &scan::Options) -> Result<scan::Report>`)

`Report { project, findings: Vec<Finding>, files: usize, skipped: Vec<Skipped { what, why }> }`. `Options::default()` is static: it starts no helper tool that runs project code.

**Bench** (`bench::measure(&bench::Plan, &Context) -> Result<bench::Result>`)

`Plan` comes from `config.bench` plus command-line overrides, and has `limits: throttle::Limits`. `Result { runs: Vec<Run>, summary: Summary, frame_source: String, notes: Vec<String> }`. A `Run` has frame times in milliseconds, CPU, memory, load time and how the game ended (`ok`, `crashed`, `froze`, `exited-early`). `bench::compare(&Result, &Result) -> Comparison` reports a difference only when it is clearly bigger than the variation between runs.

**Throttle** (`throttle::Limits { cpu_percent, cores, memory_mb, network: { lag_ms, loss_percent, kbps }, gpu_mhz, disk_mbps }`)

`throttle::apply(&Limits, Command) -> Result<Running>` starts the game under the limits from its first instruction. Dropping `Running` stops the game and undoes everything. A limit the system cannot apply is an error, never ignored.

**Score** (`score::evaluate(&Project, &Config, baseline: Option<&Evaluation>, ctx) -> Result<Evaluation>`)

`Evaluation { valid, combined_score, metrics, findings, bench, reasons }`. `metrics` is a flat map of numbers with `combined_score`, which is exactly what an OpenEvolve evaluator returns.

**Extensions**: `extensions/<name>/extension.toml` holds `name`, `version`, `api = 1`, `description`, `command = [..]` (from the extension's folder) and `provides = ["scan", "metrics", "command"]`. playproof starts the command, writes one JSON request to stdin (`{"api":1,"action":"scan","project":{..},"args":[..]}`) and reads one JSON reply from stdout (`{"findings":[..],"metrics":{..},"output":..}`). Extensions are loaded only from playproof's own folder, never from the game's folder.

## Release

A commit on `main` titled `vX.Y.Z: ...` is tagged and published by `.github/workflows/release.yml`, on Blacksmith machines.
