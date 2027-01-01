//! Runs a game on simulated weaker hardware or a bad network.
#[cfg(target_os = "macos")]
pub mod macos;

use crate::{Context, Outcome};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::process::{Child, Command};

#[derive(clap::Args)]
pub struct Args {}

/// None means no limit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Share of the allowed cores' time, 1 to 100.
    pub cpu_percent: Option<u32>,
    pub cores: Option<u32>,
    pub memory_mb: Option<u64>,
    pub network: Option<Network>,
    pub gpu_mhz: Option<u32>,
    pub disk_mbps: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub lag_ms: u32,
    pub loss_percent: f64,
    pub kbps: Option<u32>,
}

type Undo = Box<dyn FnOnce() + Send>;

/// A game running under limits. Dropping it stops the game and undoes every limit.
pub struct Running {
    pub child: Child,
    undo: Vec<Undo>,
}

impl Running {
    /// `undo` runs last to first, after the game has stopped.
    pub fn new(child: Child, undo: Vec<Undo>) -> Self {
        Self { child, undo }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            crate::tools::kill_tree(self.child.id());
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        while let Some(undo) = self.undo.pop() {
            undo();
        }
    }
}

/// Starts a program with the limits in force from its first instruction.
pub fn apply(_limits: &Limits, _command: Command) -> Result<Running> {
    bail!("not built yet")
}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    bail!("not built yet")
}
