//! Frame times from Apple's Metal performance HUD, which macOS can switch on in any Metal game.
//!
//! The system log hides the numbers as `<private>`, so they are read from the game's stderr, where the HUD
//! prints the same lines in full about twice a second. The last half second of a run is therefore missing,
//! and so are the first few frames, which the HUD leaves out.
use super::frames::{Frame, FrameSource};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, PipeReader, Write};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct MetalHud {
    started: Option<Instant>,
    lines: Option<Receiver<(Instant, String)>>,
}

impl MetalHud {
    pub fn new() -> Self {
        Self::default()
    }
}

impl FrameSource for MetalHud {
    fn name(&self) -> &'static str {
        "metal-hud"
    }

    /// Takes over the game's stderr. Everything the HUD did not write is passed on to playproof's own stderr.
    fn prepare(&mut self, game: &mut Command) -> Result<()> {
        let (reader, writer) = std::io::pipe().context("cannot make a pipe for the Metal HUD")?;
        game.stderr(writer)
            .env("MTL_HUD_ENABLED", "1")
            .env("MTL_HUD_LOG_ENABLED", "1")
            // Measure without showing anything in the game.
            .env("MTL_HUD_OPACITY", "0")
            .env("MTL_HUD_DISABLE_MENU_BAR", "1");
        let (send, receive) = channel();
        std::thread::spawn(move || read(reader, send));
        self.lines = Some(receive);
        self.started = Some(Instant::now());
        Ok(())
    }

    fn started(&mut self, _pid: u32) -> Result<()> {
        self.started = Some(Instant::now());
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<Vec<Frame>> {
        let (Some(started), Some(lines)) = (self.started, self.lines) else { bail!("the Metal HUD was not prepared") };
        let mut log = HudLog::default();
        // The pipe closes when the game has ended. A game that still runs gets a moment, not forever.
        let end = Instant::now() + Duration::from_millis(200);
        while let Ok((time, line)) = lines.recv_timeout(end.saturating_duration_since(Instant::now())) {
            log.add(time.saturating_duration_since(started).as_secs_f64(), &line);
        }
        log.frames()
    }
}

fn read(pipe: PipeReader, send: Sender<(Instant, String)>) {
    let (mut pipe, mut line) = (BufReader::new(pipe), vec![]);
    while let Ok(1..) = pipe.read_until(b'\n', &mut line) {
        let text = String::from_utf8_lossy(&line);
        if text.contains(MARK) {
            // Keep reading after `finish`, or the game would block on a full pipe.
            let _ = send.send((Instant::now(), text.into_owned()));
        } else if !text.contains("[libMTLHud]") {
            let _ = std::io::stderr().write_all(&line);
        }
        line.clear();
    }
}

const MARK: &str = " metal-HUD: ";

/// Collects the HUD's lines and turns them into frames. One line on macOS 26:
///
/// `2027-01-01 17:30:49.291 game[123:456] metal-HUD: 48,9.66,152.39,25.00,0.02,25.00,0.02,8.33,0.02`
///
/// That is the number of the newest frame, two memory sizes in MB, then for each frame the milliseconds since
/// the frame before and the GPU's milliseconds. Every frame is there twice, sometimes split over two lines.
#[derive(Default)]
pub struct HudLog {
    /// By process: a launcher may draw with Metal too.
    processes: HashMap<String, Process>,
    unreadable: Option<String>,
}

#[derive(Default)]
struct Process {
    newest: u64,
    /// Frames the HUD counted.
    counted: u64,
    /// Time of the line, and its frames as (interval, GPU time).
    lines: Vec<(f64, Vec<(f64, f64)>)>,
}

impl HudLog {
    /// Adds a line that arrived `at` seconds after the game started. Lines from others are ignored.
    pub fn add(&mut self, at: f64, line: &str) {
        let Some((from, numbers)) = line.split_once(MARK) else { return };
        // A game that was stopped while writing leaves half a line.
        let Some(numbers) = numbers.strip_suffix('\n') else { return };
        let Some((newest, pairs)) = parse(numbers) else {
            self.unreadable.get_or_insert_with(|| line.trim().chars().take(200).collect());
            return;
        };
        let pid = from.rsplit_once('[').map_or("", |(_, ids)| ids.split(':').next().unwrap_or(""));
        let process = self.processes.entry(pid.into()).or_default();
        // The count starts again at zero when the game makes a new window.
        process.counted += newest.checked_sub(process.newest).unwrap_or(newest);
        process.newest = newest;
        process.lines.push((at, pairs));
    }

    /// The frames of the process that drew the most.
    pub fn frames(self) -> Result<Vec<Frame>> {
        let game = self.processes.into_values().max_by_key(|process| process.counted);
        match (game, self.unreadable) {
            (Some(game), _) => Ok(game.frames()),
            (None, Some(line)) => bail!("cannot read this line of the Metal HUD: {line}"),
            (None, None) => Ok(vec![]),
        }
    }
}

fn parse(numbers: &str) -> Option<(u64, Vec<(f64, f64)>)> {
    let (newest, rest) = numbers.trim_end().split_once(',')?;
    let rest = rest.split(',').map(|n| n.parse().ok().filter(|n: &f64| n.is_finite())).collect::<Option<Vec<_>>>()?;
    let (pairs, []) = rest.get(2..)?.as_chunks::<2>() else { return None };
    Some((newest.parse().ok()?, pairs.iter().map(|&[ms, gpu]| (ms, gpu)).collect()))
}

impl Process {
    fn frames(self) -> Vec<Frame> {
        // Compare with the HUD's own count, so a macOS that prints each frame once is read right too.
        let twice = self.lines.iter().map(|(_, pairs)| pairs.len()).sum::<usize>() as f64 > 1.5 * self.counted as f64;
        let mut frames = vec![];
        let (mut first_copy, mut latest) = (None, 0.0f64);
        for (end, pairs) in self.lines {
            // The line's newest frame was shown just before the line was written. Count back from there.
            let mut left: f64 = pairs.iter().map(|(ms, _)| ms).sum();
            for pair in pairs {
                left -= pair.0;
                if twice && first_copy.take() == Some(pair) {
                    continue;
                }
                first_copy = Some(pair);
                latest = latest.max(end - left / if twice { 2000.0 } else { 1000.0 });
                frames.push(Frame { at: latest, ms: pair.0 });
            }
        }
        frames
    }
}
