//! Plays the game once and watches it.
use super::frames::{self, Frame, FrameSource};
use super::input;
use super::usage::{Family, Gpu, MARK, Sample};
use super::{Ending, Plan, Run, stats};
use crate::throttle::{self, Running};
use crate::{config, tools};
use anyhow::{Context as _, Result, bail};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Seconds without a new frame, or without an answer from the window, that make a freeze.
pub const FREEZE: f64 = 5.0;
const TICK: Duration = Duration::from_millis(20);
/// One look at every process takes about 12 ms, so more often would slow the game down.
const SAMPLE_EVERY: f64 = 0.5;

pub struct Played {
    pub run: Run,
    pub source: &'static str,
    pub notes: Vec<String>,
    /// Set when the inputs were not replayed as recorded, so this run cannot be compared with the others.
    pub spoiled: Option<String>,
    /// How much of this computer other programs used, in percent.
    pub others: f64,
}

/// A started game.
pub struct Game {
    pub running: Running,
    pub family: Family,
    pub start: Instant,
    output: PathBuf,
    /// The program we started has left. The ones it started may go on.
    left: bool,
}

impl Game {
    pub fn start(plan: &Plan, folder: &Path, prepare: impl FnOnce(&mut Command) -> Result<()>) -> Result<Self> {
        let mut command = command(&plan.root, &plan.settings)?;
        // The game's own words must not mix with playproof's result, and help to explain a crash.
        let output = folder.join("output.txt");
        let file = File::create(&output)?;
        let redirect = |command: &mut Command| -> Result<()> {
            command.stdin(Stdio::null()).stdout(file.try_clone()?).stderr(file.try_clone()?);
            Ok(())
        };
        // MangoHud puts a new command around the game's, and the Metal HUD needs the error output for itself.
        if cfg!(target_os = "linux") {
            prepare(&mut command)?;
            redirect(&mut command)?;
        } else {
            redirect(&mut command)?;
            prepare(&mut command)?;
        }
        // The temporary folder has a name of its own in every run.
        let mark = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        command.env(MARK, &mark);
        let start = Instant::now();
        let running = throttle::apply(&plan.limits, command)?;
        let family = Family::new(running.child.id(), &mark)?;
        Ok(Self { running, family, start, output, left: false })
    }

    /// Some when the game is over. A launcher that left its game running is not the end. The caller keeps `family` fresh.
    pub fn ended(&mut self) -> Result<Option<ExitStatus>> {
        match self.running.child.try_wait()? {
            Some(status) if !status.success() => Ok(Some(status)),
            Some(status) => {
                if !std::mem::replace(&mut self.left, true) {
                    self.family.update();
                }
                Ok((!self.family.is_alive()).then_some(status))
            }
            None => Ok(None),
        }
    }

    pub fn stop(self) {
        drop(self.running);
        self.family.stop();
    }

    /// The last lines the game printed.
    fn last_words(&self) -> String {
        let text = std::fs::read(&self.output).unwrap_or_default();
        let text = String::from_utf8_lossy(&text[text.len().saturating_sub(2000)..]).into_owned();
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        lines[lines.len().saturating_sub(10)..].join(" | ")
    }
}

/// The game's program with its folder. Nothing is started yet.
pub fn command(root: &Path, settings: &config::Bench) -> Result<Command> {
    let Some((program, args)) = settings.command.split_first() else { bail!("there is no game to run") };
    let root = tools::plain(root.canonicalize().with_context(|| format!("no folder {}", root.display()))?);
    let folder = settings.directory.as_ref().map_or(root.clone(), |directory| root.join(directory));
    // The game's own folder comes first, so "game.exe" means the one in front of us. Then PATH.
    let own = [&root, &folder].into_iter().find_map(|place| which::which_in(program, Some(place), place).ok());
    let found = own.or_else(|| tools::find(program));
    let found = found.with_context(|| format!("cannot find {program}, in {} or on PATH", root.display()))?;
    let mut command = Command::new(tools::plain(found));
    command.args(args).current_dir(folder);
    Ok(command)
}

/// Watches the newest frame, to tell a freeze from a log that only arrives in big parts.
#[derive(Default)]
struct Pulse {
    count: usize,
    changed: f64,
    looked: f64,
    in_parts: bool,
}

impl Pulse {
    fn beat(&mut self, count: usize, now: f64) {
        if count != self.count {
            // Many frames at once, although we looked a moment ago and saw none.
            let awake = now - self.looked < 0.25;
            self.in_parts |= awake && now - self.changed > 0.5 && count - self.count > 100;
            (self.count, self.changed) = (count, now);
        }
        self.looked = now;
    }

    /// Seconds without a frame. None when nothing can be said.
    fn silence(&self, now: f64) -> Option<f64> {
        (self.count > 0 && !self.in_parts).then_some(now - self.changed)
    }
}

/// The folder of one run.
fn temporary_folder() -> Result<tempfile::TempDir> {
    #[cfg(unix)]
    if throttle::real_user().is_some() {
        // Root's own folder for such things can be closed to others. The game must get through this one, no more.
        let folder = tempfile::tempdir_in("/tmp")?;
        std::fs::set_permissions(folder.path(), std::os::unix::fs::PermissionsExt::from_mode(0o711))?;
        return Ok(folder);
    }
    Ok(tempfile::tempdir()?)
}

pub fn play(plan: &Plan, recording: Option<&input::Recording>, gpu: Option<&Gpu>) -> Result<Played> {
    let taken = gpu.and_then(Gpu::taken).unwrap_or_default();
    let folder = temporary_folder()?;
    let (mut sources, mut problems) = frames::sources(folder.path());
    let mut game = Game::start(plan, folder.path(), |command| {
        sources.retain_mut(|source| match source.prepare(command) {
            Ok(()) => true,
            Err(error) => {
                problems.push(format!("{error:#}"));
                false
            }
        });
        Ok(())
    })?;
    let pid = game.running.child.id();
    // Sources count from `started`, which is a little after the start.
    let mut late = vec![];
    for source in &mut sources {
        late.push(game.start.elapsed().as_secs_f64());
        source.started(pid)?;
    }
    let replay = recording.map(|recording| input::Replay::start(recording, game.family.alive.clone())).transpose()?;

    let mut notes = vec![];
    let Watched { ending, ended, samples, silence } = watch(&mut game, &mut sources, &plan.settings, gpu, &mut notes)?;
    let left = game.ended()?.is_some();
    let mut spoiled = replay.and_then(|replay| replay.stop().err());
    if ending != Ending::Ok {
        // The failure is the news. It also takes the window away, which the replay then complains about.
        notes.extend(spoiled.take());
    }
    let found = collect(sources, &late, &mut problems);
    let (source, frames) = (found.source, found.frames);
    game.stop();
    if source == "none" {
        notes.push(format!("no frame times, so no FPS: {}", problems.join("; ")));
    } else if source == frames::OWN_LOG {
        notes.push(format!("only the game itself counted its frames, so nobody checked them: {}", problems.join("; ")));
    }
    // A source that only tells its frames at the end shows a freeze only now.
    let last = frames.last().map_or(0.0, |frame| frame.at);
    let quiet = if found.live { silence.is_some_and(|silence| silence >= FREEZE) } else { ended - last >= FREEZE };
    let ending = if ending == Ending::Ok && !left && !frames.is_empty() && quiet {
        notes.push(format!("froze: no new frame for {FREEZE} s, from {last:.1} s after the start"));
        Ending::Froze
    } else {
        ending
    };

    let settings = &plan.settings;
    let (load_seconds, load_source) = found.first.unzip();
    if let Some(load) = load_seconds.filter(|&load| load > settings.warmup) {
        notes.push(format!("the first frame came after {load:.1} s, later than the warmup: raise `warmup`"));
    }
    let measured: Vec<Sample> = samples.iter().copied().filter(|sample| sample.at >= settings.warmup).collect();
    let busy = if measured.len() > 1 { &measured } else { &samples };
    let window = settings.warmup..(settings.warmup + settings.duration).min(ended);
    let gpu: Vec<f64> = measured.iter().filter_map(|sample| sample.gpu_percent).collect();
    let run = Run {
        ending,
        frame_ms: frames.iter().filter(|frame| window.contains(&frame.at)).map(|frame| frame.ms).collect(),
        load_seconds,
        load_source: load_source.unwrap_or_default().into(),
        all_frames: frames.len() + found.missed,
        cpu_percent: match (busy.first(), busy.last()) {
            (Some(first), Some(last)) if last.at > first.at => {
                Some((last.cpu - first.cpu) / (last.at - first.at) * 100.0)
            }
            _ => None,
        },
        memory_peak_mb: samples.iter().map(|sample| sample.memory_mb).fold(0.0, f64::max),
        memory_growth_mb_per_minute: stats::growth(&measured),
        gpu_percent: (!gpu.is_empty()).then(|| gpu.iter().sum::<f64>() / gpu.len() as f64),
        measured_seconds: (window.end - window.start).max(0.0),
    };
    let cores = std::thread::available_parallelism().map_or(1, usize::from) as f64;
    let computer = busy.iter().map(|sample| sample.computer_percent).sum::<f64>() / busy.len().max(1) as f64;
    let others = (computer - run.cpu_percent.unwrap_or_default() / cores).max(taken);
    Ok(Played { run, source, notes, spoiled, others })
}

struct Watched {
    ending: Ending,
    /// Seconds after the start.
    ended: f64,
    samples: Vec<Sample>,
    /// Seconds without a frame at the end, as far as any source could tell by then.
    silence: Option<f64>,
}

/// Follows the game until the measurement is over or the game is.
fn watch(
    game: &mut Game,
    sources: &mut [Box<dyn FrameSource>],
    settings: &config::Bench,
    gpu: Option<&Gpu>,
    notes: &mut Vec<String>,
) -> Result<Watched> {
    let end = settings.warmup + settings.duration;
    let mut pulses: Vec<Pulse> = sources.iter().map(|_| Pulse::default()).collect();
    // A source that tells only at the end may see frames that the others miss.
    let wait = sources.iter_mut().any(|source| source.seen().is_none());
    let mut samples: Vec<Sample> = vec![];
    let mut hung_since = None;
    let (ending, ended) = loop {
        let now = game.start.elapsed().as_secs_f64();
        let launched = game.left;
        if let Some(status) = game.ended()? {
            break if !status.success() {
                let words = game.last_words();
                let words = if words.is_empty() { String::new() } else { format!(". It last said: {words}") };
                notes.push(format!("crashed after {now:.1} s with {status}{words}"));
                (Ending::Crashed, now)
            } else if now <= settings.warmup {
                notes.push(format!(
                    "ended by itself after {now:.1} s, before the {} s warmup was over",
                    settings.warmup
                ));
                (Ending::ExitedEarly, now)
            } else if launched && now < end {
                notes.push(format!(
                    "ended after {now:.1} s. Its launcher had left before, so nobody can say whether it crashed: start \
                     the game itself in `command`, not its launcher"
                ));
                (Ending::ExitedEarly, now)
            } else {
                (Ending::Ok, now)
            };
        }
        for (source, pulse) in sources.iter_mut().zip(&mut pulses) {
            if let Some(count) = source.seen() {
                pulse.beat(count, now);
            }
        }
        if samples.last().is_none_or(|last| now - last.at >= SAMPLE_EVERY) {
            for pid in game.family.update() {
                sources.iter_mut().for_each(|source| source.joined(pid));
            }
            samples.push(game.family.sample(now, gpu));
            let hung = input::is_hung(&game.family.alive.lock().unwrap());
            hung_since = hung.then(|| hung_since.unwrap_or(now));
        }
        if now >= settings.warmup {
            let silence = silence(&pulses, now);
            if let Some(silence) = silence.filter(|&silence| silence >= FREEZE && !wait) {
                notes.push(format!("froze: no new frame for {FREEZE} s, from {:.1} s after the start", now - silence));
                break (Ending::Froze, now);
            }
            // Windows itself waits five seconds before it calls a window hung. It is wrong about some games, so new
            // frames count for more.
            let draws = pulses.iter().any(|pulse| pulse.count > 0 && now - pulse.changed < 2.0);
            if let Some(since) = hung_since.filter(|since| silence.is_none() && !draws && now - since >= 1.0) {
                notes.push(format!("froze: Windows found its window hung {since:.1} s after the start"));
                break (Ending::Froze, now);
            }
            // A game that just went quiet gets the time to show whether it is a freeze.
            if now >= end && silence.is_none_or(|silence| silence < 1.0 || silence >= FREEZE) {
                break (Ending::Ok, now);
            }
        }
        std::thread::sleep(TICK);
    };
    // Only the game's own log may arrive late for a reason its maker can fix.
    if pulses.first().is_some_and(|pulse| pulse.in_parts) {
        notes.push("the frame log arrives in big parts, so a freeze cannot be seen: flush it after every frame".into());
    }
    Ok(Watched { ending, ended, samples, silence: silence(&pulses, ended) })
}

/// Seconds without a frame from any source, when at least one can tell: a game's own log can stop while the game draws on.
fn silence(pulses: &[Pulse], now: f64) -> Option<f64> {
    pulses.iter().find_map(|pulse| pulse.silence(now))?;
    pulses.iter().filter(|pulse| pulse.count > 0).map(|pulse| now - pulse.changed).min_by(f64::total_cmp)
}

struct Found {
    source: &'static str,
    frames: Vec<Frame>,
    /// When the first one came, and who saw it.
    first: Option<(f64, &'static str)>,
    /// Its frames were counted while the game ran.
    live: bool,
    /// About how many frames came before it started.
    missed: usize,
}

/// The frames of the best source that has any. What others saw counts for more than what the game says about itself,
/// unless they missed most of it.
fn collect(sources: Vec<Box<dyn FrameSource>>, late: &[f64], problems: &mut Vec<String>) -> Found {
    let (mut best, mut first) = (Found { source: "none", frames: vec![], first: None, live: false, missed: 0 }, None);
    let seconds = |frames: &[Frame]| frames.iter().map(|frame| frame.ms).sum::<f64>();
    for (mut source, late) in sources.into_iter().zip(late) {
        let (name, sees_first, live) = (source.name(), source.sees_first_frame(), source.seen().is_some());
        let missed = source.missed();
        match source.finish() {
            Ok(frames) if frames.is_empty() => problems.push(format!("{name} saw no frames")),
            Ok(frames) => {
                let frames: Vec<_> = frames.into_iter().map(|frame| Frame { at: frame.at + late, ..frame }).collect();
                let good = seconds(&frames) >= seconds(&best.frames) / 2.0;
                if sees_first && (good || first.is_none()) {
                    first = frames.first().map(|frame| (frame.at, name));
                }
                if good {
                    best = Found { source: name, frames, first: None, live, missed };
                } else {
                    problems.push(format!("{name} missed most frames"));
                }
            }
            Err(error) => problems.push(format!("{error:#}")),
        }
    }
    Found { first, ..best }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_that_stops_is_no_freeze_while_others_see_frames() {
        let (mut own, mut other) = (Pulse::default(), Pulse::default());
        for n in 1..=100 {
            own.beat(n.min(20), n as f64 * 0.1);
            other.beat(n, n as f64 * 0.1);
        }
        assert!(own.silence(10.0).unwrap() > FREEZE);
        // Also when those come in big parts, which alone could never prove a freeze.
        other.beat(900, 11.0);
        other.beat(900, 11.9);
        other.beat(1900, 12.0);
        assert_eq!(other.silence(12.0), None);
        assert_eq!(silence(&[own, other], 12.0), Some(0.0));
        assert_eq!(silence(&[], 10.0), None);
    }

    /// Frames as a source tells them at the end.
    struct Told(&'static str, Vec<Frame>);

    impl FrameSource for Told {
        fn name(&self) -> &'static str {
            self.0
        }
        fn finish(self: Box<Self>) -> Result<Vec<Frame>> {
            Ok(self.1)
        }
    }

    #[test]
    fn the_load_time_comes_from_outside_when_it_can() {
        let source = |name, at: f64, count: usize| -> Box<dyn FrameSource> {
            Box::new(Told(name, (0..count).map(|n| Frame { at: at + n as f64 * 0.01, ms: 10.0 }).collect()))
        };
        let found = |list: Vec<Box<dyn FrameSource>>| collect(list, &[0.0, 0.0], &mut vec![]);
        let both = found(vec![source("own", 0.5, 300), source("outside", 2.0, 200)]);
        assert_eq!((both.source, both.first), ("outside", Some((2.0, "outside"))));
        let blind = found(vec![source("own", 0.5, 300), source("outside", 2.0, 20)]);
        assert_eq!((blind.source, blind.first), ("own", Some((0.5, "own"))));
    }

    #[test]
    fn silence_is_a_freeze_only_when_frames_arrive_one_by_one() {
        let mut pulse = Pulse::default();
        assert_eq!(pulse.silence(9.0), None, "no frame yet may be a long load");
        for n in 1..=100 {
            pulse.beat(n, n as f64 * 0.02);
        }
        assert_eq!(pulse.silence(7.0), Some(5.0));
        // One long hitch, then frames go on.
        pulse.beat(110, 5.0);
        assert_eq!(pulse.silence(6.0), Some(1.0));
        // playproof itself was held up, and finds what came in between.
        pulse.beat(400, 8.0);
        assert_eq!(pulse.silence(9.0), Some(1.0));
        // A whole buffer at once.
        pulse.beat(400, 15.9);
        pulse.beat(1100, 16.0);
        assert_eq!(pulse.silence(30.0), None);
    }
}
