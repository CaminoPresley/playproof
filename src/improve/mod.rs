//! The loop that keeps good changes and undoes bad ones. OpenEvolve keeps the history and names the best.
mod check;
mod git;
mod judge;
mod rules;
mod state;

use crate::score::{self, Instruments};
use crate::{Context, Outcome};
use anyhow::{Result, bail, ensure};
use git::Git;
use serde::Serialize;
pub use state::{Attempt, State, Verdict};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// The game's folder
    #[arg(long, global = true, default_value = ".", value_name = "FOLDER")]
    pub path: PathBuf,
    #[command(subcommand)]
    pub action: Action,
}

#[derive(clap::Subcommand)]
pub enum Action {
    /// Score the game as it is now, and begin on a new branch
    Start,
    /// Judge the changes made since the last check: keep them, or undo them and say why
    Check {
        /// What you changed, in a few words
        #[arg(short, long)]
        message: String,
    },
    /// Show the best version, and earlier attempts worth building on
    Status,
    /// List every attempt
    History,
    /// Show one attempt and its changes
    Show {
        number: usize,
        /// Bring its changes back into the files, on top of the best version
        #[arg(long)]
        restore: bool,
    },
    /// End the loop. The kept changes stay on its branch
    Stop,
}

/// What `start`, `status` and `stop` answer.
#[derive(Debug, Serialize)]
pub struct Status {
    pub active: bool,
    pub branch: String,
    /// The branch that was checked out before `start`.
    pub came_from: Option<String>,
    pub score: f64,
    /// The attempt that is the best version. 0 is the start.
    pub best: usize,
    pub kept: usize,
    pub rejected: usize,
    pub notes: Vec<String>,
    /// From OpenEvolve's archive: attempts that were undone, but beat the best version at something.
    pub worth_building_on: Vec<Idea>,
}

#[derive(Debug, Serialize)]
pub struct Idea {
    pub attempt: usize,
    pub message: String,
    pub better: Vec<String>,
    pub why_undone: String,
}

#[derive(Debug, Serialize)]
pub struct Shown {
    pub attempt: Attempt,
    pub diff: String,
    pub restored: bool,
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    run_with(args, &Instruments::default(), ctx)
}

pub fn run_with(args: Args, with: &Instruments, ctx: &Context) -> Result<Outcome> {
    let root = &args.path;
    match args.action {
        Action::Start => ctx.print(&start(root, with, ctx)?, status_text)?,
        Action::Status => ctx.print(&status(root)?, status_text)?,
        Action::Stop => ctx.print(&stop(root)?, status_text)?,
        Action::History => ctx.print(&history(root)?, |list| history_text(list))?,
        Action::Show { number, restore } => ctx.print(&show(root, number, restore)?, shown_text)?,
        Action::Check { message } => {
            let attempt = check(root, &message, with, ctx)?;
            ctx.print(&attempt, attempt_text)?;
            return Ok(if attempt.verdict == Verdict::Kept { Outcome::Good } else { Outcome::Bad });
        }
    }
    Ok(Outcome::Good)
}

pub use check::{check, start};

/// The running loop, or how to begin one.
fn open(root: &Path) -> Result<(Git, State)> {
    let git = Git::open(root)?;
    match State::load(&state::folder(&git.folder))? {
        Some(state) => Ok((git, state)),
        None => bail!("no improvement loop here yet. Begin one with `playproof improve start`"),
    }
}

pub fn status(root: &Path) -> Result<Status> {
    let (_, state) = open(root)?;
    Ok(describe(&state, vec![]))
}

pub fn history(root: &Path) -> Result<Vec<Attempt>> {
    Ok(open(root)?.1.attempts)
}

/// Ends the loop. Changes nothing among the files: kept changes are commits on the loop's branch.
pub fn stop(root: &Path) -> Result<Status> {
    let (git, _) = open(root)?;
    let folder = state::folder(&git.folder);
    let _lock = state::lock(&folder)?;
    // Read again: another command may have changed it before we got the lock.
    let mut state = open(root)?.1;
    ensure!(state.active, "the loop has already ended. `playproof improve start` begins a new one");
    check::put_swapped_back(&git, &mut state, &folder)?;
    state.active = false;
    state.save(&folder)?;
    let mut notes = vec![match &state.came_from {
        Some(branch) => format!(
            "The kept changes are on branch {}. To take them over: `git switch {branch}` and `git merge {}`.",
            state.branch, state.branch
        ),
        None => format!("The kept changes are on branch {}.", state.branch),
    }];
    let on_it = git.branch()?.as_ref() == Some(&state.branch);
    if on_it && git.snapshot()? != git.tree(&state.kept.commit)? {
        notes.push("There are changes that were never checked. They are still in your files.".into());
    }
    Ok(describe(&state, notes))
}

pub fn show(root: &Path, number: usize, restore: bool) -> Result<Shown> {
    let (git, mut state) = open(root)?;
    let attempt = state.attempt(number)?.clone();
    if restore {
        let folder = state::folder(&git.folder);
        let _lock = state::lock(&folder)?;
        state = open(root)?.1;
        ensure!(
            state.active,
            "the loop has ended. Get the files of this attempt with `git diff` or `git checkout` from {}",
            attempt.reference
        );
        check::on_branch(&git, &state)?;
        check::put_swapped_back(&git, &mut state, &folder)?;
        let kept = git.tree(&state.kept.commit)?;
        let now = git.snapshot()?;
        ensure!(
            now == kept,
            "there are unchecked changes in the files. Run `playproof improve check` first, so they are saved"
        );
        ensure!(
            attempt.verdict != Verdict::Kept,
            "attempt {number} was kept, so it is already part of the best version"
        );
        check::save_staged(&git, &state, &format!("before-restoring-{number}"), &[&now])?;
        match git.merge(&attempt.compared_with, &state.kept.commit, &attempt.commit)? {
            Ok(tree) => git.put(&now, &tree)?,
            Err(files) => bail!(
                "attempt {number} no longer fits the best version, because both changed {files}. Nothing was changed. \
                 Use its diff as an example, or take single files with `git checkout {} -- <file>`",
                attempt.reference
            ),
        }
        state.building_on = Some(number);
        state.save(&folder)?;
    }
    let diff = git.run(&[
        "diff",
        "--no-ext-diff",
        "--no-color",
        "--stat",
        "--patch",
        &attempt.compared_with,
        &attempt.commit,
    ])?;
    Ok(Shown { attempt, diff, restored: restore })
}

fn describe(state: &State, notes: Vec<String>) -> Status {
    let count = |verdict| state.attempts.iter().filter(|attempt| attempt.verdict == verdict).count();
    let idea = |suggestion: &judge::Suggestion| {
        let attempt = state.attempt(suggestion.attempt).ok()?;
        Some(Idea {
            attempt: attempt.number,
            message: attempt.message.clone(),
            better: suggestion.better.clone(),
            why_undone: attempt.reasons.first().cloned().unwrap_or_default(),
        })
    };
    Status {
        active: state.active,
        branch: state.branch.clone(),
        came_from: state.came_from.clone(),
        score: state.kept.evaluation.combined_score,
        best: state.kept.number,
        kept: count(Verdict::Kept),
        rejected: count(Verdict::Rejected),
        notes,
        worth_building_on: state.suggestions.iter().filter_map(idea).collect(),
    }
}

fn status_text(status: &Status) -> String {
    let best = match status.best {
        0 => "the start".to_owned(),
        number => format!("attempt {number}"),
    };
    let word = if status.active { "Improving" } else { "Ended" };
    let mut lines = vec![
        format!("{word} on branch {}", status.branch),
        format!("Score {:.1} ({best}). {} kept, {} rejected.", status.score, status.kept, status.rejected),
    ];
    lines.extend(status.notes.iter().map(|note| format!("- {note}")));
    if !status.worth_building_on.is_empty() {
        lines.push("Undone attempts that were better at something (`playproof improve show <n> --restore`):".into());
        let ideas = status.worth_building_on.iter();
        lines.extend(ideas.map(|idea| {
            format!("- {}: {} ({}). {}", idea.attempt, idea.message, idea.better.join(", "), idea.why_undone)
        }));
    }
    lines.join("\n")
}

fn attempt_text(attempt: &Attempt) -> String {
    let (number, score) = (attempt.number, attempt.score);
    let mut lines = vec![match attempt.verdict {
        Verdict::Kept => format!("Attempt {number} was kept. Score {:.1}, up from {:.1}.", score, attempt.score_before),
        Verdict::Rejected => format!("Attempt {number} was rejected, and your files are back to the best version."),
        Verdict::NotJudged => format!("Attempt {number} could not be judged."),
    }];
    lines.extend(attempt.reasons.iter().map(|reason| format!("- {reason}")));
    lines.extend(score::not_judged(&attempt.not_judged));
    if attempt.verdict == Verdict::Rejected {
        lines.push(format!(
            "It is saved. See it with `playproof improve show {number}`, or add `--restore` to bring it back."
        ));
    }
    lines.join("\n")
}

fn history_text(list: &[Attempt]) -> String {
    if list.is_empty() {
        return "No attempts yet.".into();
    }
    let line = |attempt: &Attempt| {
        let verdict = match attempt.verdict {
            Verdict::Kept => "kept",
            Verdict::Rejected => "rejected",
            Verdict::NotJudged => "not judged",
        };
        let why = attempt.reasons.first().and_then(|reason| reason.lines().next()).unwrap_or_default();
        format!("{:>3}  {verdict:<10} {:>7.1}  {}\n     {why}", attempt.number, attempt.score, attempt.message)
    };
    list.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn shown_text(shown: &Shown) -> String {
    let attempt = &shown.attempt;
    let mut lines = vec![format!("{} (score {:.1}, {})", attempt.message, attempt.score, attempt.reference)];
    lines.extend(attempt.reasons.iter().map(|reason| format!("- {reason}")));
    if shown.restored {
        lines.push("Its changes are back in your files. Improve them, then run `playproof improve check`.".into());
    }
    lines.push(format!("\n{}", shown.diff));
    lines.join("\n")
}
