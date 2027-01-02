//! Runs the real `playproof scan`, with no helper tools and no internet.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// With an empty PATH and an empty home, the results do not depend on what is installed here.
fn playproof(args: &[&str]) -> Output {
    let empty = std::env::temp_dir().join("playproof-no-tools");
    let program = env!("CARGO_BIN_EXE_playproof");
    Command::new(program).args(args).env("PATH", &empty).env("PLAYPROOF_HOME", &empty).output().unwrap()
}

fn scan(game: &Path, more: &[&str]) -> Value {
    let output = playproof(&[&["scan", game.to_str().unwrap(), "--json"], more].concat());
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).expect("stdout is one JSON value")
}

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("samples")
}

fn list<'v>(report: &'v Value, key: &str) -> &'v [Value] {
    report[key].as_array().unwrap()
}

/// A finding is right when a problem is planted on its line. A problem names the rule that should find it, or null when
/// it is a mistake in the game's own logic, which no rule can know.
fn fits(finding: &Value, problem: &Value) -> bool {
    finding["file"] == problem["file"]
        && finding["line"] == problem["line"]
        && (problem["rule"].is_null() || finding["rule"] == problem["rule"])
}

/// Run with `--nocapture` to see the numbers.
#[test]
fn finds_the_planted_problems_and_nothing_else() {
    let (mut planted, mut found, mut false_alarms, mut wrong) = (0, 0, 0, vec![]);
    println!("{:<12} {:>8} {:>6} {:>13}", "game", "planted", "found", "false alarms");
    let mut games: Vec<_> = std::fs::read_dir(samples()).unwrap().map(|entry| entry.unwrap().path()).collect();
    games.retain(|game| game.is_dir());
    games.sort();
    assert!(games.len() >= 10);
    for game in games {
        let name = game.file_name().unwrap().to_string_lossy();
        let expected = std::fs::read_to_string(game.join("expected.json")).unwrap();
        let expected: Value = serde_json::from_str(&expected).unwrap();
        let report = scan(&game, &[]);
        assert_eq!(report["project"]["engine"], expected["engine"], "{name}");

        let (problems, findings) = (list(&expected, "problems"), list(&report, "findings"));
        let missed: Vec<_> = problems.iter().filter(|problem| !findings.iter().any(|f| fits(f, problem))).collect();
        let extra: Vec<_> = findings.iter().filter(|f| !problems.iter().any(|problem| fits(f, problem))).collect();
        let right = problems.len() - missed.len();
        println!("{name:<12} {:>8} {right:>6} {:>13}", problems.len(), extra.len());
        (planted, found, false_alarms) = (planted + problems.len(), found + right, false_alarms + extra.len());

        wrong.extend(missed.iter().filter(|problem| !problem["rule"].is_null()).map(|p| format!("{name}: missed {p}")));
        wrong.extend(extra.iter().map(|finding| format!("{name}: false alarm {finding}")));
        for problem in problems.iter().filter(|problem| !problem["rule"].is_null()) {
            let same = findings.iter().filter(|finding| fits(finding, problem));
            wrong.extend(same.filter(|f| f["category"] != problem["category"]).map(|f| format!("{name}: kind of {f}")));
        }
    }
    println!("found {found} of {planted} ({}%), {false_alarms} false alarms", found * 100 / planted);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn filters_by_kind_and_severity() {
    let game = samples().join("unity");
    let races = scan(&game, &["--category", "race"]);
    assert!(!list(&races, "findings").is_empty());
    assert!(list(&races, "findings").iter().all(|finding| finding["category"] == "race"));
    let high = scan(&game, &["--severity", "high"]);
    assert!(!list(&high, "findings").is_empty());
    assert!(list(&high, "findings").iter().all(|finding| finding["severity"] == "high"));
}

#[test]
fn says_what_it_did_not_check() {
    let skipped = |game: &str, what: &str| {
        let report = scan(&samples().join(game), &[]);
        let found = list(&report, "skipped").iter().find(|skipped| skipped["what"] == what);
        found.unwrap_or_else(|| panic!("{game} does not mention {what}"))["why"].as_str().unwrap().to_string()
    };
    assert!(skipped("unity", "semgrep").contains("not installed"));
    assert!(skipped("bevy", "cargo-clippy").contains("--deep"));
    assert!(skipped("gamemaker", "GameMaker Language syntax").contains("no maintained parser"));
    assert!(skipped("unreal", "cppcheck").contains("Unreal"));
}

#[test]
fn saves_sarif_and_reads_it_back() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("out.sarif");
    let report = scan(&samples().join("godot"), &["--sarif", file.to_str().unwrap()]);
    let sarif: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(sarif["version"], "2.1.0");
    assert_eq!(list(&sarif["runs"][0], "results").len(), list(&report, "findings").len());
}

#[test]
fn adds_the_findings_of_another_tool() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("main.cpp"), "int main() {\n  return gold;\n}\n").unwrap();
    let file = folder.path().join("other.sarif");
    let result = json!({
        "ruleId": "data-race", "level": "error", "message": { "text": "gold is read without a lock" },
        "locations": [{ "physicalLocation": { "artifactLocation": { "uri": "main.cpp" }, "region": { "startLine": 2 } } }]
    });
    let run = json!({ "tool": { "driver": { "name": "PVS-Studio" } }, "results": [result] });
    std::fs::write(&file, json!({ "version": "2.1.0", "runs": [run] }).to_string()).unwrap();

    let report = scan(folder.path(), &["--import", file.to_str().unwrap()]);
    let finding = &list(&report, "findings")[0];
    assert_eq!(finding["rule"], "data-race");
    assert_eq!(finding["category"], "race");
    assert_eq!(finding["severity"], "high");
    assert_eq!(finding["snippet"], "return gold;");
    assert!(!finding["id"].as_str().unwrap().is_empty());
}

#[test]
fn text_is_for_people() {
    let output = playproof(&["scan", samples().join("love").to_str().unwrap()]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("LÖVE 11.5: 3 files read, "), "{text}");
    assert!(text.contains("Fix: ") && text.contains("Not checked:"));
}

#[test]
fn a_missing_folder_or_broken_import_is_an_error() {
    assert_eq!(playproof(&["scan", "no-such-game"]).status.code(), Some(2));
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("broken.sarif");
    std::fs::write(&file, "not json").unwrap();
    let game = samples().join("love");
    let output = playproof(&["scan", game.to_str().unwrap(), "--import", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("broken.sarif"));
}
