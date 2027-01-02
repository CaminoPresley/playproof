//! Limits on macOS, which has no cgroups: what the system cannot hold a game to is refused.
//!
//! - CPU: the game is paused and continued many times a second. It gets every core, but only for its share of
//!   the time, so each thread looks slower. macOS has no way to hold a program to some of the cores.
//! - Memory: a game that goes over the limit is killed, as the system does when memory runs out. macOS can set
//!   such a limit itself (`taskpolicy -m`), but only for the first process and not for what that one starts.
//! - Network: dummynet pipes, for the whole computer and with administrator rights.
use super::{Limits, Network, Running, Undo};
use crate::tools;
use anyhow::{Context, Result, bail, ensure};
use std::io::{ErrorKind, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

pub fn apply(limits: &Limits, mut command: Command) -> Result<Running> {
    let Limits { cpu_percent, cores, memory_mb, network, gpu_mhz, disk_mbps } = limits;
    ensure!(cores.is_none(), "macOS cannot limit a game to a number of cores. Use a CPU limit instead");
    ensure!(gpu_mhz.is_none(), "macOS cannot set the GPU's clock speed");
    ensure!(disk_mbps.is_none(), "macOS cannot limit a game's disk speed");
    ensure!(cpu_percent.is_none_or(|percent| (1..=100).contains(&percent)), "the CPU limit must be 1 to 100 percent");
    ensure!(*memory_mb != Some(0), "the memory limit must be above 0 MB");

    let mut undo: Vec<Undo> = vec![];
    if let Some(network) = network {
        let shaping = Shaping::start(network)?;
        undo.push(Box::new(move || drop(shaping)));
    }
    super::as_real_user(&mut command)?;
    let cpu_percent = cpu_percent.filter(|&percent| percent < 100);
    let watched = cpu_percent.is_some() || memory_mb.is_some();
    if watched {
        // A process group of its own, so that whatever the game starts is limited too.
        command.process_group(0);
    }
    let name = command.get_program().to_string_lossy().into_owned();
    // Leaving early drops `undo`, and with it the network limit.
    let child = command.spawn().with_context(|| format!("cannot start {name}"))?;
    if watched {
        let watch = Watch { group: child.id() as i32, cpu_percent, memory_mb: *memory_mb };
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let stop = stop.clone();
            move || watch.run(&stop)
        });
        undo.push(Box::new(move || {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
        }));
    }
    Ok(Running::new(child, undo))
}

struct Watch {
    group: i32,
    cpu_percent: Option<u32>,
    memory_mb: Option<u64>,
}

impl Watch {
    fn run(&self, stop: &AtomicBool) {
        // Ctrl-C does not reach a game in its own group, so this one stops it if playproof ends first: the pipe
        // closes when we are gone, whatever the reason.
        let guard = Command::new("/bin/sh")
            .args(["-c", "read _; kill -KILL -- -$0", &self.group.to_string()])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn();
        self.hold(stop);
        if let Ok(mut guard) = guard {
            let _ = guard.kill();
            let _ = guard.wait();
        }
    }

    /// Keeps the game within its limits until it ends, or until `stop`. Then nothing of it is left.
    fn hold(&self, stop: &AtomicBool) {
        // Short enough to fit inside a frame. Below 10% the period grows, as a turn under 1 ms is not exact.
        let share = f64::from(self.cpu_percent.unwrap_or(100)) / 100.0;
        let period = Duration::from_millis(10).max(Duration::from_millis(1).div_f64(share));
        wake_on_time();
        // Counted since `start`: how long the game was allowed to run. Any sleep may last longer than asked, so each
        // turn is as long as the game is still owed. Otherwise late wake-ups add up, on a busy computer to most of it.
        let (mut start, mut ran) = (Instant::now(), Duration::ZERO);
        while !stop.load(Ordering::Relaxed) {
            if let Some(limit) = self.memory_mb
                && memory(self.group) > limit << 20
            {
                eprintln!("The game went over its memory limit of {limit} MB and was stopped.");
                break;
            }
            if self.cpu_percent.is_none() {
                if !self.signal(0) {
                    return;
                }
                std::thread::sleep(period);
                continue;
            }
            if !self.signal(libc::SIGSTOP) {
                return;
            }
            let pause = Instant::now();
            std::thread::sleep(period.mul_f64(1.0 - share));
            if pause.elapsed() > Duration::from_secs(1) {
                // The computer slept. Nobody is owed that time.
                (start, ran) = (Instant::now() - period.mul_f64(1.0 - share), Duration::ZERO);
            }
            let owed = (start.elapsed().as_secs_f64() * share - ran.as_secs_f64()) / (1.0 - share);
            if owed < 0.0002 {
                continue;
            }
            let turn = Instant::now();
            if !self.signal(libc::SIGCONT) {
                return;
            }
            // Paid back over a few turns, so a long delay does not become a long burst at full speed.
            std::thread::sleep(Duration::from_secs_f64(owed).min(period * 3));
            ran += turn.elapsed();
        }
        self.signal(libc::SIGKILL);
    }

    /// False when nothing in the group runs any more.
    fn signal(&self, signal: i32) -> bool {
        // SAFETY: plain system call. The group is the game's own, and we stop at the first sign that it is gone.
        unsafe { libc::killpg(self.group, signal) == 0 }
    }
}

/// Makes this thread a real-time one. macOS may otherwise let it sleep up to half as long again, and
/// then the turns swallow each other: a 25% limit gave the game 4%. Without the right to it, limits are less exact.
fn wake_on_time() {
    // In ticks, which are 42 ns on Apple chips and 1 ns on Intel: both give a length that macOS accepts.
    let mut policy =
        libc::thread_time_constraint_policy { period: 0, computation: 100_000, constraint: 200_000, preemptible: 1 };
    // SAFETY: the type and its size belong to this policy, and the thread is our own.
    unsafe {
        libc::thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            libc::THREAD_TIME_CONSTRAINT_POLICY as u32,
            (&raw mut policy).cast(),
            libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        );
    }
}

/// The bytes a process group uses, counted as Activity Monitor and the system's own limits do. Includes Metal's.
fn memory(group: i32) -> u64 {
    let mut pids = [0i32; 1024];
    // SAFETY: the system writes at most the given number of bytes into `pids`.
    unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), size_of_val(&pids) as i32) };
    pids.into_iter().filter(|&pid| pid > 0).map(footprint).sum()
}

fn footprint(pid: i32) -> u64 {
    // SAFETY: an all-zero value is valid, and the version number matches the type the system fills in.
    unsafe {
        let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
        let done = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast());
        if done == 0 { usage.ri_phys_footprint } else { 0 }
    }
}

/// Holds the pf rules while a network limit is in force, and pf's token once we have switched pf on. The system
/// empties this folder when it starts, and forgets the limit at the same moment.
const JOURNAL: &str = "/var/run/playproof-network.conf";
/// Under Apple's own anchor, so the computer's main rules stay as they are.
const ANCHOR: &str = "com.apple/playproof";
const PIPES: [&str; 2] = ["21001", "21002"];
const TOKEN: &str = "# token ";
/// Says which playproof made the limit, and when.
const OWNER: &str = "# owner ";

/// A network limit in force. Dropping it undoes it.
struct Shaping;

impl Shaping {
    fn start(network: &Network) -> Result<Self> {
        let pipes = pipes(network)?;
        ensure!(
            is_root(),
            "limiting the network changes the whole computer and needs administrator rights: run playproof with sudo"
        );
        undo_when_stopped();
        // Held until the limit is whole, so that Ctrl+C undoes all of it.
        let mut ours = ours();
        let alone = alone()?;
        let busy = system("dnctl", &["list"])?;
        let taken = |number: &&str| busy.lines().any(|line| line.trim_start().starts_with(&format!("{number}:")));
        let mut journal = match std::fs::File::create_new(JOURNAL) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => bail!(
                "a network limit is already in force. If no other playproof is running, undo it with `playproof throttle --reset`"
            ),
            journal => journal.with_context(|| format!("cannot write {JOURNAL}"))?,
        };
        if let Some(number) = PIPES.iter().find(|number| taken(number)) {
            std::fs::remove_file(JOURNAL)?;
            bail!("somebody else uses the network pipe {number} on this computer, and playproof would overwrite it");
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let owner = format!("{OWNER}{} {}", std::process::id(), now.as_nanos());
        *ours = Some(owner.clone());
        let made = Self::make(&mut journal, &owner, pipes);
        drop((alone, ours));
        // Leaving early undoes what was done.
        let shaping = Self;
        made.map(|()| shaping)
    }

    fn make(journal: &mut std::fs::File, owner: &str, pipes: [String; 2]) -> Result<()> {
        journal.write_all(format!("{owner}\n{}", rules()).as_bytes())?;
        journal.sync_all()?;
        for (number, settings) in PIPES.iter().zip(pipes) {
            system("dnctl", &[&["pipe", number, "config"], &*settings.split(' ').collect::<Vec<_>>()].concat())?;
        }
        let enabled = system("pfctl", &["-E"])?;
        let token = enabled.lines().find_map(|line| line.strip_prefix("Token : ")).context("pf gave no token")?;
        writeln!(journal, "{TOKEN}{token}")?;
        system("pfctl", &["-a", ANCHOR, "-f", JOURNAL])?;
        ensure!(
            system("pfctl", &["-s", "dummynet"])?.contains("com.apple/*"),
            "this computer's firewall rules leave out Apple's `dummynet-anchor \"com.apple/*\"`, so a network limit would do nothing"
        );
        Ok(())
    }
}

/// The line in the journal that says the limit in force is this playproof's. Locked while it is made or undone.
fn ours() -> MutexGuard<'static, Option<String>> {
    static OURS: Mutex<Option<String>> = Mutex::new(None);
    OURS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held while a limit is made or undone, so that two playproofs never do it at once. The system lets go of it when
/// playproof ends, whatever the reason.
fn alone() -> Result<std::fs::File> {
    let path = "/var/run/playproof-network.lock";
    let file = std::fs::File::options().create(true).truncate(false).write(true).open(path);
    let file = file.with_context(|| format!("cannot open {path}"))?;
    file.lock().with_context(|| format!("cannot lock {path}"))?;
    Ok(file)
}

/// Undoes this playproof's own limit, and never another's.
fn undo_ours() -> MutexGuard<'static, Option<String>> {
    let mut ours = ours();
    if let Some(owner) = &*ours {
        match alone().and_then(|_alone| {
            // Somebody may have reset ours, and made another since.
            let text = std::fs::read_to_string(JOURNAL).unwrap_or_default();
            if text.starts_with(OWNER) && !text.contains(owner) { Ok(vec![]) } else { undo() }
        }) {
            Ok(_) => *ours = None,
            Err(error) => {
                eprintln!("The network limit is still in force: {error:#}. Undo it with `playproof throttle --reset`.")
            }
        }
    }
    ours
}

/// Ctrl+C and a closed terminal end the program without dropping anything, so undo from there too.
fn undo_when_stopped() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let handler = ctrlc::set_handler(|| {
            // Never let go: the main program must not go on and make a new limit.
            let _ours = undo_ours();
            std::process::exit(130);
        });
        if handler.is_err() {
            eprintln!("Ctrl+C will not undo the network limit: use `playproof throttle --reset` after it.");
        }
    });
}

impl Drop for Shaping {
    fn drop(&mut self) {
        drop(undo_ours());
    }
}

/// Undoes what a playproof that could not clean up has left behind. Returns what was undone.
pub fn reset() -> Result<Vec<String>> {
    if !std::fs::exists(JOURNAL).unwrap_or(true) {
        return Ok(vec![]);
    }
    ensure!(is_root(), "undoing the network limit needs administrator rights: run playproof with sudo");
    let _alone = alone()?;
    undo()
}

/// Only while `alone`.
fn undo() -> Result<Vec<String>> {
    let journal = match std::fs::read_to_string(JOURNAL) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
        journal => journal.with_context(|| format!("cannot read {JOURNAL}"))?,
    };
    // Try every step, whatever the one before did. The journal goes last, and only when all of them worked.
    let mut steps = vec![system("pfctl", &["-a", ANCHOR, "-F", "dummynet"])];
    for number in PIPES {
        // Only a pipe that exists can be deleted, and we may have been stopped before making it.
        steps.push(system("dnctl", &["pipe", number, "config"]));
        steps.push(system("dnctl", &["pipe", "delete", number]));
    }
    if let Some(token) = journal.lines().find_map(|line| line.strip_prefix(TOKEN)) {
        // An earlier reset may have handed the token back already.
        let released = system("pfctl", &["-X", token]);
        steps.push(
            released.or_else(|e| if e.to_string().contains("token invalid") { Ok(String::new()) } else { Err(e) }),
        );
    }
    steps.into_iter().collect::<Result<Vec<_>>>()?;
    std::fs::remove_file(JOURNAL).with_context(|| format!("cannot remove {JOURNAL}"))?;
    Ok(vec!["network limit".into()])
}

/// The pipe out and the pipe in. Half the lag goes each way, so a ping takes `lag_ms` longer.
pub fn pipes(network: &Network) -> Result<[String; 2]> {
    let Network { lag_ms, loss_percent, kbps } = network;
    ensure!((0.0..=100.0).contains(loss_percent), "the packet loss must be 0 to 100 percent");
    ensure!(*kbps != Some(0), "the network speed must be above 0 kbps");
    let speed = kbps.map(|kbps| format!(" bw {kbps}Kbit/s")).unwrap_or_default();
    Ok([lag_ms.div_ceil(2), lag_ms / 2].map(|delay| format!("delay {delay}ms plr {}{speed}", loss_percent / 100.0)))
}

/// Traffic inside the computer passes "out" and "in" on each way, so it takes only the pipe out.
pub fn rules() -> String {
    let [out, into] = PIPES;
    format!("dummynet out quick all pipe {out}\ndummynet in quick on ! lo0 all pipe {into}\n")
}

fn is_root() -> bool {
    // SAFETY: always succeeds and touches no memory.
    unsafe { libc::geteuid() == 0 }
}

/// Runs one of the system's network tools. They print what they did on either output.
fn system(program: &str, arguments: &[&str]) -> Result<String> {
    let folder = if program == "pfctl" { "/sbin" } else { "/usr/sbin" };
    let output = tools::capture(Command::new(format!("{folder}/{program}")).args(arguments), Duration::from_secs(10))?;
    ensure!(output.success(), "`{program} {}` failed: {}", arguments.join(" "), output.stderr.trim());
    Ok(output.stdout + &output.stderr)
}
