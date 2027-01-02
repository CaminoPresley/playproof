//! What playproof changed outside itself, written down before it happens, so a later run can undo it after a crash.
use super::gpu;
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, Once};
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Names, never commands: whoever can write the journal must not get to choose what an administrator runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Change {
    /// The GPU's clocks are limited.
    GpuClocks,
    /// clumsy is changing the network traffic.
    Clumsy { program: PathBuf },
    /// A game runs in this systemd scope.
    Scope { unit: String, user: bool },
}

impl Change {
    fn describe(&self) -> String {
        match self {
            Self::GpuClocks => "GPU clock limit".into(),
            Self::Clumsy { .. } => "network limit (clumsy)".into(),
            Self::Scope { unit, .. } => format!("game still running in {unit}"),
        }
    }

    /// False when there was nothing left to undo.
    fn undo(&self) -> Result<bool> {
        match self {
            Self::GpuClocks => gpu::reset().map(|()| true),
            Self::Clumsy { program } => stop_program(program),
            Self::Scope { unit, user } => stop_scope(unit, *user),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    /// Which playproof did it. The start time tells it apart from a later program with the same number.
    pid: u32,
    started: u64,
    change: Change,
}

/// A change in the journal. Dropping it undoes the change and crosses it out.
#[derive(Debug)]
pub struct Entry {
    path: PathBuf,
    change: Change,
}

impl Entry {
    /// For a change that did not happen after all.
    pub fn cross_out(self) {
        let _ = std::fs::remove_file(&self.path);
        std::mem::forget(self);
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let _turn = UNDOING.lock();
        match self.change.undo() {
            Ok(_) => drop(std::fs::remove_file(&self.path)),
            Err(error) => eprintln!(
                "playproof could not undo its {}: {error:#}. Try again with `playproof throttle --reset`.",
                self.change.describe()
            ),
        }
    }
}

/// Writes the change down. Call this before making it.
#[allow(dead_code)]
pub fn record(change: Change) -> Result<Entry> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    undo_when_stopped();
    let pid = std::process::id();
    let folder = folder()?;
    let path = folder.join(format!("{pid}-{}.json", COUNT.fetch_add(1, Ordering::Relaxed)));
    let record = Record { pid, started: start_time(pid).context("cannot read playproof's own start time")?, change };
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&path, serde_json::to_vec(&record)?))
        .with_context(|| format!("cannot write the undo journal {}", path.display()))?;
    Ok(Entry { path, change: record.change })
}

/// Undoes the changes of every playproof that is gone.
pub fn reset() -> Result<Vec<String>> {
    undo_entries(|record| {
        let running = start_time(record.pid) == Some(record.started);
        if running {
            eprintln!("Left alone: {}, in use by playproof {}.", record.change.describe(), record.pid);
        }
        !running
    })
}

fn undo_entries(wanted: impl Fn(&Record) -> bool) -> Result<Vec<String>> {
    let (mut undone, mut problems) = (vec![], vec![]);
    for path in std::fs::read_dir(folder()?).into_iter().flatten().flatten().map(|file| file.path()) {
        if path.extension().is_none_or(|kind| kind != "json") {
            continue;
        }
        let record = std::fs::read(&path).map_err(anyhow::Error::from);
        let record: Record = match record.and_then(|text| Ok(serde_json::from_slice(&text)?)) {
            Ok(record) => record,
            Err(error) => {
                problems.push(format!("cannot read {}: {error}", path.display()));
                continue;
            }
        };
        if !wanted(&record) {
            continue;
        }
        match record.change.undo() {
            Ok(something) => {
                undone.extend(something.then(|| record.change.describe()));
                let _ = std::fs::remove_file(&path);
            }
            Err(error) => problems.push(format!("{}: {error:#}", record.change.describe())),
        }
    }
    let so_far = if undone.is_empty() { String::new() } else { format!(" (undone: {})", undone.join(", ")) };
    ensure!(problems.is_empty(), "could not undo everything{so_far}: {}", problems.join("; "));
    Ok(undone)
}

/// One undoing at a time.
static UNDOING: Mutex<()> = Mutex::new(());

/// Ctrl+C and a closed terminal end the program without dropping anything, so undo from there too.
fn undo_when_stopped() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let handler = ctrlc::set_handler(|| {
            // Never let go: the main program must not go on and call a game stopped here a crash.
            let _turn = UNDOING.lock();
            if let Err(error) = undo_entries(|record| record.pid == std::process::id()) {
                eprintln!("{error:#}");
            }
            std::process::exit(130);
        });
        if handler.is_err() {
            eprintln!("Ctrl+C will not undo the limits: use `playproof throttle --reset` after it.");
        }
    });
}

/// `PLAYPROOF_STATE`, else the user's folder for data that should survive a restart.
fn folder() -> Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        variable("LOCALAPPDATA")
    } else {
        variable("XDG_STATE_HOME").or_else(|| Some(std::env::home_dir()?.join(".local/state")))
    };
    let state = variable("PLAYPROOF_STATE").or_else(|| Some(base?.join("playproof")));
    Ok(state.context("no folder for the undo journal: set PLAYPROOF_STATE")?.join("throttle"))
}

fn start_time(pid: u32) -> Option<u64> {
    let mut system = System::new().ok()?;
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    system.process(pid).map(|process| process.start_time())
}

/// Every running copy of this exact program file.
fn copies(program: &Path) -> Result<Vec<Pid>> {
    let mut system = System::new()?;
    let kind = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    Ok(system.processes().values().filter(|process| process.exe() == Some(program)).map(|p| p.pid()).collect())
}

pub fn is_running(program: &Path) -> Result<bool> {
    Ok(!copies(program)?.is_empty())
}

fn stop_program(program: &Path) -> Result<bool> {
    let found = copies(program)?;
    for pid in &found {
        tools::kill_tree(pid.as_u32());
    }
    for _ in 0..50 {
        if !is_running(program)? {
            return Ok(!found.is_empty());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    anyhow::bail!("{} does not stop (it may need administrator rights)", program.display())
}

fn stop_scope(unit: &str, user: bool) -> Result<bool> {
    ensure!(unit.starts_with("playproof-") && unit.ends_with(".scope"), "{unit} is not playproof's");
    let systemctl = |action: &[&str]| {
        let mut command = Command::new("systemctl");
        command.args(user.then_some("--user")).args(action).arg(unit);
        Ok::<_, anyhow::Error>(tools::capture(&mut command, Duration::from_secs(20))?.success())
    };
    if !systemctl(&["is-active", "--quiet"])? {
        return Ok(false);
    }
    systemctl(&["kill", "--signal=KILL"])?;
    for _ in 0..100 {
        if !systemctl(&["is-active", "--quiet"])? {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("{unit} does not stop")
}
