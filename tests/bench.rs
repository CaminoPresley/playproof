//! Runs a small game of our own through `bench::measure` and the command.
use playproof::bench::{Ending, Plan, Report, Verdict, compare, measure};
use playproof::{Context, config};
use std::path::PathBuf;
use std::process::{Command, Output};

/// `cargo test` builds it. A single `cargo test --test bench` needs `cargo build --example bench-game` first.
fn game() -> String {
    let folder = PathBuf::from(env!("CARGO_BIN_EXE_playproof")).parent().unwrap().join("examples");
    let game = folder.join(format!("bench-game{}", std::env::consts::EXE_SUFFIX));
    assert!(game.is_file(), "missing: run `cargo build --example bench-game`");
    game.to_str().unwrap().into()
}

fn bench(args: &str, warmup: f64, duration: f64, runs: usize) -> Report {
    let command = std::iter::once(game()).chain(args.split_whitespace().map(String::from)).collect();
    let settings = config::Bench { command, warmup, duration, runs, ..Default::default() };
    let plan = Plan { root: PathBuf::from("."), settings, limits: Default::default() };
    measure(&plan, &Context::default()).unwrap()
}

fn said(report: &Report, words: &str) -> bool {
    report.notes.iter().any(|note| note.contains(words))
}

/// How many test games run with this mark among their arguments.
fn left_over(mark: &str) -> usize {
    let system = sysinfo::System::new_all().unwrap();
    let with_mark = system.processes().values().filter(|process| process.cmd().iter().any(|arg| arg == mark));
    with_mark.filter(|process| process.name().to_string_lossy().contains("bench-game")).count()
}

#[test]
fn a_healthy_game_is_measured() {
    let report = bench("--fps 50 --load 0.6", 1.0, 2.0, 2);
    assert_eq!(report.frame_source, "frame-log");
    assert!(report.runs.iter().all(|run| run.ending == Ending::Ok), "{report:?}");
    let sum = &report.summary;
    let fps = sum.fps.unwrap();
    assert!((40.0..52.0).contains(&fps), "{fps}");
    let load = sum.load_seconds.unwrap();
    assert!((0.6..1.5).contains(&load), "{load}");
    assert!(sum.memory_peak_mb > 0.5, "{}", sum.memory_peak_mb);
    assert!(sum.cpu_percent.unwrap() < 60.0, "{report:?}");
    assert_eq!(sum.failures, 0);
}

#[test]
fn cpu_use_is_a_share_of_one_core() {
    let report = bench("--fps 50 --busy", 0.5, 2.0, 1);
    let cpu = report.summary.cpu_percent.unwrap();
    assert!((50.0..115.0).contains(&cpu), "{cpu}");
}

#[test]
fn stutters_are_counted() {
    let report = bench("--fps 100 --stutter 50", 0.5, 3.0, 1);
    let stutters = report.summary.stutters_per_minute.unwrap();
    // 50 frames of 10 ms and one wait of 60 ms: every 0.56 s, so 107 a minute. A busy computer adds its own.
    assert!((60.0..300.0).contains(&stutters), "{stutters}");
    assert!(report.summary.low_1_percent_fps.unwrap() < 25.0);
}

#[test]
fn a_leak_shows_as_growth() {
    let report = bench("--fps 50 --leak 20", 1.0, 3.0, 1);
    let growth = report.summary.memory_growth_mb_per_minute.unwrap();
    assert!((800.0..1400.0).contains(&growth), "20 MB a second is 1200 a minute, not {growth}");
}

#[test]
fn a_crash_is_reported_with_its_last_words() {
    let report = bench("--crash 1", 0.5, 20.0, 1);
    assert_eq!(report.runs[0].ending, Ending::Crashed);
    assert_eq!(report.summary.failures, 1);
    assert!(said(&report, "the dragon is null"), "{:?}", report.notes);
}

#[test]
fn a_freeze_is_reported_and_the_game_is_stopped() {
    let report = bench("--freeze 1 --mark-freeze", 0.5, 5.0, 1);
    assert_eq!(report.runs[0].ending, Ending::Froze, "{:?}", report.notes);
    assert!(said(&report, "no new frame"));
    assert_eq!(left_over("--mark-freeze"), 0);
}

#[test]
fn a_game_that_ends_by_itself_did_not_crash() {
    let report = bench("--quit 1", 0.3, 20.0, 1);
    assert_eq!(report.runs[0].ending, Ending::Ok);
    assert!(report.summary.fps.is_some());
    let report = bench("--quit 0.3", 5.0, 20.0, 1);
    assert_eq!(report.runs[0].ending, Ending::ExitedEarly);
    assert_eq!(report.summary.failures, 0);
}

#[test]
fn a_launcher_that_leaves_is_followed_and_its_game_stopped() {
    let report = bench("--launcher --fps 50 --leak 10 --mark-launcher", 1.0, 1.5, 1);
    assert_eq!(report.runs[0].ending, Ending::Ok, "{:?}", report.notes);
    assert!(report.summary.memory_growth_mb_per_minute.unwrap() > 200.0, "{report:?}");
    assert_eq!(left_over("--mark-launcher"), 0);
}

#[test]
fn without_frame_times_the_rest_is_reported() {
    let report = bench("--silent", 0.5, 1.0, 1);
    assert_eq!(report.runs[0].ending, Ending::Ok);
    if report.frame_source == "none" {
        assert!(report.summary.fps.is_none());
        assert!(said(&report, "no frame times, so no FPS"), "{:?}", report.notes);
    }
    assert!(report.summary.memory_peak_mb > 0.5);
}

#[test]
fn a_wrong_plan_is_an_error() {
    let plan = |settings| Plan { root: PathBuf::from("."), settings, limits: Default::default() };
    let error = |settings| format!("{:#}", measure(&plan(settings), &Context::default()).unwrap_err());
    let usual = || config::Bench { command: vec!["no-such-game-at-all".into()], ..Default::default() };
    assert!(error(config::Bench::default()).contains("no game to run"));
    assert!(error(usual()).contains("cannot find no-such-game-at-all"));
    assert!(error(config::Bench { runs: 0, ..usual() }).contains("at least one run"));
    assert!(error(config::Bench { warmup: f64::NAN, ..usual() }).contains("warmup"));
    assert!(error(config::Bench { inputs: Some("nowhere.json".into()), ..usual() }).contains("inputs"));
}

fn playproof(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_playproof")).args(args).output().unwrap()
}

#[test]
fn save_and_compare_see_a_faster_build_and_a_slower_one() {
    let folder = tempfile::tempdir().unwrap();
    let saved = folder.path().join("a.json");
    let (saved, game) = (saved.to_str().unwrap(), game());
    let run = |mode: &str, fps: &str| {
        let times = ["--json", "bench", "--runs", "4", "--warmup", "0.3", "--duration", "1", mode, saved, "--"];
        let output = playproof(&[&times[..], &[&game, "--fps", fps]].concat());
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("one JSON value on stdout");
        (output.status.code(), value)
    };
    let (code, report) = run("--save", "50");
    assert_eq!(code, Some(0), "{report}");
    assert!(report["runs"][0]["frames"].as_u64().unwrap() > 20);
    assert!(report["runs"][0].get("frame_ms").is_none(), "the frames stay out of an agent's way");
    // Far apart, because a busy computer widens the band, and the computers that run these tests are busy.
    let (code, report) = run("--compare", "15");
    assert_eq!((code, report["comparison"]["answer"].as_str()), (Some(1), Some("slower")), "{report}");
    let (code, report) = run("--compare", "200");
    assert_eq!((code, report["comparison"]["answer"].as_str()), (Some(0), Some("faster")), "{report}");
}

#[test]
fn a_project_is_built_before_it_runs() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    let write = |build: &str| {
        let game = serde_json::to_string(&game()).unwrap();
        let text = format!(
            "[commands]\nbuild = '{build}'\n[bench]\ncommand = [{game}]\nruns = 1\nwarmup = 0.2\nduration = 0.5\n"
        );
        std::fs::write(folder.path().join("playproof.toml"), text).unwrap();
    };
    write("echo \"two words\"> built.txt");
    let output = playproof(&["bench", root]);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(std::fs::read_to_string(folder.path().join("built.txt")).unwrap().contains("two words"));
    write("echo broken && exit 3");
    let output = playproof(&["bench", root]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("broken"));
}

#[test]
fn one_run_proves_nothing() {
    let (slow, fast) = (bench("--fps 20", 2.0, 1.0, 1), bench("--fps 100", 2.0, 1.0, 1));
    let changes = compare(&slow, &fast);
    assert!(changes.iter().all(|change| change.verdict == Verdict::Same), "{changes:?}");
    let fps = changes.iter().find(|change| change.metric == "fps").unwrap();
    assert!(fps.gain_percent > 100.0 && fps.noise_percent >= fps.gain_percent);
}
