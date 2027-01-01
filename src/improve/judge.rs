//! Asks the real OpenEvolve which version is best. `openevolve/judge.py` does the talking.
use crate::tools;
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const SCRIPT: &str = include_str!("../../openevolve/judge.py");
const PACKAGE: &str = "openevolve==0.4.3";

/// One version of the game, as OpenEvolve's `Program`.
pub struct Entry<'a> {
    pub number: usize,
    /// The attempt it was built on. None for the start.
    pub parent: Option<usize>,
    pub message: &'a str,
    /// The change since the start, which OpenEvolve keeps as the program's code.
    pub code: String,
    pub metrics: &'a BTreeMap<String, f64>,
    /// Why it failed a hard gate.
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Suggestion {
    pub attempt: usize,
    /// What it does better than the best version, such as `faster`.
    pub better: Vec<String>,
}

pub struct Answer {
    pub best: usize,
    /// Best first.
    pub ranking: Vec<usize>,
    pub suggestions: Vec<Suggestion>,
}

#[derive(Deserialize)]
struct Reply {
    best: Option<String>,
    ranking: Vec<String>,
    suggestions: Vec<ReplySuggestion>,
}

#[derive(Deserialize)]
struct ReplySuggestion {
    id: String,
    better: Vec<String>,
}

/// Finds uv, or says how to get it.
pub fn uv() -> Result<PathBuf> {
    tools::find("uv").context(
        "OpenEvolve judges every attempt, and it needs uv, which is not installed. Install it with \
         `winget install astral-sh.uv` (Windows), `brew install uv` (macOS) or \
         `curl -LsSf https://astral.sh/uv/install.sh | sh`, then try again",
    )
}

/// Downloads OpenEvolve when it is not here yet. This is the only step that may use the network.
pub fn prepare(folder: &Path) -> Result<()> {
    call(folder, json!({}), false).map(|_| ())
}

/// Adds a version to the database in `load` and saves the result in `save`. Works offline.
pub fn add(folder: &Path, load: Option<&str>, save: &str, kept: &[usize], entry: Entry) -> Result<Answer> {
    let path = |name: &str| folder.join(name);
    let reply = call(
        folder,
        json!({
            "load": load.map(path),
            "save": path(save),
            "kept": kept.iter().map(|number| id(*number)).collect::<Vec<_>>(),
            "add": {
                "id": id(entry.number),
                "parent": entry.parent.map(id),
                "iteration": entry.number,
                "message": entry.message,
                "code": entry.code,
                "metrics": entry.metrics,
                "error": entry.error,
            },
        }),
        true,
    )?;
    let number = |id: &str| id.trim_start_matches("attempt-").parse().context("OpenEvolve named an unknown attempt");
    Ok(Answer {
        best: number(&reply.best.context("OpenEvolve named no best attempt")?)?,
        ranking: reply.ranking.iter().map(|id| number(id)).collect::<Result<_>>()?,
        suggestions: reply
            .suggestions
            .into_iter()
            .map(|one| Ok(Suggestion { attempt: number(&one.id)?, better: one.better }))
            .collect::<Result<_>>()?,
    })
}

fn id(number: usize) -> String {
    format!("attempt-{number}")
}

fn call(folder: &Path, request: serde_json::Value, offline: bool) -> Result<Reply> {
    let uv = uv()?;
    std::fs::create_dir_all(folder)?;
    let (script, file) = (folder.join("judge.py"), folder.join("request.json"));
    std::fs::write(&script, SCRIPT)?;
    std::fs::write(&file, serde_json::to_string(&request)?)?;
    let mut command = Command::new(uv);
    command.args(["run", "--no-project", "--no-config", "--python", ">=3.10", "--with", PACKAGE]);
    if offline {
        command.arg("--offline");
    }
    // `-I`: a file in the game's folder or PYTHONPATH can not stand in for OpenEvolve.
    command.args(["python", "-I"]).arg(script).arg(file).current_dir(folder);
    for name in ["VIRTUAL_ENV", "PYTHONPATH", "PYTHONHOME", "UV_WITH", "UV_OVERRIDE", "UV_CONSTRAINT"] {
        command.env_remove(name);
    }
    let output = tools::capture(&mut command, Duration::from_secs(if offline { 300 } else { 1200 }))?;
    if !output.success() {
        let end: Vec<&str> = output.stderr.trim().lines().rev().take(8).collect();
        let end = end.into_iter().rev().collect::<Vec<_>>().join("\n");
        bail!(
            "OpenEvolve could not run. To install or repair it, run `uv run --with {PACKAGE} python -c \"import openevolve\"` \
             with an internet connection. It said:\n{end}"
        );
    }
    let last = output.stdout.trim().lines().last().unwrap_or_default();
    serde_json::from_str(last).with_context(|| format!("OpenEvolve gave an answer playproof cannot read: {last}"))
}
