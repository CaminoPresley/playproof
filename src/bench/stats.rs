//! Turns runs into numbers, and decides which differences between two reports are real.
use super::usage::Sample;
use super::{Change, Ending, Report, Run, Summary, Verdict};

/// Frames on each side that say what is normal around a frame.
const NEIGHBOURS: usize = 30;

/// The middle value. Sorts the list.
pub fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let half = values.len() / 2;
    match values.len() {
        0 => None,
        size if size % 2 == 1 => Some(values[half]),
        _ => Some((values[half - 1] + values[half]) / 2.0),
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

pub fn fps(run: &Run) -> Option<f64> {
    let total: f64 = run.frame_ms.iter().sum();
    (total > 0.0).then_some(run.frame_ms.len() as f64 * 1000.0 / total)
}

/// FPS of the slowest 1% of frames. None below 100 frames, where 1% is not even one frame.
pub fn low_1_percent(run: &Run) -> Option<f64> {
    let mut frames = run.frame_ms.clone();
    frames.sort_by(f64::total_cmp);
    let slowest = &frames[frames.len() - frames.len() / 100..];
    (!slowest.is_empty()).then(|| 1000.0 / mean(slowest))
}

/// A stutter is a frame that takes much longer than its neighbours: 1.75 times as long, and at least 8 ms more.
/// That catches one missed screen refresh at 60 FPS, and leaves out jumps nobody can see.
pub fn stutters_per_minute(run: &Run) -> Option<f64> {
    let frames = &run.frame_ms;
    let minutes = frames.iter().sum::<f64>() / 60_000.0;
    let limit = frames.iter().copied().fold(f64::MAX, f64::min) + 8.0;
    let stutters = frames.iter().enumerate().filter(|&(n, &ms)| {
        ms > limit && {
            let around = n.saturating_sub(NEIGHBOURS)..(n + NEIGHBOURS + 1).min(frames.len());
            let normal = median(&mut frames[around].to_vec()).unwrap_or(ms);
            ms > normal * 1.75 && ms > normal + 8.0
        }
    });
    (minutes > 0.0).then(|| stutters.count() as f64 / minutes)
}

/// MB per minute. The middle of the slopes between all pairs of samples, so one big load does not look like a leak.
pub fn growth(samples: &[Sample]) -> Option<f64> {
    // 200 samples say the same as thousands, without millions of pairs.
    let few: Vec<&Sample> = samples.iter().step_by(samples.len().div_ceil(200).max(1)).collect();
    let pairs = few.iter().enumerate().flat_map(|(n, a)| few[n + 1..].iter().map(move |b| (a, b)));
    let mut slopes: Vec<f64> =
        pairs.filter(|(a, b)| b.at > a.at).map(|(a, b)| (b.memory_mb - a.memory_mb) / (b.at - a.at) * 60.0).collect();
    median(&mut slopes)
}

pub fn summarize(runs: &[Run]) -> Summary {
    let middle = |value: fn(&Run) -> Option<f64>| median(&mut values(runs, value));
    Summary {
        fps: middle(fps),
        low_1_percent_fps: middle(low_1_percent),
        frame_ms: middle(|run| Some(1000.0 / fps(run)?)),
        stutters_per_minute: middle(stutters_per_minute),
        load_seconds: middle(|run| run.load_seconds),
        cpu_percent: middle(|run| run.cpu_percent),
        memory_peak_mb: middle(|run| Some(run.memory_peak_mb)).unwrap_or_default(),
        memory_growth_mb_per_minute: middle(|run| run.memory_growth_mb_per_minute),
        gpu_percent: middle(|run| run.gpu_percent),
        failures: runs.iter().filter(|run| failed(run)).count(),
    }
}

/// One number per run. Runs that ended badly say nothing about speed, so they count only when there are no others.
fn values(runs: &[Run], value: fn(&Run) -> Option<f64>) -> Vec<f64> {
    let any = runs.iter().any(|run| run.ending == Ending::Ok);
    runs.iter().filter(|run| !any || run.ending == Ending::Ok).filter_map(value).collect()
}

pub fn failed(run: &Run) -> bool {
    matches!(run.ending, Ending::Crashed | Ending::Froze)
}

/// Starts the note about other programs. `compare` finds their share through it in saved reports.
const OTHERS: &str = "other programs used ";

/// Warns when this computer had more to do than the game.
pub fn disturbance(others: &[f64]) -> Option<String> {
    let share = if others.is_empty() { 0.0 } else { mean(others) };
    (share >= 10.0).then(|| {
        format!(
            "{OTHERS}{share:.0}% of this computer meanwhile, so small changes cannot be seen: close them to compare"
        )
    })
}

fn others(report: &Report) -> f64 {
    let share = report.notes.iter().find_map(|note| note.strip_prefix(OTHERS)?.split('%').next()?.parse().ok());
    share.unwrap_or_default()
}

/// How one number is judged.
struct Metric {
    name: &'static str,
    value: fn(&Run) -> Option<f64>,
    higher_is_better: bool,
    from_frames: bool,
    /// Differences below this share never count: the computer itself drifts that much between two benchmarks.
    floor_percent: f64,
    /// Percentages are of this value at least, because 2 stutters after 1 are not "100% worse". 0 for FPS, which is
    /// compared as a ratio.
    scale: f64,
}

const METRICS: [Metric; 8] = [
    Metric { name: "fps", value: fps, higher_is_better: true, from_frames: true, floor_percent: 2.0, scale: 0.0 },
    Metric {
        name: "low_1_percent_fps",
        value: low_1_percent,
        higher_is_better: true,
        from_frames: true,
        floor_percent: 5.0,
        scale: 0.0,
    },
    Metric {
        name: "stutters_per_minute",
        value: stutters_per_minute,
        higher_is_better: false,
        from_frames: true,
        floor_percent: 20.0,
        scale: 10.0,
    },
    Metric {
        name: "load_seconds",
        value: |run| run.load_seconds,
        higher_is_better: false,
        from_frames: false,
        floor_percent: 5.0,
        scale: 1.0,
    },
    Metric {
        name: "cpu_percent",
        value: |run| run.cpu_percent,
        higher_is_better: false,
        from_frames: false,
        floor_percent: 5.0,
        scale: 10.0,
    },
    Metric {
        name: "memory_peak_mb",
        value: |run| Some(run.memory_peak_mb),
        higher_is_better: false,
        from_frames: false,
        floor_percent: 3.0,
        scale: 50.0,
    },
    Metric {
        name: "memory_growth_mb_per_minute",
        value: |run| run.memory_growth_mb_per_minute,
        higher_is_better: false,
        from_frames: false,
        floor_percent: 20.0,
        scale: 20.0,
    },
    Metric {
        name: "gpu_percent",
        value: |run| run.gpu_percent,
        higher_is_better: false,
        from_frames: false,
        floor_percent: 10.0,
        scale: 20.0,
    },
];

/// The differences between two reports. Runs are compared, not frames: frames within one run are alike, so counting
/// them would make chance look like proof.
pub fn compare(before: &Report, after: &Report) -> Vec<Change> {
    // Runs are minutes apart, and two reports may be days apart. What others take from the game changes in between,
    // and the variation between neighbouring runs does not show that.
    let others = others(before).max(others(after));
    let (frames, load) = (before.counted_alike(after), before.loaded_alike(after));
    let comparable =
        |metric: &&Metric| if metric.name == "load_seconds" { load } else { frames || !metric.from_frames };
    let changes = METRICS.iter().filter(comparable).filter_map(|metric| {
        let old = values(&before.runs, metric.value);
        let new = values(&after.runs, metric.value);
        let drift = if metric.name.starts_with("memory") { 0.0 } else { others };
        (!old.is_empty() && !new.is_empty()).then(|| metric.judge(&old, &new, drift))
    });
    changes.chain(failures(before, after)).collect()
}

impl Metric {
    fn judge(&self, old: &[f64], new: &[f64], drift: f64) -> Change {
        // FPS varies in proportion: a build at 400 FPS swings twice as far as one at 200. Logarithms turn that into
        // equal swings, and the same step up and down into the same number.
        let ratio = self.scale == 0.0 && old.iter().chain(new).all(|&value| value > 0.0);
        let (before, after, gain, noise);
        let band = if ratio {
            let logs = |values: &[f64]| values.iter().map(|value| value.ln()).collect::<Vec<_>>();
            let (old, new) = (logs(old), logs(new));
            (before, after) = (mean(&old).exp(), mean(&new).exp());
            let sign = if after < before { -1.0 } else { 1.0 };
            let band = band(&old, &new);
            let floor = (self.floor_percent / 100.0).ln_1p();
            let wide = band.unwrap_or_default().max(floor).min(apart(&old, &new) + floor) + (drift / 100.0).ln_1p();
            noise = ((sign * wide).exp_m1() * 100.0).abs();
            gain = (after / before - 1.0) * 100.0;
            band
        } else {
            (before, after) = (mean(old), mean(new));
            let scale = before.abs().max(self.scale);
            let band = band(old, new);
            noise = (band.unwrap_or_default() / scale * 100.0).max(self.floor_percent) + drift;
            gain = (after - before) / scale * 100.0;
            band
        };
        let gain = if self.higher_is_better { gain } else { -gain };
        let (noise, verdict) = match band {
            Some(_) => (noise, verdict(gain, noise)),
            None => (gain.abs().max(100.0), Verdict::Same),
        };
        Change { metric: self.name.into(), before, after, gain_percent: gain, noise_percent: noise, verdict }
    }
}

fn verdict(gain: f64, noise: f64) -> Verdict {
    match gain {
        gain if gain > noise => Verdict::Better,
        gain if gain < -noise => Verdict::Worse,
        _ => Verdict::Same,
    }
}

/// How far apart two averages of equal builds can be by chance: Student's t-test. Each number may be wrong once in
/// 500 comparisons, so that all eight together stay well below one in 20, even when a run is disturbed. Both sides share one variation, because the
/// question is whether they are the same build. None when a side has a single run, which says nothing about it.
fn band(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() < 2 || b.len() < 2 {
        return None;
    }
    let squares = |values: &[f64]| values.iter().map(|value| (value - mean(values)).powi(2)).sum::<f64>();
    let freedom = a.len() + b.len() - 2;
    let variance = (squares(a) + squares(b)) / freedom as f64;
    Some(student(freedom) * (variance * (1.0 / a.len() as f64 + 1.0 / b.len() as f64)).sqrt())
}

/// How far apart two averages must be for every run of one side to beat every run of the other. Equal builds do that
/// in fewer than 1 in 100 comparisons of five runs each, however wild single runs are. So one disturbed run, which
/// makes the t-test blind, cannot hide a big change. With fewer runs chance does it too often.
fn apart(a: &[f64], b: &[f64]) -> f64 {
    if a.len() < 5 || b.len() < 5 {
        return f64::MAX;
    }
    let (low, high) = if mean(a) < mean(b) { (a, b) } else { (b, a) };
    let top = low.iter().copied().fold(f64::MIN, f64::max);
    let bottom = high.iter().copied().fold(f64::MAX, f64::min);
    (top - mean(low)) + (mean(high) - bottom)
}

/// Student's t for a two-sided chance of 0.2%. Between two entries the wider one is used.
fn student(freedom: usize) -> f64 {
    const FIRST: [f64; 12] = [318.31, 22.327, 10.215, 7.173, 5.893, 5.208, 4.785, 4.501, 4.297, 4.144, 4.025, 3.930];
    match freedom {
        0 => f64::MAX,
        1..=12 => FIRST[freedom - 1],
        13..15 => 3.930,
        15..20 => 3.733,
        20..30 => 3.552,
        _ => 3.385,
    }
}

/// Crashes and freezes, as shares of the runs in percent. 2.4 standard errors: three failures in three runs after
/// none in three count, and one in five does not.
fn failures(before: &Report, after: &Report) -> Option<Change> {
    let rate = |report: &Report| {
        let failed = report.runs.iter().filter(|run| failed(run)).count() as f64;
        (!report.runs.is_empty()).then_some((failed, report.runs.len() as f64))
    };
    let ((a, n), (b, m)) = (rate(before)?, rate(after)?);
    let share = (a + b) / (n + m);
    let noise = 240.0 * (share * (1.0 - share) * (1.0 / n + 1.0 / m)).sqrt();
    let gain = (a / n - b / m) * 100.0;
    Some(Change {
        metric: "failed_runs_percent".into(),
        before: a / n * 100.0,
        after: b / m * 100.0,
        gain_percent: gain,
        noise_percent: noise,
        // The same build failing every time has no variation left, but one run each is still no proof.
        verdict: if n < 2.0 || m < 2.0 { Verdict::Same } else { verdict(gain, noise) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(frame_ms: Vec<f64>) -> Run {
        Run {
            ending: Ending::Ok,
            frame_ms,
            load_seconds: None,
            load_source: String::new(),
            all_frames: 0,
            cpu_percent: Some(50.0),
            memory_peak_mb: 200.0,
            memory_growth_mb_per_minute: Some(0.0),
            gpu_percent: None,
            measured_seconds: 20.0,
        }
    }

    #[test]
    fn numbers_of_one_run() {
        let mut frames = vec![10.0; 990];
        frames.extend([100.0; 10]);
        let run = run(frames);
        assert!((fps(&run).unwrap() - 1000.0 * 1000.0 / 10_900.0).abs() < 1e-9);
        assert!((low_1_percent(&run).unwrap() - 10.0).abs() < 1e-9);
        assert!(low_1_percent(&super::tests::run(vec![10.0; 99])).is_none());
        assert!(fps(&super::tests::run(vec![])).is_none());
    }

    #[test]
    fn stutters_stand_out_from_their_neighbours() {
        let mut frames = vec![16.7; 3600];
        for n in [500, 1500, 2500] {
            frames[n] = 33.4;
        }
        assert!((stutters_per_minute(&run(frames.clone())).unwrap() - 3.0).abs() < 0.1);
        // A whole slow part is slow, which FPS shows, but it does not stutter.
        frames = [vec![16.7; 1800], vec![40.0; 1800]].concat();
        assert_eq!(stutters_per_minute(&run(frames)).unwrap(), 0.0);
        // From 1 ms to 3 ms is a jump nobody sees.
        assert_eq!(stutters_per_minute(&run([vec![1.0; 500], vec![3.0], vec![1.0; 500]].concat())).unwrap(), 0.0);
    }

    #[test]
    fn a_leak_grows_and_a_single_load_does_not() {
        let samples = |memory: fn(f64) -> f64| -> Vec<Sample> {
            let at = (0..2000).map(|n| n as f64 / 100.0);
            at.map(|at| Sample { at, cpu: 0.0, memory_mb: memory(at), gpu_percent: None, computer_percent: 0.0 })
                .collect()
        };
        assert!((growth(&samples(|at| 300.0 + at * 2.0)).unwrap() - 120.0).abs() < 1e-6);
        assert_eq!(growth(&samples(|at| if at < 4.0 { 300.0 } else { 800.0 })), Some(0.0));
        assert_eq!(growth(&[]), None);
    }

    #[test]
    fn failed_runs_do_not_count_as_speed() {
        let mut crashed = run(vec![1.0; 200]);
        crashed.ending = Ending::Crashed;
        let summary = summarize(&[run(vec![10.0; 200]), crashed.clone(), run(vec![10.0; 200])]);
        assert!((summary.fps.unwrap() - 100.0).abs() < 1e-9);
        assert_eq!(summary.failures, 1);
        assert!(summarize(std::slice::from_ref(&crashed)).fps.is_some());
        assert!(summarize(&[run(vec![]), crashed]).fps.is_none(), "the good run has no frames");
    }

    #[test]
    fn one_wild_run_does_not_hide_a_big_change() {
        let build = |ms: &[f64]| {
            let runs: Vec<Run> = ms.iter().map(|&ms| run(vec![ms; 200])).collect();
            Report { summary: summarize(&runs), runs, frame_source: "test".into(), notes: vec![] }
        };
        let fps = |a: &[f64], b: &[f64]| compare(&build(a), &build(b))[0].verdict;
        let (slow, fast) = ([5.0, 4.8, 15.0, 4.9, 5.1], [1.8, 1.9, 1.7, 4.0, 1.8]);
        assert_eq!(fps(&slow, &fast), Verdict::Better);
        assert_eq!(fps(&fast, &slow), Verdict::Worse);
        assert_eq!(fps(&slow[..4], &fast[..4]), Verdict::Same, "too few runs for that");
        assert_eq!(fps(&slow, &[1.8, 1.9, 1.7, 4.9, 1.8]), Verdict::Same, "one run is no faster");
    }

    #[test]
    fn frames_counted_in_two_ways_are_not_compared() {
        let mut other = report(&[Ending::Ok; 3]);
        other.frame_source = "frame-log".into();
        let has = |changes: &[Change], name: &str| changes.iter().any(|change| change.metric == name);
        let changes = compare(&report(&[Ending::Ok; 3]), &other);
        assert!(!has(&changes, "fps") && !has(&changes, "stutters_per_minute") && has(&changes, "memory_peak_mb"));
        // Nor when the runs of both were counted in two ways.
        other.frame_source = "frame-log, presentmon".into();
        assert!(!has(&compare(&other, &other), "fps"));
        // The load time has a source of its own.
        let mut loads = report(&[Ending::Ok; 3]);
        loads.runs.iter_mut().for_each(|run| run.load_seconds = Some(2.0));
        assert!(has(&compare(&loads, &loads), "load_seconds"));
        let mut early = loads.clone();
        early.runs[1].load_source = "frame-log".into();
        assert!(!has(&compare(&loads, &early), "load_seconds") && has(&compare(&loads, &early), "fps"));
    }

    #[test]
    fn a_busy_computer_widens_the_band() {
        let quiet = report(&[Ending::Ok; 5]);
        let mut busy = quiet.clone();
        assert!(disturbance(&[4.0, 6.0]).is_none());
        busy.notes.extend(disturbance(&[20.0, 40.0]));
        let noise = |a: &Report, b: &Report| compare(a, b)[0].noise_percent;
        assert!((noise(&quiet, &busy) - (1.02 * 1.3 - 1.0) * 100.0).abs() < 1e-9);
        assert_eq!(noise(&quiet, &busy), noise(&busy, &quiet));
    }

    fn report(endings: &[Ending]) -> Report {
        let runs: Vec<Run> = endings.iter().map(|&ending| Run { ending, ..run(vec![10.0; 200]) }).collect();
        Report { summary: summarize(&runs), runs, frame_source: "test".into(), notes: vec![] }
    }

    #[test]
    fn crashes_count_when_luck_cannot_explain_them() {
        let verdict = |before: &[Ending], after: &[Ending]| {
            let changes = compare(&report(before), &report(after));
            changes.into_iter().find(|change| change.metric == "failed_runs_percent").unwrap().verdict
        };
        use Ending::{Crashed, Froze, Ok};
        assert_eq!(verdict(&[Ok; 3], &[Crashed; 3]), Verdict::Worse);
        assert_eq!(verdict(&[Froze; 5], &[Ok; 5]), Verdict::Better);
        assert_eq!(verdict(&[Ok; 5], &[Ok, Ok, Crashed, Ok, Ok]), Verdict::Same);
        assert_eq!(verdict(&[Ok], &[Crashed]), Verdict::Same);
        assert_eq!(verdict(&[Ok; 5], &[Ok; 5]), Verdict::Same);
    }
}
