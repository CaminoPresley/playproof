//! Runs a game and measures it.
mod command;
pub mod frames;
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod frames_linux;
#[cfg(target_os = "macos")]
pub mod frames_macos;
#[cfg(windows)]
mod frames_windows;
pub mod input;
#[cfg(windows)]
mod input_windows;
mod play;
mod stats;
mod usage;

use crate::throttle::{self, Limits};
use crate::{Context, config};
use anyhow::{Result, bail, ensure};
pub use command::{Args, run};
pub use play::command as command_for;
use serde::{Deserialize, Serialize};
pub use stats::compare;
use std::path::PathBuf;

/// One benchmark to run.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The game's folder. `settings.directory` and relative paths start here.
    pub root: PathBuf,
    pub settings: config::Bench,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ending {
    /// Still running when the measurement was over, or ended by itself without an error.
    Ok,
    Crashed,
    /// Stopped drawing or answering.
    Froze,
    /// Ended without an error before there was anything to measure.
    ExitedEarly,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub ending: Ending,
    /// Milliseconds per frame, after the warmup. Empty when no frame source worked.
    pub frame_ms: Vec<f64>,
    /// Seconds from start to the first frame.
    pub load_seconds: Option<f64>,
    /// Share of one core: 250 means two and a half cores. None when the run was too short to tell.
    pub cpu_percent: Option<f64>,
    pub memory_peak_mb: f64,
    /// Steady growth after the warmup. A game that leaks keeps this high.
    pub memory_growth_mb_per_minute: Option<f64>,
    pub gpu_percent: Option<f64>,
    /// How long the game was measured after the warmup. Less than `duration` when it ended by itself.
    #[serde(default)]
    pub measured_seconds: f64,
    /// Every frame since the start, with those of the warmup.
    #[serde(default)]
    pub all_frames: usize,
    /// Who saw the first frame.
    #[serde(default)]
    pub load_source: String,
}

/// The middle value over all runs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Summary {
    pub fps: Option<f64>,
    /// FPS of the slowest 1% of frames.
    pub low_1_percent_fps: Option<f64>,
    pub frame_ms: Option<f64>,
    pub stutters_per_minute: Option<f64>,
    pub load_seconds: Option<f64>,
    pub cpu_percent: Option<f64>,
    pub memory_peak_mb: f64,
    pub memory_growth_mb_per_minute: Option<f64>,
    pub gpu_percent: Option<f64>,
    /// Runs that crashed or froze.
    pub failures: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub runs: Vec<Run>,
    pub summary: Summary,
    /// Where the frame times came from, such as `presentmon`, or `none`.
    pub frame_source: String,
    pub notes: Vec<String>,
}

impl Report {
    /// Two ways to count frames do not give the same numbers, and a game must not gain by changing the way.
    pub fn counted_alike(&self, other: &Self) -> bool {
        self.frame_source == other.frame_source && !self.frame_source.contains(MIXED)
    }

    fn loaded_alike(&self, other: &Self) -> bool {
        let mut seen = self.runs.iter().chain(&other.runs).filter(|run| run.load_seconds.is_some());
        seen.next().is_none_or(|first| seen.all(|run| run.load_source == first.load_source))
    }
}

/// Between the sources of a report whose runs did not all have the same one.
const MIXED: &str = ", ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Better,
    Worse,
    /// No difference bigger than the variation between runs.
    Same,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub metric: String,
    pub before: f64,
    pub after: f64,
    /// Positive is better, whatever the metric.
    pub gain_percent: f64,
    /// The smallest gain that counts as real for these runs.
    pub noise_percent: f64,
    pub verdict: Verdict,
}

/// Plays the game `runs` times and measures each run.
pub fn measure(plan: &Plan, ctx: &Context) -> Result<Report> {
    let settings = &plan.settings;
    ensure!(!settings.command.is_empty(), "there is no game to run: set `command` under [bench] in {}", config::FILE);
    ensure!(settings.runs > 0, "a benchmark needs at least one run");
    // The limits keep a typing mistake from looking like a hang.
    ensure!((0.0..=86_400.0).contains(&settings.warmup), "`warmup` must be a number of seconds");
    ensure!(settings.duration > 0.0 && settings.duration <= 86_400.0, "`duration` must be a number of seconds");
    let recording = match &settings.inputs {
        Some(file) => {
            input::supported()?;
            Some(input::Recording::load(&plan.root.join(file))?)
        }
        None => None,
    };
    let gpu = usage::Gpu::open();
    let (mut runs, mut notes, mut sources, mut others) = (vec![], vec![], vec![], vec![]);
    for number in 1..=settings.runs {
        ctx.note(format!("run {number} of {}", settings.runs));
        let played = play::play(plan, recording.as_ref(), gpu.as_ref())?;
        let all = played.notes.into_iter().chain(played.spoiled.iter().map(|why| format!("left out: {why}")));
        for note in all {
            ctx.note(format!("  {note}"));
            notes.push((number, note));
        }
        if played.spoiled.is_none() {
            runs.push(played.run);
            sources.push(played.source);
            others.push(played.others);
        }
    }
    let mut notes = gather(notes, settings.runs);
    if runs.is_empty() {
        bail!("no run got its inputs: {}", notes.join("; "));
    }
    if gpu.is_none() {
        notes.push("no GPU use: it is read from NVIDIA's driver, which is not here or does not answer".into());
    } else {
        notes.push("GPU use counts every program on the card, not only the game".into());
    }
    if let Some(inputs) = recording.and_then(|recording| recording.events.last().copied())
        && inputs.at < settings.warmup + settings.duration
    {
        notes.push(format!("the recorded inputs end after {:.0} s, before the measurement does", inputs.at));
    }
    sources.sort();
    sources.dedup();
    if sources.len() > 1 {
        notes.push("the runs got their frame times in different ways, which makes them harder to compare".into());
    }
    if plan.limits != Limits::default() {
        notes.push(format!("measured with {}", plan.limits));
        notes.extend(throttle::warnings(&plan.limits));
    }
    notes.extend(stats::disturbance(&others));
    let summary = stats::summarize(&runs);
    notes.extend(summary.fps.and_then(cap));
    Ok(Report { runs, summary, frame_source: sources.join(MIXED), notes })
}

/// The same note from every run is one note.
fn gather(notes: Vec<(usize, String)>, runs: usize) -> Vec<String> {
    let mut gathered: Vec<(String, Vec<usize>)> = vec![];
    for (number, note) in notes {
        match gathered.iter_mut().find(|(known, _)| *known == note) {
            Some((_, numbers)) => numbers.push(number),
            None => gathered.push((note, vec![number])),
        }
    }
    let text = gathered.into_iter().map(|(note, numbers)| {
        let list = numbers.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
        if numbers.len() == runs { note } else { format!("run {list}: {note}") }
    });
    text.collect()
}

/// A frame cap hides every gain, so it is worth a warning.
fn cap(fps: f64) -> Option<String> {
    let caps = [30.0, 60.0, 75.0, 90.0, 120.0, 144.0, 165.0, 240.0];
    let cap = caps.into_iter().find(|cap| (fps - cap).abs() < cap * 0.005)?;
    Some(format!(
        "FPS sits at {cap}, which looks like a frame cap or VSync. It hides speed changes: turn it off to compare"
    ))
}
