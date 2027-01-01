//! Finds bugs, race risks and slow code in source files.
use crate::config::Config;
use crate::project::Project;
use crate::report::Finding;
use crate::{Context, Outcome};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(clap::Args)]
pub struct Args {}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Also run scanners that build the project, and so run its code.
    pub deep: bool,
    /// Also run the installed extensions that scan.
    pub extensions: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub project: Project,
    pub findings: Vec<Finding>,
    /// How many source files were read.
    pub files: usize,
    /// What was not checked, and why.
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub what: String,
    pub why: String,
}

pub fn scan(_project: &Project, _config: &Config, _options: &Options) -> Result<Report> {
    bail!("not built yet")
}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    bail!("not built yet")
}
