//! Extensions through the real command line, in a folder shaped like a release.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

struct Release(tempfile::TempDir);

impl Release {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("extensions")).unwrap();
        std::fs::create_dir(home.path().join("game")).unwrap();
        std::fs::write(home.path().join("game/Player.cs"), "class A {\n  // FIXME: jumps twice\n}\n").unwrap();
        Self(home)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn game(&self) -> String {
        self.path().join("game").display().to_string()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_playproof"))
            .args(args)
            .env("PLAYPROOF_HOME", self.path())
            .env("CARGO_NET_OFFLINE", "true")
            .output()
            .unwrap()
    }

    /// The JSON answer of a command that must work.
    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["--json"], args].concat());
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// The error of a command that must fail with exit code 2.
    fn error(&self, args: &[&str]) -> String {
        let output = self.run(&[&["--json"], args].concat());
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        answer["error"].as_str().unwrap().into()
    }

    /// An extension whose whole program is this Python code.
    fn python(&self, name: &str, code: &str, extra: &str) -> PathBuf {
        let folder = self.path().join("extensions").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let about = format!(
            "name = '{name}'\nversion = '1'\napi = 1\ncommand = ['python', 'main.py']\nprovides = ['scan']\n{extra}"
        );
        std::fs::write(folder.join("extension.toml"), about).unwrap();
        std::fs::write(folder.join("main.py"), code).unwrap();
        folder
    }
}

/// Some computers lack some languages. Those tests skip themselves and say so.
fn has(program: &str) -> bool {
    let found = which::which(program).is_ok();
    if !found {
        eprintln!("skipped: {program} is not installed");
    }
    found
}

fn python() -> bool {
    let found = playproof::extensions::interpreter("python").is_some();
    if !found {
        eprintln!("skipped: python is not installed");
    }
    found
}

/// new, build, check, run and list, as an agent would.
fn whole_life(language: &str) {
    let release = Release::new();
    let made = release.json(&["ext", "new", "find-notes", "--language", language]);
    assert_eq!(made["name"], "find-notes");
    release.json(&["ext", "build", "find-notes"]);

    let checks = release.json(&["ext", "check", "find-notes"]);
    assert_eq!(checks["extensions"][0]["ok"], true, "{checks}");
    assert_eq!(checks["extensions"][0]["passed"][0], "scan", "{checks}");

    let game = release.game();
    let found = release.json(&["ext", "run", "--project", &game, "--action", "scan", "find-notes"]);
    let finding = &found["findings"][0];
    assert_eq!(finding["rule"], "find-notes-fixme");
    assert_eq!((&finding["file"], finding["line"].as_u64()), (&"Player.cs".into(), Some(2)));
    assert_eq!(finding["source"], "ext:find-notes");
    assert_eq!(finding["id"].as_str().unwrap().len(), 16);

    let said = release.json(&["ext", "run", "--project", &game, "find-notes", "one", "--two"]);
    let text = said["output"].as_str().unwrap();
    assert!(text.contains("one") && text.contains("--two"), "{text}");

    let list = release.json(&["ext", "list"]);
    assert_eq!(list["extensions"][0]["ready"], true, "{list}");
}

#[test]
fn rust_extension_from_start_to_end() {
    whole_life("rust");
}

#[test]
fn python_extension_from_start_to_end() {
    if python() {
        whole_life("python");
    }
}

#[test]
fn node_extension_from_start_to_end() {
    if has("node") {
        whole_life("node");
    }
}

/// The scripts a release holds do the same as `playproof ext build`.
#[test]
fn the_build_script_builds() {
    let (script, shell): (_, &[&str]) = if cfg!(windows) {
        ("build-extension.ps1", &["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
    } else {
        ("build-extension.sh", &["sh"])
    };
    if !has(shell[0]) || !python() {
        return;
    }
    let release = Release::new();
    let program = format!("playproof{}", std::env::consts::EXE_SUFFIX);
    std::fs::create_dir(release.path().join("bin")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_playproof"), release.path().join("bin").join(program)).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join(script), release.path().join(script)).unwrap();
    let folder = release.python("good", "print('{}')", "");
    let build = || {
        // From another folder, and without PLAYPROOF_HOME: the script must find its own release.
        let mut command = Command::new(shell[0]);
        command.args(&shell[1..]).arg(release.path().join(script)).arg("good");
        command.current_dir(std::env::temp_dir()).env_remove("PLAYPROOF_HOME").output().unwrap()
    };
    let output = build();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("no syntax errors"), "{output:?}");

    std::fs::write(folder.join("main.py"), "def broken(:\n").unwrap();
    let output = build();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("main.py"), "{output:?}");
}

#[test]
fn a_build_error_shows_the_compiler_message() {
    let release = Release::new();
    release.json(&["ext", "new", "broken"]);
    assert!(release.error(&["ext", "run", "broken"]).contains("playproof ext build broken"));
    let main = release.path().join("extensions/broken/src/main.rs");
    std::fs::write(main, "fn main() { let x: u8 = \"text\"; }").unwrap();
    assert!(release.error(&["ext", "build", "broken"]).contains("mismatched types"));
}

#[test]
fn bad_extensions_become_clear_messages() {
    if !python() {
        return;
    }
    let release = Release::new();
    let bad = [
        ("slow", "import time\ntime.sleep(60)", "timeout = 1", "did not finish within 1 seconds"),
        ("crash", "import sys\nsys.exit('the disk is on fire')", "", "the disk is on fire"),
        ("chatty", "print('hello there')", "", "stdout must hold only the reply"),
        ("flood", "while True: print('x' * 100000)", "", "printed more than"),
        ("noisy", "import sys\nwhile True: print('x' * 100000, file=sys.stderr)", "timeout = 1", "did not finish"),
        ("typo", "print('{\"finding\": []}')", "", "unknown field `finding`"),
        ("vague", "print('{\"findings\": [{\"rule\": \"x\"}]}')", "", "finding 1: missing field"),
        ("silent", "", "", "not one valid JSON reply"),
    ];
    for (name, code, extra, _) in &bad {
        release.python(name, code, extra);
    }
    let start = Instant::now();
    let output = release.run(&["--json", "ext", "check"]);
    assert!(start.elapsed() < Duration::from_secs(40), "{:?}", start.elapsed());
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let checks: Value = serde_json::from_slice(&output.stdout).unwrap();
    for (name, _, _, message) in &bad {
        let found = checks["extensions"].as_array().unwrap().iter().find(|it| it["name"] == *name).unwrap();
        assert!(found["problems"][0].as_str().unwrap().contains(message), "{name}: {found}");
    }
}

#[test]
fn a_program_it_left_running_does_not_hold_us_up() {
    if !python() {
        return;
    }
    let release = Release::new();
    let code = "import subprocess, sys\n\
                subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(20)'])\n\
                print('{\"output\": \"done\"}')";
    release.python("parent", code, "");
    let start = Instant::now();
    assert_eq!(release.json(&["ext", "run", "--project", &release.game(), "parent"])["output"], "done");
    assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
}

#[test]
fn broken_folders_are_listed_and_names_stay_inside() {
    let release = Release::new();
    std::fs::create_dir(release.path().join("extensions/empty")).unwrap();
    let list = release.json(&["ext", "list"]);
    assert!(list["extensions"][0]["problem"].as_str().unwrap().contains("extension.toml"), "{list}");
    for name in ["../escape", "A", "con"] {
        release.error(&["ext", "new", name]);
        release.error(&["ext", "run", name]);
    }
    assert!(!release.path().join("escape").exists());
    release.json(&["ext", "new", "mine", "--language", "python"]);
    assert!(release.error(&["ext", "new", "mine"]).contains("exists already"));
}
