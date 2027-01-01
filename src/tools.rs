//! Helper tools made by others: finding them, running them, and installing the ones we can.
use crate::{Context, Outcome};
use anyhow::{Context as _, Result};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

#[derive(clap::Args)]
pub struct Args {
    /// Download and install these tools into playproof's own tools folder
    #[arg(long, value_name = "TOOL", num_args = 1..)]
    pub install: Vec<String>,
}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    anyhow::bail!("not built yet")
}

/// The folder playproof lives in. It holds `extensions/` and `tools/`.
/// `PLAYPROOF_HOME`, else the folder above `bin/`, else the program's own folder.
pub fn home() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("PLAYPROOF_HOME") {
        return Ok(home.into());
    }
    let program = std::env::current_exe().context("cannot find playproof's own folder")?;
    let program = program.canonicalize().unwrap_or(program);
    let folder = program.parent().context("playproof has no folder")?;
    let home =
        if folder.file_name().is_some_and(|name| name == "bin") { folder.parent().unwrap_or(folder) } else { folder };
    Ok(plain(home.to_path_buf()))
}

/// Drops Windows' `\\?\` prefix, which many programs cannot read.
pub fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => rest.into(),
        _ => path,
    }
}

/// Finds a program: first in `tools/<name>/` of playproof's folder, then on PATH.
pub fn find(name: &str) -> Option<PathBuf> {
    let own = home().ok().and_then(|home| which::which_in(name, Some(home.join("tools").join(name)), ".").ok());
    own.or_else(|| which::which(name).ok())
}

pub struct Output {
    /// None when it ran out of time and was stopped.
    pub status: Option<ExitStatus>,
    pub stdout: String,
    pub stderr: String,
    pub time: Duration,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status.is_some_and(|status| status.success())
    }
}

/// Runs a program to its end, or stops it after `limit`. Reads both outputs, so a chatty program cannot block.
pub fn capture(command: &mut Command, limit: Duration) -> Result<Output> {
    let start = Instant::now();
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start {name}"))?;
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() > limit {
            kill_tree(child.id());
            let _ = child.kill();
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let time = start.elapsed();
    Ok(Output { status, stdout: collect(out), stderr: collect(err), time })
}

type Pipe = std::sync::mpsc::Receiver<Vec<u8>>;

fn drain(stream: Option<impl Read + Send + 'static>) -> Pipe {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (Some(mut stream), mut part) = (stream, [0; 8192]) else { return };
        while let Ok(size @ 1..) = stream.read(&mut part) {
            if send.send(part[..size].to_vec()).is_err() {
                break;
            }
        }
    });
    receive
}

/// Reads what arrived. A grandchild that keeps the pipe open gets two seconds, then is left behind.
fn collect(pipe: Pipe) -> String {
    let (mut bytes, end) = (vec![], Instant::now() + Duration::from_secs(2));
    while let Ok(part) = pipe.recv_timeout(end.saturating_duration_since(Instant::now())) {
        bytes.extend(part);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Stops a program and everything it started.
pub fn kill_tree(pid: u32) {
    let Ok(system) = sysinfo::System::new_all() else { return };
    let mut family = vec![sysinfo::Pid::from_u32(pid)];
    let mut next = 0;
    while let Some(&parent) = family.get(next) {
        family.extend(
            system
                .processes()
                .values()
                .filter(|p| p.parent() == Some(parent) && p.thread_kind().is_none())
                .map(|p| p.pid()),
        );
        next += 1;
    }
    for pid in family {
        if let Some(process) = system.process(pid) {
            process.kill();
        }
    }
}
