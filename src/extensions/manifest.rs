//! `extension.toml`: what an extension is called, how to start it and what it can do.
use crate::tools;
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const FILE: &str = "extension.toml";
/// The version of the request and reply that this playproof speaks.
pub const API: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    /// Report findings in a game's source
    Scan,
    /// Report numbers about a game
    Metrics,
    /// Do anything else, with the user's arguments
    Command,
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Scan => "scan",
            Self::Metrics => "metrics",
            Self::Command => "command",
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub api: i64,
    #[serde(default)]
    pub description: String,
    /// Program and arguments, from the extension's folder.
    pub command: Vec<String>,
    pub provides: Vec<Action>,
    /// Seconds one answer may take.
    #[serde(default = "default_timeout")]
    pub timeout: u64,
}

fn default_timeout() -> u64 {
    120
}

#[derive(Clone, Debug)]
pub struct Extension {
    pub folder: PathBuf,
    pub manifest: Manifest,
}

impl Extension {
    pub fn open(extensions: &Path, name: &str) -> Result<Self> {
        check_name(name)?;
        let folder = extensions.join(name);
        ensure!(folder.is_dir(), "there is no extension called {name} in {}", extensions.display());
        let path = folder.join(FILE);
        let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let manifest = read(&text).with_context(|| format!("{} is not valid", path.display()))?;
        ensure!(manifest.name == name, "{} says its name is {}, but its folder is {name}", FILE, manifest.name);
        Ok(Self { folder, manifest })
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.manifest.timeout)
    }

    /// The program to start: a file in the extension's folder, else an installed one such as `python`.
    pub fn program(&self) -> Result<PathBuf> {
        let (name, command) = (&self.manifest.name, &self.manifest.command[0]);
        let own = self.folder.join(command);
        if let Some(found) = [with_exe(&own), own].into_iter().find(|path| path.is_file()) {
            return Ok(found);
        }
        if command.contains(['/', '\\']) {
            bail!("{command} does not exist yet. Build it with: playproof ext build {name}");
        }
        interpreter(command).with_context(|| format!("{command} is not installed, and {name} needs it"))
    }

    pub fn default_action(&self) -> Result<Action> {
        let order = [Action::Command, Action::Scan, Action::Metrics];
        let found = order.into_iter().find(|action| self.manifest.provides.contains(action));
        found.context("it provides nothing to run")
    }
}

/// Adds `.exe` on Windows, so one manifest works everywhere.
pub fn with_exe(path: &Path) -> PathBuf {
    let mut name: OsString = path.into();
    if path.extension().is_none_or(|extension| extension != "exe") {
        name.push(std::env::consts::EXE_SUFFIX);
    }
    name.into()
}

/// Finds an installed program. Python has different names on different systems.
pub fn interpreter(name: &str) -> Option<PathBuf> {
    match name {
        "python" | "python3" if cfg!(windows) => windows_python(),
        "python" | "python3" => tools::find("python3").or_else(|| tools::find("python")),
        name => tools::find(name),
    }
}

/// Windows comes with a `python` that only points to the store, so each one found must prove that it works.
/// uv, which `improve` needs anyway, often has one that is not on PATH.
fn windows_python() -> Option<PathBuf> {
    let answer = |program: &Path, args: &[&str]| {
        let output = tools::capture(Command::new(program).args(args), Duration::from_secs(20)).ok()?;
        output.success().then_some(output.stdout)
    };
    let installed = ["python", "py", "python3"].iter().filter_map(|name| which::which_all(name).ok()).flatten();
    installed.into_iter().find(|program| answer(program, &["-c", ""]).is_some()).or_else(|| {
        let found = answer(&tools::find("uv")?, &["python", "find", "--no-project", "--offline"])?;
        Some(PathBuf::from(found.trim())).filter(|path| path.is_file())
    })
}

fn read(text: &str) -> Result<Manifest> {
    let table: toml::Table = toml::from_str(text)?;
    // Checked first: a newer extension may hold fields this playproof does not know.
    match table.get("api").and_then(toml::Value::as_integer) {
        Some(API) => {}
        Some(api) => bail!("it needs extension api {api}, and this playproof speaks api {API}"),
        None => bail!("it has no `api = {API}`"),
    }
    let manifest: Manifest = toml::from_str(text)?;
    ensure!(manifest.command.first().is_some_and(|it| !it.is_empty()), "`command` is empty");
    ensure!(!manifest.provides.is_empty(), "`provides` is empty: use \"scan\", \"metrics\" or \"command\"");
    Ok(manifest)
}

/// Names become folders and programs on every system, so only plain ones are allowed.
pub fn check_name(name: &str) -> Result<()> {
    let plain = name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    ensure!(
        plain && name.len() <= 40 && name.starts_with(|c: char| c.is_ascii_lowercase()) && !name.ends_with('-'),
        "{name:?} cannot be an extension name: use up to 40 small letters, digits and dashes, starting with a letter"
    );
    let port = |start| name.strip_prefix(start).is_some_and(|rest| rest.len() == 1 && rest != "0");
    ensure!(
        !["con", "prn", "aux", "nul"].contains(&name) && !port("com") && !port("lpt"),
        "{name} is a reserved name on Windows, choose another"
    );
    Ok(())
}

/// Every folder in `extensions/`, in name order, with what is wrong with the broken ones.
pub fn all(extensions: &Path) -> Result<Vec<(String, Result<Extension>)>> {
    if !extensions.exists() {
        return Ok(vec![]);
    }
    let entries =
        std::fs::read_dir(extensions).with_context(|| format!("cannot read the folder {}", extensions.display()))?;
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    Ok(names
        .into_iter()
        .map(|name| {
            let found = Extension::open(extensions, &name);
            (name, found)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "name = 'a'\nversion = '1'\napi = 1\ncommand = ['x']\nprovides = ['scan']\n";

    #[test]
    fn names_are_plain_everywhere() {
        for good in ["a", "find-todos", "x2"] {
            check_name(good).unwrap();
        }
        for bad in ["", "A", "../up", "a b", "2x", "-a", "a-", "con", "com1", "a/b", ".hidden", &"a".repeat(41)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_wrong_manifest_says_what_is_wrong() {
        read(GOOD).unwrap();
        let says = |text: &str, part: &str| {
            let error = format!("{:#}", read(text).unwrap_err());
            assert!(error.contains(part), "{error}");
        };
        says(&GOOD.replace("api = 1", "api = 2\nnew = 3"), "needs extension api 2");
        says(&GOOD.replace("api = 1\n", ""), "no `api = 1`");
        says(&GOOD.replace("['x']", "[]"), "`command` is empty");
        says(&GOOD.replace("'scan'", "'scna'"), "scna");
        says(&format!("{GOOD}timout = 3"), "timout");
    }
}
