//! Runs a game and measures it.
pub mod frames;
#[cfg(target_os = "macos")]
pub mod frames_macos;

use crate::throttle::Limits;
use crate::{Context, Outcome, config};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {}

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
    /// Share of one core: 250 means two and a half cores.
    pub cpu_percent: f64,
    pub memory_peak_mb: f64,
    /// Steady growth after the warmup. A game that leaks keeps this high.
    pub memory_growth_mb_per_minute: f64,
    pub gpu_percent: Option<f64>,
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
    pub cpu_percent: f64,
    pub memory_peak_mb: f64,
    pub memory_growth_mb_per_minute: f64,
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

pub fn measure(_plan: &Plan, _ctx: &Context) -> Result<Report> {
    bail!("not built yet")
}

pub fn compare(_before: &Report, _after: &Report) -> Vec<Change> {
    vec![]
}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    bail!("not built yet")
}
