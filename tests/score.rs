//! The score, with a stand-in scanner and benchmark.
use playproof::bench::{self, Change, Ending, Report, Run, Summary};
use playproof::config::Config;
use playproof::project::{Engine, Project};
use playproof::report::{Category, Finding, Severity, fingerprint};
use playproof::score::features::Loss;
use playproof::score::{Evaluation, Instruments, evaluate_with};
use playproof::{Context, scan};
use std::path::Path;

/// Every line of `code.txt` is a finding: `race high some text`. `code.txt` may hold `skip <tool>` lines too.
fn scan(project: &Project, _: &Config, _: &scan::Options) -> anyhow::Result<scan::Report> {
    let text = std::fs::read_to_string(project.root.join("code.txt")).unwrap_or_default();
    let (mut findings, mut skipped) = (vec![], vec![]);
    for (index, line) in text.lines().enumerate() {
        let words: Vec<&str> = line.split(' ').collect();
        if let ["skip", tool] = words[..] {
            skipped.push(scan::Skipped { what: tool.into(), why: "it is gone".into() });
            continue;
        }
        findings.push(Finding {
            rule: words[2].into(),
            category: match words[0] {
                "race" => Category::Race,
                "slow" => Category::Performance,
                _ => Category::Bug,
            },
            severity: if words[1] == "high" { Severity::High } else { Severity::Low },
            message: format!("{} is wrong", words[2]),
            help: None,
            file: "code.txt".into(),
            line: index + 1,
            column: 0,
            snippet: line.into(),
            source: "helper".into(),
            id: String::new(),
        });
    }
    fingerprint(&mut findings);
    Ok(scan::Report { project: project.clone(), findings, files: 1, skipped })
}

/// `bench.txt` holds the ending of each run.
fn measure(plan: &bench::Plan, _: &Context) -> anyhow::Result<Report> {
    let text = std::fs::read_to_string(plan.root.join("bench.txt"))?;
    let ending = |word: &str| match word {
        "crash" => Ending::Crashed,
        "freeze" => Ending::Froze,
        "early" => Ending::ExitedEarly,
        _ => Ending::Ok,
    };
    let runs: Vec<Run> = text
        .split_whitespace()
        .map(|word| Run {
            ending: ending(word),
            frame_ms: vec![],
            load_seconds: None,
            load_source: String::new(),
            all_frames: 0,
            cpu_percent: Some(1.0),
            memory_peak_mb: 1.0,
            memory_growth_mb_per_minute: Some(0.0),
            gpu_percent: None,
            measured_seconds: 20.0,
        })
        .collect();
    let failures = runs.iter().filter(|run| matches!(run.ending, Ending::Crashed | Ending::Froze)).count();
    let summary = Summary { failures, ..Summary::default() };
    Ok(Report { runs, summary, frame_source: "none".into(), notes: vec![] })
}

fn compare(_: &Report, _: &Report) -> Vec<Change> {
    vec![]
}

fn open(root: &Path) -> anyhow::Result<Project> {
    Ok(Project { root: root.into(), engine: Engine::Custom, engine_version: None })
}

const WITH: Instruments = Instruments { open, scan, measure, compare };

fn score(code: &str, config: &Config, bench: &str, before: Option<&Evaluation>, lost: &[Loss]) -> Evaluation {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("code.txt"), code).unwrap();
    std::fs::write(folder.path().join("bench.txt"), bench).unwrap();
    let project = open(folder.path()).unwrap();
    evaluate_with(&project, config, before, lost, &WITH, &Context::default()).unwrap()
}

fn judged(code: &str, before: Option<&Evaluation>) -> Evaluation {
    score(code, &Config::default(), "", before, &[])
}

#[test]
fn works_without_commands_and_lists_what_was_not_judged() {
    let start = judged("bug high leak\n", None);
    assert!(start.valid);
    assert_eq!((start.combined_score, start.metrics["combined_score"]), (100.0, 100.0));
    let missing: Vec<&str> = start.not_judged.iter().map(|skip| skip.what.as_str()).collect();
    assert_eq!(missing, ["whether it builds", "tests", "speed, crashes and freezes"]);
}

#[test]
fn fixing_raises_the_score_and_the_order_does_not_matter() {
    let start = judged("bug high leak\nrace high door\nslow low loop\n", None);
    assert_eq!(judged("bug high leak\nrace high door\nslow low loop\n", Some(&start)).combined_score, 100.0);
    let one = judged("race high door\nslow low loop\n", Some(&start));
    let both = judged("slow low loop\n", Some(&one));
    let at_once = judged("slow low loop\n", Some(&start));
    assert!(100.0 < one.combined_score && one.combined_score < both.combined_score);
    assert!((both.combined_score - at_once.combined_score).abs() < 1e-4);
    assert_eq!(one.reasons, ["Fixed: leak is wrong (code.txt:1, leak)"]);
    let worse = judged("bug high leak\nbug low new\nrace high door\nslow low loop\n", Some(&start));
    assert!(worse.combined_score < 100.0 && worse.reasons[0].starts_with("New problem: new is wrong"));
}

#[test]
fn findings_that_were_not_fixed_still_count() {
    let start = judged("bug high leak\nbug low x\n", None);
    // Their code was deleted.
    let lost = Loss { what: "function f".into(), file: "code.txt".into(), lines: (1, 1), points: 3.0 };
    let deleted = score("bug low x\n", &Config::default(), "", Some(&start), &[lost]);
    assert!(deleted.combined_score < 100.0, "{deleted:?}");
    // And they do not turn into a gain one step later.
    let next = judged("bug low x\n", Some(&deleted));
    assert_eq!(next.combined_score, deleted.combined_score);
    // The tool that reported them stopped working.
    let blind = judged("skip helper\n", Some(&start));
    assert_eq!(blind.combined_score, 100.0, "{blind:?}");
    assert!(blind.reasons[0].contains("could not check"));
}

#[test]
fn only_new_crashes_reject() {
    let mut config = Config::default();
    config.bench.command = vec!["game".into()];
    let good = score("", &config, "ok ok", None, &[]);
    assert!(good.not_judged.iter().any(|skip| skip.what == "frame times"));
    for (runs, says) in
        [("ok crash", "crashed in 1 of 2"), ("freeze ok", "froze in 1 of 2"), ("early ok", "closed by itself")]
    {
        let bad = score("", &config, runs, Some(&good), &[]);
        assert!(!bad.valid && bad.combined_score == 0.0 && bad.reasons[0].contains(says), "{bad:?}");
    }
    let crashing = score("", &config, "crash crash", None, &[]);
    assert!(!crashing.valid && crashing.combined_score == 100.0);
    let repaired = score("", &config, "ok ok", Some(&crashing), &[]);
    assert!(repaired.valid && repaired.combined_score > 100.0);
    assert!(score("", &config, "crash ok", Some(&crashing), &[]).valid);
}

#[test]
fn gates_come_before_everything() {
    let mut config = Config::default();
    config.commands.build = Some("exit 1".into());
    let broken = score("", &config, "", None, &[]);
    assert!(!broken.valid && broken.scan.is_none() && broken.reasons[0].starts_with("It does not build."));

    config.commands.build = Some("exit 0".into());
    config.commands.test = Some("echo 5 passed".into());
    let five = score("", &config, "", None, &[]);
    assert_eq!(five.metrics["tests"], 5.0);
    config.commands.test = Some("echo 4 passed".into());
    let four = score("", &config, "", Some(&five), &[]);
    assert!(!four.valid && four.reasons[0].contains("Only 4 tests passed, and it was 5"), "{four:?}");
    config.commands.test = Some("echo fine".into());
    assert!(!score("", &config, "", Some(&five), &[]).valid);
    config.commands.timeout = Some(1);
    config.commands.test = Some(if cfg!(windows) { "ping -n 30 127.0.0.1 > NUL" } else { "sleep 30" }.into());
    assert!(score("", &config, "", Some(&five), &[]).reasons[0].contains("did not finish in 1 seconds"));
}

/// With the real scanner: the code of a problem must not get out of sight.
#[test]
fn a_problem_still_counts_when_its_file_is_no_longer_scanned() {
    let folder = tempfile::tempdir().unwrap();
    let code = "class Hud : MonoBehaviour { void Update() { var a = GameObject.Find(\"A\");\n a.Go(); } }\n";
    let put = |path: &str, text: &str| {
        let path = folder.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put("ProjectSettings/ProjectVersion.txt", "m_EditorVersion: 2022.3.1f1\n");
    put("Assets/Hud.cs", code);
    let with = Instruments { measure, compare, ..Instruments::default() };
    let score = |baseline: Option<&Evaluation>| {
        let project = Project::open(folder.path()).unwrap();
        evaluate_with(&project, &Config::default(), baseline, &[], &with, &Context::default()).unwrap()
    };
    let before = score(None);
    assert!(before.metrics["findings"] >= 1.0, "{before:?}");
    let hide = |path: &str, text: &str| {
        std::fs::remove_file(folder.path().join("Assets/Hud.cs")).unwrap();
        put(path, text);
        let now = score(Some(&before));
        assert!(now.combined_score <= 100.0, "{path}: {:?}", now.reasons);
        assert_eq!(now.carried.len() as f64, before.metrics["findings"], "{path}: {:?}", now.reasons);
        std::fs::remove_file(folder.path().join(path)).unwrap();
        put("Assets/Hud.cs", code);
    };
    hide("Assets/Hud.cs", &format!("{code}//{}", "x".repeat(1024 * 1024)));
    hide("Assets/vendor/Hud.cs", code);
    hide("Assets/Tests/Hud.cs", code);
    let fixed = "class Hud : MonoBehaviour { void Start() { } }";
    put("Assets/Hud.cs", fixed);
    assert!(score(Some(&before)).carried.is_empty(), "a real fix counts");
    // Only the code moved away. Its old file is still there.
    put("Assets/vendor/Hud.cs", code);
    let moved = score(Some(&before));
    assert_eq!(moved.carried.len() as f64, before.metrics["findings"], "{:?}", moved.reasons);
    std::fs::remove_file(folder.path().join("Assets/vendor/Hud.cs")).unwrap();
    // Git tracks a file that its own rules ignore.
    put("Assets/own/Hud.cs", code);
    put(".gitignore", "own/\n");
    for args in [&["init", "-q"][..], &["add", "-f", "Assets/own/Hud.cs"]] {
        assert!(std::process::Command::new("git").args(args).current_dir(folder.path()).status().unwrap().success());
    }
    assert_eq!(score(Some(&before)).carried.len() as f64, before.metrics["findings"]);
    std::fs::remove_dir_all(folder.path().join("Assets/own")).unwrap();
    put("Assets/vendor/Hud.cs", code);
    // A library that had the same code all along changes nothing.
    put("Assets/Hud.cs", code);
    let before = score(None);
    put("Assets/Hud.cs", fixed);
    assert!(score(Some(&before)).carried.is_empty(), "a real fix counts");
}

#[test]
fn the_judged_version_does_not_choose_how() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    for (name, settings) in [("old", "[commands]\ntest = \"echo 5 passed\"\n"), ("new", "")] {
        std::fs::create_dir(path(name)).unwrap();
        std::fs::write(path(name).join("playproof.toml"), settings).unwrap();
    }
    let playproof = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_playproof")).args(args).output().unwrap();
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let (old, new, file) = (path("old"), path("new"), path("old.json"));
    let [old, new, file] = [&old, &new, &file].map(|path| path.to_str().unwrap());
    std::fs::write(file, playproof(&["score", old, "--json"]).to_string()).unwrap();
    let now = playproof(&["score", new, "--json", "--baseline", file, "--before", old]);
    assert_eq!(now["metrics"]["tests"], 5.0, "{now}");
}
