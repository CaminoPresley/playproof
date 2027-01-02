//! GPU clock limits, through NVIDIA's own tool. It works the same on Windows and Linux.
use super::{Undo, journal, permission, release};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// Keeps every card at or below `mhz` until the returned step runs. That step gives the clocks back to the driver, also
/// when somebody had set their own limit before: nvidia-smi does not tell.
pub fn limit(mhz: u32) -> Result<Undo> {
    permission("a GPU clock limit")?;
    find()?;
    let cards = cards(&nvidia_smi)?;
    let _alone = journal::alone()?;
    for &card in &cards {
        ensure!(
            !journal::is_recorded(&journal::Change::GpuClocks { card })?,
            "GPU {card} is already limited by another playproof. Wait for it, or undo what one left behind with \
             `playproof throttle --reset`"
        );
    }
    let mut entries = vec![];
    for card in cards {
        // Written down one by one, so that a card playproof never touched keeps the limit its owner gave it.
        entries.push(journal::record(journal::Change::GpuClocks { card })?);
        let turn = journal::turn();
        let limited = nvidia_smi(&["-i", &card.to_string(), &format!("--lock-gpu-clocks=0,{mhz}")]);
        drop(turn);
        // Whatever went wrong, the card may have taken the limit. Dropping the entry undoes it, and keeps it in the
        // journal if that fails.
        limited.with_context(|| format!("cannot limit GPU {card} to {mhz} MHz"))?;
    }
    Ok(release(entries))
}

pub fn reset(card: u32) -> Result<()> {
    unlock(card, &nvidia_smi).with_context(|| format!("cannot reset the clocks of GPU {card}"))
}

type Run<'a> = &'a dyn Fn(&[&str]) -> Result<String>;

fn cards(run: Run) -> Result<Vec<u32>> {
    let list = run(&["--query-gpu=index", "--format=csv,noheader"])?;
    let cards = list.lines().filter(|line| !line.trim().is_empty()).map(|line| line.trim().parse());
    let cards: Vec<u32> =
        cards.collect::<Result<_, _>>().with_context(|| format!("nvidia-smi says: {}", list.trim()))?;
    ensure!(!cards.is_empty(), "nvidia-smi names no card");
    Ok(cards)
}

fn unlock(card: u32, run: Run) -> Result<()> {
    match run(&["-i", &card.to_string(), "--reset-gpu-clocks"]) {
        // A card that cannot have a limit has none.
        Err(error) if error.to_string().to_lowercase().contains("not supported") => Ok(()),
        done => done.map(drop),
    }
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

    #[test]
    fn only_a_reset_that_worked_or_was_not_needed_is_done() {
        let run = |options: &[&str]| match options {
            ["-i", "0", "--reset-gpu-clocks"] => Ok("All done.".into()),
            ["-i", "1", _] => bail!("nvidia-smi says: Setting locked GPU clocks is not supported for GPU 1"),
            ["--query-gpu=index", _] => Ok("0\r\n1\r\n2\r\n".into()),
            _ => bail!("nvidia-smi says: Unknown Error"),
        };
        assert_eq!(cards(&run).unwrap(), [0, 1, 2]);
        assert!(unlock(0, &run).is_ok() && unlock(1, &run).is_ok());
        assert!(unlock(2, &run).is_err(), "so it stays in the journal");
    }
}
