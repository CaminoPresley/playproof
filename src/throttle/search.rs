//! Runs the game many times under different limits: `squeeze` finds the limit it breaks at, `shake` finds the
//! settings that bring out race conditions. Both get the measuring as a function, so tests can bring their own.
use super::{Limits, Network, all_cores, warnings};
use crate::bench::{Ending, Report};
use anyhow::{Result, bail};
use serde::Serialize;

pub type Measure<'a> = dyn FnMut(&Limits) -> Result<Report> + 'a;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Squeeze {
    Cpu,
    Cores,
    Memory,
    Lag,
}

impl Squeeze {
    fn current(self, limits: &Limits) -> Option<u64> {
        match self {
            Self::Cpu => limits.cpu_percent.map(u64::from),
            Self::Cores => limits.cores.map(u64::from),
            Self::Memory => limits.memory_mb,
            Self::Lag => limits.network.as_ref().map(|network| network.lag_ms.into()).filter(|&lag| lag > 0),
        }
    }

    fn set(self, limits: &Limits, value: u64) -> Limits {
        let mut limits = limits.clone();
        match self {
            Self::Cpu => limits.cpu_percent = Some(value as u32),
            Self::Cores => limits.cores = Some(value as u32),
            Self::Memory => limits.memory_mb = Some(value),
            Self::Lag => limits.network.get_or_insert_default().lag_ms = value as u32,
        }
        limits
    }

    /// The first step, to see whether this kind of limit works here at all.
    pub fn first(self, limits: &Limits) -> Limits {
        self.values(limits, 1000.0).first().map_or_else(|| limits.clone(), |&value| self.set(limits, value))
    }

    /// From easy to hard, starting below what the game has now.
    fn values(self, limits: &Limits, memory_peak_mb: f64) -> Vec<u64> {
        let now = self.current(limits);
        let values: Vec<u64> = match self {
            Self::Cpu => vec![90, 80, 70, 60, 50, 40, 30, 20, 15, 10, 5, 2],
            Self::Cores => (1..all_cores().into()).rev().collect(),
            // Windows counts reserved memory too, which can be several times what the game uses.
            Self::Memory => [4.0, 3.0, 2.0, 1.5, 1.2, 1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1]
                .map(|part| (memory_peak_mb * part).ceil() as u64)
                .into_iter()
                .filter(|&value| value >= 16)
                .collect(),
            Self::Lag => vec![25, 50, 100, 150, 200, 300, 400, 600, 800, 1000, 1500, 2000],
        };
        let harder = |value: &u64| now.is_none_or(|now| if self == Self::Lag { *value > now } else { *value < now });
        values.into_iter().filter(harder).collect()
    }

    fn show(self, value: u64) -> String {
        match self {
            Self::Cpu => format!("{value}% CPU"),
            Self::Cores => format!("{value} core{}", if value == 1 { "" } else { "s" }),
            Self::Memory => format!("{value} MB of memory"),
            Self::Lag => format!("{value} ms of lag"),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Step {
    /// None for the first run, before anything is tightened.
    pub value: Option<u64>,
    pub fps: Option<f64>,
    /// What went wrong. None when the game held up.
    pub problem: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SqueezeReport {
    pub squeezed: Squeeze,
    /// The limits that stayed the same.
    pub limits: Limits,
    pub target_fps: f64,
    /// The tightest value the game still held up at. None when it was fine only without the limit.
    pub holds_at: Option<u64>,
    /// The breaking point. None when nothing broke it.
    pub breaks_at: Option<u64>,
    /// The game already failed before anything was tightened.
    pub fails_at_start: bool,
    pub steps: Vec<Step>,
    pub notes: Vec<String>,
}

/// Tightens one limit until the game drops under `target_fps`, crashes or freezes.
pub fn squeeze(squeezed: Squeeze, limits: &Limits, target_fps: f64, measure: &mut Measure) -> Result<SqueezeReport> {
    let mut report = SqueezeReport {
        squeezed,
        limits: limits.clone(),
        target_fps,
        holds_at: squeezed.current(limits),
        breaks_at: None,
        fails_at_start: false,
        steps: vec![],
        notes: vec![],
    };
    let first = measure(limits)?;
    add_notes(&mut report.notes, &first.notes);
    if fps(&first).is_none() {
        report.notes.push("No frame times, so only crashes and freezes count, not the target FPS.".into());
    }
    let frames = fps(&first).is_some();
    let judge = |report: &Report| match judge(report, target_fps) {
        None if frames && fps(report).is_none() => Some("no frames could be measured any more".to_string()),
        problem => problem,
    };
    let mut problem = judge(&first);
    report.fails_at_start = problem.is_some();
    report.steps.push(Step { value: None, fps: fps(&first), problem: problem.clone() });
    if report.fails_at_start {
        return Ok(report);
    }
    let values = squeezed.values(limits, first.summary.memory_peak_mb);
    if values.is_empty() {
        report.notes.push("There is nothing to tighten from here.".into());
    }
    for value in values {
        let tight = squeezed.set(limits, value);
        add_notes(&mut report.notes, &warnings(&tight));
        let mut result = measure(&tight)?;
        problem = judge(&result);
        // Low FPS can be another program's fault. A crash is real the first time.
        if problem.is_some() && result.runs.iter().all(|run| run.ending == Ending::Ok) {
            result = measure(&tight)?;
            problem = judge(&result);
        }
        add_notes(&mut report.notes, &result.notes);
        report.steps.push(Step { value: Some(value), fps: fps(&result), problem: problem.clone() });
        if problem.is_some() {
            report.breaks_at = Some(value);
            break;
        }
        report.holds_at = Some(value);
    }
    Ok(report)
}

/// The average over all frames. A middle value would hide the pauses of a limited CPU.
fn fps(report: &Report) -> Option<f64> {
    let frames = report.runs.iter().flat_map(|run| &run.frame_ms);
    let (count, ms) = frames.fold((0.0, 0.0), |(count, sum), ms| (count + 1.0, sum + ms));
    if ms > 0.0 { Some(count * 1000.0 / ms) } else { report.summary.fps }
}

fn judge(report: &Report, target_fps: f64) -> Option<String> {
    let ended = report.runs.iter().map(|run| run.ending).find(|&ending| ending != Ending::Ok);
    match (ended, fps(report)) {
        (Some(ending), _) => Some(describe(ending).into()),
        (None, Some(fps)) if fps < target_fps => {
            Some(format!("under the target of {} FPS", (target_fps * 10.0).round() / 10.0))
        }
        _ => None,
    }
}

fn describe(ending: Ending) -> &'static str {
    match ending {
        Ending::Ok => "fine",
        Ending::Crashed => "crashed",
        Ending::Froze => "froze",
        Ending::ExitedEarly => "ended before it could be measured",
    }
}

fn add_notes(notes: &mut Vec<String>, more: &[String]) {
    for note in more {
        if !notes.contains(note) {
            notes.push(note.clone());
        }
    }
}

impl SqueezeReport {
    pub fn text(&self) -> String {
        let last = self.steps.last().and_then(|step| step.problem.as_deref()).unwrap_or_default();
        let holds =
            self.holds_at.map_or("without the limit".into(), |value| format!("at {}", self.squeezed.show(value)));
        let mut lines = vec![match self.breaks_at {
            _ if self.fails_at_start => format!("The game fails before anything is tightened: {last}."),
            Some(value) => {
                format!("Breaking point: {} ({last}). Still fine {holds}.", self.squeezed.show(value))
            }
            None => format!("Nothing broke it. Still fine {holds}."),
        }];
        for step in &self.steps {
            let value = step.value.map_or("start".into(), |value| self.squeezed.show(value));
            let fps = step.fps.map_or("FPS unknown".into(), |fps| format!("{fps:.1} FPS"));
            lines.push(format!("  {value}: {fps}, {}", step.problem.as_deref().unwrap_or("fine")));
        }
        lines.extend(self.notes.iter().map(|note| format!("Note: {note}")));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
pub struct Shaken {
    pub limits: Limits,
    pub runs: usize,
    pub crashed: usize,
    pub froze: usize,
    pub ended_early: usize,
}

impl Shaken {
    fn failures(&self) -> usize {
        self.crashed + self.froze + self.ended_early
    }
}

#[derive(Debug, Serialize)]
pub struct ShakeReport {
    /// Every setting tried, the untouched one first.
    pub settings: Vec<Shaken>,
    /// Settings with at least one crash, freeze or early end.
    pub failures: usize,
    pub notes: Vec<String>,
}

/// Runs the game under settings that change which thread or message comes first. `try_out` says whether
/// limits work here.
pub fn shake(limits: &Limits, try_out: &dyn Fn(&Limits) -> Result<()>, measure: &mut Measure) -> Result<ShakeReport> {
    let mut report = ShakeReport { settings: vec![], failures: 0, notes: vec![] };
    let mut works = |what: Squeeze, value, asked| match try_out(&what.set(limits, value)) {
        Ok(()) => Ok(true),
        // A limit that was asked for is not left out.
        Err(error) if asked => Err(error),
        Err(error) => {
            let name = if what == Squeeze::Lag { "Lag" } else { "Fewer cores" };
            report.notes.push(format!("{name} could not be tried: {error:#}"));
            Ok(false)
        }
    };
    let cores = works(Squeeze::Cores, 1, limits.cores.is_some())?;
    let lag = works(Squeeze::Lag, 200, limits.network.is_some())?;
    for setting in settings(limits, cores, lag) {
        add_notes(&mut report.notes, &warnings(&setting));
        let result = measure(&setting)?;
        if result.runs.is_empty() {
            bail!("the benchmark returned no runs");
        }
        add_notes(&mut report.notes, &result.notes);
        let count = |ending| result.runs.iter().filter(|run| run.ending == ending).count();
        let shaken = Shaken {
            limits: setting,
            runs: result.runs.len(),
            crashed: count(Ending::Crashed),
            froze: count(Ending::Froze),
            ended_early: count(Ending::ExitedEarly),
        };
        report.failures += usize::from(shaken.failures() > 0);
        report.settings.push(shaken);
    }
    Ok(report)
}

/// A CPU share counts all allowed cores together, so small ones come with few cores: one thread would not notice 15% of
/// 12 cores. One core makes threads take turns, a small CPU share stops them at odd moments, and lag delays messages.
fn settings(base: &Limits, fewer_cores: bool, lag: bool) -> Vec<Limits> {
    let plan: [(Option<u32>, Option<u32>, u32); 10] = [
        (None, None, 0),
        (Some(1), None, 0),
        (Some(1), Some(50), 0),
        (Some(1), Some(20), 0),
        (Some(2), None, 0),
        (Some(2), Some(30), 0),
        (None, Some(50), 0),
        (None, None, 50),
        (None, None, 200),
        (Some(1), Some(50), 200),
    ];
    let all = base.cores.unwrap_or_else(all_cores);
    let mut settings: Vec<Limits> = vec![];
    for (cores, cpu, lag_ms) in plan {
        let cores = cores.filter(|_| fewer_cores);
        if (lag_ms > 0 && !lag) || cores.is_some_and(|cores| cores > all) {
            continue;
        }
        let mut setting = base.clone();
        setting.cores = cores.or(base.cores);
        setting.cpu_percent = cpu.or(base.cpu_percent);
        if lag_ms > 0 {
            setting.network.get_or_insert_with(Network::default).lag_ms = lag_ms;
        }
        if !settings.contains(&setting) {
            settings.push(setting);
        }
    }
    settings
}

impl ShakeReport {
    pub fn text(&self) -> String {
        let steady = self.settings.first().is_some_and(|untouched| untouched.failures() == 0);
        let mut lines = vec![match (self.failures, steady) {
            (0, _) => {
                format!("No crash or freeze in {} settings. That does not prove there is none.", self.settings.len())
            }
            (failures, true) => format!(
                "The game failed in {failures} of {} settings, and never untouched: look for a race condition.",
                self.settings.len()
            ),
            (failures, false) => format!(
                "The game failed in {failures} of {} settings, and untouched too: this may not be about timing.",
                self.settings.len()
            ),
        }];
        for shaken in &self.settings {
            let counts = [(shaken.crashed, "crashed"), (shaken.froze, "froze"), (shaken.ended_early, "ended early")];
            let bad: Vec<String> = counts
                .iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, what)| format!("{what} {count} of {} times", shaken.runs))
                .collect();
            let result = if bad.is_empty() { "fine".into() } else { bad.join(", ") };
            lines.push(format!("  {}: {result}", shaken.limits));
        }
        lines.extend(self.notes.iter().map(|note| format!("Note: {note}")));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::{Run, Summary};
    use anyhow::anyhow;

    fn report(ending: Ending, fps: f64) -> Report {
        let run = Run {
            ending,
            frame_ms: vec![],
            load_seconds: None,
            load_source: String::new(),
            all_frames: 0,
            cpu_percent: None,
            memory_peak_mb: 100.0,
            memory_growth_mb_per_minute: None,
            measured_seconds: 20.0,
            gpu_percent: None,
        };
        let summary = Summary { fps: Some(fps), memory_peak_mb: 100.0, ..Default::default() };
        Report { runs: vec![run], summary, frame_source: "fake".into(), notes: vec!["same note".into()] }
    }

    #[test]
    fn squeeze_names_the_first_value_under_the_target() {
        let mut game = |limits: &Limits| Ok(report(Ending::Ok, f64::from(limits.cpu_percent.unwrap_or(100)) * 1.5));
        let found = squeeze(Squeeze::Cpu, &Limits::default(), 60.0, &mut game).unwrap();
        assert_eq!((found.holds_at, found.breaks_at), (Some(40), Some(30)));
        assert_eq!(found.notes.iter().filter(|note| *note == "same note").count(), 1);
        assert!(found.text().starts_with("Breaking point: 30% CPU (under the target of 60 FPS)"), "{}", found.text());
    }

    #[test]
    fn a_game_that_keeps_pausing_is_slow() {
        let mut pausing = report(Ending::Ok, 100.0);
        pausing.runs[0].frame_ms = [vec![10.0; 90], vec![400.0; 9]].concat();
        assert!(fps(&pausing).unwrap() < 25.0);
    }

    #[test]
    fn squeeze_forgives_one_slow_run_but_no_crash() {
        let mut runs = 0;
        let mut game = |limits: &Limits| {
            runs += 1;
            let crash = limits.memory_mb.is_some_and(|memory| memory < 100);
            let ending = if crash { Ending::Crashed } else { Ending::Ok };
            Ok(report(ending, if runs == 3 { 10.0 } else { 90.0 }))
        };
        let found = squeeze(Squeeze::Memory, &Limits::default(), 60.0, &mut game).unwrap();
        assert_eq!((found.holds_at, found.breaks_at), (Some(100), Some(90)));
        assert_eq!(found.steps.last().unwrap().problem.as_deref(), Some("crashed"));
    }

    #[test]
    fn squeeze_stops_when_the_game_is_slow_from_the_start() {
        let found = squeeze(Squeeze::Lag, &Limits::default(), 60.0, &mut |_| Ok(report(Ending::Ok, 20.0))).unwrap();
        assert!(found.fails_at_start && found.breaks_at.is_none() && found.steps.len() == 1);
    }

    #[test]
    fn squeeze_starts_below_the_limit_given() {
        let limits = Limits { cpu_percent: Some(30), ..Default::default() };
        let found = squeeze(Squeeze::Cpu, &limits, 60.0, &mut |_| Ok(report(Ending::Ok, 90.0))).unwrap();
        assert_eq!(found.steps[1].value, Some(20));
        assert_eq!((found.holds_at, found.breaks_at), (Some(2), None));
    }

    #[test]
    fn shake_names_the_settings_that_fail() {
        let mut game = |limits: &Limits| {
            let bad = limits.cores == Some(1);
            Ok(report(if bad { Ending::Froze } else { Ending::Ok }, 60.0))
        };
        let found = shake(&Limits::default(), &|_| Ok(()), &mut game).unwrap();
        let frozen: Vec<&Shaken> = found.settings.iter().filter(|shaken| shaken.froze > 0).collect();
        assert_eq!(found.failures, frozen.len());
        assert!(!frozen.is_empty() && frozen.iter().all(|shaken| shaken.limits.cores == Some(1)));
        assert!(found.text().contains("never untouched"), "{}", found.text());
        assert!(found.settings.iter().any(|shaken| shaken.limits.network.is_some()));
    }

    #[test]
    fn shake_says_when_lag_is_left_out() {
        let no_lag = |limits: &Limits| if limits.network.is_some() { Err(anyhow!("no clumsy")) } else { Ok(()) };
        let found = shake(&Limits::default(), &no_lag, &mut |_| Ok(report(Ending::Ok, 60.0))).unwrap();
        assert!(found.settings.iter().all(|shaken| shaken.limits.network.is_none()));
        assert!(found.notes.iter().any(|note| note.contains("no clumsy")));
        assert!(found.settings.iter().any(|shaken| shaken.limits.cores == Some(1)));
        let asked = Limits { network: Some(Network { lag_ms: 9, ..Default::default() }), ..Default::default() };
        assert!(shake(&asked, &no_lag, &mut |_| Ok(report(Ending::Ok, 60.0))).is_err());
    }
}
