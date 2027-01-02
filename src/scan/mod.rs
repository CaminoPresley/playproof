//! Finds bugs, race risks and slow code in source files.
mod bevy;
mod frames;
mod helpers;
pub mod language;
mod rules;
pub mod sarif;
mod text;

use crate::config::Config;
use crate::project::{Engine, Project};
use crate::report::{Category, Finding, Severity, fingerprint};
use crate::{Context, Outcome, extensions};
use anyhow::{Context as _, Result};
use language::Lang;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(clap::Args)]
pub struct Args {
    /// The game's folder
    #[arg(default_value = ".")]
    pub game: PathBuf,
    /// Also run scanners that build the game or run code from its folder (clippy, dotnet, eslint)
    #[arg(long)]
    pub deep: bool,
    /// Also save the findings as a SARIF file, for GitHub and code editors
    #[arg(long, value_name = "FILE")]
    pub sarif: Option<PathBuf>,
    /// Add the findings of another tool from its SARIF file (can be given more than once)
    #[arg(long, value_name = "FILE")]
    pub import: Vec<PathBuf>,
    /// Show only this kind of problem
    #[arg(long, value_enum)]
    pub category: Option<Category>,
    /// Show only problems this bad or worse
    #[arg(long, value_enum)]
    pub severity: Option<Severity>,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Also run scanners that build the project, and so run its code.
    pub deep: bool,
    /// Also run the installed extensions that scan.
    pub extensions: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub project: Project,
    pub findings: Vec<Finding>,
    /// How many source files were read.
    pub files: usize,
    /// What was not checked, and why.
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub what: String,
    pub why: String,
    /// The files it is about, when `what` is a tool that could read only the others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl Skipped {
    pub fn new(what: impl Into<String>, why: impl Into<String>) -> Self {
        Self { what: what.into(), why: why.into(), files: vec![] }
    }
}

/// Runs the built-in rules, and the helper tools that are installed.
pub fn scan(project: &Project, config: &Config, options: &Options) -> Result<Report> {
    let files = project.files(&config.project.exclude)?;
    let (helpers, mut report) = std::thread::scope(|scope| {
        let helpers = scope.spawn(|| helpers::run(project, &files.code, options));
        let report = built_in(project, &files);
        (helpers.join(), report)
    });
    let report_ref = report.as_mut().map_err(|error| anyhow::anyhow!("{error:#}"))?;
    let (found, skipped) = helpers.map_err(|_| anyhow::anyhow!("a helper tool could not be run"))?;
    report_ref.findings.extend(found);
    report_ref.skipped.extend(skipped);
    if options.extensions {
        let (found, skipped) = extensions::scan_all(project);
        report_ref.findings.extend(found);
        report_ref.skipped.extend(skipped);
    }
    let mut report = report?;
    complete(&mut report);
    Ok(report)
}

/// Adds missing code snippets, then sorts the findings and gives each its id.
fn complete(report: &mut Report) {
    let mut texts: HashMap<String, String> = HashMap::new();
    for finding in &mut report.findings {
        if finding.snippet.is_empty() && finding.line > 0 {
            // An imported report can name any file, also one that is none of the game's business.
            let path = report.project.inside(&finding.file);
            let text = texts
                .entry(finding.file.clone())
                .or_insert_with(|| path.and_then(|path| read(&path).ok()).unwrap_or_default());
            finding.snippet = rules::line_of(text, finding.line - 1);
        }
    }
    fingerprint(&mut report.findings);
}

/// Runs only the rules built into playproof.
fn built_in(project: &Project, files: &crate::project::Files) -> Result<Report> {
    let rules = rules::Rules::load(project.engine)?;
    let mut skipped = vec![];
    let texts = |path: &str| read(&project.root.join(path));

    let facts = if project.engine == Engine::Bevy {
        let rust = files.code.iter().filter(|(_, lang)| *lang == Lang::Rust);
        let rust: Vec<_> = rust.filter_map(|(path, _)| Some((path.as_str(), texts(path).ok()?))).collect();
        bevy::Facts::read(rust.iter().map(|(path, text)| (*path, text.as_str())))
    } else {
        bevy::Facts::default()
    };

    let (next, results) = (AtomicUsize::new(0), Mutex::new(vec![]));
    let work = || {
        while let Some((path, lang)) = files.code.get(next.fetch_add(1, Ordering::Relaxed)) {
            let result = texts(path).map(|text| rules.check(path, *lang, &text, &facts.paces));
            results.lock().unwrap().push((path.as_str(), *lang, result));
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |count| count.get()) {
            // Deeply nested code needs more stack than a thread gets by default.
            let _ = std::thread::Builder::new().stack_size(32 * 1024 * 1024).spawn_scoped(scope, work);
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(path, ..)| *path);

    let (mut findings, mut read_files) = (facts.conflicts(), 0);
    let mut unclear: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (path, lang, result) in results {
        match result {
            Ok((found, unread)) => {
                read_files += 1;
                findings.extend(found);
                if let Some(line) = unread {
                    unclear.entry(lang.name()).or_default().push(format!("{path}:{line}"));
                }
            }
            Err(error) => skipped.push(Skipped::new(path, format!("cannot read it: {error}"))),
        }
    }
    for (lang, places) in unclear {
        let more = if places.len() > 5 { format!(" and {} more", places.len() - 5) } else { String::new() };
        let first = places[..places.len().min(5)].join(", ");
        skipped.push(Skipped::new(
            format!("parts of {} {lang} {}", places.len(), plural(places.len(), "file")),
            format!("the parser does not understand them, from {first}{more}"),
        ));
    }

    if !files.gml.is_empty() {
        let gml: Vec<_> = files.gml.iter().filter_map(|path| Some((path.clone(), texts(path).ok()?))).collect();
        read_files += gml.len();
        findings.extend(text::check(&gml)?);
        skipped.push(Skipped::new(
            "GameMaker Language syntax",
            format!("no maintained parser exists for it, so only {} plain-text checks ran", text::count()),
        ));
    }
    if !files.libraries.is_empty() {
        let first = files.libraries[..files.libraries.len().min(5)].join(", ");
        let more = files.libraries.len().saturating_sub(5);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        skipped.push(Skipped::new(first + &more, "library folders, not the game's own code"));
    }
    for (count, kind, why) in [
        (files.tests, "test and editor", "players never run them"),
        (files.generated, "generated", "nobody edits them by hand"),
    ] {
        if count > 0 {
            skipped.push(Skipped::new(format!("{count} {kind} {}", plural(count, "file")), why));
        }
    }
    let big = files.big.iter().map(|path| Skipped::new(path, "over 1 MB, so it is data or generated code"));
    skipped.extend(big);
    Ok(Report { project: project.clone(), findings, files: read_files, skipped })
}

/// Whether scans read this kind of file.
pub(crate) fn reads(path: &Path) -> bool {
    Lang::of(path).is_some() || path.extension().is_some_and(|end| end == "gml")
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 { word.into() } else { format!("{word}s") }
}

/// Reads a source file as text, also UTF-16, which some Windows editors write.
fn read(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)?;
    let wide = |join: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks().0.iter().map(|pair| join(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    Ok(match &bytes[..] {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(&bytes).into_owned(),
    })
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    let project = Project::open(&args.game)?;
    let config = Config::load(&project.root)?;
    ctx.note(format!("Scanning {} ({})", project.root.display(), project.engine.name()));
    let mut report = scan(&project, &config, &Options { deep: args.deep, extensions: true })?;
    for path in &args.import {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let found = read(path).and_then(|text| sarif::read(&text, &name, &project));
        report.findings.extend(found.with_context(|| format!("cannot import {}", path.display()))?);
    }
    report.findings.retain(|finding| {
        args.category.is_none_or(|category| finding.category == category)
            && args.severity.is_none_or(|severity| finding.severity >= severity)
    });
    complete(&mut report);
    if let Some(path) = &args.sarif {
        std::fs::write(path, serde_json::to_string_pretty(&sarif::write(&report))?)
            .with_context(|| format!("cannot write {}", path.display()))?;
        ctx.note(format!("Saved {}", path.display()));
    }
    ctx.print(&report, describe)?;
    Ok(Outcome::Good)
}

fn describe(report: &Report) -> String {
    let project = &report.project;
    let version = project.engine_version.as_deref().map(|version| format!(" {version}")).unwrap_or_default();
    let mut out = format!(
        "{}{version}: {} {} read, {} {}\n",
        project.engine.name(),
        report.files,
        plural(report.files, "file"),
        report.findings.len(),
        plural(report.findings.len(), "problem"),
    );
    for finding in &report.findings {
        let severity = match finding.severity {
            Severity::High => "HIGH",
            Severity::Medium => "MEDIUM",
            Severity::Low => "LOW",
        };
        let category = match finding.category {
            Category::Race => "race",
            Category::Bug => "bug",
            Category::Performance => "performance",
        };
        let source = if finding.source == "playproof" { String::new() } else { format!(", {}", finding.source) };
        out += &format!("\n{severity} {category}  {}:{}  ({}{source})\n", finding.file, finding.line, finding.rule);
        if !finding.snippet.is_empty() {
            out += &format!("    {}\n", finding.snippet);
        }
        out += &format!("  {}\n", finding.message);
        if let Some(help) = &finding.help {
            out += &format!("  Fix: {help}\n");
        }
    }
    if !report.skipped.is_empty() {
        out += "\nNot checked:\n";
        for skipped in &report.skipped {
            out += &format!("  {}: {}\n", skipped.what, skipped.why);
        }
    }
    out
}
