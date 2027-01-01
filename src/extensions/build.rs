//! Compiles Rust extensions, and checks the syntax of script ones.
use super::{Extension, manifest};
use crate::{Context, tools};
use anyhow::{Context as _, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const LONGEST_BUILD: Duration = Duration::from_secs(20 * 60);
const LONGEST_CHECK: Duration = Duration::from_secs(60);
/// Parses without running anything or leaving a cache folder behind.
const PYTHON_CHECK: &str = "import ast,sys; ast.parse(open(sys.argv[1],'rb').read(), sys.argv[1])";
/// Folders that hold other people's code or build results.
const NOT_OURS: [&str; 5] = ["target", "node_modules", "bin", "venv", "__pycache__"];

#[derive(Serialize)]
pub struct Built {
    pub name: String,
    /// One sentence on what happened.
    pub done: String,
    /// The program playproof will start.
    pub program: PathBuf,
}

pub fn build(extension: &Extension, ctx: &Context) -> Result<Built> {
    let name = extension.manifest.name.clone();
    let compiled = extension.folder.join("Cargo.toml").is_file();
    if compiled {
        ctx.note(format!("compiling {name}. The first time can take a minute"));
        compile(extension)?;
    }
    let scripts = files(&extension.folder, &["py", "js", "mjs", "cjs"]);
    for script in &scripts {
        check_syntax(script)?;
    }
    // Also reached by an extension in another language that its author compiled.
    let program = extension.program()?;
    let done = match (compiled, scripts.len()) {
        (true, _) => format!("Built {}", program.display()),
        (false, 0) => format!("Nothing to build: {} is there already", program.display()),
        (false, 1) => "Checked 1 script: no syntax errors".into(),
        (false, count) => format!("Checked {count} scripts: no syntax errors"),
    };
    let done = format!("{done}\nTest it with: playproof ext check {name}");
    Ok(Built { name, done, program })
}

fn compile(extension: &Extension) -> Result<()> {
    let cargo = tools::find("cargo").context("cargo is not installed. Get Rust from https://rustup.rs")?;
    let mut command = Command::new(cargo);
    command.args(["build", "--release", "--message-format=json-render-diagnostics"]).current_dir(&extension.folder);
    let output = tools::capture(&mut command, LONGEST_BUILD)?;
    ensure!(output.status.is_some(), "the build did not finish within {} minutes", LONGEST_BUILD.as_secs() / 60);
    ensure!(output.success(), "the build failed:\n{}", output.stderr.trim());

    let programs: Vec<PathBuf> = output
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
        .collect();
    let goal = manifest::with_exe(&extension.folder.join(&extension.manifest.command[0]));
    let built = match &programs[..] {
        [] => bail!("the build made no program: the extension needs a src/main.rs"),
        [one] => one,
        many => many.iter().find(|path| path.file_name() == goal.file_name()).with_context(|| {
            format!("the build made {} programs, and none is called like the one in `command`", many.len())
        })?,
    };
    if *built == goal {
        return Ok(());
    }
    let folder = goal.parent().context("`command` has no folder")?;
    std::fs::create_dir_all(folder)?;
    // Swapped in whole: macOS kills a program whose file was overwritten in place.
    let fresh = goal.with_extension("new");
    std::fs::copy(built, &fresh)?;
    std::fs::rename(&fresh, &goal)
        .with_context(|| format!("cannot replace {}. Is the extension still running?", goal.display()))
}

fn check_syntax(script: &Path) -> Result<()> {
    let python = script.extension().is_some_and(|it| it == "py");
    let name = if python { "python" } else { "node" };
    let program = manifest::interpreter(name).with_context(|| format!("{name} is not installed"))?;
    let mut command = Command::new(program);
    if python {
        command.args(["-I", "-c", PYTHON_CHECK]);
    } else {
        command.arg("--check");
    }
    let output = tools::capture(command.arg(script), LONGEST_CHECK)?;
    ensure!(output.success(), "{} has an error:\n{}", script.display(), output.stderr.trim());
    Ok(())
}

/// A sentence about a program that is older than its source. Otherwise it is easy to test yesterday's code.
pub fn stale(extension: &Extension) -> Option<String> {
    if !extension.folder.join("Cargo.toml").is_file() {
        return None;
    }
    let changed = |path: &Path| path.metadata().and_then(|it| it.modified()).ok();
    let built = changed(&extension.program().ok()?)?;
    let newest: SystemTime = files(&extension.folder, &["rs", "toml"])
        .iter()
        .filter(|path| path.file_name().is_some_and(|name| name != manifest::FILE))
        .filter_map(|path| changed(path))
        .max()?;
    let name = &extension.manifest.name;
    (newest > built)
        .then(|| format!("{name} changed after it was built. Build it again with: playproof ext build {name}"))
}

/// The extension's own files with one of these endings.
fn files(folder: &Path, endings: &[&str]) -> Vec<PathBuf> {
    ignore::WalkBuilder::new(folder)
        .standard_filters(false)
        .hidden(true)
        .sort_by_file_name(Ord::cmp)
        .filter_entry(|entry| {
            let other = entry.file_type().is_some_and(|it| it.is_dir())
                && entry.file_name().to_str().is_some_and(|name| NOT_OURS.contains(&name));
            entry.depth() == 0 || !other
        })
        .build()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.into_path())
        .filter(|path| path.is_file())
        .filter(|path| path.extension().and_then(|it| it.to_str()).is_some_and(|it| endings.contains(&it)))
        .collect()
}
