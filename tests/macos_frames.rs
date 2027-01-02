//! Reads a log of the Metal HUD on macOS 26.6.2, captured from a test program that also wrote down when the
//! system showed each of its frames. So these tests need no screen and no GPU.
#![cfg(target_os = "macos")]
use playproof::bench::frames::{Frame, FrameSource};
use playproof::bench::frames_macos::{HudLog, MetalHud};
use std::process::Command;

const LOG: &str = include_str!("fixtures/metal-hud.log");
const PRESENTED: &str = include_str!("fixtures/metal-hud-presented.txt");

/// Seconds since midnight, from `2027-01-01 17:30:49.291 game[1:2] ...`.
fn clock(line: &str) -> f64 {
    line[11..23].split(':').fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().unwrap())
}

fn read(log: &str) -> Vec<Frame> {
    let start = clock(LOG);
    let mut hud = HudLog::default();
    log.split_inclusive('\n').for_each(|line| hud.add(clock(line) - start, line));
    hud.frames().unwrap()
}

/// Milliseconds between the frames the system says it showed.
fn truth() -> Vec<f64> {
    let mut times: Vec<f64> = PRESENTED.lines().map(|t| t.parse().unwrap()).filter(|&t| t > 0.0).collect();
    times.sort_by(f64::total_cmp);
    times.windows(2).map(|pair| (pair[1] - pair[0]) * 1000.0).collect()
}

#[test]
fn every_frame_matches_what_the_system_showed() {
    let (frames, truth) = (read(LOG), truth());
    assert_eq!(frames.len(), 229);
    // The HUD leaves out the first five.
    for (number, (frame, real)) in frames.iter().zip(&truth[5..]).enumerate() {
        assert!((frame.ms - real).abs() < 0.02, "frame {number}: {} ms, really {real} ms", frame.ms);
    }
}

#[test]
fn frames_know_when_they_were_shown() {
    let frames = read(LOG);
    assert!(frames.is_sorted_by(|a, b| a.at <= b.at));
    let (first, last) = (frames[0], frames[frames.len() - 1]);
    let length: f64 = frames[1..].iter().map(|frame| frame.ms / 1000.0).sum();
    assert!((last.at - first.at - length).abs() < 0.05, "{first:?} to {last:?} is not {length} s");
}

#[test]
fn a_log_that_has_each_frame_once_is_not_halved() {
    let log = "2027-01-01 10:00:01.000 game[7:8] metal-HUD: 4,1.00,2.00,10.00,1.00,10.00,1.00,10.00,1.00,20.00,1.00\n";
    let mut hud = HudLog::default();
    hud.add(1.0, log);
    let frames = hud.frames().unwrap();
    assert_eq!(frames.iter().map(|frame| frame.ms).collect::<Vec<_>>(), [10.0, 10.0, 10.0, 20.0]);
    assert!((frames[0].at - 0.96).abs() < 1e-9 && frames[3].at == 1.0);
}

#[test]
fn only_the_process_that_draws_most_counts() {
    let launcher = "2027-01-01 10:00:00.000 launcher[1:2] metal-HUD: 2,1.00,2.00,500.00,1.00,500.00,1.00\n";
    assert_eq!(read(&format!("{launcher}{LOG}")).len(), read(LOG).len());
}

#[test]
fn broken_lines_are_an_error_only_when_nothing_else_was_read() {
    let half = LOG.trim_end();
    assert!(read(half).len() < read(LOG).len(), "the half line at the end must not count");
    let mut hud = HudLog::default();
    hud.add(1.0, "game[1:2] metal-HUD: a new format\n");
    assert!(hud.frames().unwrap_err().to_string().contains("a new format"));
    assert_eq!(HudLog::default().frames().unwrap(), []);
}

/// The whole way through a real process, which prints the captured log as a game would.
#[test]
fn reads_the_log_from_a_running_game() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/metal-hud.log");
    let mut hud = Box::new(MetalHud::new());
    let mut game = Command::new("/bin/sh");
    game.args(["-c", r#"test "$MTL_HUD_ENABLED$MTL_HUD_LOG_ENABLED" = 11 && cat "$0" >&2"#, fixture]);
    hud.prepare(&mut game).unwrap();
    let mut child = game.spawn().unwrap();
    hud.started(child.id()).unwrap();
    assert!(child.wait().unwrap().success());
    drop(game);
    assert_eq!(hud.finish().unwrap().len(), 229);
}
