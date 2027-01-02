//! Windows: a job object limits CPU, cores and memory for the game alone. clumsy slows the network for the whole
//! computer.
use super::{Limits, Network, Running, Undo, gpu, journal, release};
use crate::tools;
use anyhow::{Context as _, Result, bail, ensure};
use std::mem::{size_of, zeroed};
use std::net::UdpSocket;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;

pub fn apply(limits: &Limits, mut command: Command) -> Result<Running> {
    if limits.disk_mbps.is_some() {
        bail!("Windows has no reliable way to slow the disk for one game: leave out --disk, or test that on Linux");
    }
    // Each undo step also runs when a later part of this function fails.
    let mut undo = vec![];
    if let Some(mhz) = limits.gpu_mhz {
        undo.push(gpu::limit(mhz)?);
    }
    if let Some(network) = &limits.network {
        undo.push(slow_network(network)?);
    }
    let job = job(limits)?;
    let name = command.get_program().to_string_lossy().into_owned();
    // Suspended, so that not one instruction runs outside the job.
    let child = command.creation_flags(CREATE_SUSPENDED).spawn().with_context(|| format!("cannot start {name}"))?;
    let mut running = Running::new(child, undo);
    join(&job, &running.child)?;
    // Closing the job also stops programs the game left running.
    running.undo.push(release(job));
    resume(running.child.id())?;
    Ok(running)
}

pub fn reset() -> Result<Vec<String>> {
    journal::reset()
}

/// A job that stops everything in it when it closes, so nothing outlives a crashed playproof.
fn job(limits: &Limits) -> Result<OwnedHandle> {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        check(!job.is_null(), "cannot create a job object")?;
        let job = OwnedHandle::from_raw_handle(job);

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        let basic = &mut info.BasicLimitInformation;
        basic.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Some(cores) = limits.cores {
            basic.LimitFlags |= JOB_OBJECT_LIMIT_AFFINITY;
            basic.Affinity = pick_cores(cores)?;
        }
        if let Some(memory) = limits.memory_mb {
            basic.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.JobMemoryLimit = (memory as usize) << 20;
        }
        set(&job, JobObjectExtendedLimitInformation, &info).context("cannot set the core and memory limits")?;

        if let Some(percent) = limits.cpu_percent {
            // Windows counts in 1/10000 of all cores together.
            let all = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS).max(1);
            let rate = percent * 100 * limits.cores.unwrap_or(all) / all;
            let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = zeroed();
            info.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            info.Anonymous.CpuRate = rate.clamp(1, 10_000);
            set(&job, JobObjectCpuRateControlInformation, &info).context("cannot set the CPU limit")?;
        }
        Ok(job)
    }
}

unsafe fn set<T>(job: &OwnedHandle, class: JOBOBJECTINFOCLASS, info: &T) -> Result<()> {
    let info = (&raw const *info).cast();
    let done = unsafe { SetInformationJobObject(job.as_raw_handle(), class, info, size_of::<T>() as u32) };
    check(done != 0, "Windows refused the limit")
}

fn join(job: &OwnedHandle, child: &Child) -> Result<()> {
    let done = unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) };
    check(done != 0, "cannot put the program under its limits")
}

/// Cores playproof itself may use, as a bit mask.
fn pick_cores(count: u32) -> Result<usize> {
    let (mut free, mut all) = (0, 0);
    let done = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut free, &mut all) };
    check(done != 0, "cannot read which cores are free to use")?;
    ensure!(free.count_ones() >= count, "only {} cores can be limited here", free.count_ones());
    let threads = (0..usize::BITS as usize).filter(|thread| free >> thread & 1 == 1);
    let cores = core_masks()?;
    let core_of = |thread: usize| cores.iter().position(|mask| mask >> thread & 1 == 1);
    Ok(super::spread(threads, core_of).iter().take(count as usize).fold(0, |mask, thread| mask | 1 << thread))
}

/// For each physical core, a mask of its hyper-threads.
fn core_masks() -> Result<Vec<usize>> {
    unsafe {
        let mut bytes = 0;
        GetLogicalProcessorInformation(null_mut(), &mut bytes);
        let size = size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        let mut list: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> = vec![zeroed(); bytes as usize / size];
        let done = GetLogicalProcessorInformation(list.as_mut_ptr(), &mut bytes);
        check(done != 0, "cannot read which cores this computer has")?;
        Ok(list
            .iter()
            .filter(|item| item.Relationship == RelationProcessorCore)
            .map(|item| item.ProcessorMask)
            .collect())
    }
}

/// Starts a suspended program. Its one thread is found by looking, because `Child` does not tell.
fn resume(pid: u32) -> Result<()> {
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        check(list != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE, "cannot list threads")?;
        let list = OwnedHandle::from_raw_handle(list);
        let mut entry: THREADENTRY32 = zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let (mut more, mut resumed) = (Thread32First(list.as_raw_handle(), &mut entry), false);
        while more != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                check(!thread.is_null(), "cannot open the program's thread")?;
                let thread = OwnedHandle::from_raw_handle(thread);
                check(ResumeThread(thread.as_raw_handle()) != u32::MAX, "cannot start the program's thread")?;
                resumed = true;
            }
            more = Thread32Next(list.as_raw_handle(), &mut entry);
        }
        ensure!(resumed, "the program ended before it started");
    }
    Ok(())
}

fn check(good: bool, problem: &'static str) -> Result<()> {
    if good { Ok(()) } else { Err(std::io::Error::last_os_error()).context(problem) }
}

fn slow_network(network: &Network) -> Result<Undo> {
    let clumsy = tools::find("clumsy")
        .context("clumsy not found: it slows the network on Windows (https://jagt.github.io/clumsy)")?;
    ensure!(!is_running(&clumsy)?, "clumsy is already running: close it first");
    // Windows ends clumsy with this job, also when playproof itself is killed. So nothing can be left behind.
    let job = job(&Limits::default())?;
    let mut command = Command::new(&clumsy);
    command.args(clumsy_options(network)).current_dir(clumsy.parent().context("clumsy has no folder")?);
    // Suspended, so that playproof cannot die while clumsy runs outside the job.
    let mut child = command.creation_flags(CREATE_SUSPENDED).spawn().context("cannot start clumsy")?;
    if let Err(error) = join(&job, &child).and_then(|()| resume(child.id())) {
        let _ = child.kill();
        return Err(error);
    }

    // clumsy reports problems only in its window, so see for ourselves that packets are slow.
    let end = Instant::now() + Duration::from_secs(15);
    std::thread::sleep(Duration::from_secs(1));
    while network.lag_ms > 0 && round_trip()? < Duration::from_millis(network.lag_ms.into()).mul_f64(0.8) {
        ensure!(Instant::now() < end, "clumsy is running, but the network did not get slower");
        std::thread::sleep(Duration::from_millis(200));
    }
    ensure!(child.try_wait()?.is_none(), "clumsy ended right after its start");
    Ok(release(job))
}

/// Whether a copy of this exact program file runs.
fn is_running(program: &Path) -> Result<bool> {
    let mut system = System::new()?;
    let kind = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    Ok(system.processes().values().any(|process| process.exe() == Some(program)))
}

/// A packet to this same computer passes clumsy once, as outbound, so both kinds of round trip get the whole lag.
fn clumsy_options(network: &Network) -> Vec<String> {
    let mut options = vec!["--filter".to_string(), "true".into()];
    let mut add = |module: &str, setting: &str, value: String| {
        options.extend([format!("--{module}"), "on".into(), format!("--{module}-{setting}"), value]);
    };
    if network.lag_ms > 0 {
        add("lag", "time", network.lag_ms.div_ceil(2).to_string());
    }
    if network.loss_percent > 0.0 {
        add("drop", "chance", format!("{:.1}", network.loss_percent.max(0.1)));
    }
    if let Some(kbps) = network.kbps {
        add("bandwidth", "bandwidth", (kbps / 8).clamp(1, 99_999).to_string());
    }
    options
}

/// How long a packet to this computer and back takes. A lost packet counts as no time, so the caller tries again.
fn round_trip() -> Result<Duration> {
    let (here, there) = (UdpSocket::bind("127.0.0.1:0")?, UdpSocket::bind("127.0.0.1:0")?);
    let (start, mut byte) = (Instant::now(), [0]);
    for (from, to) in [(&here, &there), (&there, &here)] {
        to.set_read_timeout(Some(Duration::from_secs(20)))?;
        from.send_to(&[1], to.local_addr()?)?;
        if to.recv(&mut byte).is_err() {
            return Ok(Duration::ZERO);
        }
    }
    Ok(start.elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clumsy_gets_half_the_lag_each_way_and_kilobytes() {
        let options = clumsy_options(&Network { lag_ms: 101, loss_percent: 2.5, kbps: Some(2000) }).join(" ");
        let wanted = "--filter true --lag on --lag-time 51 --drop on --drop-chance 2.5 \
                      --bandwidth on --bandwidth-bandwidth 250";
        assert_eq!(options, wanted);
        assert_eq!(clumsy_options(&Network { lag_ms: 50, ..Default::default() }).len(), 6);
    }

    #[test]
    fn a_round_trip_here_is_short() {
        assert!(round_trip().unwrap() < Duration::from_secs(1));
    }
}
