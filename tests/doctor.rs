//! Runs the real `playproof doctor`, without the internet.
use serde_json::Value;
use std::process::{Command, Output};

fn doctor(args: &[&str]) -> Output {
    let empty = std::env::temp_dir().join("playproof-no-tools");
    let program = env!("CARGO_BIN_EXE_playproof");
    Command::new(program).arg("doctor").args(args).env("PATH", &empty).env("PLAYPROOF_HOME", &empty).output().unwrap()
}

#[test]
fn lists_every_helper_and_how_to_get_it() {
    let output = doctor(&["--json"]);
    assert_eq!(output.status.code(), Some(0));
    let doctor: Value = serde_json::from_slice(&output.stdout).unwrap();
    let tools = doctor["tools"].as_array().unwrap();
    for name in ["semgrep", "clang-tidy", "selene", "presentmon", "clumsy", "ilspycmd", "gdre_tools", "cpp2il", "godot"]
    {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap_or_else(|| panic!("{name} is missing"));
        assert!(!tool["adds"].as_str().unwrap().is_empty());
        assert!(tool["page"].as_str().unwrap().starts_with("https://"));
        assert!(tool["path"].is_null(), "{name} cannot be found with an empty PATH");
        // PresentMon and clumsy are only for Windows.
        let windows_only = matches!(name, "presentmon" | "clumsy");
        assert!(tool["install"].is_string() || (windows_only && !cfg!(windows)), "{name}");
    }
}

#[test]
fn refuses_what_it_cannot_install() {
    let unknown = doctor(&["--install", "selene", "quake"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown tool quake"));
    let other = doctor(&["--install", "semgrep"]);
    assert_eq!(other.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&other.stderr).contains("Install it with"));
}
