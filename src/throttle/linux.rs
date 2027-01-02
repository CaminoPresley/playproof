//! Linux: systemd limits CPU, memory and disk, taskset picks the cores, and `tc netem` slows a network made for the
//! game alone, which pasta joins to the real one. Only GPU clocks reach beyond the game.
//!
//! The game keeps its process number and its streams: the new process turns into `/bin/sh`, which turns into
//! systemd-run, taskset and unshare in turn, and at last into the game.
use super::{Limits, Network, Running, gpu, journal, release};
use crate::tools;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::fmt::Write;
use std::io::Write as _;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Problems go to a file until the game starts, so they are not mistaken for the game's own words.
const START: &str = r#"exec 9>&2 2>>"$1/error"; shift; exec "$@""#;
const HAND_OVER: &str = r#"
: > "$dir/signs/started"
exec 2>&9 9>&-
exec "$@"
"#;
/// An address that means nothing else, where pasta answers DNS for the game.
const DNS: &str = "169.254.1.1";

pub fn apply(limits: &Limits, mut command: Command) -> Result<Running> {
    let game = find_game(&command)?;
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let id = format!("playproof-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let folder = Folder::new(&id)?;
    let root = unsafe { libc::geteuid() } == 0;
    let player = super::real_user();
    folder.write("error", "")?;
    folder.write("resolv.conf", &format!("nameserver {DNS}\n"))?;
    // The only place in it where the game's user may write, so that no link there can lead root astray.
    let signs = folder.0.join("signs");
    std::fs::create_dir(&signs)?;
    if let Some((user, _)) = player {
        super::at_home(&mut command, user);
        std::os::unix::fs::lchown(&signs, Some(user), None)?;
    }
    // Each undo step also runs when a later part of this function fails.
    let mut undo = vec![];
    if let Some(mhz) = limits.gpu_mhz {
        undo.push(gpu::limit(mhz)?);
    }

    let mut words = vec!["sh".into(), "-c".into(), START.into(), "sh".into(), folder.0.clone().into_os_string()];
    let mut script = "dir=$1; shift\nset -e\n".to_string();
    let folder_of_game = game.parent().unwrap_or(Path::new("/"));
    let (properties, checks) = properties(limits, folder_of_game)?;
    if !properties.is_empty() {
        need("systemd-run", "systemd")?;
        let unit = format!("{id}.scope");
        undo.push(release(journal::record(journal::Change::Scope { unit: unit.clone(), user: !root })?));
        let options = ["systemd-run", "--scope", "--quiet", "--collect", "--no-ask-password"];
        words.extend(options.map(OsString::from));
        words.extend((!root).then(|| "--user".into()));
        words.push(format!("--unit={unit}").into());
        words.extend(properties.into_iter().flat_map(|property| ["-p".into(), property]));
        words.push("--".into());
        // systemd leaves out a limit it has no right to set, without a word.
        script += "group=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)\n";
        for (file, limit) in checks {
            writeln!(
                script,
                "grep -q '^[0-9]' \"$group/{file}\" 2>/dev/null || {{ echo 'systemd has no right to limit {limit} \
                 here{}' >&2; exit 1; }}",
                if limit == "disk speed" && !root { ": run playproof as root (sudo)" } else { "" }
            )?;
        }
    }
    if let Some(cores) = limits.cores {
        need("taskset", "util-linux")?;
        words.extend(["taskset".into(), "-c".into(), pick_cores(cores)?.into()]);
    }
    // From here on nothing needs root any more, and the game must not get it.
    let (user, group) = player.unwrap_or(unsafe { (libc::geteuid(), libc::getegid()) });
    if player.is_some() {
        need("setpriv", "util-linux")?;
        let options = [format!("--reuid={user}"), format!("--regid={group}"), "--init-groups".into(), "--".into()];
        words.push("setpriv".into());
        words.extend(options.map(OsString::from));
    }
    if let Some(network) = &limits.network {
        need("unshare", "util-linux")?;
        need("tc", "iproute2")?;
        words.extend(["unshare", "--user", "--map-root-user", "--net", "--mount", "--"].map(OsString::from));
        script += &network_script(network, user, group);
    }
    script += HAND_OVER;
    words.extend(["sh".into(), "-c".into(), script.into(), "sh".into(), folder.0.clone().into_os_string()]);
    words.push(game.into_os_string());
    words.extend(command.get_args().map(OsStr::to_os_string));

    let program = CStrings::new(words)?;
    let variables = CStrings::new(variables(&command))?;
    // Replacing the process here, and not the `Command`, keeps the folder and streams the caller chose.
    unsafe {
        command.pre_exec(move || Err(program.become_with(&variables)));
    }
    let child = command.spawn().context("cannot start /bin/sh")?;
    let path = folder.0.clone();
    undo.insert(0, release(folder));
    let mut running = Running::new(child, undo);
    wait_for_start(&mut running, &path, limits.network.is_some())?;
    Ok(running)
}

pub fn reset() -> Result<Vec<String>> {
    journal::reset()
}

type Checks = Vec<(&'static str, &'static str)>;

/// What systemd should limit, and the files that show whether it did.
fn properties(limits: &Limits, folder: &Path) -> Result<(Vec<OsString>, Checks)> {
    let (mut properties, mut checks) = (vec![], vec![]);
    if let Some(percent) = limits.cpu_percent {
        let share = percent * limits.cores.unwrap_or_else(super::all_cores);
        // A short period gives a slow CPU, a long one gives a fast CPU with pauses. The system needs 1 ms of work in it.
        let period = 100_u32.div_ceil(share).max(10);
        properties.extend([format!("CPUQuota={share}%").into(), format!("CPUQuotaPeriodSec={period}ms").into()]);
        checks.push(("cpu.max", "the CPU"));
    }
    if let Some(memory) = limits.memory_mb {
        // Without this the game would go on, slowly, in swap.
        properties.extend([format!("MemoryMax={memory}M").into(), "MemorySwapMax=0".into()]);
        checks.push(("memory.max", "memory"));
    }
    if let Some(speed) = limits.disk_mbps {
        let disk = mount_point(folder);
        ensure!(
            !disk.to_string_lossy().contains(' '),
            "systemd cannot limit a disk whose path has a space: {}",
            disk.display()
        );
        for name in ["IOReadBandwidthMax", "IOWriteBandwidthMax"] {
            properties.push(format!("{name}={} {speed}M", disk.display()).into());
        }
        checks.push(("io.max", "disk speed"));
    }
    Ok((properties, checks))
}

/// The top folder of the disk a folder is on.
fn mount_point(folder: &Path) -> PathBuf {
    let disk = |path: &Path| std::fs::metadata(path).map(|data| data.dev()).ok();
    let same = folder.ancestors().take_while(|parent| disk(parent) == disk(folder));
    same.last().unwrap_or(folder).to_path_buf()
}

/// Runs inside the game's own network, where it may change everything and nobody else notices.
///
/// Packets to this same computer pass `lo` once each way. Packets to elsewhere pass `play0` on the way out, and come
/// in through `play1`, because only leaving packets can be slowed.
/// At the end it hands the game its real user back.
fn network_script(network: &Network, user: u32, group: u32) -> String {
    let mut netem = format!("netem delay {}us", network.lag_ms * 500);
    if network.loss_percent > 0.0 {
        let _ = write!(netem, " loss {}%", network.loss_percent);
    }
    // Room for the packets on their way, and with a speed limit for about a second of waiting ones, like a router.
    let mut room = 100_000;
    if let Some(kbps) = network.kbps {
        let _ = write!(netem, " rate {kbps}kbit");
        room = (u64::from(kbps) * u64::from(1000 + network.lag_ms) / 8 / 1500).max(20);
    }
    let _ = write!(netem, " limit {room}");
    format!(
        r#"
if [ -e /etc/resolv.conf ]; then mount --bind "$dir/resolv.conf" /etc/resolv.conf; fi
ip link set lo up
tc qdisc add dev lo root {netem} || {{ echo 'this needs the netem part of the Linux kernel (sch_netem)' >&2; exit 1; }}
: > "$dir/signs/network"
tries=0
while [ ! -e "$dir/connected" ]; do
    tries=$((tries + 1))
    if [ $tries -gt 3000 ]; then echo 'nothing joined the network' >&2; exit 1; fi
    sleep 0.01
done
tc qdisc add dev play0 root {netem}
ip link add play1 type ifb
ip link set play1 up
tc qdisc add dev play1 root {netem}
tc qdisc add dev play0 handle ffff: ingress
tc filter add dev play0 parent ffff: matchall action mirred egress redirect dev play1
set -- unshare --user --map-user={user} --map-group={group} -- "$@"
"#
    )
}

fn wait_for_start(running: &mut Running, folder: &Path, mut network: bool) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        // Looked at first: a game may start and end between the two checks.
        let status = running.child.try_wait()?;
        if folder.join("signs/started").exists() {
            return Ok(());
        }
        if let Some(status) = status {
            let error = std::fs::read_to_string(folder.join("error")).unwrap_or_default();
            return Err(anyhow!("{} ({status})", error.trim()).context("cannot apply the limits"));
        }
        if network && folder.join("signs/network").exists() {
            join_network(running.child.id())?;
            std::fs::File::create_new(folder.join("connected"))?;
            network = false;
        }
        ensure!(Instant::now() < end, "the limits were not in force after 60 seconds");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Connects the game's own network to the real one. pasta goes to the background, and ends with the game.
fn join_network(pid: u32) -> Result<()> {
    let pasta = tools::find("pasta").context("pasta not found: install the package `passt`")?;
    let mut command = Command::new(pasta);
    // Without --no-map-gw, the router's address would lead to this computer.
    command.args(["--config-net", "--quiet", "--ns-ifname", "play0", "--dns-forward", DNS, "--no-map-gw"]);
    if let Some((user, group)) = super::real_user() {
        command.uid(user).gid(group);
    } else if unsafe { libc::geteuid() } == 0 {
        command.args(["--runas", "0"]);
    }
    let output = tools::capture(command.arg(pid.to_string()), Duration::from_secs(20))?;
    ensure!(output.success(), "pasta cannot connect the game's network: {}", output.stderr.trim());
    Ok(())
}

/// Finds the program the way `Command` would, before the shell hides the answer.
fn find_game(command: &Command) -> Result<PathBuf> {
    let folder = match command.get_current_dir() {
        Some(folder) => std::path::absolute(folder)?,
        None => std::env::current_dir()?,
    };
    let path = variables_of(command).remove(OsStr::new("PATH"));
    let name = command.get_program();
    which::which_in(name, path, folder).with_context(|| format!("cannot start {}", name.to_string_lossy()))
}

fn need(program: &str, package: &str) -> Result<()> {
    if which::which(program).is_err() {
        bail!("{program} not found: this limit needs the package `{package}`");
    }
    Ok(())
}

/// Cores playproof itself may use, such as `0,1`.
fn pick_cores(count: u32) -> Result<String> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let done = unsafe { libc::sched_getaffinity(0, size_of_val(&set), &mut set) };
    ensure!(done == 0, "cannot read which cores are free to use: {}", std::io::Error::last_os_error());
    let free = (0..libc::CPU_SETSIZE as usize).filter(|&core| unsafe { libc::CPU_ISSET(core, &set) });
    let siblings = |core: usize| {
        std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{core}/topology/thread_siblings_list"))
            .unwrap_or_else(|_| core.to_string())
    };
    let cores = super::spread(free, siblings);
    let cores: Vec<String> = cores.iter().take(count as usize).map(usize::to_string).collect();
    ensure!(cores.len() == count as usize, "only {} cores are free to use", cores.len());
    Ok(cores.join(","))
}

fn variables_of(command: &Command) -> BTreeMap<OsString, OsString> {
    let mut all: BTreeMap<_, _> = std::env::vars_os().collect();
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => drop(all.insert(name.into(), value.into())),
            None => drop(all.remove(name)),
        }
    }
    all
}

fn variables(command: &Command) -> Vec<OsString> {
    let join = |(mut name, value): (OsString, OsString)| {
        name.push("=");
        name.push(value);
        name
    };
    variables_of(command).into_iter().map(join).collect()
}

/// Text in the shape `execve` wants, made ahead because nothing may be allocated between fork and exec.
struct CStrings {
    _text: Vec<CString>,
    pointers: Vec<*const libc::c_char>,
}

// The pointers lead into `_text`, which moves along and never changes.
unsafe impl Send for CStrings {}
unsafe impl Sync for CStrings {}

impl CStrings {
    fn new(words: Vec<OsString>) -> Result<Self> {
        let text = words.into_iter().map(|word| CString::new(word.into_vec())).collect::<Result<Vec<_>, _>>()?;
        let pointers = text.iter().map(|word| word.as_ptr()).chain([std::ptr::null()]).collect();
        Ok(Self { _text: text, pointers })
    }

    /// Turns this process into `/bin/sh` with these words. Returns only when that fails.
    unsafe fn become_with(&self, variables: &Self) -> std::io::Error {
        unsafe { libc::execve(c"/bin/sh".as_ptr(), self.pointers.as_ptr(), variables.pointers.as_ptr()) };
        std::io::Error::last_os_error()
    }
}

/// A private folder where the starting game and playproof leave each other signs.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Result<Self> {
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_dir());
        // Under sudo not in a folder of the game's user, who could put another one in its place.
        let sudo = super::real_user().is_some();
        let base = if sudo { "/tmp".into() } else { base.unwrap_or_else(std::env::temp_dir) };
        let path = base.join(name);
        let made = std::fs::DirBuilder::new().mode(0o700).create(&path);
        made.with_context(|| format!("cannot make the folder {}", path.display()))?;
        if sudo {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o711))?;
        }
        Ok(Self(path))
    }

    fn write(&self, name: &str, text: &str) -> Result<()> {
        // Never through a link.
        Ok(std::fs::File::create_new(self.0.join(name))?.write_all(text.as_bytes())?)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tiny_cpu_share_gets_a_longer_period() {
        let share = |cpu_percent, cores| {
            let limits = Limits { cpu_percent: Some(cpu_percent), cores: Some(cores), ..Default::default() };
            properties(&limits, Path::new("/")).unwrap().0
        };
        assert_eq!(share(50, 2), ["CPUQuota=100%", "CPUQuotaPeriodSec=10ms"]);
        assert_eq!(share(1, 1), ["CPUQuota=1%", "CPUQuotaPeriodSec=100ms"]);
    }

    #[test]
    fn each_way_gets_half_the_lag() {
        let script = network_script(&Network { lag_ms: 101, loss_percent: 2.5, kbps: Some(2000) }, 1000, 1000);
        assert!(script.contains("dev lo root netem delay 50500us loss 2.5% rate 2000kbit limit 183"), "{script}");
    }

    #[test]
    fn a_missing_game_is_named() {
        let limits = Limits { cores: Some(1), ..Default::default() };
        let error = super::super::apply(&limits, Command::new("no-such-game")).err().unwrap();
        assert!(format!("{error:#}").contains("no-such-game"), "{error:#}");
    }
}
