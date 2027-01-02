//! CPU, memory and GPU use of a game and every program it started.
use nvml_wrapper::{Nvml, enum_wrappers::device::Clock};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

const MB: f64 = 1024.0 * 1024.0;

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Seconds since the game started.
    pub at: f64,
    /// Seconds of CPU time used so far, over all cores.
    pub cpu: f64,
    pub memory_mb: f64,
    pub gpu_percent: Option<f64>,
    /// How busy all cores together are, with every program on this computer.
    pub computer_percent: f64,
}

struct Member {
    /// Together with the process id this names one process for good. The id alone is used again.
    born: u64,
    cpu_ms: u64,
    memory: u64,
    /// When it was found gone, in the same seconds as `born`.
    gone: Option<u64>,
}

/// A game's processes, kept together even when a launcher starts the real game and leaves.
pub struct Family {
    system: System,
    members: BTreeMap<u32, Member>,
    /// When the first one started, and its process group where the system has those.
    first: (u64, Option<i32>),
    /// The living ones, for the input replay thread.
    pub alive: Arc<Mutex<Vec<u32>>>,
}

impl Family {
    pub fn new(pid: u32) -> anyhow::Result<Self> {
        let first = (0, group(pid));
        let mut family = Self { system: System::new()?, members: BTreeMap::new(), first, alive: Arc::default() };
        family.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::nothing(),
        );
        // A game that is gone already has no start time, and no children we could still find.
        let born = family.system.process(Pid::from_u32(pid)).map(|process| process.start_time());
        let gone = born.is_none().then_some(0);
        family.first.0 = born.unwrap_or(u64::MAX);
        family.members.insert(pid, Member { born: born.unwrap_or_default(), cpu_ms: 0, memory: 0, gone });
        *family.alive.lock().unwrap() = vec![pid];
        Ok(family)
    }

    /// Looks at every process. Returns the new members.
    pub fn update(&mut self) -> Vec<u32> {
        let light = ProcessRefreshKind::nothing().without_tasks();
        self.system.refresh_processes_specifics(ProcessesToUpdate::All, true, light);
        self.system.refresh_cpu_usage();
        let mut joined = vec![];
        // Again until nobody new turns up, because a new member may have children already.
        loop {
            let new: Vec<(u32, u64)> = self.system.processes().values().filter_map(|p| self.child(p)).collect();
            if new.is_empty() {
                break;
            }
            for (pid, born) in new {
                self.members.insert(pid, Member { born, cpu_ms: 0, memory: 0, gone: None });
                joined.push(pid);
            }
        }
        let living: Vec<Pid> = self.members.keys().map(|&pid| Pid::from_u32(pid)).collect();
        let kind = ProcessRefreshKind::nothing().with_cpu().with_memory().without_tasks();
        self.system.refresh_processes_specifics(ProcessesToUpdate::Some(&living), true, kind);
        for (&pid, member) in &mut self.members {
            let process = self.system.process(Pid::from_u32(pid));
            match process.filter(|p| p.start_time() == member.born && p.status() != ProcessStatus::Zombie) {
                Some(process) if member.gone.is_none() => {
                    member.cpu_ms = process.accumulated_cpu_time();
                    member.memory = process.memory();
                }
                _ => {
                    member.memory = 0;
                    member.gone.get_or_insert_with(now);
                }
            }
        }
        *self.alive.lock().unwrap() =
            self.members.iter().filter(|(_, member)| member.gone.is_none()).map(|(&pid, _)| pid).collect();
        joined
    }

    /// The process, if one of ours started it and it is not known yet.
    fn child(&self, process: &sysinfo::Process) -> Option<(u32, u64)> {
        let (pid, born) = (process.pid().as_u32(), process.start_time());
        let parent = process.parent()?.as_u32();
        let ours = match self.members.get(&parent) {
            Some(parent) => born >= parent.born && parent.gone.is_none_or(|gone| born <= gone),
            None => born >= self.first.0 && self.is_orphan(pid, parent),
        };
        let known = self.members.get(&pid).is_some_and(|member| member.born == born);
        (!known && ours && process.thread_kind().is_none()).then_some((pid, born))
    }

    /// On macOS and Linux a game whose launcher has left gets a new parent. It is still in the launcher's process
    /// group, which playproof may share with the programs next to it in a pipe: those have our own parent.
    #[cfg(unix)]
    fn is_orphan(&self, pid: u32, parent: u32) -> bool {
        self.first.1.is_some()
            && group(pid) == self.first.1
            && group(parent) != self.first.1
            && parent != std::os::unix::process::parent_id()
    }

    #[cfg(not(unix))]
    fn is_orphan(&self, _pid: u32, _parent: u32) -> bool {
        false
    }

    pub fn is_alive(&self) -> bool {
        self.members.values().any(|member| member.gone.is_none())
    }

    pub fn sample(&self, at: f64, gpu: Option<&Gpu>) -> Sample {
        let members = self.members.values();
        Sample {
            at,
            cpu: members.clone().map(|member| member.cpu_ms as f64 / 1000.0).sum(),
            memory_mb: members.map(|member| member.memory as f64 / MB).sum(),
            gpu_percent: gpu.and_then(Gpu::percent),
            computer_percent: self.system.global_cpu_usage().into(),
        }
    }

    /// Stops whoever is left.
    pub fn stop(mut self) {
        self.update();
        for (&pid, member) in self.members.iter().filter(|(_, member)| member.gone.is_none()) {
            if let Some(process) = self.system.process(Pid::from_u32(pid))
                && process.start_time() == member.born
            {
                process.kill();
            }
        }
    }
}

#[cfg(unix)]
fn group(pid: u32) -> Option<i32> {
    // SAFETY: a plain question to the system.
    Some(unsafe { libc::getpgid(pid as i32) }).filter(|&group| group > 0)
}

#[cfg(not(unix))]
fn group(_pid: u32) -> Option<i32> {
    None
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// NVIDIA's own library, when this computer has it.
pub struct Gpu(Nvml);

impl Gpu {
    pub fn open() -> Option<Self> {
        let gpu = Self(Nvml::init().ok()?);
        gpu.percent().is_some().then_some(gpu)
    }

    /// How busy the busiest card is, with every program on it.
    fn percent(&self) -> Option<f64> {
        let cards = 0..self.0.device_count().ok()?;
        let busy = cards.filter_map(|card| Some(self.0.device_by_index(card).ok()?.utilization_rates().ok()?.gpu));
        busy.max().map(f64::from)
    }

    /// How much of the busiest card is taken, as a share of its full speed. An idle card slows down, and a little
    /// work then keeps it "40% busy".
    pub fn taken(&self) -> Option<f64> {
        let taken = (0..self.0.device_count().ok()?).filter_map(|card| {
            let card = self.0.device_by_index(card).ok()?;
            let speed =
                card.clock_info(Clock::Graphics).ok()? as f64 / card.max_clock_info(Clock::Graphics).ok()? as f64;
            Some(f64::from(card.utilization_rates().ok()?.gpu) * speed.min(1.0))
        });
        taken.max_by(f64::total_cmp)
    }
}
