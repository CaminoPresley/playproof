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
pub fn growth(samples: &[Sample]) -> f64 {
    // 200 samples say the same as thousands, without millions of pairs.
    let few: Vec<&Sample> = samples.iter().step_by(samples.len().div_ceil(200).max(1)).collect();
    let pairs = few.iter().enumerate().flat_map(|(n, a)| few[n + 1..].iter().map(move |b| (a, b)));
    let mut slopes: Vec<f64> =
        pairs.filter(|(a, b)| b.at > a.at).map(|(a, b)| (b.memory_mb - a.memory_mb) / (b.at - a.at) * 60.0).collect();
    median(&mut slopes).unwrap_or_default()
}

pub fn summarize(runs: &[Run]) -> Summary {
    let middle = |value: fn(&Run) -> Option<f64>| median(&mut values(runs, value));
    Summary {
        fps: middle(fps),
        low_1_percent_fps: middle(low_1_percent),
        frame_ms: middle(|run| Some(1000.0 / fps(run)?)),
        stutters_per_minute: middle(stutters_per_minute),
        load_seconds: middle(|run| run.load_seconds),
        cpu_percent: middle(|run| Some(run.cpu_percent)).unwrap_or_default(),
        memory_peak_mb: middle(|run| Some(run.memory_peak_mb)).unwrap_or_default(),
        memory_growth_mb_per_minute: middle(|run| Some(run.memory_growth_mb_per_minute)).unwrap_or_default(),
        gpu_percent: middle(|run| run.gpu_percent),
        failures: runs.iter().filter(|run| failed(run)).count(),
    }
}

/// One number per run. Runs that ended badly say nothing about speed, so they count only when there are no others.
fn values(runs: &[Run], value: fn(&Run) -> Option<f64>) -> Vec<f64> {
    let good: Vec<f64> = runs.iter().filter(|run| run.ending == Ending::Ok).filter_map(value).collect();
    if good.is_empty() { runs.iter().filter_map(value).collect() } else { good }
}

pub fn failed(run: &Run) -> bool {
    matches!(run.ending, Ending::Crashed | Ending::Froze)
}

/// How one number is judged.
struct Metric {
    name: &'static str,
    value: fn(&Run) -> Option<f64>,
    higher_is_better: bool,
    /// Differences below this share never count: the computer itself drifts that much between two benchmarks.
    floor_percent: f64,
    /// Percentages are of this value at least, because 2 stutters after 1 are not "100% worse".
    scale: f64,
}

const METRICS: [Metric; 8] = [
    Metric { name: "fps", value: fps, higher_is_better: true, floor_percent: 2.0, scale: 1.0 },
    Metric { name: "low_1_percent_fps", value: low_1_percent, higher_is_better: true, floor_percent: 5.0, scale: 1.0 },
    Metric {
        name: "stutters_per_minute",
        value: stutters_per_minute,
        higher_is_better: false,
        floor_percent: 20.0,
        scale: 10.0,
    },
    Metric {
        name: "load_seconds",
        value: |run| run.load_seconds,
        higher_is_better: false,
        floor_percent: 5.0,
        scale: 1.0,
    },
    Metric {
        name: "cpu_percent",
        value: |run| Some(run.cpu_percent),
        higher_is_better: false,
        floor_percent: 5.0,
        scale: 10.0,
    },
    Metric {
        name: "memory_peak_mb",
        value: |run| Some(run.memory_peak_mb),
        higher_is_better: false,
        floor_percent: 3.0,
        scale: 50.0,
    },
    Metric {
        name: "memory_growth_mb_per_minute",
        value: |run| Some(run.memory_growth_mb_per_minute),
        higher_is_better: false,
        floor_percent: 20.0,
        scale: 20.0,
    },
    Metric {
        name: "gpu_percent",
        value: |run| run.gpu_percent,
        higher_is_better: false,
        floor_percent: 10.0,
        scale: 20.0,
    },
];

/// The differences between two reports. Runs are compared, not frames: frames within one run are alike, so counting
/// them would make chance look like proof.
pub fn compare(before: &Report, after: &Report) -> Vec<Change> {
    let changes = METRICS.iter().filter_map(|metric| {
        let old = values(&before.runs, metric.value);
        let new = values(&after.runs, metric.value);
        if old.is_empty() || new.is_empty() {
            return None;
        }
        let scale = mean(&old).abs().max(metric.scale);
        let sign = if metric.higher_is_better { 100.0 } else { -100.0 };
        let gain = (mean(&new) - mean(&old)) / scale * sign;
        let (noise, known) = match band(&old, &new) {
            Some(band) => ((band / scale * 100.0).max(metric.floor_percent), true),
            None => (100.0_f64.max(gain.abs()), false),
        };
        Some(Change {
            metric: metric.name.into(),
            before: mean(&old),
            after: mean(&new),
            gain_percent: gain,
            noise_percent: noise,
            verdict: if known { verdict(gain, noise) } else { Verdict::Same },
        })
    });
    changes.chain(failures(before, after)).collect()
}

fn verdict(gain: f64, noise: f64) -> Verdict {
    match gain {
        gain if gain > noise => Verdict::Better,
        gain if gain < -noise => Verdict::Worse,
        _ => Verdict::Same,
    }
}

/// How far apart two averages of equal builds can be by chance: Welch's t-test. Each number may be wrong once in
/// 200 comparisons, so that all eight together stay below one in 20. None when a side has a single run, which says
/// nothing about its variation.
fn band(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() < 2 || b.len() < 2 {
        return None;
    }
    let share = |values: &[f64]| {
        let middle = mean(values);
        let size = values.len() as f64;
        values.iter().map(|value| (value - middle).powi(2)).sum::<f64>() / (size - 1.0) / size
    };
    let (x, y) = (share(a), share(b));
    if x + y == 0.0 {
        return Some(0.0);
    }
    let freedom = (x + y).powi(2) / (x * x / (a.len() - 1) as f64 + y * y / (b.len() - 1) as f64);
    Some(student(freedom) * (x + y).sqrt())
}

/// Student's t for a two-sided chance of 0.5%. Between two entries the wider one is used.
fn student(freedom: f64) -> f64 {
    const TABLE: [(f64, f64); 15] = [
        (30.0, 3.030),
        (20.0, 3.153),
        (15.0, 3.286),
        (12.0, 3.428),
        (11.0, 3.497),
        (10.0, 3.581),
        (9.0, 3.690),
        (8.0, 3.833),
        (7.0, 4.029),
        (6.0, 4.317),
        (5.0, 4.773),
        (4.0, 5.598),
        (3.0, 7.453),
        (2.0, 14.089),
        (1.0, 127.32),
    ];
    // Rounding may put a whole number just below itself.
    TABLE.iter().find(|(least, _)| freedom + 1e-6 >= *least).map_or(127.32, |(_, t)| *t)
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
            cpu_percent: 50.0,
            memory_peak_mb: 200.0,
            memory_growth_mb_per_minute: 0.0,
            gpu_percent: None,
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
            at.map(|at| Sample { at, cpu: 0.0, memory_mb: memory(at), gpu_percent: None }).collect()
        };
        assert!((growth(&samples(|at| 300.0 + at * 2.0)) - 120.0).abs() < 1e-6);
        assert_eq!(growth(&samples(|at| if at < 4.0 { 300.0 } else { 800.0 })), 0.0);
        assert_eq!(growth(&[]), 0.0);
    }

    #[test]
    fn failed_runs_do_not_count_as_speed() {
        let mut crashed = run(vec![1.0; 200]);
        crashed.ending = Ending::Crashed;
        let summary = summarize(&[run(vec![10.0; 200]), crashed.clone(), run(vec![10.0; 200])]);
        assert!((summary.fps.unwrap() - 100.0).abs() < 1e-9);
        assert_eq!(summary.failures, 1);
        assert!(summarize(&[crashed]).fps.is_some());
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
