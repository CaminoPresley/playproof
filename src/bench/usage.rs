//! CPU, memory and GPU use of a game and every program it started.
use nvml_wrapper::{Nvml, enum_wrappers::device::Clock};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

/// The variable that names the run a program belongs to. Everything the game starts inherits it.
pub const MARK: &str = "PLAYPROOF_RUN";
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
    /// When the first one started.
    first: u64,
    /// What `MARK` is in this run.
    #[cfg_attr(windows, expect(dead_code))]
    mark: String,
    /// New programs that are not ours, so each is looked at once.
    #[cfg_attr(windows, expect(dead_code))]
    strangers: HashSet<(u32, u64)>,
    /// The living ones, for the input replay thread.
    pub alive: Arc<Mutex<Vec<u32>>>,
}

impl Family {
    pub fn new(pid: u32, mark: &str) -> anyhow::Result<Self> {
        let mut family = Self {
            system: System::new()?,
            members: BTreeMap::new(),
            first: 0,
            mark: mark.into(),
            strangers: HashSet::new(),
            alive: Arc::default(),
        };
        family.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            true,
            ProcessRefreshKind::nothing(),
        );
        // A game that is gone already has no start time, and no children we could still find.
        let born = family.system.process(Pid::from_u32(pid)).map(|process| process.start_time());
        let gone = born.is_none().then_some(0);
        family.first = born.unwrap_or(u64::MAX);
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
            let mut new: Vec<(u32, u64)> = self.system.processes().values().filter_map(|p| self.child(p)).collect();
            if new.is_empty() {
                new = self.adopt();
            }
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
        let parent = self.members.get(&process.parent()?.as_u32())?;
        let ours = born >= parent.born && parent.gone.is_none_or(|gone| born <= gone);
        let known = self.members.get(&pid).is_some_and(|member| member.born == born);
        (!known && ours && process.thread_kind().is_none()).then_some((pid, born))
    }

    /// On macOS and Linux a game whose launcher has left gets a new parent. Its variables still name this run.
    #[cfg(unix)]
    fn adopt(&mut self) -> Vec<(u32, u64)> {
        let new = self.system.processes().values().filter(|process| {
            let about = (process.pid().as_u32(), process.start_time());
            let member = self.members.contains_key(&about.0);
            !member && about.1 >= self.first && process.thread_kind().is_none() && !self.strangers.contains(&about)
        });
        let new: Vec<Pid> = new.map(|process| process.pid()).collect();
        let kind = ProcessRefreshKind::nothing().with_environ(sysinfo::UpdateKind::Always).without_tasks();
        self.system.refresh_processes_specifics(ProcessesToUpdate::Some(&new), true, kind);
        let mark = std::ffi::OsString::from(format!("{MARK}={}", self.mark));
        let mut ours = vec![];
        for process in new.iter().filter_map(|pid| self.system.process(*pid)) {
            let about = (process.pid().as_u32(), process.start_time());
            if process.environ().contains(&mark) {
                ours.push(about);
            } else {
                self.strangers.insert(about);
            }
        }
        ours
    }

    /// Windows keeps the number of a parent that has left.
    #[cfg(not(unix))]
    fn adopt(&mut self) -> Vec<(u32, u64)> {
        vec![]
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
