//! A game without a window, for testing `playproof bench`. It writes the frame log and misbehaves on request.
use std::io::Write;
use std::time::{Duration, Instant};

#[expect(clippy::zombie_processes, reason = "a launcher does not wait for its game")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        let at = args.iter().position(|arg| arg == name)?;
        Some(args.get(at + 1).and_then(|value| value.parse::<f64>().ok()).unwrap_or(1.0))
    };
    if value("--launcher").is_some() {
        // Starts the real game and leaves, as store launchers do.
        let rest = args.iter().filter(|arg| *arg != "--launcher");
        std::process::Command::new(std::env::current_exe().unwrap()).args(rest).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        return;
    }
    let start = Instant::now();
    let passed = |name: &str| value(name).is_some_and(|seconds| start.elapsed().as_secs_f64() >= seconds);
    std::thread::sleep(Duration::from_secs_f64(value("--load").unwrap_or(0.0)));

    let frame = Duration::from_secs_f64(1.0 / value("--fps").unwrap_or(100.0));
    let path = std::env::var_os("PLAYPROOF_FRAMES").filter(|_| value("--silent").is_none());
    let mut log = path.map(|path| std::fs::File::create(path).unwrap());
    let mut leaked: Vec<Vec<u8>> = vec![];
    let (mut last, mut next, mut count) = (Instant::now(), Instant::now(), 0u64);
    while !passed("--quit") {
        if passed("--crash") {
            eprintln!("the dragon is null");
            std::process::abort();
        }
        if passed("--freeze") {
            std::thread::sleep(Duration::from_secs(600));
        }
        count += 1;
        next = (next + frame).max(Instant::now());
        if value("--stutter").is_some_and(|every| count.is_multiple_of(every as u64)) {
            next += Duration::from_millis(60);
        }
        if let Some(megabytes) = value("--leak") {
            // Written to, because memory that is never used costs nothing.
            leaked.push(vec![1; (megabytes * 1_048_576.0 * frame.as_secs_f64()) as usize]);
        }
        if value("--busy").is_some() {
            while Instant::now() < next {
                std::hint::spin_loop();
            }
        } else {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        let now = Instant::now();
        if let Some(log) = &mut log {
            writeln!(log, "{:.3}", (now - last).as_secs_f64() * 1000.0).unwrap();
        }
        last = now;
    }
}
