//! One score for a game: does it build, does it pass, how clean and how fast is it.
use crate::config::Config;
use crate::project::Project;
use crate::{Context, Outcome, bench, scan};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(clap::Args)]
pub struct Args {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evaluation {
    /// False when it does not build, a test fails, or the game crashes.
    pub valid: bool,
    /// Higher is better. An untouched baseline scores 100.
    pub combined_score: f64,
    /// Flat numbers, as an OpenEvolve evaluator returns them. Includes `combined_score`.
    pub metrics: BTreeMap<String, f64>,
    pub scan: Option<scan::Report>,
    pub bench: Option<bench::Report>,
    /// What moved the score, in plain sentences for the agent.
    pub reasons: Vec<String>,
}

pub fn evaluate(
    _project: &Project,
    _config: &Config,
    _baseline: Option<&Evaluation>,
    _ctx: &Context,
) -> Result<Evaluation> {
    bail!("not built yet")
}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    bail!("not built yet")
}
