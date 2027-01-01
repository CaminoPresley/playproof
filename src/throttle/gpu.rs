//! GPU clock limits, through NVIDIA's own tool. It works the same on Windows and Linux.
use super::{Undo, journal, permission, release};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use std::process::Command;
use std::time::Duration;

/// Keeps the GPU at or below `mhz` until the returned step runs.
#[allow(dead_code)]
pub fn limit(mhz: u32) -> Result<Undo> {
    permission("a GPU clock limit")?;
    let entry = journal::record(journal::Change::GpuClocks)?;
    nvidia_smi(&format!("--lock-gpu-clocks=0,{mhz}")).with_context(|| format!("cannot limit the GPU to {mhz} MHz"))?;
    Ok(release(entry))
}

pub fn reset() -> Result<()> {
    nvidia_smi("--reset-gpu-clocks").context("cannot reset the GPU clocks")
}

fn nvidia_smi(option: &str) -> Result<()> {
    let program = tools::find("nvidia-smi").context("nvidia-smi not found: GPU limits work on NVIDIA cards only")?;
    let output = tools::capture(Command::new(program).arg(option), Duration::from_secs(20))?;
    let text = format!("{} {}", output.stdout.trim(), output.stderr.trim());
    // It can report a refusal and still exit with 0.
    let refused = ["not supported", "insufficient permissions", "not have permission"];
    let refused = refused.iter().any(|words| text.to_lowercase().contains(words));
    ensure!(output.success() && !refused, "nvidia-smi says: {}", text.trim());
    Ok(())
}
