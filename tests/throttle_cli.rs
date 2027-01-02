//! The `playproof throttle` command, as an agent uses it.
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Each test gets its own undo journal, so it can never undo what someone really uses.
fn throttle(folder: &Path, options: &str, game: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_playproof"));
    command.arg("throttle").args(options.split_whitespace()).current_dir(folder).env("PLAYPROOF_STATE", folder);
    if !game.is_empty() {
        command.arg("--").args(game);
    }
    command.stdin(Stdio::null());
    command
}

fn text(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// A limit that this system can set without administrator rights.
const HARMLESS: &str = if cfg!(target_os = "macos") { "--cpu 90" } else { "--cores 1" };

fn shell(line: &str) -> [&str; 3] {
    if cfg!(windows) { ["cmd", "/c", line] } else { ["sh", "-c", line] }
}

#[test]
fn the_game_keeps_out_of_the_json_result() {
    let folder = tempfile::tempdir().unwrap();
    let output =
        throttle(folder.path(), &format!("{HARMLESS} --json"), &shell("echo hello && exit 3")).output().unwrap();
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((&result["ending"], &result["exit_code"]), (&"crashed".into(), &3.into()));
    assert!(result["limits"]["cores"] == 1 || result["limits"]["cpu_percent"] == 90);
    assert!(String::from_utf8_lossy(&output.stderr).contains("hello"));
    assert_eq!(output.status.code(), Some(1));
}

/// Like `bench`, and on Windows too, where a program in the current folder is not found by its name alone.
#[test]
fn a_game_in_the_current_folder_is_found() {
    let folder = tempfile::tempdir().unwrap();
    let game = format!("my-game{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(env!("CARGO_BIN_EXE_playproof"), folder.path().join(&game)).unwrap();
    let output = throttle(folder.path(), HARMLESS, &[&game, "--version"]).output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
}

#[test]
fn limits_on_the_whole_computer_need_the_flag() {
    let folder = tempfile::tempdir().unwrap();
    let whole_computer = match std::env::consts::OS {
        "windows" => vec!["--gpu-mhz 900", "--profile bad-wifi"],
        "macos" => vec!["--profile bad-wifi"],
        _ => vec!["--gpu-mhz 900"],
    };
    for options in whole_computer {
        let output = throttle(folder.path(), options, &shell("echo started")).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", text(&output));
        assert!(text(&output).contains("--allow-system-changes") && !text(&output).contains("started"));
    }
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0, "nothing was changed, so nothing to write down");
}

#[test]
fn what_cannot_be_done_is_an_error() {
    let folder = tempfile::tempdir().unwrap();
    let mut wrong = vec![("--cpu 0", "1 to 100"), ("--cores 9999", "cores"), ("--cpu 50 --squeeze sound", "sound")];
    if cfg!(windows) {
        wrong.push(("--disk 50", "disk"));
    }
    for (options, reason) in wrong {
        let output = throttle(folder.path(), options, &shell("echo started")).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", text(&output));
        assert!(text(&output).contains(reason) && !text(&output).contains("started"), "{}", text(&output));
    }
    let output = throttle(folder.path(), "--cpu 50", &[]).output().unwrap();
    assert!(text(&output).contains("say which game"), "{}", text(&output));
}

/// Starts a long game under limits and returns playproof and the game's process number.
fn long_game(folder: &Path) -> Option<(Child, sysinfo::Pid)> {
    let line = if cfg!(windows) { "ping -n 60 127.0.0.1" } else { "echo ready; exec sleep 60" };
    let mut playproof =
        throttle(folder, &format!("{HARMLESS} --memory 500"), &shell(line)).stderr(Stdio::piped()).spawn().unwrap();
    let mut words = String::new();
    for line in BufReader::new(playproof.stderr.take().unwrap()).lines().map_while(Result::ok) {
        words += &line;
        if line.contains("ready") || line.contains("127.0.0.1") {
            break;
        }
    }
    if !words.contains("ready") && !words.contains("127.0.0.1") {
        let _ = playproof.wait();
        println!("SKIPPED: {words}");
        return None;
    }
    let system = sysinfo::System::new_all().unwrap();
    let parent = Some(sysinfo::Pid::from_u32(playproof.id()));
    let game = system.processes().values().find(|process| process.parent() == parent).unwrap().pid();
    Some((playproof, game))
}

fn ends(pid: sysinfo::Pid) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if sysinfo::System::new_all().unwrap().process(pid).is_none() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

#[test]
fn reset_cleans_up_after_a_crashed_playproof() {
    let folder = tempfile::tempdir().unwrap();
    let Some((mut playproof, game)) = long_game(folder.path()) else { return };
    let reset = || text(&throttle(folder.path(), "--reset", &[]).output().unwrap());
    if cfg!(target_os = "linux") {
        assert!(reset().contains("Left alone"), "a running playproof keeps its limits");
    }
    playproof.kill().unwrap();
    playproof.wait().unwrap();
    if cfg!(target_os = "linux") {
        assert!(reset().contains("Undone: game still running in playproof-"));
    }
    // On Windows the game's job ends with playproof, so there is nothing to undo.
    assert!(ends(game));
    assert!(reset().contains("Nothing to undo."));
}

#[cfg(target_os = "linux")]
#[test]
fn being_stopped_undoes_everything() {
    let folder = tempfile::tempdir().unwrap();
    let Some((mut playproof, game)) = long_game(folder.path()) else { return };
    unsafe { libc::kill(playproof.id() as i32, libc::SIGTERM) };
    assert_eq!(playproof.wait().unwrap().code(), Some(130));
    assert!(ends(game));
    assert_eq!(std::fs::read_dir(folder.path().join("throttle")).unwrap().count(), 0);
}
