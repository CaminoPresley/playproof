//! Add-on features, each its own program in its own folder. See `extensions/README.md`.
mod build;
mod manifest;
mod run;
mod starter;

use crate::project::{Engine, Project};
use crate::report::Finding;
use crate::scan::Skipped;
use crate::{Context, Outcome, tools};
use anyhow::{Context as _, Result};
pub use manifest::{API, Action, Extension, Manifest, interpreter};
pub use run::{Reply, ask};
use serde::Serialize;
pub use starter::Language;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Show the installed extensions and whether each is ready
    List,
    /// Make a working starter extension to change
    New {
        /// Small letters, digits and dashes
        name: String,
        /// What to write it in
        #[arg(long, value_enum, default_value_t = Language::Rust)]
        language: Language,
    },
    /// Compile a Rust extension, or check the syntax of a Python or Node one
    Build {
        /// The extension's folder name
        name: String,
    },
    /// Start an extension on a tiny made-up game and check that its answers are valid
    Check {
        /// Leave out to check all of them
        name: Option<String>,
        /// Use this game's folder instead of the made-up one
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Run an extension and show its answer
    Run {
        /// The game's folder
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// What to ask for. Default: the first of command, scan, metrics that it provides
        #[arg(long, value_enum)]
        action: Option<Action>,
        /// The extension's folder name
        name: String,
        /// Passed on to the extension
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    match args.command {
        Command::List => list(ctx),
        Command::New { name, language } => {
            let made = starter::create(&folder()?, &name, language)?;
            ctx.print(&made, |made| format!("Made {}\n\nNext:\n  {}", made.folder.display(), made.next.join("\n  ")))?;
            Ok(Outcome::Good)
        }
        Command::Build { name } => {
            let built = build::build(&Extension::open(&folder()?, &name)?, ctx)?;
            ctx.print(&built, |built| built.done.clone())?;
            Ok(Outcome::Good)
        }
        Command::Check { name, project } => check(name.as_deref(), project.as_deref(), ctx),
        Command::Run { project, action, name, args } => {
            let extension = Extension::open(&folder()?, &name)?;
            let action = match action {
                Some(action) => action,
                None => extension.default_action()?,
            };
            if let Some(note) = build::stale(&extension) {
                ctx.note(format!("note: {note}"));
            }
            let reply = ask(&extension, action, &game(&project)?, &args)?;
            ctx.print(&reply, Reply::text)?;
            Ok(Outcome::Good)
        }
    }
}

/// Runs every installed extension that scans. Anything wrong with one becomes a line in the second list.
pub fn scan_all(project: &Project) -> (Vec<Finding>, Vec<Skipped>) {
    let (replies, mut skipped) = ask_all(Action::Scan, project);
    let mut findings = vec![];
    for reply in replies {
        findings.extend(reply.findings);
        skipped.extend(reply.skipped);
    }
    (findings, skipped)
}

/// The numbers of every installed extension that measures, named `<extension>.<metric>`.
pub fn metrics_all(project: &Project) -> (BTreeMap<String, f64>, Vec<Skipped>) {
    let (replies, mut skipped) = ask_all(Action::Metrics, project);
    let mut metrics = BTreeMap::new();
    for reply in replies {
        metrics.extend(reply.metrics.into_iter().map(|(name, value)| (format!("{}.{name}", reply.extension), value)));
        skipped.extend(reply.skipped);
    }
    (metrics, skipped)
}

fn ask_all(action: Action, project: &Project) -> (Vec<Reply>, Vec<Skipped>) {
    let all = match folder().and_then(|folder| manifest::all(&folder)) {
        Ok(all) => all,
        Err(error) => return (vec![], vec![Skipped { what: "extensions".into(), why: format!("{error:#}") }]),
    };
    // All at once, so one slow extension does not hold up the others.
    let results: Vec<(String, Result<Reply>)> = std::thread::scope(|scope| {
        let started: Vec<_> = all
            .into_iter()
            .filter(|(_, found)| !matches!(found, Ok(extension) if !extension.manifest.provides.contains(&action)))
            .map(|(name, found)| {
                let task = scope.spawn(move || ask(&found?, action, project, &[]));
                (name, task)
            })
            .collect();
        let join = |(name, task): (String, std::thread::ScopedJoinHandle<Result<Reply>>)| {
            (name, task.join().unwrap_or_else(|_| Err(anyhow::anyhow!("playproof failed while running it"))))
        };
        started.into_iter().map(join).collect()
    });
    let (mut replies, mut skipped) = (vec![], vec![]);
    for (name, result) in results {
        match result {
            Ok(reply) => replies.push(reply),
            Err(error) => skipped.push(Skipped { what: source(&name), why: format!("{error:#}") }),
        }
    }
    (replies, skipped)
}

/// How an extension is named in findings and in lists of skipped checks.
fn source(name: &str) -> String {
    format!("ext:{name}")
}

fn folder() -> Result<PathBuf> {
    Ok(tools::home()?.join("extensions"))
}

/// The game at `path`. An extension may be run on any folder, so an unknown engine is fine here.
fn game(path: &Path) -> Result<Project> {
    let root = path.canonicalize().with_context(|| format!("cannot open the game's folder {}", path.display()))?;
    let root = tools::plain(root);
    anyhow::ensure!(root.is_dir(), "{} is not a folder", root.display());
    Ok(Project::open(&root).unwrap_or(Project { root, engine: Engine::Custom, engine_version: None }))
}

#[derive(Serialize)]
struct Listed {
    name: String,
    #[serde(flatten)]
    manifest: Option<Summary>,
    ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

#[derive(Serialize)]
struct Summary {
    version: String,
    description: String,
    provides: Vec<Action>,
}

#[derive(Serialize)]
struct List {
    folder: PathBuf,
    extensions: Vec<Listed>,
}

fn list(ctx: &Context) -> Result<Outcome> {
    let folder = folder()?;
    let extensions = manifest::all(&folder)?
        .into_iter()
        .map(|(name, found)| match found {
            Ok(extension) => {
                let problem = extension.program().err().map(|error| format!("{error:#}"));
                let Manifest { version, description, provides, .. } = extension.manifest;
                let manifest = Some(Summary { version, description, provides });
                Listed { name, manifest, ready: problem.is_none(), problem }
            }
            Err(error) => Listed { name, manifest: None, ready: false, problem: Some(format!("{error:#}")) },
        })
        .collect();
    ctx.print(&List { folder, extensions }, |list| {
        if list.extensions.is_empty() {
            return format!("No extensions in {}.\nMake one: playproof ext new <name>", list.folder.display());
        }
        let line = |one: &Listed| {
            let (version, about) =
                one.manifest.as_ref().map_or(("", ""), |it| (it.version.as_str(), it.description.as_str()));
            let problem = one.problem.as_ref().map(|why| format!("\n  not ready: {why}")).unwrap_or_default();
            format!("{} {version}  {about}{problem}", one.name)
        };
        list.extensions.iter().map(line).collect::<Vec<_>>().join("\n")
    })?;
    Ok(Outcome::Good)
}

#[derive(Serialize)]
struct Checked {
    name: String,
    ok: bool,
    /// The actions it answered correctly.
    passed: Vec<Action>,
    problems: Vec<String>,
    notes: Vec<String>,
}

#[derive(Serialize)]
struct Checks {
    extensions: Vec<Checked>,
}

fn check(name: Option<&str>, project: Option<&Path>, ctx: &Context) -> Result<Outcome> {
    let folder = folder()?;
    let chosen = match name {
        Some(name) => vec![(name.to_string(), Extension::open(&folder, name))],
        None => manifest::all(&folder)?,
    };
    let sample = Sample::new()?;
    let project = game(project.unwrap_or(&sample.0))?;
    let extensions = chosen.into_iter().map(|(name, found)| check_one(name, found, &project, ctx)).collect();
    let checks = Checks { extensions };
    ctx.print(&checks, |checks| {
        if checks.extensions.is_empty() {
            return "No extensions to check.".into();
        }
        let mut lines = vec![];
        for one in &checks.extensions {
            lines.push(format!("{}: {}", one.name, if one.ok { "ok" } else { "has problems" }));
            lines.extend(one.problems.iter().map(|problem| format!("  problem: {problem}")));
            lines.extend(one.notes.iter().map(|note| format!("  note: {note}")));
        }
        lines.join("\n")
    })?;
    Ok(if checks.extensions.iter().all(|one| one.ok) { Outcome::Good } else { Outcome::Bad })
}

fn check_one(name: String, found: Result<Extension>, project: &Project, ctx: &Context) -> Checked {
    let mut checked = Checked { name, ok: false, passed: vec![], problems: vec![], notes: vec![] };
    let extension = match found.and_then(|extension| extension.program().map(|_| extension)) {
        Ok(extension) => extension,
        Err(error) => {
            checked.problems.push(format!("{error:#}"));
            return checked;
        }
    };
    checked.notes.extend(build::stale(&extension));
    for &action in &extension.manifest.provides {
        // A command may do anything, so it is never started just to check it.
        if action == Action::Command {
            let name = &checked.name;
            checked.notes.push(format!("command was not tried. Try it with: playproof ext run {name}"));
            continue;
        }
        ctx.note(format!("checking {} {action}", checked.name));
        match ask(&extension, action, project, &[]) {
            Ok(reply) if reply.skipped.is_empty() => checked.passed.push(action),
            Ok(reply) => checked.problems.extend(reply.skipped.into_iter().map(|it| format!("{action}: {}", it.why))),
            Err(error) => checked.problems.push(format!("{action}: {error:#}")),
        }
    }
    checked.ok = checked.problems.is_empty();
    checked
}

/// A tiny game in the temporary folder, deleted afterwards.
struct Sample(PathBuf);

impl Sample {
    fn new() -> Result<Self> {
        let folder = std::env::temp_dir().join(format!("playproof-check-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let sample = Self(folder);
        let code =
            "class Player {\n    // FIXME: a made-up problem for `playproof ext check`\n    void Update() { }\n}\n";
        std::fs::write(sample.0.join("Player.cs"), code)?;
        Ok(sample)
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
