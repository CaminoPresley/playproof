//! GPU clock limits, through NVIDIA's own tool. It works the same on Windows and Linux.
use super::{Undo, journal, permission, release};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// Keeps the GPU at or below `mhz` until the returned step runs.
#[allow(dead_code)]
pub fn limit(mhz: u32) -> Result<Undo> {
    permission("a GPU clock limit")?;
    find()?;
    let entry = journal::record(journal::Change::GpuClocks)?;
    if let Err(error) = nvidia_smi(&format!("--lock-gpu-clocks=0,{mhz}")) {
        // With several cards, the first ones may have taken the limit.
        let _ = reset();
        entry.cross_out();
        return Err(error.context(format!("cannot limit the GPU to {mhz} MHz")));
    }
    Ok(release(entry))
}

pub fn reset() -> Result<()> {
    nvidia_smi("--reset-gpu-clocks").context("cannot reset the GPU clocks")
}

fn find() -> Result<PathBuf> {
    tools::find("nvidia-smi").context("nvidia-smi not found: GPU limits work on NVIDIA cards only")
}

fn nvidia_smi(option: &str) -> Result<()> {
    let output = tools::capture(Command::new(find()?).arg(option), Duration::from_secs(20))?;
    let text = format!("{} {}", output.stdout.trim(), output.stderr.trim());
    // It can report a refusal and still exit with 0.
    let refused = ["not supported", "insufficient permissions", "not have permission"];
    let refused = refused.iter().any(|words| text.to_lowercase().contains(words));
    ensure!(output.success() && !refused, "nvidia-smi says: {}", text.trim());
    Ok(())
}
