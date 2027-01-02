//! Turns two benchmarks into one number, counting only differences bigger than the noise.
use crate::bench::{Change, Ending, Report, Summary, Verdict};
use std::collections::BTreeMap;

/// How much each measurement counts: name, weight, and an amount added to both sides, because 2
/// stutters after 1 are not twice as bad.
/// Frame times count most, because players feel them. `frame_ms` says the same as `fps`, so it only counts without it.
const WEIGHTS: &[(&str, f64, f64)] = &[
    ("fps", 0.35, 0.0),
    ("low_1_percent_fps", 0.35, 0.0),
    ("stutters_per_minute", 0.1, 10.0),
    ("load_seconds", 0.05, 1.0),
    ("cpu_percent", 0.05, 10.0),
    ("memory_peak_mb", 0.05, 50.0),
    ("memory_growth_mb_per_minute", 0.05, 20.0),
];

/// Above 1 is faster. Every difference inside the noise counts as none.
pub fn ratio(changes: &[Change]) -> f64 {
    let has_fps = changes.iter().any(|change| change.metric == "fps");
    let part = |change: &Change| match change.metric.as_str() {
        "frame_ms" if !has_fps => factor(change, 0.0).powf(0.35),
        name => WEIGHTS.iter().find(|row| row.0 == name).map_or(1.0, |row| factor(change, row.2).powf(row.1)),
    };
    changes.iter().map(part).product()
}

/// Twice as good is 2, twice as bad is a half. One wild number cannot decide alone.
fn factor(change: &Change, small: f64) -> f64 {
    let (a, b) = (change.before.max(0.0) + small, change.after.max(0.0) + small);
    let size = a.max(b) / a.min(b);
    let size = if size.is_finite() { size.min(10.0) } else { 10.0 };
    match change.verdict {
        Verdict::Better => size,
        Verdict::Worse => 1.0 / size,
        Verdict::Same => 1.0,
    }
}

pub fn sentence(change: &Change) -> Option<String> {
    let word = match change.verdict {
        Verdict::Better => "better",
        Verdict::Worse => "worse",
        Verdict::Same => return None,
    };
    let Change { metric, before, after, gain_percent, noise_percent, .. } = change;
    let size = gain_percent.abs();
    Some(format!("Measured {metric} is {size:.1}% {word}: {before:.1} to {after:.1} (noise is {noise_percent:.1}%)."))
}

/// A crash, freeze or lost measurement that the version before did not have.
pub fn new_failure(before: Option<&Report>, after: &Report) -> Option<String> {
    let count = |report: &Report, ending| report.runs.iter().filter(|run| run.ending == ending).count();
    let runs = after.runs.len();
    for (ending, did) in [(Ending::Crashed, "crashed"), (Ending::Froze, "froze")] {
        let (had, has) = (before.map_or(0, |report| count(report, ending)), count(after, ending));
        if has > had {
            return Some(format!("The game {did} in {has} of {runs} runs{}.", was(before, had)));
        }
    }
    let had = before.map_or(0, |report| report.summary.failures);
    if after.summary.failures > had {
        return Some(format!("The game failed in {} of {runs} runs{}.", after.summary.failures, was(before, had)));
    }
    let before = before?;
    let (had, has) = (count(before, Ending::ExitedEarly), count(after, Ending::ExitedEarly));
    if has > had {
        return Some(format!("The game closed by itself before it could be measured in {has} of {runs} runs."));
    }
    if before.summary.fps.is_some() && after.summary.fps.is_none() {
        return Some("The game no longer draws frames that can be measured.".into());
    }
    let ((old_seconds, old_frames), (seconds, frames)) = (played(before)?, played(after)?);
    // A faster game gets through a fixed number of frames sooner. One that leaves something out draws fewer. Frame
    // sources miss a few at the start.
    let same_work = before.counted_alike(after) && old_frames > 0.0 && frames >= old_frames * 0.98;
    (seconds < old_seconds * 0.9 && !same_work).then(|| {
        format!(
            "The game ended by itself after {seconds:.1} s of the measurement, and it was {old_seconds:.1} s before. \
             It must play as long as before."
        )
    })
}

/// Seconds and frames of a normal run, on average.
fn played(report: &Report) -> Option<(f64, f64)> {
    let good: Vec<_> = report.runs.iter().filter(|run| run.ending == Ending::Ok).collect();
    let mean = |sum: f64| sum / good.len() as f64;
    let seconds = mean(good.iter().map(|run| run.measured_seconds).sum());
    (!good.is_empty()).then(|| (seconds, mean(good.iter().map(|run| run.all_frames as f64).sum())))
}

fn was(before: Option<&Report>, count: usize) -> String {
    before.map(|_| format!(" (before: {count})")).unwrap_or_default()
}

pub fn add_metrics(metrics: &mut BTreeMap<String, f64>, summary: &Summary) {
    let values = [
        ("fps", summary.fps),
        ("low_1_percent_fps", summary.low_1_percent_fps),
        ("frame_ms", summary.frame_ms),
        ("stutters_per_minute", summary.stutters_per_minute),
        ("load_seconds", summary.load_seconds),
        ("cpu_percent", summary.cpu_percent),
        ("memory_peak_mb", Some(summary.memory_peak_mb)),
        ("memory_growth_mb_per_minute", summary.memory_growth_mb_per_minute),
        ("gpu_percent", summary.gpu_percent),
        ("crashes_and_freezes", Some(summary.failures as f64)),
    ];
    for (name, value) in values {
        if let Some(value) = value.filter(|value| value.is_finite()) {
            metrics.insert(name.into(), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(metric: &str, before: f64, after: f64, verdict: Verdict) -> Change {
        Change { metric: metric.into(), before, after, gain_percent: 0.0, noise_percent: 3.0, verdict }
    }

    #[test]
    fn a_game_that_stops_sooner_is_not_faster() {
        let report = |seconds: f64, fps: f64| {
            let run = crate::bench::Run {
                ending: Ending::Ok,
                frame_ms: vec![1000.0 / fps; (seconds * fps) as usize],
                load_seconds: None,
                load_source: String::new(),
                all_frames: ((seconds + 5.0) * fps) as usize,
                cpu_percent: None,
                memory_peak_mb: 1.0,
                memory_growth_mb_per_minute: None,
                gpu_percent: None,
                measured_seconds: seconds,
            };
            let summary = Summary { fps: Some(fps), ..Default::default() };
            Report { runs: vec![run; 3], summary, frame_source: "test".into(), notes: vec![] }
        };
        let problem = |before: &Report, after: &Report| new_failure(Some(before), after);
        assert!(problem(&report(20.0, 60.0), &report(0.1, 200.0)).unwrap().contains("ended by itself"));
        assert!(problem(&report(20.0, 60.0), &report(7.5, 120.0)).is_none(), "the same frames in half the time");
        assert!(problem(&report(20.0, 60.0), &report(17.5, 63.0)).is_some(), "the last 5% of the frames were left out");
        let mut other = report(7.5, 120.0);
        other.frame_source = "frame-log".into();
        assert!(problem(&report(20.0, 60.0), &other).is_some(), "counted in another way");
        assert!(problem(&report(20.0, 60.0), &report(19.9, 30.0)).is_none(), "slower is no failure");
    }

    #[test]
    fn halves_and_doubles_cancel_out_and_noise_is_nothing() {
        let up = ratio(&[change("fps", 30.0, 60.0, Verdict::Better)]);
        let down = ratio(&[change("fps", 60.0, 30.0, Verdict::Worse)]);
        assert!(up > 1.0 && (up * down - 1.0).abs() < 1e-12);
        assert_eq!(ratio(&[change("fps", 60.0, 61.0, Verdict::Same)]), 1.0);
        // Less memory is better, and the verdict says so, not the direction of the number.
        assert!(ratio(&[change("memory_peak_mb", 200.0, 100.0, Verdict::Better)]) > 1.0);
        // From none to one stutter must not weigh as much as infinitely many.
        assert!(ratio(&[change("stutters_per_minute", 0.0, 1.0, Verdict::Worse)]) > 0.9);
        // The same measurement under two names counts once.
        let both = [change("fps", 30.0, 60.0, Verdict::Better), change("frame_ms", 33.3, 16.7, Verdict::Better)];
        assert_eq!(ratio(&both), up);
    }
}
