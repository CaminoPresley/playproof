//! Looks inside compiled games: which engine, what can be recovered, and what a scan finds in it.
//! It only reads files. It never starts the game, and it stops at encryption, DRM and anti-cheat.
mod archive;
mod files;
mod formats;
mod identify;
mod recover;

use crate::config::Config;
use crate::project::{Engine, Project};
use crate::report::Finding;
use crate::scan::{self, Skipped};
use crate::{Context, Outcome, tools};
use anyhow::{Context as _, Result, bail, ensure};
use files::Files;
pub use identify::Kind;
use identify::{Code, Identity};
pub use recover::{Recovered, Trust};
use serde::Serialize;
use std::path::{Path, PathBuf};

const NOTICE: &str = "playproof inspect is for games you own or may test.";

#[derive(clap::Args)]
pub struct Args {
    /// The compiled game: its folder, its program or its package
    path: PathBuf,
    /// Recover the code into this new or empty folder and scan it. Without it, only the engine is named
    #[arg(long, short, value_name = "FOLDER")]
    output: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub notice: &'static str,
    pub path: PathBuf,
    pub engine: Kind,
    pub engine_name: &'static str,
    pub version: Option<String>,
    /// The files that gave the engine away.
    pub evidence: Vec<String>,
    /// Encryption, DRM or anti-cheat. Not empty: playproof stopped there.
    pub protection: Vec<String>,
    /// How far to trust `findings`.
    pub trust: Trust,
    pub trust_why: &'static str,
    pub recovered: Option<Recovered>,
    /// False: the recovered code was not scanned, and `findings` says nothing.
    pub scanned: bool,
    /// Paths are from the folder in `recovered`.
    pub findings: Vec<Finding>,
    /// How many recovered files were scanned.
    pub files: usize,
    pub skipped: Vec<Skipped>,
    pub notes: Vec<String>,
}

/// Scans recovered code. Tests use a stand-in.
pub type Scanner<'a> = &'a dyn Fn(&Project) -> Result<scan::Report>;

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    let scanner = |project: &Project| scan::scan(project, &Config::default(), &scan::Options::default());
    let report = inspect(&args.path, args.output.as_deref(), &scanner, ctx)?;
    ctx.print(&report, text)?;
    // Asked for code and its problems, and there are none to give.
    Ok(if args.output.is_some() && !report.scanned { Outcome::Bad } else { Outcome::Good })
}

pub fn inspect(path: &Path, output: Option<&Path>, scanner: Scanner, ctx: &Context) -> Result<Report> {
    let files = Files::open(path)?;
    let found = identify::identify(&files).with_context(|| {
        format!("found no compiled game in {}. For source code, use playproof scan", files.root.display())
    })?;
    let (trust, needed) = recover::expected(&found.code);
    let mut report = Report {
        notice: NOTICE,
        path: std::path::absolute(path)?,
        engine: found.kind,
        engine_name: found.kind.name(),
        version: found.version.clone(),
        evidence: found.evidence.clone(),
        protection: found.protection.clone(),
        trust: Trust::None,
        trust_why: Trust::None.why(),
        recovered: None,
        scanned: false,
        findings: vec![],
        files: 0,
        skipped: vec![],
        notes: found.notes.clone(),
    };
    if let Some(project) = files.source_project() {
        report.notes.push(format!("{project} looks like source code. playproof scan sees more there than inspect"));
    }
    if !found.protection.is_empty() {
        let why = "the game is protected, and playproof does not work around encryption, DRM or anti-cheat. Use the \
                   game's project or an unprotected build";
        report.skipped.push(Skipped { what: "recovering code".into(), why: why.into() });
        return Ok(report);
    }
    if obfuscated(&found) {
        report.notes.push(
            "the code was made hard to read on purpose (obfuscated): names mean nothing, and findings are less \
             certain"
                .into(),
        );
    }
    let Some(output) = output else {
        if let Code::Nothing(why) = found.code {
            report.skipped.push(Skipped { what: "recovering code".into(), why: why.into() });
        } else {
            let with = if needed.is_empty() { String::new() } else { format!(" with {}", needed.join(" and ")) };
            report.notes.push(format!("add --output <new folder> to recover the code{with} and scan it"));
        }
        return Ok(report);
    };

    let (folder, made) = prepare(output, &files, &found.code)?;
    report.recovered = recover::recover(&found, &folder, &mut report.skipped, ctx)?;
    if report.recovered.is_none() {
        if made {
            // Works only on an empty folder, so a tool's log is never lost.
            let _ = std::fs::remove_dir(&folder);
        }
        return Ok(report);
    }
    (report.trust, report.trust_why) = (trust, trust.why());
    let project = Project { root: folder, engine: engine(found.kind), engine_version: found.version };
    match scanner(&project) {
        Ok(scan) => {
            report.scanned = true;
            report.findings = scan.findings;
            report.files = scan.files;
            report.skipped.extend(scan.skipped);
        }
        Err(error) => {
            report.skipped.push(Skipped { what: "scanning the recovered code".into(), why: format!("{error:#}") });
        }
    }
    Ok(report)
}

/// The folder for recovered code: never one with files in it, and never inside the game. Also says if it is new.
fn prepare(output: &Path, files: &Files, code: &Code) -> Result<(PathBuf, bool)> {
    let output = std::path::absolute(output)?;
    let exists = output.ancestors().find(|folder| folder.exists()).context("the output folder has no drive")?;
    // A single file says nothing about the folder around it.
    let game = match code {
        Code::Folder(source) => Some(tools::plain(source.canonicalize()?)),
        _ => None,
    };
    let game = game.as_ref().or((files.chosen.is_none()).then_some(&files.root));
    if let Some(game) = game.filter(|game| exists.canonicalize().is_ok_and(|it| tools::plain(it).starts_with(game))) {
        bail!("choose an output folder outside of {}, so the game stays as it is", game.display());
    }
    let made = !output.exists();
    std::fs::create_dir_all(&output).with_context(|| format!("cannot make {}", output.display()))?;
    let folder = tools::plain(output.canonicalize()?);
    let mut content = std::fs::read_dir(&folder).with_context(|| format!("cannot read {}", folder.display()))?;
    let empty = content.next().is_none();
    ensure!(empty, "{} is not empty. Choose a new folder, so nothing is overwritten", folder.display());
    Ok((folder, made))
}

fn engine(kind: Kind) -> Engine {
    match kind {
        Kind::UnityMono | Kind::UnityIl2cpp | Kind::Unity => Engine::Unity,
        Kind::Unreal => Engine::Unreal,
        Kind::Godot => Engine::Godot,
        Kind::GameMaker => Engine::GameMaker,
        Kind::MonoGame => Engine::MonoGame,
        Kind::Love => Engine::Love,
        Kind::Electron | Kind::NwJs => Engine::Web,
        Kind::Native => Engine::Custom,
    }
}

/// Well-known .NET obfuscators leave their name in the library.
fn obfuscated(found: &Identity) -> bool {
    let (Code::Assemblies(own) | Code::Pck(_, own)) = &found.code else { return false };
    const MARKS: &str = "ConfusedByAttribute|ConfuserEx|DotfuscatorAttribute|SmartAssembly|Beebyte|ObfuzIgnore";
    own.iter().any(|library| files::search(library, MARKS).is_some())
}

fn text(report: &Report) -> String {
    let version = report.version.as_ref().map(|version| format!(" {version}")).unwrap_or_default();
    let mut lines =
        vec![format!("{}{version}", report.engine_name), format!("  seen in: {}", report.evidence.join(", "))];
    lines.extend(report.protection.iter().map(|it| format!("Protected: {it}")));
    if let Some(recovered) = &report.recovered {
        let with =
            if recovered.tools.is_empty() { String::new() } else { format!(" with {}", recovered.tools.join(", ")) };
        lines.push(format!("Recovered source files{with}: {} in {}", recovered.files, recovered.folder.display()));
        lines.push(format!("How far to trust it: {}", report.trust_why));
        if report.scanned {
            lines.push(format!("Scanned files: {}. Findings: {}", report.files, report.findings.len()));
        }
        lines.extend(report.findings.iter().map(|it| {
            let severity = format!("{:?}", it.severity).to_lowercase();
            format!("  {}:{}  {severity}  {}  {}", it.file, it.line, it.rule, it.message)
        }));
    }
    lines.extend(report.skipped.iter().map(|it| format!("Not done: {}: {}", it.what, it.why)));
    lines.extend(report.notes.iter().map(|note| format!("Note: {note}")));
    lines.push(report.notice.into());
    lines.join("\n")
}
