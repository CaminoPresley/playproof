//! GPU clock limits, through NVIDIA's own tool. It works the same on Windows and Linux.
use super::{Undo, journal, permission, release};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// Keeps the GPU at or below `mhz` until the returned step runs. That step gives the clocks back to the driver, also
/// when somebody had set their own limit before: nvidia-smi does not tell.
pub fn limit(mhz: u32) -> Result<Undo> {
    permission("a GPU clock limit")?;
    find()?;
    ensure!(
        !journal::is_recorded(&journal::Change::GpuClocks)?,
        "the GPU is already limited by another playproof. Wait for it, or undo what one left behind with \
         `playproof throttle --reset`"
    );
    let entry = journal::record(journal::Change::GpuClocks)?;
    let turn = journal::turn();
    let limited = lock(mhz, &nvidia_smi);
    drop(turn);
    // Whatever went wrong, a card may have taken the limit. Dropping the entry undoes it, and keeps it in the journal
    // if that fails.
    limited.with_context(|| format!("cannot limit the GPU to {mhz} MHz"))?;
    Ok(release(entry))
}

pub fn reset() -> Result<()> {
    unlock(&nvidia_smi).context("cannot reset the GPU clocks")
}

type Run<'a> = &'a dyn Fn(&[&str]) -> Result<String>;

fn cards(run: Run) -> Result<Vec<String>> {
    let list = run(&["--query-gpu=index", "--format=csv,noheader"])?;
    let cards: Vec<String> = list.lines().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty()).collect();
    ensure!(cards.iter().all(|card| card.parse::<u32>().is_ok()), "nvidia-smi says: {}", list.trim());
    ensure!(!cards.is_empty(), "nvidia-smi names no card");
    Ok(cards)
}

fn lock(mhz: u32, run: Run) -> Result<()> {
    cards(run)?.iter().try_for_each(|card| run(&["-i", card, &format!("--lock-gpu-clocks=0,{mhz}")]).map(drop))
}

/// Tries every card, whatever the one before did.
fn unlock(run: Run) -> Result<()> {
    let undo = |card: &String| match run(&["-i", card, "--reset-gpu-clocks"]) {
        // A card that cannot have a limit has none.
        Err(error) if error.to_string().to_lowercase().contains("not supported") => Ok(()),
        done => done.map(drop),
    };
    let done: Vec<Result<()>> = cards(run)?.iter().map(undo).collect();
    done.into_iter().collect()
}

fn find() -> Result<PathBuf> {
    tools::find("nvidia-smi").context("nvidia-smi not found: GPU limits work on NVIDIA cards only")
}

fn nvidia_smi(options: &[&str]) -> Result<String> {
    let output = tools::capture(Command::new(find()?).args(options), Duration::from_secs(20))?;
    let text = format!("{} {}", output.stdout.trim(), output.stderr.trim());
    // It can report a refusal and still exit with 0.
    let refused = ["not supported", "insufficient permissions", "not have permission"];
    let refused = refused.iter().any(|words| text.to_lowercase().contains(words));
    ensure!(output.success() && !refused, "nvidia-smi says: {}", text.trim());
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::cell::RefCell;

    #[test]
    fn every_card_gets_its_clocks_back() {
        let asked = RefCell::new(vec![]);
        // Three cards: the second cannot be limited, and the last one fails to reset.
        let run = |options: &[&str]| {
            if options[0] != "-i" {
                return Ok("0\n1\n2\n".to_owned());
            }
            asked.borrow_mut().push(options[1..].join(" "));
            match options[1..] {
                ["1", _] => bail!("nvidia-smi says: Setting locked GPU clocks is not supported for GPU 1"),
                ["2", "--reset-gpu-clocks"] => bail!("nvidia-smi says: Unknown Error"),
                _ => Ok(String::new()),
            }
        };
        assert!(lock(900, &run).is_err());
        assert_eq!(asked.take(), ["0 --lock-gpu-clocks=0,900", "1 --lock-gpu-clocks=0,900"]);
        assert!(unlock(&run).unwrap_err().to_string().contains("Unknown Error"), "so it stays in the journal");
        assert_eq!(asked.take(), ["0 --reset-gpu-clocks", "1 --reset-gpu-clocks", "2 --reset-gpu-clocks"]);
    }
}
