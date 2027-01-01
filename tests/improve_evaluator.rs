//! Runs `openevolve/evaluator.py` inside OpenEvolve's own Evaluator and database. No LLM is used.
use std::process::Command;

/// Stands in for the program: it finds a problem on every line with `slow`, and refuses `broken`.
const PLAYPROOF: &str = r#"
import json, pathlib, sys
args = sys.argv[2:]
text = (pathlib.Path(args[0]) / "src/game.cs").read_text()
judged = "--baseline" in args
if judged:
    assert pathlib.Path(args[args.index("--baseline") + 1]).exists()
    assert "slow slow" in (pathlib.Path(args[args.index("--before") + 1]) / "src/game.cs").read_text()
if "broken" in text:
    print(json.dumps({"valid": False, "combined_score": 0, "metrics": {"valid": 0, "combined_score": 0}, "scan": None, "reasons": ["It does not build."]}))
    sys.exit(1)
problems = text.count("slow")
score = 100.0 * 12 / (10 + problems) if judged else 100.0
print(json.dumps({"valid": True, "combined_score": score, "metrics": {"valid": 1, "combined_score": score, "problems": problems, "speed": 100.0}, "scan": {"findings": []}, "reasons": ["Fixed something."]}))
"#;

const TEST: &str = r#"
import asyncio, pathlib, sys
from openevolve.config import DatabaseConfig, EvaluatorConfig
from openevolve.database import Program, ProgramDatabase
from openevolve.evaluator import Evaluator

evaluator_file, game = sys.argv[1], sys.argv[2]
config = EvaluatorConfig(cascade_evaluation=False, max_retries=0, evaluator_args={"game": game, "file": "src/game.cs"})
evaluator = Evaluator(config, evaluator_file, suffix=".cs")
database = ProgramDatabase(DatabaseConfig(feature_dimensions=["problems", "speed"], num_islands=1))
for name, code in [("start", "slow slow"), ("broken", "broken"), ("better", "slow"), ("same", "slow  slow")]:
    metrics = asyncio.run(evaluator.evaluate_program(code, name))
    database.add(Program(id=name, code=code, metrics=metrics))
    artifacts = evaluator.get_pending_artifacts(name)
    assert artifacts["playproof"], name
assert database.get_best_program().id == "better", database.get_best_program()
assert database.get("start").metrics["combined_score"] == 100.0
assert database.get("broken").metrics["error"] == "It does not build."
assert pathlib.Path(game, "src/game.cs").read_text() == "slow slow", "the game itself was changed"
print("worked")
"#;

#[test]
fn openevolve_can_use_the_evaluator() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    std::fs::create_dir_all(path("game/src")).unwrap();
    std::fs::write(path("game/src/game.cs"), "slow slow").unwrap();
    std::fs::write(path("test.py"), TEST).unwrap();
    std::fs::write(path("stand_in.py"), PLAYPROOF).unwrap();
    let uv = |args: &[&str]| {
        let mut command = Command::new("uv");
        command.args(["run", "--no-project", "--with", "openevolve==0.4.3", "python"]).args(args);
        command
    };
    if !uv(&["-c", "import openevolve"]).output().is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: uv or the openevolve package is not available");
        return;
    }
    // A program of this system's own kind that starts the stand-in.
    let python = uv(&["-c", "import sys; print(sys._base_executable)"]).output().unwrap();
    let python = String::from_utf8(python.stdout).unwrap().trim().to_owned();
    let (name, text) = if cfg!(windows) {
        ("playproof.bat", format!("@\"{python}\" \"{}\" %*\r\n", path("stand_in.py").display()))
    } else {
        ("playproof", format!("#!/bin/sh\nexec \"{python}\" \"{}\" \"$@\"\n", path("stand_in.py").display()))
    };
    std::fs::write(path(name), text).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(path(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let output = uv(&[])
        .arg(path("test.py"))
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/openevolve/evaluator.py"))
        .arg(path("game"))
        .env("PLAYPROOF", path(name))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && text.contains("worked"), "{text}");
}
