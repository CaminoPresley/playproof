//! Starts an extension, sends it one request and reads its one reply.
use super::{API, Action, Extension, source};
use crate::project::Project;
use crate::report::{Finding, fingerprint};
use crate::scan::Skipped;
use crate::tools;
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// More than this is a program that lost control, not an answer.
const LARGEST_REPLY: usize = 16 << 20;
/// How much of its error output is kept, from the end.
const ERROR_TAIL: usize = 4 << 10;
/// How long a program it left running may hold the output open.
const GRACE: Duration = Duration::from_secs(2);

/// What an extension answered, after playproof checked it.
#[derive(Clone, Debug, Serialize)]
pub struct Reply {
    pub extension: String,
    pub action: Action,
    pub findings: Vec<Finding>,
    pub metrics: BTreeMap<String, f64>,
    pub output: Value,
    /// Findings that were not valid, and why.
    pub skipped: Vec<Skipped>,
}

/// The reply as the extension writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    findings: Vec<Value>,
    #[serde(default)]
    metrics: BTreeMap<String, f64>,
    #[serde(default)]
    output: Value,
}

impl Reply {
    pub fn text(&self) -> String {
        let mut parts = vec![];
        match &self.output {
            Value::Null => {}
            Value::String(text) => parts.push(text.clone()),
            other => parts.push(format!("{other:#}")),
        }
        parts.extend(self.metrics.iter().map(|(name, value)| format!("{name}: {value}")));
        parts.extend(self.findings.iter().map(|it| format!("{}:{}  {}  {}", it.file, it.line, it.rule, it.message)));
        parts.extend(self.skipped.iter().map(|it| format!("skipped: {}", it.why)));
        if parts.is_empty() {
            parts.push(format!("{} found nothing.", self.extension));
        }
        parts.join("\n")
    }
}

pub fn ask(extension: &Extension, action: Action, project: &Project, args: &[String]) -> Result<Reply> {
    let name = &extension.manifest.name;
    let provides = &extension.manifest.provides;
    ensure!(provides.contains(&action), "{name} does not provide {action}");
    // The extension runs in its own folder, so a path from the user's folder would not work there.
    let project = Project { root: std::path::absolute(&project.root)?, ..project.clone() };
    let request = json!({ "api": API, "action": action, "project": project, "args": args });
    let mut command = Command::new(extension.program()?);
    command
        .args(&extension.manifest.command[1..])
        .current_dir(&extension.folder)
        // Without this, Python on Windows reads and writes in an old character set.
        .env("PYTHONUTF8", "1");
    let (status, stdout, stderr) = exchange(command, format!("{request}\n"), extension.timeout())?;
    let said = if stderr.is_empty() { String::new() } else { format!(". It said:\n{stderr}") };
    ensure!(status.success(), "it failed ({status}){said}");
    let raw: Raw = match serde_json::from_slice(&stdout) {
        Ok(raw) => raw,
        Err(error) => bail!(
            "its answer is not one valid JSON reply ({error}). stdout must hold only the reply, and progress goes to \
             stderr. It began with: {:?}",
            String::from_utf8_lossy(&stdout[..stdout.len().min(200)])
        ),
    };
    let (mut findings, mut skipped) = (vec![], vec![]);
    for (index, value) in raw.findings.into_iter().enumerate() {
        match accept(value, &project.root) {
            Ok(finding) => findings.push(Finding { source: source(name), ..finding }),
            Err(error) => {
                skipped.push(Skipped { what: source(name), why: format!("finding {}: {error:#}", index + 1) })
            }
        }
    }
    fingerprint(&mut findings);
    let extension = name.clone();
    Ok(Reply { extension, action, findings, metrics: raw.metrics, output: raw.output, skipped })
}

/// Checks a finding, and makes its path one from the project folder with forward slashes.
fn accept(value: Value, root: &Path) -> Result<Finding> {
    let mut finding: Finding = serde_json::from_value(value)?;
    let path = PathBuf::from(&finding.file);
    let path = tools::slashes(path.strip_prefix(root).unwrap_or(&path));
    let inside = Path::new(&path).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    ensure!(!path.is_empty() && inside, "{:?} is not a file in the project", finding.file);
    finding.file = path.trim_start_matches("./").into();
    Ok(finding)
}

fn exchange(mut command: Command, request: String, limit: Duration) -> Result<(ExitStatus, Vec<u8>, String)> {
    let end = Instant::now() + limit;
    let program = command.get_program().to_string_lossy().into_owned();
    let child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = Running(child.with_context(|| format!("cannot start {program}"))?);
    let (stdin, stdout, stderr) = (child.0.stdin.take(), child.0.stdout.take(), child.0.stderr.take());
    // On its own thread: a program that never reads must not block us. Ending without reading is allowed.
    std::thread::spawn(move || stdin.map(|mut stdin| stdin.write_all(request.as_bytes())));
    let (stdout, stderr) = (pump(stdout), pump(stderr));

    let (mut reply, mut errors) = (vec![], vec![]);
    let mut exit: Option<(ExitStatus, Instant)> = None;
    loop {
        // Kept short all along, or a chatty program would fill the memory.
        while let Ok(part) = stderr.try_recv() {
            errors.extend(part);
            errors.drain(..errors.len().saturating_sub(ERROR_TAIL));
        }
        let closed = match stdout.recv_timeout(Duration::from_millis(20)) {
            Ok(part) => {
                reply.extend(part);
                ensure!(reply.len() <= LARGEST_REPLY, "it was stopped: it printed more than {LARGEST_REPLY} bytes");
                false
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(5));
                true
            }
        };
        if exit.is_none() {
            exit = child.0.try_wait()?.map(|status| (status, Instant::now()));
        }
        match exit {
            Some((status, at)) if closed || at.elapsed() > GRACE => {
                while let Ok(part) = stderr.recv_timeout(Duration::from_millis(100)) {
                    errors.extend(part);
                    errors.drain(..errors.len().saturating_sub(ERROR_TAIL));
                    if at.elapsed() > GRACE {
                        break;
                    }
                }
                return Ok((status, reply, String::from_utf8_lossy(&errors).trim().into()));
            }
            None if Instant::now() > end => bail!(
                "it was stopped: it did not finish within {} seconds. If it needs longer, set `timeout` in {}",
                limit.as_secs(),
                super::manifest::FILE
            ),
            _ => {}
        }
    }
}

/// Stops the program and its children when playproof gives up on it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            tools::kill_tree(self.0.id());
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Reads a stream on its own thread. Few parts wait at a time, so a flood stays in the program's own pipe.
fn pump(stream: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (send, receive) = std::sync::mpsc::sync_channel(64);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(file: &str) -> Value {
        json!({ "rule": "r", "category": "bug", "severity": "low", "message": "m", "file": file })
    }

    #[test]
    fn paths_become_project_paths() {
        let root = std::env::temp_dir().join("game");
        let inside = root.join("src").join("a.cs");
        let windows = cfg!(windows).then_some("src\\a.cs");
        for file in [inside.to_str().unwrap(), "src/a.cs", "./src/a.cs"].into_iter().chain(windows) {
            assert_eq!(accept(finding(file), &root).unwrap().file, "src/a.cs", "{file}");
        }
        for file in ["", "../other/a.cs", "src/../../a.cs", "/etc/passwd"] {
            assert!(accept(finding(file), &root).is_err(), "{file}");
        }
    }
}
