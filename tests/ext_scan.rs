//! What the scanner gets from extensions. One test, because it sets PLAYPROOF_HOME for this whole process.
use playproof::extensions;
use playproof::project::{Engine, Project};

#[test]
fn the_scanner_gets_the_good_findings_and_a_reason_for_the_rest() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this is the only test in this process, and no other thread is running yet.
    unsafe { std::env::set_var("PLAYPROOF_HOME", home.path()) };
    let project = Project { root: home.path().into(), engine: Engine::Unity, engine_version: None };
    let (findings, skipped) = extensions::scan_all(&project);
    assert!(findings.is_empty() && skipped.is_empty(), "{skipped:?}");

    let python = if cfg!(windows) { "python" } else { "python3" };
    if which::which(python).is_err() {
        eprintln!("skipped: {python} is not installed");
        return;
    }
    let add = |name: &str, provides: &str, code: &str| {
        let folder = home.path().join("extensions").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let about = format!(
            "name = '{name}'\nversion = '1'\napi = 1\ncommand = ['python', 'main.py']\nprovides = ['{provides}']"
        );
        std::fs::write(folder.join("extension.toml"), about).unwrap();
        std::fs::write(folder.join("main.py"), code).unwrap();
    };
    let good = r#"
import json, sys
request = json.load(sys.stdin)
assert request["api"] == 1 and request["action"] == "scan" and request["project"]["engine"] == "unity"
found = {"rule": "r", "category": "race", "severity": "high", "message": "é", "file": "a.cs", "line": 3}
print(json.dumps({"findings": [found, {**found, "file": "../outside.cs"}]}))
"#;
    add("good", "scan", good);
    add("crash", "scan", "raise SystemExit('no')");
    add("numbers", "metrics", "print('{\"metrics\": {\"polygons\": 12}}')");

    let (findings, skipped) = extensions::scan_all(&project);
    assert_eq!(findings.len(), 1, "{findings:?} {skipped:?}");
    assert_eq!((findings[0].source.as_str(), findings[0].message.as_str()), ("ext:good", "é"));
    let what: Vec<_> = skipped.iter().map(|it| it.what.as_str()).collect();
    assert_eq!(what, ["ext:crash", "ext:good"], "{skipped:?}");

    let (metrics, skipped) = extensions::metrics_all(&project);
    assert_eq!((metrics["numbers.polygons"], skipped.len()), (12.0, 0));
}
