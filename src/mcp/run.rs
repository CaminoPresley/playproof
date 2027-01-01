//! Runs playproof for one tool call: progress while it works, and a clean stop when time is up or the client leaves.
use super::schema::Call;
use anyhow::{Context as _, Result, bail};
use rmcp::RoleServer;
use rmcp::model::ProgressNotificationParam;
use rmcp::service::RequestContext;
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

/// How long playproof gets to stop the game and undo its limits by itself.
pub const GRACE: Duration = Duration::from_secs(8);
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// A sign of life when there is nothing new to say.
const QUIET_TICKS: u32 = 10;
const LINES_KEPT: usize = 40;

/// What playproof printed to stderr: its progress, and the reason when it fails.
type Notes = Arc<Mutex<Vec<String>>>;

pub async fn call(
    program: &Path,
    call: &Call,
    limit: Duration,
    game: Option<&tokio::sync::Mutex<()>>,
    mut closing: tokio::sync::watch::Receiver<bool>,
    context: &RequestContext<RoleServer>,
) -> Result<Vec<String>> {
    let mut given_up = std::pin::pin!(async {
        tokio::select! {
            () = context.ct.cancelled() => {}
            _ = closing.wait_for(|closing| *closing) => {}
        }
    });
    let notes = Notes::default();
    let _progress = Progress::start(context, notes.clone());
    let _turn = match game {
        Some(game) => {
            if game.try_lock().is_err() {
                add(&notes, "waiting for another call that runs a game".into());
            }
            tokio::select! {
                turn = game.lock() => Some(turn),
                () = &mut given_up => bail!("cancelled"),
            }
        }
        None => None,
    };
    let mut command = Command::new(program);
    if let Some(folder) = &call.folder {
        command.current_dir(folder);
    }
    let mut child = command
        .args(&call.arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("cannot start playproof")?;
    let stdout = tokio::spawn(read_all(child.stdout.take()));
    let stderr = tokio::spawn(read_lines(child.stderr.take(), notes.clone()));
    let status = tokio::select! {
        status = child.wait() => status?,
        () = tokio::time::sleep(limit) => {
            stop(&mut child).await;
            bail!(
                "stopped: it did not finish within {} seconds. Call it again with a larger timeout_seconds, or ask \
                 for less. If it was limiting the whole computer, call throttle with reset.\nLast messages:\n{}",
                limit.as_secs(),
                last(&notes)
            );
        }
        () = &mut given_up => {
            stop(&mut child).await;
            bail!("cancelled");
        }
    };
    // A game that outlives playproof could hold these open.
    let wait = Duration::from_secs(2);
    let stdout = tokio::time::timeout(wait, stdout).await.map_or(Ok(vec![]), |it| it)?;
    let _ = tokio::time::timeout(wait, stderr).await;
    let answer: Option<Value> = serde_json::from_slice(&stdout).ok();
    match (status.code(), answer) {
        (Some(0), Some(answer)) => Ok(vec![answer.to_string()]),
        (Some(1), Some(answer)) => Ok(vec![answer.to_string(), "The command worked, and its answer is no.".into()]),
        (Some(0 | 1), None) => Ok(vec![String::from_utf8_lossy(&stdout).into_owned()]),
        (Some(_), Some(answer)) if answer["error"].is_string() => bail!("{}", answer["error"].as_str().unwrap()),
        _ => bail!("playproof failed ({status}):\n{}", last(&notes)),
    }
}

fn add(notes: &Notes, line: String) {
    let mut notes = notes.lock().unwrap_or_else(|error| error.into_inner());
    if notes.len() == LINES_KEPT {
        notes.remove(0);
    }
    notes.push(line);
}

fn last(notes: &Notes) -> String {
    notes.lock().unwrap_or_else(|error| error.into_inner()).join("\n")
}

async fn read_all(stream: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut bytes = vec![];
    if let Some(mut stream) = stream {
        let _ = stream.read_to_end(&mut bytes).await;
    }
    bytes
}

async fn read_lines(stream: Option<impl AsyncRead + Unpin>, notes: Notes) {
    let Some(stream) = stream else { return };
    let (mut stream, mut line) = (BufReader::new(stream), vec![]);
    while let Ok(1..) = stream.read_until(b'\n', &mut line).await {
        let text = String::from_utf8_lossy(&line).trim_end().to_string();
        if !text.is_empty() {
            add(&notes, text);
        }
        line.clear();
    }
}

/// Sends progress while a call runs, when the client asked for it. Ends when dropped.
struct Progress(Option<tokio::task::JoinHandle<()>>);

impl Progress {
    fn start(context: &RequestContext<RoleServer>, notes: Notes) -> Self {
        let (token, peer, start) = (context.meta.get_progress_token(), context.peer.clone(), Instant::now());
        // On its own task: a client that does not read must not delay the time limit.
        Self(token.map(|token| {
            tokio::spawn(async move {
                let (mut sent, mut quiet) = (String::new(), 0);
                loop {
                    tokio::time::sleep(PROGRESS_EVERY).await;
                    let line = last(&notes).lines().last().unwrap_or("working").to_string();
                    quiet += 1;
                    if line == sent && quiet < QUIET_TICKS {
                        continue;
                    }
                    let seconds = start.elapsed().as_secs_f64();
                    let text = format!("{line} ({seconds:.0} s)");
                    (sent, quiet) = (line, 0);
                    let news = ProgressNotificationParam::new(token.clone(), seconds).with_message(text);
                    if peer.notify_progress(news).await.is_err() {
                        return;
                    }
                }
            })
        }))
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// Asks playproof to stop, so it can undo its limits, then ends whatever is left of it and the game.
async fn stop(child: &mut Child) {
    let Some(pid) = child.id() else { return };
    let family = family(pid);
    if let Ok(system) = sysinfo::System::new_all()
        && let Some(process) = system.process(sysinfo::Pid::from_u32(pid))
        // None where the system has no such signal (Windows): then it is ended at once.
        && process.kill_with(sysinfo::Signal::Interrupt).is_some()
    {
        let _ = tokio::time::timeout(GRACE, child.wait()).await;
    }
    if let Ok(system) = sysinfo::System::new_all() {
        for (pid, started) in family {
            // The start time tells it from a new program that got the same number.
            if let Some(process) = system.process(pid).filter(|process| process.start_time() == started) {
                process.kill();
            }
        }
    }
    let _ = child.kill().await;
}

/// A process and everything it started, with their start times. Asked for before the parent ends and the link is lost.
fn family(pid: u32) -> Vec<(sysinfo::Pid, u64)> {
    let Ok(system) = sysinfo::System::new_all() else { return vec![] };
    let mut family = vec![sysinfo::Pid::from_u32(pid)];
    let mut next = 0;
    while let Some(&parent) = family.get(next) {
        let children =
            system.processes().values().filter(|it| it.parent() == Some(parent) && it.thread_kind().is_none());
        family.extend(children.map(|it| it.pid()));
        next += 1;
    }
    family.into_iter().filter_map(|pid| Some((pid, system.process(pid)?.start_time()))).collect()
}
