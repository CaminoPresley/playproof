//! Simulated benchmarks: how often chance is called a change, and how often a real change is found.
use playproof::bench::{Change, Ending, Report, Run, Verdict, compare};

/// A small random number generator (SplitMix64), so every test run sees the same numbers.
struct Random(u64);

impl Random {
    /// Between 0 and 1.
    fn flat(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed ^ (mixed >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// The normal distribution: 0 on average, and mostly between -1 and 1.
    fn normal(&mut self) -> f64 {
        (-2.0 * (1.0 - self.flat()).ln()).sqrt() * (std::f64::consts::TAU * self.flat()).cos()
    }

    fn vary(&mut self, middle: f64, share: f64) -> f64 {
        middle * (1.0 + share * self.normal())
    }
}

/// A game at about 100 FPS. Whole runs differ by `noise`, as they do on a real computer, and so do their frames.
/// One run in ten is disturbed by another program.
fn benchmark(random: &mut Random, runs: usize, speed: f64, noise: f64) -> Report {
    let mut all = vec![];
    for _ in 0..runs {
        let usual = random.vary(10.0 / speed, noise).max(1.0);
        let mut frame_ms: Vec<f64> = (0..500).map(|_| random.vary(usual, 0.08).max(0.5)).collect();
        let (load, cpu) = (random.vary(3.0, noise * 2.0), random.vary(120.0, noise));
        let (peak, growth, gpu) = (random.vary(900.0, 0.01), random.vary(5.0, 1.0), random.vary(70.0, noise * 2.0));
        let stutters = random.vary(3.0, 0.6).max(0.0) as usize;
        (0..stutters).for_each(|n| frame_ms[(n * 50 + 20) % 500] += 40.0);
        if random.flat() < 0.1 {
            frame_ms.iter_mut().for_each(|ms| *ms *= 1.15);
        }
        all.push(Run {
            ending: Ending::Ok,
            frame_ms,
            load_seconds: Some(load),
            load_source: "simulated".into(),
            all_frames: 0,
            cpu_percent: Some(cpu),
            memory_peak_mb: peak,
            memory_growth_mb_per_minute: Some(growth),
            measured_seconds: 20.0,
            gpu_percent: Some(gpu),
        });
    }
    Report { runs: all, summary: Default::default(), frame_source: "simulated".into(), notes: vec![] }
}

fn fps(changes: &[Change]) -> &Change {
    changes.iter().find(|change| change.metric == "fps").unwrap()
}

const TRIES: usize = 400;

#[test]
fn equal_builds_are_the_same_in_every_number() {
    for (runs, noise) in [(2, 0.02), (3, 0.03), (5, 0.005), (5, 0.03), (5, 0.10), (10, 0.03)] {
        let mut random = Random(runs as u64);
        let calm = (0..TRIES).filter(|_| {
            let (a, b) = (benchmark(&mut random, runs, 1.0, noise), benchmark(&mut random, runs, 1.0, noise));
            compare(&a, &b).iter().all(|change| change.verdict == Verdict::Same)
        });
        let share = calm.count() as f64 / TRIES as f64;
        println!("{runs} runs, {:.1}% noise: {:.1}% same", noise * 100.0, share * 100.0);
        assert!(share >= 0.95, "{runs} runs with noise {noise}: {share}");
    }
}

#[test]
fn a_real_ten_percent_is_found() {
    for (speed, wanted) in [(1.1, Verdict::Better), (0.9, Verdict::Worse)] {
        let mut random = Random(7);
        let found = (0..TRIES).filter(|_| {
            let (a, b) = (calm(&mut random, 5, 1.0), calm(&mut random, 5, speed));
            fps(&compare(&a, &b)).verdict == wanted
        });
        let share = found.count() as f64 / TRIES as f64;
        println!("speed {speed}: found {:.1}%", share * 100.0);
        assert!(share >= 0.95, "speed {speed}: {share}");
    }
}

/// A computer with nothing else to do: runs differ by 1.5%.
fn calm(random: &mut Random, runs: usize, speed: f64) -> Report {
    let mut report = benchmark(random, runs, speed, 0.0);
    for run in &mut report.runs {
        let factor = 1.0 + 0.015 * random.normal();
        let middle = 10.0 / speed;
        let now = run.frame_ms.iter().sum::<f64>() / run.frame_ms.len() as f64;
        run.frame_ms.iter_mut().for_each(|ms| *ms *= middle * factor / now);
    }
    report
}

#[test]
fn few_runs_mean_a_wide_band() {
    let mut random = Random(3);
    let mut band = |runs| {
        let all: f64 = (0..TRIES)
            .map(|_| fps(&compare(&calm(&mut random, runs, 1.0), &calm(&mut random, runs, 1.0))).noise_percent)
            .sum();
        all / TRIES as f64
    };
    let bands = [2, 3, 5, 10].map(&mut band);
    println!("average band for 2, 3, 5 and 10 runs: {bands:.1?}%");
    assert!(bands.windows(2).all(|pair| pair[0] > pair[1]), "{bands:?}");
}
