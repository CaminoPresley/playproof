//! Runs a game on simulated weaker hardware or a bad network.
// macOS can set no GPU clock, and has a journal of its own, which the system empties when it starts.
#[cfg(not(target_os = "macos"))]
mod gpu;
#[cfg(not(target_os = "macos"))]
mod journal;
mod profiles;
pub mod search;

// One file per system, each with the same two functions: `apply` and `reset`.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
use macos as system;

use crate::bench::{self, Ending};
use crate::{Context, Outcome, config};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub use profiles::Profile;

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    pub limits: LimitArgs,
    /// Tighten one limit step by step until the game misses the target FPS or fails
    #[arg(long, value_name = "LIMIT", conflicts_with_all = ["shake", "reset"])]
    pub squeeze: Option<search::Squeeze>,
    /// Run the game several times with changing cores, CPU share and lag, to bring out race conditions
    #[arg(long, conflicts_with = "reset")]
    pub shake: bool,
    /// Undo what a crashed playproof left behind
    #[arg(long)]
    pub reset: bool,
    /// FPS the game must keep under --squeeze [default: playproof.toml, or 60]
    #[arg(long, value_name = "FPS", requires = "squeeze")]
    pub target_fps: Option<f64>,
    /// Runs for each setting of --squeeze [default: 1] or --shake [default: 3]
    #[arg(long)]
    pub runs: Option<usize>,
    /// Seconds to skip in each --squeeze or --shake run while the game loads [default: playproof.toml, or 5]
    #[arg(long, value_name = "SECONDS")]
    pub warmup: Option<f64>,
    /// Seconds to measure in each --squeeze or --shake run [default: playproof.toml, or 20]
    #[arg(long, value_name = "SECONDS")]
    pub duration: Option<f64>,
    /// The game and its arguments [default: `bench.command` in playproof.toml]
    #[arg(last = true)]
    pub game: Vec<String>,
}

/// The limits as command line options. Other commands can flatten this into theirs.
#[derive(clap::Args, Clone, Debug, Default)]
pub struct LimitArgs {
    /// Start from a ready-made set of limits; the options below change it
    #[arg(long)]
    pub profile: Option<Profile>,
    /// Share of the allowed cores' time, 1 to 100. Add --cores: one thread alone does not notice 50% of 12 cores
    #[arg(long, value_name = "PERCENT")]
    pub cpu: Option<u32>,
    /// CPU cores the game may use. Hyper-threads count too, but separate cores are given first
    #[arg(long)]
    pub cores: Option<u32>,
    /// Memory the game may use, together with every program it starts
    #[arg(long, value_name = "MB")]
    pub memory: Option<u64>,
    /// Extra round-trip time, half of it each way
    #[arg(long, value_name = "MS")]
    pub lag: Option<u32>,
    /// Packets lost, each way
    #[arg(long, value_name = "PERCENT")]
    pub loss: Option<f64>,
    /// Network speed, each way, in kilobits per second
    #[arg(long)]
    pub kbps: Option<u32>,
    /// Highest GPU clock (NVIDIA; needs administrator rights)
    #[arg(long, value_name = "MHZ")]
    pub gpu_mhz: Option<u32>,
    /// Disk speed in megabytes per second (Linux only)
    #[arg(long, value_name = "MBPS")]
    pub disk: Option<u32>,
    /// Allow limits that change the whole computer, such as GPU clocks. They are undone on exit
    #[arg(long)]
    pub allow_system_changes: bool,
}

impl LimitArgs {
    /// The limits asked for. Also opts in to system-wide changes when the flag says so.
    pub fn limits(&self) -> Limits {
        if self.allow_system_changes {
            allow_system_changes();
        }
        let mut limits = self.profile.map(Profile::limits).unwrap_or_default();
        limits.cpu_percent = self.cpu.or(limits.cpu_percent);
        limits.cores = self.cores.or(limits.cores);
        limits.memory_mb = self.memory.or(limits.memory_mb);
        limits.gpu_mhz = self.gpu_mhz.or(limits.gpu_mhz);
        limits.disk_mbps = self.disk.or(limits.disk_mbps);
        let mut network = limits.network.take().unwrap_or_default();
        network.lag_ms = self.lag.unwrap_or(network.lag_ms);
        network.loss_percent = self.loss.unwrap_or(network.loss_percent);
        network.kbps = self.kbps.or(network.kbps);
        limits.network = Some(network).filter(|network| *network != Network::default());
        limits
    }
}

/// None means no limit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Share of the allowed cores' time, 1 to 100.
    pub cpu_percent: Option<u32>,
    pub cores: Option<u32>,
    pub memory_mb: Option<u64>,
    pub network: Option<Network>,
    pub gpu_mhz: Option<u32>,
    pub disk_mbps: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Extra round-trip time.
    pub lag_ms: u32,
    /// Each way.
    pub loss_percent: f64,
    /// Each way.
    pub kbps: Option<u32>,
}

impl Limits {
    fn check(&self) -> Result<()> {
        let all = all_cores();
        ensure!(self.cpu_percent.is_none_or(|cpu| (1..=100).contains(&cpu)), "the CPU share must be 1 to 100 percent");
        ensure!(
            self.cores.is_none_or(|cores| (1..=all).contains(&cores)),
            "this computer has 1 to {all} cores to give"
        );
        ensure!(self.memory_mb.is_none_or(|memory| (1..1 << 40).contains(&memory)), "the memory limit is out of range");
        ensure!(self.gpu_mhz != Some(0) && self.disk_mbps != Some(0), "a limit cannot be 0");
        if let Some(network) = &self.network {
            ensure!((0.0..=100.0).contains(&network.loss_percent), "packet loss must be 0 to 100 percent");
            ensure!(network.lag_ms <= 30_000, "lag can be at most 30000 ms");
            ensure!(network.kbps.is_none_or(|kbps| kbps >= 8), "the network speed must be at least 8 kbps");
        }
        Ok(())
    }
}

/// What a reader must know to trust numbers measured under these limits.
pub fn warnings(limits: &Limits) -> Vec<String> {
    // Measured: at 20% of one core the game stands still for up to 470 ms at a time. Linux pauses about 20 ms.
    let bursts = "Windows gives a CPU share in bursts, with pauses of up to half a second. The average FPS is right, \
                  but stutters and the slowest 1% are not the game's own.";
    let bursts = (cfg!(windows) && limits.cpu_percent.is_some_and(|cpu| cpu < 100)).then(|| bursts.into());
    let rights = "this limit needs administrator rights, and the game got them too: Windows hands them on.";
    let rights = (cfg!(windows) && (limits.network.is_some() || limits.gpu_mhz.is_some())).then(|| rights.into());
    bursts.into_iter().chain(rights).collect()
}

/// The user and group that called sudo. A limit that needs administrator rights must not give them to the game, which
/// would also own its save files as root.
#[cfg(unix)]
pub fn real_user() -> Option<(u32, u32)> {
    let id = |name| std::env::var(name).ok()?.parse().ok();
    // SAFETY: always succeeds and touches no memory.
    let root = unsafe { libc::geteuid() } == 0;
    let id = (id("SUDO_UID")?, id("SUDO_GID")?);
    root.then_some(id)
}

/// Under sudo, makes the command run as the user who called it, with that user's groups and home.
pub fn as_real_user(command: &mut Command) -> Result<()> {
    #[cfg(unix)]
    if let Some((user, group)) = real_user() {
        use std::os::unix::process::CommandExt;
        at_home(command, user);
        let groups = crate::tools::capture(
            Command::new("id").args(["-G", &user.to_string()]),
            std::time::Duration::from_secs(10),
        )?;
        let groups = groups.stdout.split_whitespace().map(str::parse).collect::<Result<Vec<libc::gid_t>, _>>();
        // macOS takes 16 at most.
        let groups: Vec<_> = groups.context("cannot read your groups")?.into_iter().take(16).collect();
        let check = |done: libc::c_int| if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
        // SAFETY: plain system calls, which allocate nothing between fork and exec.
        unsafe {
            command.pre_exec(move || {
                check(libc::setgroups(groups.len() as _, groups.as_ptr()))?;
                check(libc::setgid(group))?;
                check(libc::setuid(user))
            });
        }
    }
    #[cfg(not(unix))]
    let _ = command;
    Ok(())
}

/// Under sudo, the variables that name the user are root's.
#[cfg(unix)]
fn at_home(command: &mut Command, user: u32) {
    if cfg!(target_os = "linux") {
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{user}"));
    }
    // SAFETY: the entry stays valid until the next call, and is copied before that.
    unsafe {
        let entry = libc::getpwuid(user);
        if !entry.is_null() {
            let text = |text| std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned();
            let name = text((*entry).pw_name);
            command.env("USER", &name).env("LOGNAME", &name).env("HOME", text((*entry).pw_dir));
        }
    }
}

impl fmt::Display for Limits {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let network = self.network.clone().unwrap_or_default();
        let parts = [
            self.cpu_percent.map(|cpu| format!("CPU {cpu}%")),
            self.cores.map(|cores| format!("{cores} core{}", if cores == 1 { "" } else { "s" })),
            self.memory_mb.map(|memory| format!("{memory} MB memory")),
            (network.lag_ms > 0).then(|| format!("{} ms lag", network.lag_ms)),
            (network.loss_percent > 0.0).then(|| format!("{}% packet loss", network.loss_percent)),
            network.kbps.map(|kbps| format!("{kbps} kbps")),
            self.gpu_mhz.map(|mhz| format!("GPU {mhz} MHz")),
            self.disk_mbps.map(|disk| format!("disk {disk} MB/s")),
        ];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        f.write_str(if parts.is_empty() { "no limits".into() } else { parts.join(", ") }.as_str())
    }
}

fn all_cores() -> u32 {
    std::thread::available_parallelism().map_or(1, |cores| cores.get() as u32)
}

/// Orders hyper-threads so that separate physical cores come first: two halves of one core are not two cores.
#[allow(dead_code)]
fn spread<T: PartialEq>(threads: impl Iterator<Item = usize>, core_of: impl Fn(usize) -> T) -> Vec<usize> {
    let mut seen: Vec<T> = vec![];
    let mut threads: Vec<(usize, usize)> = threads
        .map(|thread| {
            let core = core_of(thread);
            let earlier = seen.iter().filter(|other| **other == core).count();
            seen.push(core);
            (earlier, thread)
        })
        .collect();
    threads.sort();
    threads.into_iter().map(|(_, thread)| thread).collect()
}

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// What `--allow-system-changes` does: until this is called, `apply` refuses limits that reach beyond the game.
pub fn allow_system_changes() {
    ALLOWED.store(true, Ordering::Relaxed);
}

/// Called before any change to the whole computer.
fn permission(what: &str) -> Result<()> {
    let admin = if cfg!(windows) { "from an administrator terminal" } else { "as root (sudo)" };
    if !ALLOWED.load(Ordering::Relaxed) {
        bail!("{what} changes the whole computer, not just the game: add --allow-system-changes, and run {admin}");
    }
    #[cfg(windows)]
    let is_admin = unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0;
    #[cfg(unix)]
    let is_admin = unsafe { libc::geteuid() } == 0;
    ensure!(is_admin, "{what} needs administrator rights: run playproof {admin}");
    Ok(())
}

type Undo = Box<dyn FnOnce() + Send>;

/// An undo step for something that cleans up after itself when dropped.
#[allow(dead_code)]
fn release(guard: impl Send + 'static) -> Undo {
    Box::new(move || drop(guard))
}

/// A game running under limits. Dropping it stops the game and undoes every limit.
pub struct Running {
    pub child: Child,
    undo: Vec<Undo>,
}

impl Running {
    /// `undo` runs last to first, after the game has stopped.
    pub fn new(child: Child, undo: Vec<Undo>) -> Self {
        Self { child, undo }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            crate::tools::kill_tree(self.child.id());
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        while let Some(undo) = self.undo.pop() {
            undo();
        }
    }
}

/// Starts a program with the limits in force from its first instruction.
///
/// The command's folder, streams and variables are kept, with two exceptions: on Windows its creation flags are
/// replaced, and on Linux `env_clear` has no effect.
pub fn apply(limits: &Limits, mut command: Command) -> Result<Running> {
    limits.check()?;
    if *limits == Limits::default() {
        let name = command.get_program().to_string_lossy().into_owned();
        as_real_user(&mut command)?;
        return Ok(Running::new(command.spawn().with_context(|| format!("cannot start {name}"))?, vec![]));
    }
    // Linux gives the game a network of its own.
    if limits.network.is_some() && !cfg!(target_os = "linux") {
        permission("a network limit")?;
    }
    system::apply(limits, command)
}

/// Undoes what playproofs that are gone left behind. Says what was undone.
pub fn reset() -> Result<Vec<String>> {
    system::reset()
}

#[derive(Serialize)]
struct Played {
    command: Vec<String>,
    limits: Limits,
    ending: Ending,
    /// None when a signal ended it.
    exit_code: Option<i32>,
    seconds: f64,
    notes: Vec<String>,
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    if args.reset {
        let undone = reset()?;
        ctx.print(&serde_json::json!({ "undone": undone }), |_| match undone.len() {
            0 => "Nothing to undo.".into(),
            _ => format!("Undone: {}", undone.join(", ")),
        })?;
        return Ok(Outcome::Good);
    }
    let limits = args.limits.limits();
    limits.check()?;
    let root = std::env::current_dir()?;
    let mut settings = config::Config::load(&root)?.bench;
    if !args.game.is_empty() {
        (settings.command, settings.directory) = (args.game, None);
    }
    ensure!(!settings.command.is_empty(), "say which game to run: playproof throttle --cpu 50 -- <game>");
    settings.warmup = args.warmup.unwrap_or(settings.warmup);
    settings.duration = args.duration.unwrap_or(settings.duration);
    settings.target_fps = args.target_fps.unwrap_or(settings.target_fps);
    settings.runs = args.runs.unwrap_or(if args.shake { 3 } else { 1 });
    ensure!(settings.runs > 0, "--runs must be at least 1");

    let target = settings.target_fps;
    let mut measure = |limits: &Limits| {
        ctx.note(format!("Running with {limits}"));
        bench::measure(&bench::Plan { root: root.clone(), settings: settings.clone(), limits: limits.clone() }, ctx)
    };
    if let Some(what) = args.squeeze {
        try_out(&what.first(&limits))?;
        let report = search::squeeze(what, &limits, target, &mut measure)?;
        ctx.print(&report, search::SqueezeReport::text)?;
        return Ok(if report.fails_at_start { Outcome::Bad } else { Outcome::Good });
    }
    if args.shake {
        let report = search::shake(&limits, &try_out, &mut measure)?;
        ctx.print(&report, search::ShakeReport::text)?;
        return Ok(if report.failures > 0 { Outcome::Bad } else { Outcome::Good });
    }

    let mut command = bench::command_for(&root, &settings)?;
    // stdout is for playproof's own result.
    command.stdout(Stdio::from(std::io::stderr()));
    ctx.note(format!("Running with {limits}"));
    let mut running = apply(&limits, command)?;
    let start = Instant::now();
    let status = running.child.wait()?;
    let seconds = start.elapsed().as_secs_f64();
    drop(running);
    let ending = if status.success() { Ending::Ok } else { Ending::Crashed };
    let notes = warnings(&limits);
    let played = Played { command: settings.command, limits, ending, exit_code: status.code(), seconds, notes };
    ctx.print(&played, |played| {
        let how = if status.success() { "ended normally".into() } else { format!("failed ({status})") };
        let notes: String = played.notes.iter().map(|note| format!("\nNote: {note}")).collect();
        format!("The game {how} after {seconds:.1} s with {}.{notes}", played.limits)
    })?;
    Ok(if status.success() { Outcome::Good } else { Outcome::Bad })
}

/// Tries limits on a program that ends at once, to know before a long test whether they work here.
fn try_out(limits: &Limits) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    apply(limits, command).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_change_the_profile() {
        let args = LimitArgs { profile: Some(Profile::BadWifi), lag: Some(7), cpu: Some(40), ..Default::default() };
        let (limits, wifi) = (args.limits(), Profile::BadWifi.limits().network.unwrap());
        assert_eq!(limits.cpu_percent, Some(40));
        assert_eq!(limits.network, Some(Network { lag_ms: 7, ..wifi }));
        assert_eq!(LimitArgs::default().limits(), Limits::default());
    }

    #[test]
    fn separate_cores_come_before_hyper_threads() {
        assert_eq!(spread(0..6, |thread| thread / 2), [0, 2, 4, 1, 3, 5]);
        assert_eq!(spread(0..4, |thread| thread), [0, 1, 2, 3]);
    }

    #[test]
    fn wrong_limits_are_refused() {
        let network = |network| Limits { network: Some(network), ..Default::default() };
        for wrong in [
            Limits { cpu_percent: Some(0), ..Default::default() },
            Limits { cpu_percent: Some(101), ..Default::default() },
            Limits { cores: Some(all_cores() + 1), ..Default::default() },
            Limits { memory_mb: Some(0), ..Default::default() },
            network(Network { loss_percent: 101.0, ..Default::default() }),
            network(Network { loss_percent: f64::NAN, ..Default::default() }),
            network(Network { kbps: Some(1), ..Default::default() }),
        ] {
            assert!(apply(&wrong, Command::new("never-started")).is_err(), "{wrong}");
        }
    }
}
