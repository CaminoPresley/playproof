//! What the loop remembers. It lives in `<git folder>/playproof`, never among the game's files.
use super::judge::Suggestion;
use crate::scan::Skipped;
use crate::score::Evaluation;
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    /// Such as `improve-1`. Names the branch and the saved attempts.
    pub id: String,
    pub active: bool,
    /// The game's folder, from the top of the repository. Empty when it is the top.
    pub game: String,
    pub branch: String,
    /// Where the user was before `start`.
    pub came_from: Option<String>,
    pub start: String,
    /// Fingerprint of the installed extensions.
    pub extensions: String,
    /// The best version so far: its commit, number (0 is the start) and score.
    pub kept: Kept,
    pub next: usize,
    pub attempts: Vec<Attempt>,
    /// Folder of the current OpenEvolve database.
    pub database: String,
    /// Best first, as OpenEvolve ranks them.
    pub ranking: Vec<usize>,
    pub suggestions: Vec<Suggestion>,
    /// An earlier attempt that `show --restore` brought back, which the next one builds on.
    #[serde(default)]
    pub building_on: Option<usize>,
    /// The attempt whose files must come back, while the best version is measured in their place.
    #[serde(default)]
    pub swapped: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Kept {
    pub number: usize,
    pub commit: String,
    pub evaluation: Evaluation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Kept,
    Rejected,
    /// Something went wrong while judging, which says nothing about the change.
    NotJudged,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub number: usize,
    pub message: String,
    pub verdict: Verdict,
    pub score: f64,
    /// The score to beat.
    pub score_before: f64,
    /// In plain sentences, the decisive one first.
    pub reasons: Vec<String>,
    pub not_judged: Vec<Skipped>,
    pub changed_files: Vec<String>,
    /// The attempt's files, as a commit.
    pub commit: String,
    pub reference: String,
    /// The best version it was compared with.
    pub compared_with: String,
    /// The attempt it grew from, for OpenEvolve.
    pub parent: usize,
}

pub fn folder(git_folder: &Path) -> PathBuf {
    git_folder.join("playproof")
}

impl State {
    pub fn load(folder: &Path) -> Result<Option<Self>> {
        let path = folder.join("state.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let state: Self =
                    serde_json::from_str(&text).with_context(|| format!("{} is damaged", path.display()))?;
                // This folder is deleted later on, so it must not lead anywhere else.
                let number = state.database.strip_prefix("openevolve-").unwrap_or_default();
                let good = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
                ensure!(good, "{} is damaged: {:?} is not a database", path.display(), state.database);
                Ok(Some(state))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Replaces the file in one step, so a crash leaves the old or the new state, never half of one.
    pub fn save(&self, folder: &Path) -> Result<()> {
        let (path, new) = (folder.join("state.json"), folder.join("state.json.new"));
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&new, &path).with_context(|| format!("cannot write {}", path.display()))
    }

    /// Where `Git::put` saves what was staged.
    pub fn spare(&self) -> String {
        format!("refs/playproof/staged/{}", self.id)
    }

    pub fn attempt(&self, number: usize) -> Result<&Attempt> {
        let found = self.attempts.iter().find(|attempt| attempt.number == number);
        found.with_context(|| match self.next {
            1 => "there are no attempts yet".to_owned(),
            next => format!("there is no attempt {number}. They go from 1 to {}", next - 1),
        })
    }

    pub fn kept_numbers(&self) -> Vec<usize> {
        let kept = self.attempts.iter().filter(|attempt| attempt.verdict == Verdict::Kept);
        std::iter::once(0).chain(kept.map(|attempt| attempt.number)).collect()
    }
}

/// Held while a command changes the loop. The system frees it even when playproof crashes.
pub fn lock(folder: &Path) -> Result<File> {
    std::fs::create_dir_all(folder)?;
    let file = File::options().create(true).truncate(false).write(true).open(folder.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("another `playproof improve` command is running in this repository"),
        Err(TryLockError::Error(error)) => Err(error).context("cannot lock the improvement loop"),
    }
}
