//! Runs real programs under real limits and measures the effect. The programs are this test file itself: with
//! `PLAYPROOF_TEST_JOB` set, `job` plays the game.
use playproof::bench::{Ending, Report, Run, Summary};
use playproof::throttle::search::{self, Squeeze};
use playproof::throttle::{Limits, Network, apply};
use std::hint::black_box;
use std::io::Read;
use std::net::UdpSocket;
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const JOB: &str = "PLAYPROOF_TEST_JOB";

/// Measuring tests take turns, or they would measure each other.
fn alone() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[test]
fn job() {
    let Ok(job) = std::env::var(JOB) else { return };
    let (name, number) = job.split_once(' ').unwrap();
    let number: u64 = number.parse().unwrap();
    match name {
        "burn" => {
            // Windows lets a program overdraw in its first moments.
            burn(number, Duration::from_secs(1));
            let before = cpu_time();
            let done = burn(number, Duration::from_secs(2));
            println!("cpu time {} ms", cpu_time() - before);
            println!("result {done}");
        }
        "allocate" => {
            let mut kept = vec![];
            for megabytes in (10..=number).step_by(10) {
                kept.push(vec![1_u8; 10 << 20]);
                println!("result {megabytes}");
            }
            black_box(&kept);
        }
        "ping" => println!("result {}", ping(number)),
        "sleep" => std::thread::sleep(Duration::from_secs(number)),
        "crash" => std::process::abort(),
        "race" => race(number),
        "frames" => println!("result {}", frames(Duration::from_millis(number))),
        _ => panic!("unknown job {job}"),
    }
}

/// Milliseconds of CPU time this process has used.
fn cpu_time() -> u64 {
    let system = sysinfo::System::new_all().unwrap();
    system.process(sysinfo::get_current_pid().unwrap()).unwrap().accumulated_cpu_time()
}

fn work(rounds: u64) {
    let mut value = 1_u64;
    for _ in 0..rounds * 1000 {
        value = black_box(value.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
    }
}

/// How much work `threads` threads get done in a fixed time.
fn burn(threads: u64, time: Duration) -> u64 {
    let end = Instant::now() + time;
    let work = move || {
        let mut rounds = 0;
        while Instant::now() < end {
            work(1);
            rounds += 1;
        }
        rounds
    };
    let threads: Vec<_> = (0..threads).map(|_| std::thread::spawn(work)).collect();
    threads.into_iter().map(|thread| thread.join().unwrap()).sum()
}

/// Frames per second of a pretend game that needs a fixed amount of work for each frame.
fn frames(time: Duration) -> u64 {
    let (start, mut count) = (Instant::now(), 0);
    while start.elapsed() < time {
        work(2000);
        count += 1;
    }
    count * 1000 / time.as_millis() as u64
}

/// A pretend race condition: each level gets 250 ms of real time to load, and nobody checks whether it is done.
fn race(rounds: u64) {
    for _ in 0..12 {
        let start = Instant::now();
        work(rounds);
        if start.elapsed() > Duration::from_millis(250) {
            std::process::abort();
        }
    }
}

/// The middle round trip, in microseconds, of packets to this same computer.
fn ping(count: u64) -> u128 {
    let (client, server) = (UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
    client.connect(server.local_addr().unwrap()).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    std::thread::spawn(move || {
        let mut byte = [0];
        while let Ok((_, from)) = server.recv_from(&mut byte) {
            server.send_to(&byte, from).unwrap();
        }
    });
    let mut times: Vec<_> = (0..count)
        .map(|_| {
            let start = Instant::now();
            client.send(&[1]).unwrap();
            client.recv(&mut [0]).unwrap();
            start.elapsed().as_micros()
        })
        .collect();
    times.sort();
    times[times.len() / 2]
}

fn command(job: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["job", "--exact", "--nocapture"]).env(JOB, job).stdin(Stdio::null());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

fn play(limits: &Limits, job: &str) -> anyhow::Result<Output> {
    let mut game = apply(limits, command(job))?;
    let (mut stdout, mut stderr) = (vec![], vec![]);
    game.child.stdout.take().unwrap().read_to_end(&mut stdout)?;
    game.child.stderr.take().unwrap().read_to_end(&mut stderr)?;
    Ok(Output { status: game.child.wait()?, stdout, stderr })
}

/// The last number the job printed.
fn result(output: &Output) -> f64 {
    let text = String::from_utf8_lossy(&output.stdout);
    let last = text.lines().filter_map(|line| line.split_once("result ")?.1.trim().parse().ok()).next_back();
    last.unwrap_or_else(|| panic!("no result in {text}\n{}", String::from_utf8_lossy(&output.stderr)))
}

/// Skips, out loud, where this computer cannot set limits at all (no systemd in a container, for example).
fn measured(limits: &Limits, job: &str) -> Option<f64> {
    match play(limits, job) {
        Ok(output) => Some(result(&output)),
        Err(error) => {
            println!("SKIPPED {limits}: {error:#}");
            assert!(cfg!(target_os = "linux") || limits.network.is_some(), "{error:#}");
            None
        }
    }
}

/// macOS has no such limit. There it is one that changes nothing, so the rest of a test still means something.
fn cores(cores: u32) -> Limits {
    if cfg!(target_os = "macos") {
        return Limits { memory_mb: Some(100_000), ..Default::default() };
    }
    Limits { cores: Some(cores), ..Default::default() }
}

/// Another busy program can spoil one measurement, but a limit that does nothing never passes.
fn soon(mut good: impl FnMut() -> bool) {
    assert!((0..4).any(|_| good()), "never in the expected range");
}

#[test]
fn half_the_cpu_does_about_half_the_work() {
    let _alone = alone();
    for threads in [1, 2] {
        let limits = Limits { cpu_percent: Some(50), ..cores(threads) };
        let job = format!("burn {threads}");
        soon(|| {
            let (Some(full), Some(half)) = (measured(&cores(threads), &job), measured(&limits, &job)) else {
                return true;
            };
            println!("{threads} cores: {:.0}% of the work at 50% CPU", half / full * 100.0);
            (0.35..0.65).contains(&(half / full))
        });
    }
}

#[test]
fn one_core_does_about_half_the_work_of_two() {
    if cfg!(target_os = "macos") || std::thread::available_parallelism().unwrap().get() < 2 {
        println!("SKIPPED: macOS cannot limit cores, and a computer with one core has nothing to limit");
        return;
    }
    let _alone = alone();
    soon(|| {
        let (Some(two), Some(one)) = (measured(&cores(2), "burn 4"), measured(&cores(1), "burn 4")) else {
            return true;
        };
        println!("1 core does {:.0}% of the work of 2", one / two * 100.0);
        (0.35..0.75).contains(&(one / two))
    });
}

#[test]
fn the_game_fails_at_its_memory_limit() {
    let limits = Limits { memory_mb: Some(200), ..Default::default() };
    let output = match play(&limits, "allocate 600") {
        Ok(output) => output,
        Err(error) if cfg!(target_os = "linux") => return println!("SKIPPED {limits}: {error:#}"),
        Err(error) => panic!("{error:#}"),
    };
    let reached = result(&output);
    println!("stopped after {reached} MB of 600, with a limit of 200 MB ({})", output.status);
    // On macOS playproof itself watches the memory, a hundred times a second. This job takes 10 MB in far less.
    let most = if cfg!(target_os = "macos") { 590.0 } else { 200.0 };
    assert!(!output.status.success() && (100.0..=most).contains(&reached), "{reached}");
    assert_eq!(result(&play(&Limits::default(), "allocate 600").unwrap()), 600.0);
}

#[test]
fn lag_shows_in_a_round_trip() {
    let _alone = alone();
    let before = measured(&Limits::default(), "ping 20").unwrap() / 1000.0;
    let lag = Limits { network: Some(Network { lag_ms: 100, ..Default::default() }), ..Default::default() };
    let Some(after) = measured(&lag, "ping 20") else { return };
    println!("round trip: {before:.1} ms before, {:.1} ms with 100 ms of lag", after / 1000.0);
    assert!((95.0..150.0).contains(&(after / 1000.0 - before)), "{before} {after}");
}

#[test]
fn stopping_ends_the_game_and_keeps_its_exit_code() {
    let crash = play(&cores(1), "crash").unwrap();
    assert!(!crash.status.success());
    let start = Instant::now();
    let mut game = apply(&cores(1), command("sleep 60")).unwrap();
    assert!(game.child.try_wait().unwrap().is_none());
    let pid = sysinfo::Pid::from_u32(game.child.id());
    drop(game);
    assert!(start.elapsed() < Duration::from_secs(30));
    assert!(sysinfo::System::new_all().unwrap().process(pid).is_none_or(|process| process.name() != "throttle"));
}

#[test]
fn the_game_keeps_its_folder_and_variables() {
    let folder = tempfile::tempdir().unwrap();
    let mut show = if cfg!(windows) { Command::new("cmd") } else { Command::new("sh") };
    show.args(if cfg!(windows) { ["/c", "cd & set PLAYPROOF_X"] } else { ["-c", "pwd; env | grep PLAYPROOF_X"] });
    show.current_dir(folder.path()).env("PLAYPROOF_X", "a b").stdout(Stdio::piped());
    let mut game = apply(&cores(1), show).unwrap();
    let mut text = String::new();
    game.child.stdout.take().unwrap().read_to_string(&mut text).unwrap();
    assert!(text.contains(folder.path().file_name().unwrap().to_str().unwrap()), "{text}");
    assert!(text.contains("PLAYPROOF_X=a b"), "{text}");
}

/// Stands in for `bench::measure`: one short run of a real program, with its own frame count.
fn measure(limits: &Limits, job: &str) -> anyhow::Result<Report> {
    let output = play(limits, job)?;
    let ending = if output.status.success() { Ending::Ok } else { Ending::Crashed };
    let fps = (ending == Ending::Ok).then(|| result(&output));
    Ok(report(ending, fps))
}

fn report(ending: Ending, fps: Option<f64>) -> Report {
    let run = Run {
        ending,
        frame_ms: vec![],
        load_seconds: None,
        load_source: String::new(),
        all_frames: 0,
        cpu_percent: None,
        memory_peak_mb: 0.0,
        memory_growth_mb_per_minute: None,
        measured_seconds: 20.0,
        gpu_percent: None,
    };
    let summary = Summary { fps, memory_peak_mb: 100.0, ..Default::default() };
    Report { runs: vec![run], summary, frame_source: "test".into(), notes: vec![] }
}

#[test]
fn squeeze_finds_the_cpu_share_a_real_program_needs() {
    let _alone = alone();
    if measured(&Limits { cpu_percent: Some(50), ..cores(1) }, "frames 1000").is_none() {
        return;
    }
    soon(|| {
        let full = measured(&cores(1), "frames 1000").unwrap();
        let mut play_frames = |limits: &Limits| measure(limits, "frames 1000");
        let found = search::squeeze(Squeeze::Cpu, &cores(1), full * 0.45, &mut play_frames).unwrap();
        println!("{}", found.text());
        // At 45% of the full speed, the program should break somewhere near 45% CPU.
        found.breaks_at.is_some_and(|share| (20..=70).contains(&share))
    });
}

#[test]
fn shake_finds_a_race_that_needs_a_slow_cpu() {
    let _alone = alone();
    if let Err(error) = play(&Limits { cpu_percent: Some(50), ..cores(1) }, "sleep 0") {
        return println!("SKIPPED: {error:#}");
    }
    soon(|| {
        // Work that takes about 80 ms at full speed.
        let (start, mut rounds) = (Instant::now(), 0);
        while start.elapsed() < Duration::from_millis(80) {
            work(100);
            rounds += 100;
        }
        let no_lag = |limits: &Limits| {
            anyhow::ensure!(limits.network.is_none(), "not in this test");
            anyhow::ensure!(limits.cores.is_none() || !cfg!(target_os = "macos"), "macOS has no such limit");
            Ok(())
        };
        let job = format!("race {rounds}");
        let mut play_race = |limits: &Limits| {
            let fine = play(limits, &job)?.status.success();
            Ok(report(if fine { Ending::Ok } else { Ending::Crashed }, None))
        };
        let found = search::shake(&Limits::default(), &no_lag, &mut play_race).unwrap();
        println!("{}", found.text());
        let slowest = found.settings.iter().find(|shaken| shaken.limits.cpu_percent == Some(20)).unwrap();
        found.settings[0].crashed == 0 && slowest.crashed == 1
    });
}
