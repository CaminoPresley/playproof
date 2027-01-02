//! The `playproof bench` command.
use super::play::Game;
use super::{Change, Ending, Plan, Report, Verdict, compare, input, measure, stats};
use crate::config::{self, Config};
use crate::throttle::{LimitArgs, Limits};
use crate::{Context, Outcome, tools};
use anyhow::{Context as _, Result, bail, ensure};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Run a game several times and measure frame times, CPU, memory, GPU, load time, crashes and freezes.
///
/// For frame times from any engine, let the game open the file named in the PLAYPROOF_FRAMES environment variable
/// and write one line per frame: the real milliseconds since the frame before. Flush after each line. Without that,
/// playproof asks PresentMon (Windows) or MangoHud (Linux).
///
/// Exit code 1 means that a run crashed or froze, or that --compare found the game slower.
#[derive(clap::Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Args {
    #[command(flatten)]
    game: Box<GameArgs>,
    /// How often to run it
    #[arg(long)]
    runs: Option<usize>,
    /// Seconds to skip while the game loads
    #[arg(long, value_name = "SECONDS")]
    warmup: Option<f64>,
    /// Seconds to measure in each run
    #[arg(long, value_name = "SECONDS")]
    duration: Option<f64>,
    /// Replay this input recording in every run (made with `playproof bench record`)
    #[arg(long, value_name = "FILE")]
    inputs: Option<PathBuf>,
    #[command(flatten)]
    limits: LimitArgs,
    /// Write the full report, with every frame, to this file
    #[arg(long, value_name = "FILE")]
    save: Option<PathBuf>,
    /// Say whether the game got faster or slower since this saved report
    #[arg(long, value_name = "FILE")]
    compare: Option<PathBuf>,
    #[command(subcommand)]
    action: Option<Box<Action>>,
}

#[derive(clap::Args)]
struct GameArgs {
    /// The game's folder, with its playproof.toml, or a compiled game itself
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Do not run the project's build command first
    #[arg(long)]
    no_build: bool,
    /// The program that starts the game, with its arguments, instead of the one in playproof.toml
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Play the game once while playproof records your keyboard and mouse, for `bench --inputs`.
    ///
    /// Inputs are recorded only while the game's own window is in front, until the game ends. Everything you type
    /// in the game is saved, so type no passwords there. Game controllers are not recorded. Windows only.
    Record {
        #[command(flatten)]
        game: GameArgs,
        /// Where to write the recording
        #[arg(long, short, value_name = "FILE", default_value = "inputs.json")]
        output: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Answer {
    Faster,
    Slower,
    /// FPS went one way and the 1% lows the other.
    Mixed,
    /// No difference in speed bigger than the variation between runs.
    Same,
    /// One of the two reports has no frame times, or only one run.
    Unknown,
}

#[derive(Serialize)]
struct Comparison {
    answer: Answer,
    changes: Vec<Change>,
}

/// What is printed. The frames themselves are only in the saved file: a hundred thousand numbers help nobody.
#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    report: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    comparison: Option<Comparison>,
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    if let Some(Action::Record { game, output }) = args.action.as_deref() {
        return record(game, output, ctx);
    }
    // Read first, so a wrong file name is found before minutes of benchmarks.
    let before = args.compare.as_deref().map(load).transpose()?;
    let mut plan = plan(&args.game, ctx)?;
    plan.limits = args.limits.limits();
    let settings = &mut plan.settings;
    settings.runs = args.runs.unwrap_or(settings.runs);
    settings.warmup = args.warmup.unwrap_or(settings.warmup);
    settings.duration = args.duration.unwrap_or(settings.duration);
    if let Some(inputs) = args.inputs {
        settings.inputs = Some(std::path::absolute(inputs)?.to_string_lossy().into_owned());
    }
    let report = measure(&plan, ctx)?;
    if let Some(path) = &args.save {
        let text = serde_json::to_string(&report)?;
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    let comparison = before.map(|before| {
        let changes = compare(&before, &report);
        Comparison { answer: answer(&before, &report, &changes), changes }
    });
    let bad = report.runs.iter().any(stats::failed)
        || report.runs.iter().all(|run| run.ending != Ending::Ok)
        || comparison.as_ref().is_some_and(|comparison| comparison.answer == Answer::Slower);
    let shown = Shown { report: without_frames(&report)?, comparison };
    ctx.print(&shown, |shown| text(&report, shown.comparison.as_ref()))?;
    Ok(if bad { Outcome::Bad } else { Outcome::Good })
}

fn load(path: &Path) -> Result<Report> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("{} is not a report from `bench --save`", path.display()))
}

/// Settles what to run, and builds it when the project says how.
fn plan(game: &GameArgs, ctx: &Context) -> Result<Plan> {
    let path = &game.path;
    // A compiled game: a program, or a macOS .app folder.
    if let Some(program) = compiled(path)? {
        ensure!(game.command.is_empty(), "give either a compiled game or a command after --, not both");
        let root = program.parent().unwrap_or(Path::new(".")).to_path_buf();
        let command = vec![program.to_string_lossy().into_owned()];
        let settings = config::Bench { command, ..Config::load(&root)?.bench };
        return Ok(Plan { root, settings, limits: Limits::default() });
    }
    ensure!(path.is_dir(), "{} does not exist", path.display());
    let config = Config::load(path)?;
    let mut settings = config.bench;
    if !game.command.is_empty() {
        settings.command = game.command.clone();
    }
    if settings.command.is_empty() {
        bail!(
            "playproof does not know how to start this game. Add it after --, such as \
             `playproof bench -- godot --path .` or `-- cargo run --release`, or set `command` under [bench] in {}",
            config::FILE
        );
    }
    if let Some(build) = config.commands.build.filter(|_| !game.no_build) {
        ctx.note(format!("building: {build}"));
        let limit = Duration::from_secs(config.commands.timeout.unwrap_or(1800));
        let output = tools::capture(shell(&build).current_dir(path), limit)?;
        if !output.success() {
            let why = if output.status.is_some() { "failed" } else { "ran out of time" };
            bail!("the build {why}:\n{}", end_of(&format!("{}\n{}", output.stdout, output.stderr)));
        }
    }
    Ok(Plan { root: path.clone(), settings, limits: Limits::default() })
}

fn compiled(path: &Path) -> Result<Option<PathBuf>> {
    if path.is_file() {
        return Ok(Some(std::path::absolute(path)?));
    }
    let programs = path.join("Contents").join("MacOS");
    if path.extension().is_none_or(|kind| kind != "app") || !programs.is_dir() {
        return Ok(None);
    }
    // The game carries the name of its .app. Renamed ones hold a single program.
    let named = programs.join(path.file_stem().unwrap_or_default());
    let mut all = std::fs::read_dir(&programs)?.flatten().map(|entry| entry.path()).filter(|path| path.is_file());
    let program = if named.is_file() { Some(named) } else { all.next().filter(|_| all.next().is_none()) };
    let program =
        program.with_context(|| format!("cannot tell which program in {} is the game", programs.display()))?;
    Ok(Some(std::path::absolute(program)?))
}

#[cfg(windows)]
fn shell(line: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new("cmd");
    // Raw, because cmd reads quotes its own way. The outer pair is taken off by /S.
    command.args(["/D", "/S", "/C"]).raw_arg(format!("\"{line}\""));
    command
}

#[cfg(not(windows))]
fn shell(line: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", line]);
    command
}

fn end_of(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

fn record(game: &GameArgs, output: &Path, ctx: &Context) -> Result<Outcome> {
    input::supported()?;
    let plan = plan(game, ctx)?;
    ctx.note("RECORDING your keyboard and mouse, only while the game's own window is in front.");
    ctx.note("Everything you type in the game is saved, so type no passwords there. Close the game to stop.");
    let folder = tempfile::tempdir()?;
    let mut game = Game::start(&plan, folder.path(), |_| Ok(()))?;
    let recording = input::record(&mut game);
    game.stop();
    let recording = recording?;
    ctx.note("Recording has stopped.");
    ensure!(!recording.events.is_empty(), "nothing was recorded: the game's window got no inputs while in front");
    recording.save(output)?;
    let seconds = recording.events.last().map_or(0.0, |event| event.at);
    let result = serde_json::json!({ "file": output, "events": recording.events.len(), "seconds": seconds });
    ctx.print(&result, |_| {
        let (count, file) = (recording.events.len(), output.display());
        format!("{count} inputs over {seconds:.0} s are in {file}. Replay them with `playproof bench --inputs {file}`.")
    })?;
    Ok(Outcome::Good)
}

fn answer(before: &Report, after: &Report, changes: &[Change]) -> Answer {
    let speed = |name: &str| changes.iter().find(|change| change.metric == name).map(|change| change.verdict);
    let measured = |report: &Report| report.runs.iter().filter(|run| stats::fps(run).is_some()).count();
    if measured(before) < 2 || measured(after) < 2 || before.frame_source != after.frame_source {
        return Answer::Unknown;
    }
    let verdicts = [speed("fps"), speed("low_1_percent_fps")];
    match (verdicts.contains(&Some(Verdict::Better)), verdicts.contains(&Some(Verdict::Worse))) {
        (true, true) => Answer::Mixed,
        (true, false) => Answer::Faster,
        (false, true) => Answer::Slower,
        (false, false) => Answer::Same,
    }
}

fn without_frames(report: &Report) -> Result<serde_json::Value> {
    let mut value = serde_json::to_value(report)?;
    for (shown, run) in value["runs"].as_array_mut().into_iter().flatten().zip(&report.runs) {
        let Some(shown) = shown.as_object_mut() else { continue };
        shown.remove("frame_ms");
        shown.insert("frames".into(), run.frame_ms.len().into());
        shown.insert("fps".into(), stats::fps(run).into());
        shown.insert("low_1_percent_fps".into(), stats::low_1_percent(run).into());
        shown.insert("stutters_per_minute".into(), stats::stutters_per_minute(run).into());
    }
    Ok(value)
}

fn text(report: &Report, comparison: Option<&Comparison>) -> String {
    let (sum, mut out) = (&report.summary, String::new());
    let lines = [
        ("FPS", sum.fps, ""),
        ("1% low FPS", sum.low_1_percent_fps, ""),
        ("frame time", sum.frame_ms, " ms"),
        ("stutters", sum.stutters_per_minute, " per minute"),
        ("load time", sum.load_seconds, " s"),
        ("CPU", sum.cpu_percent, "% of one core"),
        ("memory peak", Some(sum.memory_peak_mb), " MB"),
        ("memory growth", sum.memory_growth_mb_per_minute, " MB per minute"),
        ("GPU", sum.gpu_percent, "%"),
    ];
    let _ = writeln!(out, "{} runs, frame times from: {}", report.runs.len(), report.frame_source);
    for (name, value, unit) in lines {
        let value = value.map_or("not measured".into(), |value| format!("{}{unit}", short(value)));
        let _ = writeln!(out, "  {name:<14} {value}");
    }
    let _ = writeln!(out, "  {:<14} {} of {} runs", "crash, freeze", sum.failures, report.runs.len());
    for note in &report.notes {
        let _ = writeln!(out, "note: {note}");
    }
    let Some(comparison) = comparison else { return out };
    let answer = match comparison.answer {
        Answer::Faster => "really faster",
        Answer::Slower => "really slower",
        Answer::Mixed => "FPS and 1% lows moved in opposite directions",
        Answer::Same => "no real difference in speed: what there is can be normal variation",
        Answer::Unknown => "cannot say: both reports need frame times from at least two runs, taken in the same way",
    };
    let _ = writeln!(out, "\nCompared with the saved report: {answer}");
    for change in &comparison.changes {
        let verdict = match change.verdict {
            Verdict::Better => "better",
            Verdict::Worse => "WORSE",
            Verdict::Same => "same",
        };
        let (before, after) = (short(change.before), short(change.after));
        let _ = writeln!(
            out,
            "  {:<28} {before:>9} -> {after:<9} gain {:>+7.1}%, noise {:>6.1}%  {verdict}",
            change.metric, change.gain_percent, change.noise_percent
        );
    }
    out
}

/// Three digits that matter are enough for reading.
fn short(value: f64) -> String {
    let places = if value.abs() >= 100.0 { 0 } else { usize::from(value.abs() < 10.0) + 1 };
    let text = format!("{value:.places$}");
    if text.trim_matches(['-', '0', '.']).is_empty() { "0".into() } else { text }
}
