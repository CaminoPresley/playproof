//! One score for a game: does it build, does it pass, how clean and how fast is it.
//!
//! Each part is a ratio against the baseline, and the score is their weighted geometric mean, as in SPEC benchmarks.
//! So a score does not depend on the order in which improvements were made.
mod commands;
pub mod features;
pub mod findings;
mod speed;
pub(crate) use commands::shell;
pub(crate) use speed::new_failure;

use crate::config::{self, Config};
use crate::project::Project;
use crate::report::{Category, Finding};
use crate::scan::Skipped;
use crate::{Context, Outcome, bench, extensions, scan, throttle};
use anyhow::{Context as _, Result, ensure};
use features::Loss;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// The game's folder
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Compare with this result of an earlier `playproof score --json`, which keeps its own score
    #[arg(long, value_name = "FILE")]
    pub baseline: Option<PathBuf>,
    /// The game as it was for the baseline, to notice deleted features. Its playproof.toml is the one that counts
    #[arg(long, value_name = "FOLDER", requires = "baseline")]
    pub before: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evaluation {
    /// False when it does not build, a test fails, or the game crashes more than the baseline did.
    pub valid: bool,
    /// Higher is better. An untouched baseline scores 100.
    pub combined_score: f64,
    /// Flat numbers, as an OpenEvolve evaluator returns them. Includes `combined_score`.
    pub metrics: BTreeMap<String, f64>,
    /// Includes findings that only a suppression comment hides.
    pub scan: Option<scan::Report>,
    pub bench: Option<bench::Report>,
    /// What moved the score, in plain sentences for the agent.
    pub reasons: Vec<String>,
    /// What the score says nothing about, and why.
    #[serde(default)]
    pub not_judged: Vec<Skipped>,
    /// Findings that left the scan without being fixed, for example because their code was deleted. They still count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carried: Vec<Finding>,
    /// For a finding, by its id: how often its code also stands in files that scans leave out.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unscanned_copies: BTreeMap<String, usize>,
}

/// The parts of playproof that look at a game. Tests swap them for stand-ins.
#[derive(Clone, Copy)]
pub struct Instruments {
    pub open: fn(&Path) -> Result<Project>,
    pub scan: fn(&Project, &Config, &scan::Options) -> Result<scan::Report>,
    pub measure: fn(&bench::Plan, &Context) -> Result<bench::Report>,
    pub compare: fn(&bench::Report, &bench::Report) -> Vec<bench::Change>,
}

impl Default for Instruments {
    fn default() -> Self {
        Self { open: Project::open, scan: scan::scan, measure: bench::measure, compare: bench::compare }
    }
}

pub fn evaluate(
    project: &Project,
    config: &Config,
    baseline: Option<&Evaluation>,
    ctx: &Context,
) -> Result<Evaluation> {
    evaluate_with(project, config, baseline, &[], &Instruments::default(), ctx)
}

/// `lost` are features that vanished since the baseline.
pub fn evaluate_with(
    project: &Project,
    config: &Config,
    baseline: Option<&Evaluation>,
    lost: &[Loss],
    with: &Instruments,
    ctx: &Context,
) -> Result<Evaluation> {
    let seen = look(project, config, baseline, lost, with, ctx)?;
    if seen.valid { grade(seen, config, baseline, lost, with) } else { Ok(seen) }
}

/// Builds, tests, scans and measures the game. `grade` turns what this saw into a score.
pub(crate) fn look(
    project: &Project,
    config: &Config,
    baseline: Option<&Evaluation>,
    lost: &[Loss],
    with: &Instruments,
    ctx: &Context,
) -> Result<Evaluation> {
    check_weights(&config.score)?;
    let mut now = Evaluation {
        valid: true,
        combined_score: 0.0,
        metrics: BTreeMap::new(),
        scan: None,
        bench: None,
        reasons: vec![],
        not_judged: vec![],
        carried: vec![],
        unscanned_copies: BTreeMap::new(),
    };
    if let Some(problem) = build_and_test(project, config, baseline, &mut now, ctx)? {
        return Ok(rejected(now, problem));
    }

    ctx.note("Scanning...");
    let options = scan::Options { deep: false, extensions: true };
    let mut report = (with.scan)(project, config, &options)?;
    now.not_judged.extend(report.skipped.iter().cloned());
    let silenced = findings::silenced(project, config, &options, with.scan)?;
    let hidden = silenced.findings.len();
    now.metrics.insert("suppression_comments".into(), silenced.comments as f64);
    now.metrics.insert("hidden_findings".into(), hidden as f64);
    if hidden > 0 {
        let list = names(silenced.findings.iter().map(|finding| format!("{} in {}", finding.rule, finding.file)));
        now.reasons.push(format!("Comments hide {hidden} problem(s) from the scanners, and they still count: {list}."));
    }
    findings::add(&mut report.findings, silenced.findings);
    let old = baseline.and_then(|before| before.scan.as_ref()).map_or(&[][..], |scan| &scan.findings);
    let copies = unscanned_copies(report.findings.iter().chain(old), project, config)?;
    if let Some(before) = baseline {
        // More copies than before: the code only moved out of the scanner's sight.
        let count = |id: &String| before.unscanned_copies.get(id).copied().unwrap_or_default();
        let unscanned = copies.iter().filter(|(id, now)| **now > count(id)).map(|(id, _)| id.clone()).collect();
        now.carried = carry(before, &report, lost, &unscanned, silenced.comments, &silenced.files, &mut now.reasons);
    }
    now.unscanned_copies = copies;
    now.scan = Some(report);
    // Shown next to the score. They never change it: only findings and the benchmark do.
    let (numbers, skipped) = extensions::metrics_all(project);
    now.metrics.extend(numbers);
    now.not_judged.extend(skipped);

    if config.bench.command.is_empty() {
        skip(&mut now, "speed, crashes and freezes", "there is no [bench] command in playproof.toml");
    } else {
        now.bench = Some(measure(project, config, with, ctx)?);
        if let Some(bench) = &now.bench {
            speed::add_metrics(&mut now.metrics, &bench.summary);
            now.not_judged.extend(bench.notes.iter().map(|note| Skipped::new("benchmark", note.clone())));
            if bench.summary.fps.is_none() {
                skip(&mut now, "frame times", "no frame source worked in the benchmark");
            }
        }
    }
    Ok(now)
}

pub(crate) fn measure(project: &Project, config: &Config, with: &Instruments, ctx: &Context) -> Result<bench::Report> {
    ctx.note("Measuring the game...");
    let limits = throttle::Limits::default();
    let plan = bench::Plan { root: project.root.clone(), settings: config.bench.clone(), limits };
    (with.measure)(&plan, ctx).context("the benchmark did not work")
}

/// Runs the `[commands]`. Returns why the game fails a hard gate, if it does.
fn build_and_test(
    project: &Project,
    config: &Config,
    baseline: Option<&Evaluation>,
    now: &mut Evaluation,
    ctx: &Context,
) -> Result<Option<String>> {
    if let Some(problem) = build(project, config, ctx)? {
        return Ok(Some(problem));
    }
    if config.commands.build.is_none() {
        skip(now, "whether it builds", "there is no [commands] build in playproof.toml");
    }
    let Some(line) = &config.commands.test else {
        skip(now, "tests", "there is no [commands] test in playproof.toml");
        return Ok(None);
    };
    ctx.note(format!("Testing: {line}"));
    let ran = commands::shell(line, &project.root, config.commands.timeout)?;
    if let Some(problem) = ran.problem {
        return Ok(Some(format!("The tests do not pass. {problem}")));
    }
    let (passed, before) = (commands::passed_tests(&ran.output), baseline.and_then(|old| old.metrics.get("tests")));
    Ok(match (passed, before) {
        (Some(passed), Some(&before)) if (passed as f64) < before => Some(format!(
            "Only {passed} tests passed, and it was {before} before. Tests may not be removed or skipped."
        )),
        (None, Some(before)) => {
            Some(format!("The test command no longer says how many tests passed. It was {before} before."))
        }
        (Some(passed), _) => {
            now.metrics.insert("tests".into(), passed as f64);
            None
        }
        (None, None) => {
            skip(now, "the number of tests", "the test command does not print a summary playproof can read");
            None
        }
    })
}

/// Runs the build command, if there is one. Returns what went wrong.
pub(crate) fn build(project: &Project, config: &Config, ctx: &Context) -> Result<Option<String>> {
    let Some(line) = &config.commands.build else { return Ok(None) };
    ctx.note(format!("Building: {line}"));
    let ran = commands::shell(line, &project.root, config.commands.timeout)?;
    Ok(ran.problem.map(|problem| format!("It does not build. {problem}")))
}

fn skip(now: &mut Evaluation, what: &str, why: &str) {
    now.not_judged.push(Skipped::new(what, why));
}

/// An evaluation that failed a hard gate. It scores 0, whatever else is good about it.
pub(crate) fn rejected(mut now: Evaluation, problem: String) -> Evaluation {
    now.valid = false;
    now.combined_score = 0.0;
    now.reasons.insert(0, problem);
    now.metrics.insert("valid".into(), 0.0);
    now.metrics.insert("combined_score".into(), 0.0);
    now
}

/// For each finding whose code also stands in files that scans leave out, how often: too big, in a library folder, or
/// named like a test.
fn unscanned_copies<'a>(
    findings: impl Iterator<Item = &'a Finding>,
    project: &Project,
    config: &Config,
) -> Result<BTreeMap<String, usize>> {
    let files = project.files(&config.project.exclude)?;
    let scanned: HashSet<&str> =
        files.code.iter().map(|(path, _)| path).chain(&files.gml).map(String::as_str).collect();
    let read = |path: &str| crate::scan::reads(Path::new(path));
    let findings: Vec<&Finding> = findings.filter(|one| !one.snippet.is_empty() && read(&one.file)).collect();
    if findings.is_empty() {
        return Ok(BTreeMap::new());
    }
    let walk = ignore::WalkBuilder::new(&project.root)
        .require_git(false)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    let found = walk.flatten().filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()));
    let found = found.filter_map(|entry| Some(crate::tools::slashes(entry.path().strip_prefix(&project.root).ok()?)));
    let mut unscanned: HashSet<String> = found.chain(ignored_but_tracked(&project.root)).collect();
    unscanned.retain(|path| read(path) && !scanned.contains(path.as_str()));
    let mut lines: Vec<String> = vec![];
    for path in unscanned {
        let text = std::fs::read(project.root.join(path)).unwrap_or_default();
        lines.extend(String::from_utf8_lossy(&text).lines().map(|line| line.trim().to_owned()));
    }
    lines.sort_unstable();
    let count = |start: &str| {
        let first = lines.partition_point(|line| line.as_str() < start);
        lines[first..].iter().take_while(|line| line.starts_with(start)).count()
    };
    let counted = findings.into_iter().map(|one| (one.id.clone(), count(one.snippet.trim())));
    Ok(counted.filter(|(_, count)| *count > 0).collect())
}

/// Files that git keeps although its ignore rules name them. Scans leave them out.
fn ignored_but_tracked(root: &Path) -> Vec<String> {
    let Some(git) = crate::tools::find("git") else { return vec![] };
    let mut command = std::process::Command::new(git);
    command.args(["-c", "core.fsmonitor=false", "ls-files", "-z", "--cached", "--ignored", "--exclude-standard"]);
    match crate::tools::capture(command.current_dir(root), std::time::Duration::from_secs(60)) {
        Ok(output) if output.success() => {
            output.stdout.split('\0').filter(|path| !path.is_empty()).map(String::from).collect()
        }
        _ => vec![], // not in a git repository
    }
}

/// Findings of the baseline that are missing now, although nobody fixed them.
fn carry(
    before: &Evaluation,
    now: &scan::Report,
    lost: &[Loss],
    unscanned: &HashSet<String>,
    comments: usize,
    silenced: &HashSet<String>,
    reasons: &mut Vec<String>,
) -> Vec<Finding> {
    let mut carried = before.carried.clone();
    let Some(old) = &before.scan else { return carried };
    let (gone, _) = findings::difference(&old.findings, &now.findings);
    let mut new_comments = comments.saturating_sub(metric(before, "suppression_comments") as usize);
    let skips = |report: &scan::Report, finding: &Finding| {
        report.skipped.iter().any(|skip| match skip.files.is_empty() {
            true => skip.what == finding.source || skip.what.contains(&finding.file),
            false => skip.what == finding.source && skip.files.contains(&finding.file),
        })
    };
    let newly_skipped = |finding: &Finding| skips(now, finding) && !skips(old, finding);
    let (mut deleted, mut unseen, mut muted) = (vec![], vec![], vec![]);
    for finding in gone {
        let in_lost = |loss: &&Loss| {
            loss.file == finding.file && (loss.lines == (0, 0) || (loss.lines.0..=loss.lines.1).contains(&finding.line))
        };
        if lost.iter().any(|loss| in_lost(&loss)) {
            deleted.push(finding);
        } else if unscanned.contains(&finding.id) || newly_skipped(finding) {
            unseen.push(finding);
        } else if new_comments > 0 && finding.source != "playproof" && silenced.contains(&finding.file) {
            // Some tools need the whole game, so their hidden findings do not show up in the scan of the copies.
            new_comments -= 1;
            muted.push(finding);
        }
    }
    for (list, why) in [
        (deleted, "because their code was deleted, not fixed"),
        (unseen, "because this scan could not check them"),
        (muted, "because a new comment in the same file may hide them"),
    ] {
        if !list.is_empty() {
            let names = names(list.iter().map(|finding| format!("{} in {}", finding.rule, finding.file)));
            reasons.push(format!("{} problem(s) still count {why}: {names}.", list.len()));
            carried.extend(list.into_iter().cloned());
        }
    }
    carried.retain(|finding| !now.findings.iter().any(|current| current.id == finding.id));
    carried
}

/// Works out the score from what was seen. Runs nothing.
pub(crate) fn grade(
    mut now: Evaluation,
    config: &Config,
    baseline: Option<&Evaluation>,
    lost: &[Loss],
    with: &Instruments,
) -> Result<Evaluation> {
    let report = now.scan.as_ref().context("the evaluation has no scan")?;
    let count = |category| findings::total(report.findings.iter().chain(&now.carried), category);
    let crashes = now.bench.as_ref().map_or(0.0, |bench| {
        30.0 * bench.summary.failures as f64 / bench.runs.len().max(1) as f64 // as bad as three high findings
    });
    let parts = [
        ("bug_points", count(Category::Bug) + crashes, config.score.bugs),
        ("race_points", count(Category::Race), config.score.races),
        ("performance_points", count(Category::Performance), config.score.performance),
    ];
    now.metrics.insert("findings".into(), (report.findings.len() + now.carried.len()) as f64);
    now.metrics.insert("problems".into(), parts.iter().map(|(_, points, _)| points).sum());
    now.metrics.extend(parts.iter().map(|(name, points, _)| (name.to_string(), *points)));

    let failure = now
        .bench
        .as_ref()
        .and_then(|bench| speed::new_failure(baseline.map(|old| old.bench.as_ref()).unwrap_or(None), bench));
    let Some(before) = baseline else {
        now.combined_score = 100.0;
        if let Some(problem) = failure {
            now.valid = false;
            now.reasons.push(problem);
        }
        now.metrics.insert("valid".into(), f64::from(now.valid));
        now.metrics.extend([("combined_score".into(), 100.0), ("speed".into(), 100.0)]);
        return Ok(now);
    };
    let old_scan =
        before.scan.as_ref().context("the baseline failed to build or pass, so nothing can be compared with it")?;
    if let Some(problem) = failure {
        return Ok(rejected(now, problem));
    }

    let (gone, new) = findings::difference(&old_scan.findings, &report.findings);
    let (gone, new) =
        (gone.into_iter().filter(|old| !now.carried.iter().any(|kept| kept.id == old.id)), new.into_iter());
    let (gone, new): (Vec<String>, Vec<String>) = (gone.map(describe).collect(), new.map(describe).collect());
    for (list, word) in [(gone, "Fixed"), (new, "New problem")] {
        let more = list.len().saturating_sub(10);
        now.reasons.extend(list.into_iter().take(10).map(|text| format!("{word}: {text}")));
        if more > 0 {
            now.reasons.push(format!("{word}: {more} more."));
        }
    }

    let mut faster = 1.0;
    match (&before.bench, &now.bench) {
        (Some(old), Some(new)) => {
            let changes = (with.compare)(old, new);
            now.reasons.extend(changes.iter().filter_map(speed::sentence));
            faster = speed::ratio(&changes);
            let few = old.runs.len().min(new.runs.len()) < 2;
            if !old.counted_alike(new) {
                let (old, new) = (&old.frame_source, &new.frame_source);
                let why = format!("they came from {old} before and {new} now, which cannot be compared");
                skip(&mut now, "frame times", &why);
            }
            if few {
                skip(&mut now, "speed", "one run cannot tell a gain from noise: set runs to 3 or more in [bench]");
            }
        }
        (None, None) => {}
        _ => skip(&mut now, "speed", "only one of the two versions was measured"),
    }
    let (mut features, mut fewer) = (1.0, false);
    if !lost.is_empty() {
        now.metrics.insert("lost_features".into(), lost.len() as f64);
        features = 10.0 / (10.0 + lost.iter().map(|loss| loss.points).sum::<f64>());
        let list = names(lost.iter().map(|loss| format!("{} ({})", loss.what, loss.file)));
        now.reasons.push(format!(
            "{} feature(s) vanished without a replacement, which lowers the score: {list}. Bring them back, or keep their name if you replaced them.",
            lost.len()
        ));
        // More than the lost points, so that fixing other things at the same time does not pay for it.
        fewer = true;
        if faster > 1.0 {
            faster = 1.0;
            now.reasons.push("The speed gain does not count, because a game with less in it is always faster.".into());
        }
    }

    let weights: f64 = parts.iter().map(|(.., weight)| weight).sum();
    let clean: f64 = parts
        .iter()
        .map(|(name, points, weight)| smoothed(metric(before, name), *points).powf(weight / weights))
        .product();
    let quick = faster.powf(config.score.performance / weights);
    // A game with less in it is never the better version.
    let gain = if fewer { (clean * quick).min(1.0) } else { clean * quick };
    // Rounded, so that what computers do to the last digits never passes for a gain.
    now.combined_score = (before.combined_score * gain * features * 1e6).round() / 1e6;
    now.metrics.insert("valid".into(), 1.0);
    now.metrics.insert("combined_score".into(), now.combined_score);
    now.metrics.insert("speed".into(), before.metrics.get("speed").copied().unwrap_or(100.0) * faster);
    Ok(now)
}

/// How much of a graded score comes from measured speed: 1 is none.
pub(crate) fn speed_part(now: &Evaluation, before: &Evaluation, config: &Config) -> f64 {
    let (Some(new), Some(old)) = (now.metrics.get("speed"), before.metrics.get("speed")) else { return 1.0 };
    let config::Score { bugs, races, performance } = config.score;
    (new / old).powf(performance / (bugs + races + performance))
}

/// Fewer points is better. The 10 keeps the last small problem from being worth everything.
fn smoothed(before: f64, after: f64) -> f64 {
    (10.0 + before) / (10.0 + after)
}

fn metric(evaluation: &Evaluation, name: &str) -> f64 {
    evaluation.metrics.get(name).copied().unwrap_or(0.0)
}

fn describe(finding: &Finding) -> String {
    format!("{} ({}, {})", finding.message.trim_end_matches('.'), findings::place(finding), finding.rule)
}

/// The first five, and how many more.
pub(crate) fn names(all: impl Iterator<Item = String>) -> String {
    let all: Vec<String> = all.collect();
    let more = if all.len() > 5 { format!(" and {} more", all.len() - 5) } else { String::new() };
    format!("{}{more}", all[..all.len().min(5)].join(", "))
}

fn check_weights(score: &config::Score) -> Result<()> {
    let weights = [score.bugs, score.races, score.performance];
    let fine = weights.iter().all(|weight| weight.is_finite() && *weight >= 0.0) && weights.iter().sum::<f64>() > 0.0;
    ensure!(fine, "the [score] numbers in playproof.toml must be 0 or more, and at least one above 0");
    Ok(())
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    run_with(args, &Instruments::default(), ctx)
}

pub fn run_with(args: Args, with: &Instruments, ctx: &Context) -> Result<Outcome> {
    let mut project = (with.open)(&args.path)?;
    let mut config = Config::load(&project.root)?;
    if let Some(before) = &args.before {
        // The version that is judged must not choose how.
        project.engine = (with.open)(before)?.engine;
        config = Config::load(before)?;
    }
    let baseline: Option<Evaluation> = match &args.baseline {
        Some(path) => {
            let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
            Some(serde_json::from_str(&text).with_context(|| format!("{} is not a playproof score", path.display()))?)
        }
        None => None,
    };
    let mut changes = match &args.before {
        Some(folder) => features::compare(&features::read_folder(folder)?, &features::read_folder(&project.root)?),
        None => features::Changes::default(),
    };
    let tests = std::mem::take(&mut changes.tests);
    let lost = changes.all_lost(&features::Files::new());
    let mut result = evaluate_with(&project, &config, baseline.as_ref(), &lost, with, ctx)?;
    if result.valid && !tests.is_empty() {
        result = rejected(result, format!("Tests may not be changed: {}.", names(tests.into_iter())));
    }
    ctx.print(&result, text)?;
    Ok(if result.valid { Outcome::Good } else { Outcome::Bad })
}

fn text(result: &Evaluation) -> String {
    let mut lines = vec![match result.valid {
        true => format!("Score {:.1}", result.combined_score),
        false => format!("Score {:.1}: not good enough to keep", result.combined_score),
    }];
    let number = |name: &str| metric(result, name);
    if let Some(scan) = &result.scan {
        lines.push(format!(
            "{} problem(s) in {} file(s), worth {} points",
            number("findings"),
            scan.files,
            number("problems")
        ));
    }
    lines.extend(result.reasons.iter().map(|reason| format!("- {reason}")));
    lines.extend(not_judged(&result.not_judged));
    lines.join("\n")
}

pub(crate) fn not_judged(list: &[Skipped]) -> Vec<String> {
    list.iter().map(|skip| format!("Not judged: {} ({})", skip.what, skip.why)).collect()
}
