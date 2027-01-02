//! Measures what the macOS limits really do. Nothing here changes the computer, except the last test, which
//! runs only when asked for.
#![cfg(target_os = "macos")]
use playproof::throttle::macos::{apply, pipes, reset, rules};
use playproof::throttle::{self, Limits, Network};
use std::process::Command;
use std::time::{Duration, Instant};

fn shell(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]);
    command
}

/// The processes of a group, with the seconds of CPU time each has used.
fn group(id: u32) -> Vec<(i32, f64)> {
    let output = Command::new("/bin/ps").args(["-A", "-o", "pid=,pgid=,stat=,time="]).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let lines = text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>());
    lines
        .filter(|parts| parts[1] == id.to_string() && !parts[2].starts_with('Z'))
        .map(|parts| {
            let time = parts[3].split(':').fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().unwrap());
            (parts[0].parse().unwrap(), time)
        })
        .collect()
}

#[test]
fn the_cpu_limit_holds_for_the_game_and_what_it_starts() {
    let limits = Limits { cpu_percent: Some(25), ..Limits::default() };
    let busy = "while :; do :; done";
    let game = apply(&limits, shell(&format!("({busy}) & {busy}"))).unwrap();
    let (id, start) = (game.child.id(), Instant::now());
    std::thread::sleep(Duration::from_secs(3));
    let processes = group(id);
    let seconds = start.elapsed().as_secs_f64();
    assert_eq!(processes.len(), 2);
    for (_, used) in processes {
        let share = used / seconds;
        println!("used {:.1}% of a core under a 25% limit", share * 100.0);
        // A busy machine may give it less, and nothing may give it more.
        assert!((0.05..0.28).contains(&share), "used {:.1}% of a core under a 25% limit", share * 100.0);
    }
    drop(game);
    assert_eq!(group(id), [], "the game is still there");
}

#[test]
fn a_game_over_its_memory_limit_is_stopped() {
    let limits = Limits { memory_mb: Some(200), ..Limits::default() };
    let hungry = |mb: u32| shell(&format!("perl -e 'push @a, \"x\" x 1048576 while @a < {mb}; sleep 1'; exit 7"));
    // In a process the game starts, which macOS' own per-process limit would miss.
    let mut game = apply(&limits, hungry(2000)).unwrap();
    assert_eq!(game.child.wait().unwrap().code(), None, "it was not stopped");
    let mut game = apply(&limits, hungry(50)).unwrap();
    assert_eq!(game.child.wait().unwrap().code(), Some(7), "a game under the limit must be left alone");
}

#[test]
fn limits_macos_cannot_hold_are_errors() {
    let refused = [
        Limits { cores: Some(2), ..Limits::default() },
        Limits { gpu_mhz: Some(500), ..Limits::default() },
        Limits { disk_mbps: Some(50), ..Limits::default() },
        Limits { cpu_percent: Some(0), ..Limits::default() },
        Limits { cpu_percent: Some(101), ..Limits::default() },
        Limits { memory_mb: Some(0), ..Limits::default() },
    ];
    for limits in refused {
        assert!(apply(&limits, shell("exit")).is_err(), "{limits:?} was accepted");
    }
    assert!(apply(&Limits::default(), Command::new("/no/such/game")).is_err());
}

fn slow_network() -> Network {
    Network { lag_ms: 101, loss_percent: 2.5, kbps: Some(1000) }
}

#[test]
fn network_settings_are_ones_the_system_reads() {
    let lines = pipes(&slow_network()).unwrap();
    assert_eq!(lines, ["delay 51ms plr 0.025 bw 1000Kbit/s", "delay 50ms plr 0.025 bw 1000Kbit/s"]);
    assert!(pipes(&Network { loss_percent: 101.0, ..slow_network() }).is_err());
    assert!(pipes(&Network { kbps: Some(0), ..slow_network() }).is_err());

    // -n only reads the rules.
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("rules");
    std::fs::write(&file, rules()).unwrap();
    let check = Command::new("/sbin/pfctl").args(["-n", "-f"]).arg(&file).output().unwrap();
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
}

fn is_root() -> bool {
    // SAFETY: always succeeds and touches no memory.
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn the_network_limit_needs_rights() {
    if is_root() {
        return eprintln!("skipped: this test is about having no administrator rights");
    }
    let limits = Limits { network: Some(slow_network()), ..Limits::default() };
    let error = apply(&limits, shell("exit")).err().expect("it worked without rights").to_string();
    assert!(error.contains("sudo"), "{error}");
}

/// Under sudo no game may run as root, whatever the limits.
#[test]
fn sudo_does_not_reach_the_game() {
    let Some((user, group)) = throttle::real_user() else {
        return eprintln!("skipped: needs sudo");
    };
    let home = std::env::temp_dir().join(format!("playproof-who-{}", std::process::id()));
    for limits in [Limits::default(), Limits { cpu_percent: Some(50), ..Limits::default() }] {
        let mut command = shell("echo $(id -u) $(id -g) $HOME; touch /var/root/x 2>/dev/null && echo still root; true");
        command.stdout(std::fs::File::create(&home).unwrap());
        assert!(throttle::apply(&limits, command).unwrap().child.wait().unwrap().success());
        let said = std::fs::read_to_string(&home).unwrap();
        println!("{limits}: {said}");
        assert!(said.starts_with(&format!("{user} {group} /")) && !said.contains("root"), "{said}");
    }
    std::fs::remove_file(home).unwrap();
}

/// Slows down the whole computer's network for a few seconds.
#[test]
fn the_network_limit_works_and_is_undone() {
    if !is_root() || std::env::var_os("PLAYPROOF_SYSTEM_TESTS").is_none() {
        return eprintln!("skipped: needs administrator rights and PLAYPROOF_SYSTEM_TESTS=1");
    }
    // `round-trip min/avg/max/stddev = 0.052/0.070/0.091/0.012 ms`
    let ping = || -> f64 {
        let output = Command::new("/sbin/ping").args(["-c", "5", "-i", "0.2", "127.0.0.1"]).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        text.rsplit(" = ").next().unwrap().split('/').nth(1).unwrap().parse().unwrap()
    };
    let before = ping();
    let limits = Limits { network: Some(Network { lag_ms: 100, ..Network::default() }), ..Limits::default() };
    let game = apply(&limits, shell("sleep 60")).unwrap();
    let during = ping();
    assert!(apply(&limits, shell("exit")).is_err(), "a second limit at the same time must be refused");
    drop(game);
    let after = ping();
    println!("ping before {before} ms, during {during} ms, after {after} ms");
    assert!((95.0..130.0).contains(&(during - before)), "a lag of 100 ms added {} ms", during - before);
    assert!(after < 20.0, "the lag is still there: {after} ms");
    assert_eq!(reset().unwrap(), Vec::<String>::new());
}
