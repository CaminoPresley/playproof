//! `playproof.toml`, in the game's folder. Every part is optional.
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FILE: &str = "playproof.toml";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub project: Project,
    pub commands: Commands,
    pub bench: Bench,
    pub score: Score,
    pub improve: Improve,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    /// Overrides the detected engine.
    pub engine: Option<String>,
    /// Globs to leave out of scans, on top of .gitignore and known library folders.
    pub exclude: Vec<String>,
}

/// Shell commands, run in the game's folder. `scan` never runs them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Commands {
    pub build: Option<String>,
    pub test: Option<String>,
    /// Seconds each may take.
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bench {
    /// Program and arguments. Empty: no benchmark.
    pub command: Vec<String>,
    /// Folder to run it in, from the game's folder.
    pub directory: Option<String>,
    /// Seconds to skip while the game loads.
    pub warmup: f64,
    /// Seconds to measure.
    pub duration: f64,
    pub runs: usize,
    pub target_fps: f64,
    /// An input recording to replay in every run.
    pub inputs: Option<String>,
}

impl Default for Bench {
    fn default() -> Self {
        Self { command: vec![], directory: None, warmup: 5.0, duration: 20.0, runs: 5, target_fps: 60.0, inputs: None }
    }
}

/// How much each part counts. Only the ratio between them matters.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Score {
    pub bugs: f64,
    pub races: f64,
    pub performance: f64,
}

impl Default for Score {
    fn default() -> Self {
        Self { bugs: 1.0, races: 1.0, performance: 1.0 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Improve {
    /// More globs an attempt may not change, on top of tests and scoring files.
    pub protect: Vec<String>,
}

impl Config {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(FILE);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
    }
}
